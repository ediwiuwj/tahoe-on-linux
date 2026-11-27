
set -e
cat > /tmp/check_kqueue_abi.c << "EOF"
#define _GNU_SOURCE
#include <stddef.h>
#include <stdio.h>
#include <signal.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/timerfd.h>
#include <sys/ioctl.h>
#include <sys/wait.h>
#include <sys/syscall.h>
#include <poll.h>
#include <time.h>

_Static_assert(sizeof(struct epoll_event) == 12, "epoll_event size");
_Static_assert(offsetof(struct epoll_event, data) == 4, "epoll_event.data");
_Static_assert(sizeof(struct itimerspec) == 32, "itimerspec size");
_Static_assert(sizeof(siginfo_t) == 128, "siginfo_t size");
_Static_assert(offsetof(siginfo_t, si_code) == 8, "si_code");
_Static_assert(offsetof(siginfo_t, si_pid) == 16, "si_pid");
_Static_assert(offsetof(siginfo_t, si_status) == 24, "si_status");
_Static_assert(EPOLL_CLOEXEC == 0x80000, "EPOLL_CLOEXEC");
_Static_assert(EPOLL_CTL_ADD == 1 && EPOLL_CTL_DEL == 2 && EPOLL_CTL_MOD == 3, "EPOLL_CTL");
_Static_assert(EPOLLIN == 1 && EPOLLOUT == 4 && EPOLLERR == 8 && EPOLLHUP == 0x10 && EPOLLRDHUP == 0x2000 && EPOLLET == 0x80000000u, "EPOLL*");
_Static_assert(EFD_NONBLOCK == 0x800 && EFD_CLOEXEC == 0x80000, "EFD_*");
_Static_assert(TFD_NONBLOCK == 0x800 && TFD_CLOEXEC == 0x80000 && TFD_TIMER_ABSTIME == 1, "TFD_*");
_Static_assert(FIONREAD == 0x541b, "FIONREAD");
_Static_assert(POLLIN == 1, "POLLIN");
_Static_assert(P_PID == 1 && WNOHANG == 1 && WEXITED == 4 && WNOWAIT == 0x01000000, "waitid");
_Static_assert(CLD_EXITED == 1 && CLD_DUMPED == 3, "CLD_*");
_Static_assert(SA_RESTART == 0x10000000 && SA_ONSTACK == 0x08000000, "SA_*");
_Static_assert(SYS_poll == 7 && SYS_rt_sigaction == 13 && SYS_gettid == 186 && SYS_pidfd_open == 434, "SYS_*");

int main(void) { puts("KQUEUE_ABI_OK"); return 0; }
EOF
clang -O2 /tmp/check_kqueue_abi.c -o /tmp/check_kqueue_abi && /tmp/check_kqueue_abi

echo "--- Recovery Perl kqueue/kevent/workloop probe ---"
TAHOE_ROOT="$ROOT" TAHOE_LOGFILE=/tmp/kq_probe.log timeout 25 "$RUN" "$DYLD_CACHE" "$DYLD" "$ROOT/usr/bin/perl" -e '
use strict; use warnings;

my $kq = syscall(362);
die "kqueue failed: $!" if $kq < 0;

sub pack_kev { pack("Q s S L q Q", @_); }
sub unpack_kev { unpack("Q s S L q Q", $_[0]); }

# 1. Invalid timespec (tv_sec = -1) -> EINVAL (22)
my $bad_ts = pack("q q", -1, 0);
my $out = "\0" x 32;
my $r = syscall(363, $kq, 0, 0, $out, 1, $bad_ts);
my $e = $! + 0;
die "bad ts expected EINVAL(22), got r=$r e=$e" if $r != -1 || $e != 22;

# 2. EV_DELETE on nonexistent knote -> EV_ERROR (0x4000) with data=ENOENT(2)
my $del = pack_kev(999, -10, 0x0002, 0, 0, 0xabc);
my $zero_ts = pack("q q", 0, 0);
$r = syscall(363, $kq, $del, 1, $out, 1, $zero_ts);
die "del nonexistent r=$r" if $r != 1;
my ($id, $fi, $fl, $ffl, $da, $ud) = unpack_kev($out);
die "del nonexistent expected EV_ERROR+ENOENT, got fl=$fl da=$da" if !($fl & 0x4000) || $da != 2;

# 3. EVFILT_READ (-1) on pipe
pipe(my $rd, my $wr) or die "pipe: $!";
syswrite($wr, "hello", 5) == 5 or die "write: $!";
my $add_rd = pack_kev(fileno($rd), -1, 0x0001, 0, 0, 0x1111);
$r = syscall(363, $kq, $add_rd, 1, $out, 1, $zero_ts);
die "pipe kevent r=$r" if $r != 1;
($id, $fi, $fl, $ffl, $da, $ud) = unpack_kev($out);
die "pipe event mismatch id=$id fi=$fi da=$da ud=$ud" if $id != fileno($rd) || $fi != -1 || $da != 5 || $ud != 0x1111;
close($rd); close($wr);

