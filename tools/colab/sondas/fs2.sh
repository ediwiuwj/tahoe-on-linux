
TMP=/tmp/fs2-abi-$$
mkdir -p "$TMP"
cat > "$TMP/check_fs2_abi.c" <<'CEOF'
#define _GNU_SOURCE
#include <fcntl.h>
#include <stddef.h>
#include <stdio.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <sys/syscall.h>

_Static_assert(sizeof(struct stat) == 144 && offsetof(struct stat, st_mode) == 24, "stat");
_Static_assert(UTIME_OMIT == 0x3ffffffe, "UTIME_OMIT");
_Static_assert(LOCK_SH == 1 && LOCK_EX == 2 && LOCK_NB == 4 && LOCK_UN == 8, "flock");
_Static_assert(AT_FDCWD == -100 && AT_SYMLINK_NOFOLLOW == 0x100, "at");
_Static_assert(SYS_newfstatat == 262 && SYS_renameat2 == 316, "syscalls");
int main(void) { puts("FS2_ABI_OK"); return 0; }
CEOF
clang -O2 -Wall "$TMP/check_fs2_abi.c" -o "$TMP/check_fs2_abi"
"$TMP/check_fs2_abi"
rm -rf "$TMP"

cat > "$ROOT/tmp/test_fs2.pl" <<'PEOF'
use strict;
use warnings;
my $d = "/tmp/fs2_test_$$";
mkdir($d, 0755) or die "mkdir: $!";
open my $f1, ">", "$d/a" or die "open a: $!"; print $f1 "uno"; close $f1;
open my $f2, ">", "$d/b" or die "open b: $!"; print $f2 "dos"; close $f2;

# chmod, truncate, utimes, flock, symlink
chmod(0640, "$d/a") or die "chmod: $!";
die "mode" unless ((stat("$d/a"))[2] & 0777) == 0640;
utime(1700000000, 1700000100, "$d/a") or die "utime: $!";
die "mtime" unless (stat("$d/a"))[9] == 1700000100;
symlink("/tmp/fs2_test_$$/a", "$d/sym") or die "symlink: $!";
die "readlink" unless readlink("$d/sym") eq "/tmp/fs2_test_$$/a";
open my $fl, "<", "$d/a" or die "open fl: $!";
flock($fl, 2) or die "flock EX: $!";
flock($fl, 8) or die "flock UN: $!";
close $fl;

# renameatx_np (488): RENAME_EXCL (4) -> EEXIST (17); RENAME_SWAP (2) intercambia contenido
$! = 0;
my $rex = syscall(488, -2, "$d/a", -2, "$d/b", 4);
die "esperaba EEXIST(17), got $rex err=".int($!) unless $rex == -1 && int($!) == 17;
die "rename_swap: $!" unless syscall(488, -2, "$d/a", -2, "$d/b", 2) == 0;
open my $ra, "<", "$d/a" or die; my $ca = <$ra>; close $ra;
open my $rb, "<", "$d/b" or die; my $cb = <$rb>; close $rb;
die "swap mismatch: $ca/$cb" unless $ca eq "dos" && $cb eq "uno";

# setattrlist (221): cambiar modo a 0600 y rechazar atributo desconocido con EINVAL (22)
my $al_mode = pack("LLLLLL", 5, 0x20000, 0, 0, 0, 0);
my $val_mode = pack("L", 0600);
die "setattrlist: $!" unless syscall(221, "$d/a", $al_mode, $val_mode, 4, 0) == 0;
die "setattrlist mode" unless ((stat("$d/a"))[2] & 0777) == 0600;
my $al_bad = pack("LLLLLL", 5, 1, 0, 0, 0, 0);
$! = 0;
my $rbad = syscall(221, "$d/a", $al_bad, $val_mode, 4, 0);
die "esperaba EINVAL(22), got $rbad err=".int($!) unless $rbad == -1 && int($!) == 22;

# gethostuuid (142), getdtablesize (89), select/poll sobre pipe
my $uuid = "\0" x 16;
die "gethostuuid: $!" unless syscall(142, $uuid, 0) == 0;
die "uuid v4 bits" unless ((vec($uuid, 6, 8) & 0xf0) == 0x40) && ((vec($uuid, 8, 8) & 0xc0) == 0x80);
die "getdtablesize" unless syscall(89) == 10240;

pipe(my $pr, my $pw) or die "pipe: $!";
my $pfd = pack("lss", fileno($pr), 1, 0);
die "poll empty" unless syscall(230, $pfd, 1, 0) == 0;
syswrite($pw, "x", 1);
die "poll ready" unless syscall(230, $pfd, 1, 0) == 1;
my (undef, undef, $rev) = unpack("lss", $pfd);
die "revents=$rev" unless ($rev & 1) == 1;
my $rbits = ""; vec($rbits, fileno($pr), 1) = 1;
die "select ready" unless select($rbits, undef, undef, 0) == 1;
close $pr; close $pw;

# Limpieza con unlinkat (472) y AT_REMOVEDIR (0x80)
unlink("$d/a", "$d/b", "$d/sym") or die "unlink: $!";
die "unlinkat dir: $!" unless syscall(472, -2, $d, 0x80) == 0;
print "RECOVERY_FS2_OK\n";
PEOF

timeout 20 env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME=/var/root USER=root LOGNAME=root SHELL=/bin/bash LANG=C \
    TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" TAHOE_LOGFILE=/tmp/fs2-rec.log \
    "$RUN" "$DYLD_CACHE" "$DYLD" "$GUEST_BASH" --noprofile --norc -c "/usr/bin/perl /tmp/test_fs2.pl"
rm -f "$ROOT/tmp/test_fs2.pl"
