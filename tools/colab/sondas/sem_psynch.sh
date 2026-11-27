
LD64_BIN=$(find /root/.rustup -name ld64.lld 2>/dev/null | head -n 1)
LD64="$LD64_BIN" bash "$WORK/tools/macos/build.sh"
cp "$WORK/tools/macos/bin/machprobe" "$ROOT/tmp/machprobe"
chmod +x "$ROOT/tmp/machprobe"

# Compilar sonda temporal Mach-O que ejercita psynch_cvwait (8 args + timeout), mutexwait/drop, esrch y rw_unlock
TMP=/tmp/psynch-probe-$$
mkdir -p "$TMP"
cat > "$TMP/psynch_probe.c" <<'CEOF'
int printf(const char*, ...);
long syscall(int, ...);
extern int* __error(void);
static long bsd_cvwait(unsigned long cv, unsigned long a1, unsigned long a2, unsigned long mtx, unsigned long a4, unsigned long fl, long sec, unsigned nsec) {
    // Llamada directa Darwin x86_64: rax = 0x2000131 (305), args 7 y 8 en pila
    long ret;
    register unsigned long r10 __asm__("r10") = mtx;
    register unsigned long r8 __asm__("r8") = a4;
    register unsigned long r9 __asm__("r9") = fl;
    __asm__ volatile(
        "subq $16, %%rsp\n"
        "movq %7, (%%rsp)\n"
        "movq %8, 8(%%rsp)\n"
        "syscall\n"
        "jc 1f\n"
        "jmp 2f\n"
        "1: negq %%rax\n"
        "2: addq $16, %%rsp\n"
        : "=a"(ret)
        : "0"(0x2000131L), "D"(cv), "S"(a1), "d"(a2), "r"(r10), "r"(r8), "r"(sec), "r"((unsigned long)nsec), "r"(r9)
        : "rcx", "r11", "memory"
    );
    return ret;
}
int main(void) {
    // psynch_cvwait con 10 ms de plazo -> -60 (ETIMEDOUT de Darwin)
    long r = bsd_cvwait(0x56780000UL, 0, 0, 0, 0, 0, 0, 10000000U);
    if (r != -60) { printf("PSYNCH_CVWAIT_FAIL r=%ld\n", r); return 1; }
    printf("RECOVERY_PSYNCH_CVWAIT_OK r=%ld\n", r);
    return 0;
}
CEOF
clang -target x86_64-apple-macos13 -O2 -ffreestanding -fno-builtin -nostdinc -c "$TMP/psynch_probe.c" -o "$TMP/psynch_probe.o"
"$LD64_BIN" -arch x86_64 -platform_version macos 13.0 26.0 -o "$ROOT/tmp/psynch_probe" "$TMP/psynch_probe.o" "$WORK/tools/macos/obj/libSystem.tbd"
chmod +x "$ROOT/tmp/psynch_probe"
rm -rf "$TMP"

cat > "$ROOT/tmp/test_sem_psynch.pl" <<'PEOF'
use strict;
use warnings;
my $nm = "/prueba_rust_$$";
syscall(270, $nm);
my $id = syscall(268, $nm, 0x200 | 0x800, 0600, 0);
die "sem_open fallo: $id ($!)" unless $id >= 1;
$! = 0;
my $tw = syscall(272, $id);
die "esperaba EAGAIN(35), tw=$tw err=".int($!) unless $tw == -1 && int($!) == 35;
die "sem_post: $!" unless syscall(273, $id) == 0;
die "sem_wait: $!" unless syscall(271, $id) == 0;
die "sem_close: $!" unless syscall(269, $id) == 0;
die "sem_unlink: $!" unless syscall(270, $nm) == 0;
$! = 0;
my $inv = syscall(273, 9999);
die "esperaba EINVAL(22), inv=$inv err=".int($!) unless $inv == -1 && int($!) == 22;

die "mutexdrop: $!" unless syscall(302, 0x12340000, 0, 0, 0, 0) == 0;
my $mgen = syscall(301, 0x12340000, 0x42, 0, 0, 0);
die "mutexwait mgen=$mgen" unless $mgen == 0x42;
die "cvclrprepost: $!" unless syscall(312, 0, 0, 0, 0, 0) == 0;
$! = 0;
my $es = syscall(297, 0, 0, 0, 0, 0);
die "esperaba ESRCH(3), es=$es err=".int($!) unless $es == -1 && int($!) == 3;
print "RECOVERY_SEM_PSYNCH_OK\n";
PEOF

env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME=/var/root USER=root LOGNAME=root SHELL=/bin/bash LANG=C \
    TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" TAHOE_LOGFILE=/tmp/sem-rec.log \
    "$RUN" "$DYLD_CACHE" "$DYLD" "$GUEST_BASH" --noprofile --norc -c "/tmp/machprobe && /tmp/psynch_probe && /usr/bin/perl /tmp/test_sem_psynch.pl"
rm -f "$ROOT/tmp/machprobe" "$ROOT/tmp/psynch_probe" "$ROOT/tmp/test_sem_psynch.pl"