# 4. EVFILT_USER (-10): sticky trigger while disabled, delivered on EV_ENABLE
my $u_both = pack_kev(42, -10, 0x0001 | 0x0008, 0, 0, 0x2222)
           . pack_kev(42, -10, 0, 0x01000000 | 0x80000000 | 0x55, 0, 0x2222);
$r = syscall(363, $kq, $u_both, 2, $out, 1, $zero_ts);
die "disabled user should not fire, got r=$r" if $r != 0;
my $u_en = pack_kev(42, -10, 0x0004, 0, 0, 0x2222);
$r = syscall(363, $kq, $u_en, 1, $out, 1, $zero_ts);
die "re-enabled user should fire, got r=$r" if $r != 1;
($id, $fi, $fl, $ffl, $da, $ud) = unpack_kev($out);
die "user event mismatch id=$id fi=$fi ffl=$ffl" if $id != 42 || $fi != -10 || ($ffl & 0xff) != 0x55;

# 5. EVFILT_TIMER (-7), EV_ADD|EV_ONESHOT, 20 ms
my $tm = pack_kev(77, -7, 0x0001 | 0x0010, 0, 20, 0x3333);
my $ts1 = pack("q q", 1, 0);
$r = syscall(363, $kq, $tm, 1, $out, 1, $ts1);
die "timer kevent r=$r" if $r != 1;
($id, $fi, $fl, $ffl, $da, $ud) = unpack_kev($out);
die "timer mismatch id=$id fi=$fi da=$da" if $id != 77 || $fi != -7 || $da < 1;

# 6. EVFILT_PROC (-5) NOTE_EXIT|NOTE_EXITSTATUS (0x84000000) on child exiting 7
my $pid = fork();
die "fork: $!" unless defined $pid;
if ($pid == 0) {
  select(undef, undef, undef, 0.03);
  syscall(1, 7);
}
my $pr_add = pack_kev($pid, -5, 0x0001, 0x84000000, 0, 0x4444);
$r = syscall(363, $kq, $pr_add, 1, $out, 1, $ts1);
die "proc kevent r=$r" if $r != 1;
($id, $fi, $fl, $ffl, $da, $ud) = unpack_kev($out);
waitpid($pid, 0);
die "proc mismatch id=$id fi=$fi da=$da fl=$fl" if $id != $pid || $fi != -5 || $da != (7 << 8);

# 7. EVFILT_SIGNAL (-6) on SIGUSR1 (30)
my $sig_add = pack_kev(30, -6, 0x0001 | 0x0010, 0, 0, 0x6666);
$r = syscall(363, $kq, $sig_add, 1, 0, 0, $zero_ts);
die "sig add r=$r e=".($!+0) if $r != 0;
kill(30, $$);
$r = syscall(363, $kq, 0, 0, $out, 1, $ts1);
die "sig wait r=$r" if $r != 1;
($id, $fi, $fl, $ffl, $da, $ud) = unpack_kev($out);
die "sig mismatch id=$id fi=$fi da=$da" if $id != 30 || $fi != -6 || $da < 1;

# 8. kqueue_workloop_ctl (530): CREATE, EEXIST, ENOTSUP, DESTROY, ENOENT on unknown id
my $pa = pack("l l Q l l l l L", 36, 0x1, 0x5555, 31, 0, 0, 0, 0);
$r = syscall(530, 1, 0, $pa, 36);
die "wl CREATE failed r=$r e=".($!+0) if $r != 0;
$r = syscall(530, 1, 0, $pa, 36); $e = $! + 0;
die "wl duplicate CREATE expected EEXIST(17), got r=$r e=$e" if $r != -1 || $e != 17;
my $pa_bound = pack("l l Q l l l l L", 36, 0x11, 0x6666, 31, 0, 0, 0, 0);
$r = syscall(530, 1, 0, $pa_bound, 36); $e = $! + 0;
die "wl F_BOUND expected ENOTSUP(45), got r=$r e=$e" if $r != -1 || $e != 45;
$r = syscall(530, 2, 0, $pa, 36);
die "wl DESTROY failed r=$r e=".($!+0) if $r != 0;
my $pa_none = pack("l l Q l l l l L", 36, 0x1, 0x9999, 31, 0, 0, 0, 0);
$r = syscall(530, 2, 0, $pa_none, 36); $e = $! + 0;
die "wl unknown DESTROY expected ENOENT(2), got r=$r e=$e" if $r != -1 || $e != 2;

print "RECOVERY_KQUEUE_OK kq=$kq pipe=5 user=0x55 timer=77 proc_exit=7 sig=30 wl_ctl=ok\n";
'
