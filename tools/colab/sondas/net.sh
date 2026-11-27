
TMP=/tmp/net-abi-$$
mkdir -p "$TMP"
cat > "$TMP/check_net_abi.c" <<'CEOF'
#define _GNU_SOURCE
#include <errno.h>
#include <netinet/in.h>
#include <stddef.h>
#include <stdio.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <termios.h>

_Static_assert(sizeof(struct termios) == 60 && offsetof(struct termios, c_cc) == 17 && offsetof(struct termios, c_ispeed) == 52 && offsetof(struct termios, c_ospeed) == 56, "termios");
_Static_assert(IGNBRK == 0000001 && BRKINT == 0000002 && IGNPAR == 0000004 && PARMRK == 0000010 && INPCK == 0000020 && ISTRIP == 0000040 && INLCR == 0000100 && IGNCR == 0000200 && ICRNL == 0000400 && IXON == 0002000 && IXANY == 0004000 && IXOFF == 0010000 && IMAXBEL == 0020000 && IUTF8 == 0040000, "iflag");
_Static_assert(OPOST == 0000001 && ONLCR == 0000004 && XTABS == 0014000 && OCRNL == 0000010 && ONOCR == 0000020 && ONLRET == 0000040, "oflag");
_Static_assert(CSIZE == 0000060 && CBAUD == 0010017 && CSTOPB == 0000100 && CREAD == 0000200 && PARENB == 0000400 && PARODD == 0001000 && HUPCL == 0002000 && CLOCAL == 0004000, "cflag");
_Static_assert(ISIG == 0000001 && ICANON == 0000002 && ECHO == 0000010 && ECHOE == 0000020 && ECHOK == 0000040 && ECHONL == 0000100 && NOFLSH == 0000200 && TOSTOP == 0000400 && ECHOCTL == 0001000 && ECHOPRT == 0002000 && ECHOKE == 0004000 && FLUSHO == 0010000 && PENDIN == 0040000 && IEXTEN == 0100000 && EXTPROC == 0200000, "lflag");
_Static_assert(VEOF == 4 && VEOL == 11 && VEOL2 == 16 && VERASE == 2 && VWERASE == 14 && VKILL == 3 && VREPRINT == 12 && VINTR == 0 && VQUIT == 1 && VSUSP == 10 && VSTART == 8 && VSTOP == 9 && VLNEXT == 15 && VDISCARD == 13 && VMIN == 6 && VTIME == 5, "c_cc");
_Static_assert(FIONREAD == 0x541b && TIOCGWINSZ == 0x5413 && TIOCSWINSZ == 0x5414 && TIOCSCTTY == 0x540e && TIOCNOTTY == 0x5422 && TIOCOUTQ == 0x5411 && TIOCSTI == 0x5412, "tty ioctl");
_Static_assert(SYS_socket == 41 && SYS_fstat == 5 && SOCK_DGRAM == 2 && SOCK_RAW == 3 && IPPROTO_ICMP == 1 && EINPROGRESS == 115 && S_IFSOCK == 0140000, "net consts");
int main(void) { puts("NET_ABI_OK"); return 0; }
CEOF
clang -O2 -Wall "$TMP/check_net_abi.c" -o "$TMP/check_net_abi"
"$TMP/check_net_abi"
rm -rf "$TMP"

cat > "$ROOT/tmp/test_net.pl" <<'PEOF'
use strict;
use warnings;

# 1. AF_INET6 (30) + SO_REUSEADDR (0x4) + SO_NOSIGPIPE (0x1022) + ENOPROTOOPT (42)
socket(my $s6, 30, 1, 0) or die "socket6: $!";
setsockopt($s6, 0xffff, 0x4, pack("i", 1)) or die "reuseaddr: $!";
my $v = getsockopt($s6, 0xffff, 0x4);
die "reuseaddr val" unless unpack("i", $v) != 0;
setsockopt($s6, 0xffff, 0x1022, pack("i", 1)) or die "nosigpipe: $!";
my $vn = getsockopt($s6, 0xffff, 0x1022);
die "nosigpipe val" unless unpack("i", $vn) == 1;
$! = 0;
my $badopt = getsockopt($s6, 6, 1);
die "esperaba ENOPROTOOPT(42), err=".int($!) unless !defined($badopt) && int($!) == 42;
close $s6;

