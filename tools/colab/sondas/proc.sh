
cat > /tmp/check_proc_abi.c << "EOF"
#define _GNU_SOURCE
#include <stddef.h>
#include <stdint.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <setjmp.h>
#include <spawn.h>
#include <pthread.h>
#include <poll.h>
#include <ucontext.h>
#include <sys/resource.h>
#include <sys/time.h>
#include <sys/wait.h>
#include <sys/syscall.h>
#include <linux/futex.h>
#include <stdio.h>

_Static_assert(offsetof(ucontext_t, uc_mcontext.gregs) == 40, "gregs");
_Static_assert(offsetof(ucontext_t, uc_mcontext.fpregs) == 224, "fpregs");
_Static_assert(offsetof(ucontext_t, uc_sigmask) == 296, "sigmask");
_Static_assert(sizeof(((ucontext_t*)0)->uc_sigmask) == 128, "sigmask_len");
_Static_assert(REG_R8 == 0 && REG_R9 == 1 && REG_R10 == 2 && REG_R11 == 3 &&
               REG_R12 == 4 && REG_R13 == 5 && REG_R14 == 6 && REG_R15 == 7 &&
               REG_RDI == 8 && REG_RSI == 9 && REG_RBP == 10 && REG_RBX == 11 &&
               REG_RDX == 12 && REG_RAX == 13 && REG_RCX == 14 && REG_RSP == 15 &&
               REG_RIP == 16 && REG_EFL == 17, "REG_*");
_Static_assert(offsetof(siginfo_t, si_code) == 8, "si_code");
_Static_assert(sizeof(sigjmp_buf) == 200, "sigjmp_buf");
_Static_assert(sizeof(posix_spawn_file_actions_t) == 80, "psfa");
_Static_assert(sizeof(posix_spawnattr_t) == 336, "psa");
_Static_assert(sizeof(pthread_attr_t) == 56, "pthread_attr");
_Static_assert(sizeof(struct rusage) == 144, "rusage");
_Static_assert(sizeof(struct rlimit) == 16, "rlimit");
_Static_assert(sizeof(struct itimerval) == 32, "itimerval");
_Static_assert(sizeof(struct pollfd) == 8, "pollfd");
_Static_assert(RLIMIT_CPU == 0 && RLIMIT_FSIZE == 1 && RLIMIT_DATA == 2 && RLIMIT_STACK == 3 &&
               RLIMIT_CORE == 4 && RLIMIT_NPROC == 6 && RLIMIT_NOFILE == 7 &&
               RLIMIT_MEMLOCK == 8 && RLIMIT_AS == 9, "RLIMIT");
_Static_assert(WNOHANG == 1 && WUNTRACED == 2 && WCONTINUED == 8, "wait4");
_Static_assert(FUTEX_WAIT_PRIVATE == 128 && FUTEX_WAKE_PRIVATE == 129, "futex");
_Static_assert(POSIX_SPAWN_SETPGROUP == 0x02 && PTHREAD_CREATE_DETACHED == 1, "spawn/pthread");
_Static_assert(SYS_rt_sigaction == 13 && SYS_pause == 34 && SYS_fork == 57 && SYS_exit == 60 &&
               SYS_wait4 == 61 && SYS_kill == 62 && SYS_setpgid == 109 && SYS_setsid == 112 &&
               SYS_getpgid == 121 && SYS_getsid == 124 && SYS_prctl == 157 && SYS_arch_prctl == 158 &&
               SYS_gettid == 186 && SYS_futex == 202 && SYS_getdents64 == 217 && SYS_tgkill == 234 &&
               SYS_openat == 257 && SYS_process_vm_writev == 311 && SYS_getrandom == 318, "SYS_*");
int main(void) { puts("PROC_ABI_OK"); return 0; }
EOF
cc -O2 /tmp/check_proc_abi.c -o /tmp/check_proc_abi && /tmp/check_proc_abi

echo "--- Build & run Rust Mach-O probes in Recovery ---"
bash "$WORK/tools/macos/build.sh"
TAHOE_ROOT="$ROOT" TAHOE_LOGFILE=/tmp/proc_sig.log timeout 25 "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/signalprobe"
TAHOE_ROOT="$ROOT" TAHOE_LOGFILE=/tmp/proc_sigjmp.log timeout 25 "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/signaljumpprobe"
TAHOE_ROOT="$ROOT" TAHOE_LOGFILE=/tmp/proc_spawn.log timeout 25 "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/spawnprobe"
TAHOE_ROOT="$ROOT" TAHOE_LOGFILE=/tmp/proc_mach.log timeout 25 "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/machprobe"

