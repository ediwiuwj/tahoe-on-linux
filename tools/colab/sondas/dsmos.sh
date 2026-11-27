
# Equivalencia C original vs Rust (byte a byte) + bordes
TMP=/tmp/dsmos-eq-$$
mkdir -p "$TMP"
cat > "$TMP/cmp_dsmos.c" <<'CEOF'
#include <assert.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int log_count = 0;
static char last_log[512];
void logf_(const char* fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(last_log, sizeof last_log, fmt, ap);
    va_end(ap);
    log_count++;
}

// Incluir el C original renombrando dsmos_unprotect -> c_dsmos_unprotect
#define dsmos_unprotect c_dsmos_unprotect
#include "emu_dsmos.c"
#undef dsmos_unprotect

// Declarar la función Rust exportada desde libnucleo.a
extern void dsmos_unprotect(uint8_t* seg, uint64_t fileoff, uint64_t filesize, const char* path);

int main(void) {
    // 1. Crear clave OSK sintética de 64 bytes
    const char* kf = "/tmp/dsmos-test-key.bin";
    uint8_t key[64];
    for (int i = 0; i < 64; i++) key[i] = (uint8_t)(i * 17 + 5);
    FILE* f = fopen(kf, "wb");
    assert(f && fwrite(key, 1, 64, f) == 64);
    fclose(f);
    setenv("TAHOE_OSK_FILE", kf, 1);

    // 2. Comparar múltiples fileoff y longitudes (incluyendo varias páginas + resto < 8 bytes)
    uint64_t fileoffs[] = { 0, 0x1000, 0x3000, 0x5000 };
    size_t sizes[] = { 0x3000, 0x3008, 0x4000, 0x5123, 0x6005 };
    uint32_t magic = 0x2e69cf40u;
    int casos = 0;
    for (size_t fi = 0; fi < 4; fi++) {
        for (size_t si = 0; si < 5; si++) {
            size_t sz = sizes[si];
            uint8_t* a = malloc(sz);
            uint8_t* b = malloc(sz);
            for (size_t i = 0; i < sz; i++) a[i] = (uint8_t)((i * 31 + fi * 7 + si) & 0xff);
            uint64_t start = fileoffs[fi] >= 0x3000 ? 0 : 0x3000 - fileoffs[fi];
            if (start + 4 <= sz) memcpy(a + start, &magic, 4);
            memcpy(b, a, sz);

            c_dsmos_unprotect(a, fileoffs[fi], sz, "/test/bin");
            dsmos_unprotect(b, fileoffs[fi], sz, "/test/bin");
            assert(memcmp(a, b, sz) == 0);
            free(a); free(b);
            casos++;
        }
    }

    // 3. Caso de borde: marca desconocida (debe dejar el búfer intacto y registrar aviso)
    uint8_t a[0x4000], b[0x4000];
    memset(a, 0xaa, sizeof a);
    memcpy(b, a, sizeof a);
    log_count = 0;
    c_dsmos_unprotect(a, 0, sizeof a, "/test/badmagic");
    char c_log[512]; strcpy(c_log, last_log);
    dsmos_unprotect(b, 0, sizeof b, "/test/badmagic");
    assert(memcmp(a, b, sizeof a) == 0);
    assert(strcmp(c_log, last_log) == 0);

    // 4. Caso de borde: sin clave OSK (archivo corto)
    FILE* fs = fopen(kf, "wb");
    assert(fs && fwrite(key, 1, 16, fs) == 16);
    fclose(fs);
    memcpy(a + 0x3000, &magic, 4);
    memcpy(b, a, sizeof a);
    c_dsmos_unprotect(a, 0, sizeof a, "/test/shortkey");
    strcpy(c_log, last_log);
    dsmos_unprotect(b, 0, sizeof b, "/test/shortkey");
    assert(memcmp(a, b, sizeof a) == 0);
    assert(strcmp(c_log, last_log) == 0);

    remove(kf);
    printf("DSMOS_EQUIVALENCIA_OK: %d combinaciones + marca_desconocida + clave_corta\n", casos);
    return 0;
}
CEOF
clang -O2 -Wall -I"$WORK/tahoe-run" "$TMP/cmp_dsmos.c" "$WORK/tahoe-run/nucleo/target/release/libnucleo.a" -o "$TMP/cmp_dsmos"
"$TMP/cmp_dsmos"
rm -rf "$TMP"
# Confirmar carga de ejecutables Mach-O en Recovery
env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME=/var/root USER=root LOGNAME=root SHELL=/bin/bash LANG=C \
    TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR=/tmp/dsmos-cache TAHOE_LOGFILE=/tmp/dsmos-rec.log \
    "$RUN" "$DYLD_CACHE" "$DYLD" "$BASH" --noprofile --norc -c "sw_vers && id"