# 2. AF_UNIX bind/listen/connect/accept/getsockname bajo /tmp/
my $skp = "/tmp/net_rust_$$.sock";
unlink $skp;
socket(my $srv, 1, 1, 0) or die "srv: $!";
my $sa = pack("CCa104", 2 + length($skp) + 1, 1, $skp);
bind($srv, $sa) or die "bind: $!";
listen($srv, 4) or die "listen: $!";
my $sn = getsockname($srv);
my ($slen, $sfam, $spath) = unpack("CCZ*", $sn);
die "getsockname=$spath" unless $sfam == 1 && $spath eq $skp;

socket(my $cli, 1, 1, 0) or die "cli: $!";
connect($cli, $sa) or die "connect: $!";
accept(my $acc, $srv) or die "accept: $!";
syswrite($cli, "hola-red", 8) == 8 or die "write: $!";
my $buf = "";
sysread($acc, $buf, 8) == 8 or die "read: $!";
die "buf=$buf" unless $buf eq "hola-red";
close $acc; close $cli; close $srv; unlink $skp;

# 3. AF_INET UDP loopback sendto/recvfrom
socket(my $u1, 2, 2, 0) or die "u1: $!";
my $lo = pack("CCnN x8", 16, 2, 0, 0x7f000001);
bind($u1, $lo) or die "bind u1: $!";
my $u1n = getsockname($u1);
socket(my $u2, 2, 2, 0) or die "u2: $!";
send($u2, "ping-udp", 0, $u1n) or die "send: $!";
my $ubuf = "";
my $from = recv($u1, $ubuf, 64, 0);
die "udp=$ubuf" unless defined($from) && $ubuf eq "ping-udp";
close $u1; close $u2;

# 4. PF_SYSTEM / SYSPROTO_EVENT + SIOCGKEVVENDOR (0xc0cc6504)
my $kev = syscall(97, 32, 3, 1);
die "kev socket=$kev ($!)" unless $kev >= 0;
my $vbuf = pack("La200", 0, "com.apple");
die "SIOCGKEVVENDOR apple: $!" unless syscall(54, $kev, 0xc0cc6504, $vbuf) == 0;
die "apple code" unless unpack("L", $vbuf) == 1;
my $vbuf2 = pack("La200", 0, "com.tahoe.rust");
die "SIOCGKEVVENDOR custom: $!" unless syscall(54, $kev, 0xc0cc6504, $vbuf2) == 0;
die "custom code" unless unpack("L", $vbuf2) == 1000;
syscall(6, $kev);

# 5. ioctl FIONREAD sobre pipe + pathconf + coalition
pipe(my $pr, my $pw) or die "pipe: $!";
syswrite($pw, "12345", 5);
my $nr = pack("i", 0);
die "FIONREAD: $!" unless syscall(54, fileno($pr), 0x4004667f, $nr) == 0;
die "FIONREAD val=".unpack("i", $nr) unless unpack("i", $nr) == 5;
close $pr; close $pw;

die "pathconf 1" unless syscall(191, "/tmp", 1) == 32767;
$! = 0;
my $pbad = syscall(191, "/tmp", 999);
die "pathconf bad" unless $pbad == -1 && int($!) == 22;

my $cid = pack("Q", 0);
die "coalition: $!" unless syscall(458, 1, $cid, 0, 0) == 0;
die "coalition id" unless unpack("Q", $cid) >= 101;

print "RECOVERY_NET_OK\n";
PEOF

timeout 20 env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME=/var/root USER=root LOGNAME=root SHELL=/bin/bash LANG=C \
    TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" TAHOE_LOGFILE=/tmp/net-rec.log \
    "$RUN" "$DYLD_CACHE" "$DYLD" "$GUEST_BASH" --noprofile --norc -c "/usr/bin/perl /tmp/test_net.pl"
rm -f "$ROOT/tmp/test_net.pl"