echo "--- Recovery Perl proc syscalls probe ---"
cat > "$ROOT/private/tmp/probe_proc.pl" << "PERL"
use strict;
use warnings;

# getrlimit(194): RLIMIT_NOFILE(8) clamped to 10240; invalid(99) -> EINVAL(22)
my $rl = "\0" x 16;
die "getrlimit failed: $!" unless syscall(194, 8, $rl) == 0;
my ($cur, $max) = unpack("QQ", $rl);
die "NOFILE expected <= 10240, got $cur" unless $cur > 0 && $cur <= 10240;
$! = 0;
my $bad_rl = syscall(194, 99, $rl);
die "getrlimit(99) expected EINVAL(22), got $bad_rl/" . ($!+0) unless $bad_rl == -1 && ($!+0) == 22;

# getrusage(117)
my $ru = "\0" x 144;
die "getrusage failed: $!" unless syscall(117, 0, $ru) == 0;

# setitimer(83) / getitimer(86)
my $itv = pack("q l x4 q l x4", 0, 0, 10, 0);
my $old = "\0" x 32;
die "setitimer failed: $!" unless syscall(83, 0, $itv, $old) == 0;
my $cur_itv = "\0" x 32;
die "getitimer failed: $!" unless syscall(86, 0, $cur_itv) == 0;
my (undef, undef, $rem_s, $rem_u) = unpack("q l x4 q l x4", $cur_itv);
die "getitimer expected active timer, got $rem_s.$rem_u" unless $rem_s > 0 || $rem_u > 0;
my $zero_itv = "\0" x 32;
die "setitimer cancel failed: $!" unless syscall(83, 0, $zero_itv, $old) == 0;

# memorystatus_get_level(453)
my $lvl_buf = "\0" x 4;
die "memorystatus_get_level failed: $!" unless syscall(453, $lvl_buf) == 0;
my ($lvl) = unpack("l", $lvl_buf);
die "memorystatus_get_level out of range: $lvl" unless $lvl >= 0 && $lvl <= 100;

# ptrace(26): PT_DENY_ATTACH(31) -> 0; PT_ATTACH(10) -> EPERM(1)
die "ptrace(31) failed: $!" unless syscall(26, 31, 0, 0, 0) == 0;
$! = 0;
my $pr = syscall(26, 10, 1, 0, 0);
die "ptrace(10) expected EPERM(1), got $pr/" . ($!+0) unless $pr == -1 && ($!+0) == 1;

# shm_open(266) / shm_unlink(267)
my $sname = "/tahoe_proc_test_$$";
my $sfd = syscall(266, $sname, 0x0202, 0600); # O_RDWR|O_CREAT
die "shm_open failed: $sfd $!" unless $sfd >= 0;
syscall(6, $sfd);
die "shm_unlink failed: $!" unless syscall(267, $sname) == 0;

# ulock_wait(515) timeout 10ms -> ETIMEDOUT(60); ulock_wake(516) no waiter -> ENOENT(2)
my $uword = pack("L", 42);
my $uptr = unpack("Q", pack("P", $uword));
$! = 0;
my $uw = syscall(515, 1, $uptr, 42, 10000); # 10000 us = 10ms
die "ulock_wait expected ETIMEDOUT(60), got $uw/" . ($!+0) unless $uw == -1 && ($!+0) == 60;
$! = 0;
my $uk = syscall(516, 1, $uptr, 0);
die "ulock_wake expected ENOENT(2), got $uk/" . ($!+0) unless $uk == -1 && ($!+0) == 2;

# fork + pipe + wait4
pipe(my $r, my $w) or die "pipe: $!";
my $pid = fork();
die "fork: $!" unless defined $pid;
if ($pid == 0) {
    close($r);
    print $w "HI_FROM_CHILD\n";
    close($w);
    syscall(1, 7);
}
close($w);
my $line = <$r>;
close($r);
waitpid($pid, 0);
my $rc = $? >> 8;
die "fork/pipe/wait failed: line=$line rc=$rc" unless $line eq "HI_FROM_CHILD\n" && $rc == 7;

print "RECOVERY_PROC_OK nofile=$cur memlvl=$lvl child_rc=$rc\n";
PERL
TAHOE_ROOT="$ROOT" TAHOE_LOGFILE=/tmp/proc_perl.log timeout 25 "$RUN" "$DYLD_CACHE" "$DYLD" "$ROOT/usr/bin/perl" /tmp/probe_proc.pl
rm -f "$ROOT/private/tmp/probe_proc.pl"
