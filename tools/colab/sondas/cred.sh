
TMP=/tmp/cred-eq-$$
mkdir -p "$TMP"
cat > "$TMP/cmp_cred.c" <<'CEOF'
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "tahoe.h"

static emu_fn c_bsd[600], r_bsd[600];
static int mode_rust = 0;

void reg_bsd(unsigned num, emu_fn fn) {
    if (mode_rust) r_bsd[num] = fn;
    else c_bsd[num] = fn;
}
void reg_mach(unsigned num, emu_fn fn) { (void)num; (void)fn; }
void logf_(const char* fmt, ...) { (void)fmt; }
uint64_t ctx_arg(struct ctx* c, int i) { return i < 6 ? c->a[i] : 0; }
ssize_t safe_read(uint64_t addr, void* buf, size_t len) {
    if (!addr) return -1;
    memcpy(buf, (const void*)(uintptr_t)addr, len);
    return (ssize_t)len;
}
ssize_t safe_write(uint64_t addr, const void* buf, size_t len) {
    if (!addr) return -1;
    memcpy((void*)(uintptr_t)addr, buf, len);
    return (ssize_t)len;
}
int safe_string(uint64_t addr, char* out, size_t max) { (void)addr; (void)out; (void)max; return -1; }
uint32_t kobj_make(int type, int32_t pid) { return (uint32_t)(0x9000 + type * 100 + (pid & 0xff)); }
uint32_t kobj_new(int type, int32_t pid) { return kobj_make(type, pid); }
void kobj_free(uint32_t name) { (void)name; }
int kobj_lookup(uint32_t name, int* type, int32_t* pid) {
    if (name == 0x7777) { *type = KO_AUDIT_SESSION; *pid = 100555; return 1; }
    return 0;
}
uint32_t alloc_port(void) { return 1; }
int fd_hi(int fd) { return fd; }
int trace_all = 0;

#define cred_auid c_cred_auid
#define cred_asid c_cred_asid
#define cred_euid c_cred_euid
#define cred_egid c_cred_egid
#define cred_spawn_session c_cred_spawn_session
#define cred_env c_cred_env
#define emu_cred_init c_emu_cred_init
#include "emu_cred.c"
#undef cred_auid
#undef cred_asid
#undef cred_euid
#undef cred_egid
#undef cred_spawn_session
#undef cred_env
#undef emu_cred_init

extern uint32_t cred_auid(void);
extern uint32_t cred_asid(void);
extern uint32_t cred_euid(void);
extern uint32_t cred_egid(void);
extern void cred_spawn_session(uint32_t asid);
extern void cred_env(char* out, size_t cap);
extern void emu_cred_init(void);

static long call2(unsigned nr, uint64_t a0, uint64_t a1, uint64_t a2) {
    struct ctx c1 = { .nr = nr, .a = { a0, a1, a2, 0, 0, 0 } };
    struct ctx c2 = c1;
    assert(c_bsd[nr] && r_bsd[nr]);
    long rc = c_bsd[nr](&c1);
    long rr = r_bsd[nr](&c2);
    if (rc != rr) {
        fprintf(stderr, "DIFF syscall %u: C=%ld Rust=%ld\n", nr, rc, rr);
        abort();
    }
    return rc;
}

