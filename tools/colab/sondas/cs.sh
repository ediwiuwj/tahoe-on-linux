
TMP=/tmp/cs-eq-$$
mkdir -p "$TMP"
cat > "$TMP/cmp_cs.c" <<'CEOF'
#include <assert.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include "tahoe.h"

static emu_fn c_bsd[600], r_bsd[600];
static int mode_rust = 0;
void reg_bsd(unsigned num, emu_fn fn) { if (mode_rust) r_bsd[num] = fn; else c_bsd[num] = fn; }
void reg_mach(unsigned num, emu_fn fn) { (void)num; (void)fn; }
void logf_(const char* fmt, ...) { (void)fmt; }
uint64_t ctx_arg(struct ctx* c, int i) { return i < 6 ? c->a[i] : 0; }
ssize_t safe_read(uint64_t addr, void* buf, size_t len) { if (!addr) return -1; memcpy(buf, (const void*)(uintptr_t)addr, len); return (ssize_t)len; }
ssize_t safe_write(uint64_t addr, const void* buf, size_t len) { if (!addr) return -1; memcpy((void*)(uintptr_t)addr, buf, len); return (ssize_t)len; }
int safe_string(uint64_t addr, char* out, size_t max) { (void)addr; (void)out; (void)max; return -1; }
uint32_t kobj_make(int t, int32_t p) { (void)t; (void)p; return 0; }
uint32_t kobj_new(int t, int32_t p) { (void)t; (void)p; return 0; }
void kobj_free(uint32_t n) { (void)n; }
int kobj_lookup(uint32_t n, int* t, int32_t* p) { (void)n; (void)t; (void)p; return 0; }
uint32_t alloc_port(void) { return 1; }
int fd_hi(int fd) { return fd; }
int trace_all = 0;

#define proc_dir c_proc_dir
#define exe_host_path c_exe_host_path
#define cs_file_platform c_cs_file_platform
#define exe_uuid c_exe_uuid
#define emu_cs_init c_emu_cs_init
#include "emu_cs.c"
#undef proc_dir
#undef exe_host_path
#undef cs_file_platform
#undef exe_uuid
#undef emu_cs_init

extern int proc_dir(int pid, char* out, size_t cap);
extern int exe_host_path(int pid, char* out, size_t cap);
extern int cs_file_platform(int fd);
extern int exe_uuid(int pid, uint8_t out[16]);
extern void emu_cs_init(void);

int main(int argc, char** argv) {
    // 1. Comparar proc_dir sobre el proceso actual y pid inexistente
    char dc[128], dr[128];
    assert(c_proc_dir(0, dc, sizeof dc) == 0 && proc_dir(0, dr, sizeof dr) == 0);
    assert(strcmp(dc, dr) == 0);
    assert(c_proc_dir(9999999, dc, sizeof dc) == -1 && proc_dir(9999999, dr, sizeof dr) == -1);

    // 2. Comparar cs_file_platform sobre binarios reales de Recovery + archivo no Mach-O
    for (int i = 1; i < argc; i++) {
        int fd = open(argv[i], O_RDONLY);
        assert(fd >= 0);
        int pc = c_cs_file_platform(fd);
        int pr = cs_file_platform(fd);
        assert(pc == pr);
        close(fd);
    }
    printf("CS_EQUIVALENCIA_OK: proc_dir + %d archivos verificados contra emu_cs.c\n", argc - 1);
    return 0;
}
CEOF
clang -O2 -Wall -I"$WORK/tahoe-run" "$TMP/cmp_cs.c" "$WORK/tahoe-run/nucleo/target/release/libnucleo.a" -o "$TMP/cmp_cs"
"$TMP/cmp_cs" "$ROOT/bin/bash" "$ROOT/bin/ls" "$ROOT/usr/bin/sw_vers" "$ROOT/usr/bin/perl" "$ROOT/etc/hosts"
rm -rf "$TMP"

cat > "$ROOT/tmp/test_cs.pl" <<'PEOF'
use strict;
use warnings;
# 1. CS_OPS_STATUS (0)
my $st_buf = "\0" x 4;
die "status: $!" unless syscall(169, 0, 0, $st_buf, 4) == 0;
my $st = unpack("L", $st_buf);
# CS_VALID(0x1) | CS_SIGNED(0x20000000) | CS_PLATFORM_BINARY(0x04000000)
die sprintf("status inesperado: 0x%x", $st) unless ($st & 0x24000001) == 0x24000001;

# 2. CS_OPS_CDHASH (5) -> 20 bytes no nulos
my $h_buf = "\0" x 20;
die "cdhash: $!" unless syscall(169, 0, 5, $h_buf, 20) == 0;
die "cdhash nulo" if $h_buf eq ("\0" x 20);
my $hex = unpack("H*", $h_buf);

# 3. CS_OPS_IDENTITY (11)
my $id_buf = "\0" x 256;
die "identity: $!" unless syscall(169, 0, 11, $id_buf, 256) == 0;
my ($z, $tot) = unpack("NN", substr($id_buf, 0, 8));
my $ident = substr($id_buf, 8, $tot - 9);
die "ident vacia" unless length($ident) > 0;

# 4. CS_OPS_BLOB (10): búfer pequeño -> ERANGE (34) con tamaño requerido; luego completo con 0xfade0cc0
my $hdr = "\0" x 8;
$! = 0;
my $rsmall = syscall(169, 0, 10, $hdr, 8);
die "esperaba ERANGE(34), got $rsmall err=".int($!) unless $rsmall == -1 && int($!) == 34;
my ($magic, $need) = unpack("NN", $hdr);
die sprintf("magic=0x%x need=%u", $magic, $need) unless $magic == 0xfade0cc0 && $need >= 12;
my $full = "\0" x $need;
die "blob full: $!" unless syscall(169, 0, 10, $full, $need) == 0;

# 5. CS_OPS_PIDOFFSET (6) + op inválida -> EINVAL (22)
my $off_buf = "\0" x 8;
die "pidoffset: $!" unless syscall(169, 0, 6, $off_buf, 8) == 0;
$! = 0;
my $bad = syscall(169, 0, 99, $off_buf, 8);
die "esperaba EINVAL(22), got $bad err=".int($!) unless $bad == -1 && int($!) == 22;

print "RECOVERY_CS_OK status=", sprintf("0x%x", $st), " ident=$ident cdhash=$hex blob=$need\n";
PEOF

timeout 20 env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME=/var/root USER=root LOGNAME=root SHELL=/bin/bash LANG=C \
    TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" TAHOE_LOGFILE=/tmp/cs-rec.log \
    "$RUN" "$DYLD_CACHE" "$DYLD" "$GUEST_BASH" --noprofile --norc -c "/usr/bin/codesign -dv /bin/ls 2>&1 | head -n 5 && /usr/bin/perl /tmp/test_cs.pl"
rm -f "$ROOT/tmp/test_cs.pl"
