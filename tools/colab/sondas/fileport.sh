
TMP=/tmp/fp-abi-$$
mkdir -p "$TMP"
cat > "$TMP/check_fp_abi.c" <<'CEOF'
#define _GNU_SOURCE
#include <fcntl.h>
#include <pthread.h>
#include <stddef.h>
#include <stdio.h>
#include <sys/socket.h>
#include <sys/un.h>

_Static_assert(AF_UNIX == 1 && SOCK_SEQPACKET == 5 && SOCK_CLOEXEC == 0x80000, "socket");
_Static_assert(SOL_SOCKET == 1 && SCM_RIGHTS == 1 && MSG_NOSIGNAL == 0x4000 && MSG_CMSG_CLOEXEC == 0x40000000, "cmsg");
_Static_assert(F_DUPFD_CLOEXEC == 1030 && PTHREAD_CREATE_DETACHED == 1, "fcntl/pthread");
_Static_assert(sizeof(struct sockaddr_un) == 110 && offsetof(struct sockaddr_un, sun_path) == 2, "sockaddr_un");
_Static_assert(sizeof(struct iovec) == 16, "iovec");
_Static_assert(sizeof(struct msghdr) == 56 && offsetof(struct msghdr, msg_iov) == 16 && offsetof(struct msghdr, msg_control) == 32 && offsetof(struct msghdr, msg_flags) == 48, "msghdr");
_Static_assert(sizeof(struct cmsghdr) == 16 && CMSG_SPACE(sizeof(int)) == 24 && CMSG_LEN(sizeof(int)) == 20, "cmsghdr");
_Static_assert(sizeof(pthread_attr_t) == 56 && _Alignof(pthread_attr_t) == 8, "pthread_attr_t");
int main(void) { puts("FILEPORT_ABI_OK"); return 0; }
CEOF
clang -O2 -Wall "$TMP/check_fp_abi.c" -o "$TMP/check_fp_abi"
"$TMP/check_fp_abi"
rm -rf "$TMP"

cat > "$ROOT/tmp/test_fp.pl" <<'PEOF'
use strict;
use warnings;
open my $w, ">", "/tmp/fp_data.txt" or die "open w: $!";
print $w "hola-fileport-rust";
close $w;

open my $r, "<", "/tmp/fp_data.txt" or die "open r: $!";
my $fd = fileno($r);
my $port_buf = "\0" x 4;
die "makeport fallo: $!" unless syscall(430, $fd, $port_buf) == 0;
my $port = unpack("L", $port_buf);
die "port=0" unless $port > 0;
close $r;

# 1. Mismo proceso: makefd (431) tras cerrar el fd original
my $nfd = syscall(431, $port);
die "makefd local fallo: $nfd ($!)" unless $nfd >= 0;
open my $f2, "<&=", $nfd or die "fdopen: $!";
my $txt = <$f2>;
close $f2;
die "txt local=$txt" unless $txt eq "hola-fileport-rust";

# 2. Otro proceso (fork): obliga a usar el servidor SOCK_SEQPACKET + SCM_RIGHTS
my $pid = fork();
die "fork: $!" unless defined $pid;
if ($pid == 0) {
    my $cfd = syscall(431, $port);
    die "makefd remoto fallo: $cfd ($!)" unless $cfd >= 0;
    open my $fc, "<&=", $cfd or die "fdopen child: $!";
    my $ctxt = <$fc>;
    close $fc;
    die "txt remoto=$ctxt" unless $ctxt eq "hola-fileport-rust";
    # Puerto inválido -> EINVAL (22)
    $! = 0;
    my $bad = syscall(431, 0xdeadbeef);
    die "esperaba EINVAL, got $bad err=".int($!) unless $bad == -1 && int($!) == 22;
    exit 0;
}
waitpid($pid, 0);
die "hijo fallo: $?" unless $? == 0;

# 3. Descriptor inválido -> EBADF (9)
$! = 0;
my $badfd = syscall(430, 9999, $port_buf);
die "esperaba EBADF, got $badfd err=".int($!) unless $badfd == -1 && int($!) == 9;

unlink "/tmp/fp_data.txt";
print "RECOVERY_FILEPORT_OK port=$port\n";
PEOF
env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME=/var/root USER=root LOGNAME=root SHELL=/bin/bash LANG=C \
    TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" TAHOE_LOGFILE=/tmp/fp-rec.log \
    "$RUN" "$DYLD_CACHE" "$DYLD" "$GUEST_BASH" --noprofile --norc -c "/usr/bin/perl /tmp/test_fp.pl"
rm -f "$ROOT/tmp/test_fp.pl"