int main(void) {
    setenv("TAHOE_PORTS_OWNER", "eqcredtest", 1);
    setenv("TAHOE_CRED", "0,0,0,0,0,0,0,20,80/501,100010,3,4,99", 1);
    mode_rust = 0; c_emu_cred_init();
    mode_rust = 1; emu_cred_init();

    assert(c_cred_auid() == cred_auid());
    assert(c_cred_asid() == cred_asid());
    assert(c_cred_euid() == cred_euid());
    assert(c_cred_egid() == cred_egid());

    char ec[300], er[300];
    c_cred_env(ec, sizeof ec); cred_env(er, sizeof er);
    assert(strcmp(ec, er) == 0);

    // Grupos: n=0, n insuficiente, lectura normal, setgroups, n > 16
    assert(call2(79, 0, 0, 0) == 3);
    uint32_t gc[16] = {0}, gr[16] = {0};
    struct ctx c1 = { .a = { 2, (uint64_t)(uintptr_t)gc } }, c2 = { .a = { 2, (uint64_t)(uintptr_t)gr } };
    assert(c_bsd[79](&c1) == -D_EINVAL && r_bsd[79](&c2) == -D_EINVAL);
    c1.a[0] = 4; c2.a[0] = 4;
    assert(c_bsd[79](&c1) == 3 && r_bsd[79](&c2) == 3);
    assert(memcmp(gc, gr, 12) == 0);
    uint32_t ng[4] = { 1, 2, 3, 4 };
    assert(call2(80, 4, (uint64_t)(uintptr_t)ng, 0) == 0);
    assert(call2(80, 17, (uint64_t)(uintptr_t)ng, 0) == -D_EINVAL);

    // Auditoría: getaudit_addr, setaudit_addr (AU_ASSIGN_ASID), auditon 32/28/39/40, audit_session_*
    uint8_t ac[0x30] = {0}, ar[0x30] = {0};
    c1 = (struct ctx){ .a = { (uint64_t)(uintptr_t)ac, 0x30 } };
    c2 = (struct ctx){ .a = { (uint64_t)(uintptr_t)ar, 0x30 } };
    assert(c_bsd[357](&c1) == 0 && r_bsd[357](&c2) == 0);
    assert(memcmp(ac, ar, 0x30) == 0);

    uint32_t neg1 = (uint32_t)-1;
    memcpy(ac + 36, &neg1, 4); memset(ac + 12, 0x33, 24);
    memcpy(ar, ac, 0x30);
    c1 = (struct ctx){ .a = { (uint64_t)(uintptr_t)ac, 0x30 } };
    c2 = (struct ctx){ .a = { (uint64_t)(uintptr_t)ar, 0x30 } };
    assert(c_bsd[358](&c1) == 0 && r_bsd[358](&c2) == 0);
    assert(memcmp(ac, ar, 0x30) == 0);
    assert(c_cred_asid() == cred_asid());

    assert(call2(428, 0, 0, 0) > 0);
    assert(call2(429, 0x7777, 0, 0) == 100555);
    assert(call2(429, 0x1234, 0, 0) == -D_EINVAL);

    // identitysvc
    uint32_t szc[2] = {0}, szr[2] = {0};
    c1 = (struct ctx){ .a = { 8, (uint64_t)(uintptr_t)szc } };
    c2 = (struct ctx){ .a = { 8, (uint64_t)(uintptr_t)szr } };
    assert(c_bsd[293](&c1) == 0 && r_bsd[293](&c2) == 0 && memcmp(szc, szr, 8) == 0);
    assert(call2(293, 0, 0, 0) == 0);
    assert(call2(293, 64, 0, 0) == -D_EINVAL);

    // Bajar privilegios: setegid, seteuid, setuid, EPERM al reescalar
    assert(call2(182, 20, 0, 0) == 0);
    assert(call2(183, 501, 0, 0) == 0);
    assert(call2(25, 0, 0, 0) == 501);
    assert(call2(23, 0, 0, 0) == 0); // ruid==0 permite volver a 0
    assert(call2(23, 501, 0, 0) == 0); // como root fija los 3 a 501
    assert(call2(23, 0, 0, 0) == -D_EPERM);
    assert(call2(183, 0, 0, 0) == -D_EPERM);
    assert(call2(80, 1, (uint64_t)(uintptr_t)ng, 0) == -D_EPERM);
    assert(call2(293, 0, 0, 0) == -D_EPERM);
    assert(call2(126, (uint64_t)(uint32_t)-1, 0, 0) == -D_EPERM);

    c_cred_env(ec, sizeof ec); cred_env(er, sizeof er);
    assert(strcmp(ec, er) == 0);
    printf("CRED_EQUIVALENCIA_OK: 21 syscalls + cred_env + auditoria + EPERM\n");
    return 0;
}
CEOF
clang -O2 -Wall -I"$WORK/tahoe-run" "$TMP/cmp_cred.c" "$WORK/tahoe-run/nucleo/target/release/libnucleo.a" -o "$TMP/cmp_cred"
"$TMP/cmp_cred"
rm -rf "$TMP"

# Prueba real en Recovery: id, whoami, herencia TAHOE_CRED y transiciones uid/gid/EPERM con Perl
env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME=/var/root USER=root LOGNAME=root SHELL=/bin/bash LANG=C \
    TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" TAHOE_LOGFILE=/tmp/cred-rec.log \
    "$RUN" "$DYLD_CACHE" "$DYLD" "$GUEST_BASH" --noprofile --norc -c '
/usr/bin/id && /usr/bin/whoami
/usr/bin/perl -e '
    die "uid" unless $< == 0 && $> == 0;
    $> = 501; die "euid=$>" unless $> == 501;
    $> = 0;   die "re-root=$>" unless $> == 0;
    $< = 501; $> = 501;
    die "drop" unless $< == 501 && $> == 501;
    $! = 0; $> = 0;
    die "esperaba EPERM, euid=$> err=$!" unless $> == 501;
    print "RECOVERY_CRED_OK\n";
'
'
