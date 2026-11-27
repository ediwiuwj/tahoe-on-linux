
cat > /tmp/check_fs_abi.c << "EOF"
#define _GNU_SOURCE
#include <stddef.h>
#include <stdint.h>
#include <errno.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <sys/statfs.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/xattr.h>
#include <unistd.h>
#include <stdio.h>

_Static_assert(sizeof(struct stat) == 144, "stat size");
_Static_assert(offsetof(struct stat, st_dev) == 0, "st_dev");
_Static_assert(offsetof(struct stat, st_ino) == 8, "st_ino");
_Static_assert(offsetof(struct stat, st_nlink) == 16, "st_nlink");
_Static_assert(offsetof(struct stat, st_mode) == 24, "st_mode");
_Static_assert(offsetof(struct stat, st_uid) == 28, "st_uid");
_Static_assert(offsetof(struct stat, st_gid) == 32, "st_gid");
_Static_assert(offsetof(struct stat, st_rdev) == 40, "st_rdev");
_Static_assert(offsetof(struct stat, st_size) == 48, "st_size");
_Static_assert(offsetof(struct stat, st_blksize) == 56, "st_blksize");
_Static_assert(offsetof(struct stat, st_blocks) == 64, "st_blocks");
_Static_assert(offsetof(struct stat, st_atim) == 72, "st_atim");
_Static_assert(offsetof(struct stat, st_mtim) == 88, "st_mtim");
_Static_assert(offsetof(struct stat, st_ctim) == 104, "st_ctim");
_Static_assert(sizeof(struct statfs) == 120, "statfs size");
_Static_assert(offsetof(struct statfs, f_fsid) == 56, "f_fsid");
_Static_assert(sizeof(struct statx) == 256, "statx size");
_Static_assert(offsetof(struct statx, stx_mnt_id) == 144, "stx_mnt_id");
_Static_assert(sizeof(struct flock) == 32, "flock size");
_Static_assert(offsetof(struct flock, l_start) == 8, "l_start");
_Static_assert(offsetof(struct flock, l_pid) == 24, "l_pid");
_Static_assert(AT_FDCWD == -100, "AT_FDCWD");
_Static_assert(AT_SYMLINK_NOFOLLOW == 0x100, "AT_SYMLINK_NOFOLLOW");
_Static_assert(AT_EACCESS == 0x200, "AT_EACCESS");
_Static_assert(AT_EMPTY_PATH == 0x1000, "AT_EMPTY_PATH");
_Static_assert(STATX_MNT_ID == 0x1000, "STATX_MNT_ID");
_Static_assert(F_DUPFD_CLOEXEC == 1030, "F_DUPFD_CLOEXEC");
_Static_assert(F_OFD_GETLK == 36 && F_OFD_SETLK == 37 && F_OFD_SETLKW == 38, "F_OFD");
_Static_assert(F_SETLEASE == 1024 && F_GETLEASE == 1025, "F_LEASE");
_Static_assert(XATTR_CREATE == 1 && XATTR_REPLACE == 2, "XATTR");
_Static_assert(MADV_FREE == 8, "MADV_FREE");
_Static_assert(SEEK_DATA == 3 && SEEK_HOLE == 4, "SEEK_DATA/HOLE");
_Static_assert(SYS_fstat == 5 && SYS_pread64 == 17 && SYS_pwrite64 == 18, "SYS rw");
_Static_assert(SYS_statfs == 137 && SYS_fstatfs == 138, "SYS statfs");
_Static_assert(SYS_mount == 165 && SYS_umount2 == 166 && SYS_getdents64 == 217, "SYS mnt");
_Static_assert(SYS_openat == 257 && SYS_newfstatat == 262 && SYS_statx == 332 && SYS_faccessat2 == 439, "SYS at");
_Static_assert(ENODATA == 61 && ENOTSUP == 95, "errno");
int main(void) { puts("FS_ABI_OK"); return 0; }
EOF
cc -O2 /tmp/check_fs_abi.c -o /tmp/check_fs_abi && /tmp/check_fs_abi

echo "--- Recovery ls / df / stat ---"
TAHOE_ROOT="$ROOT" TAHOE_LOGFILE=/tmp/fs_ls.log timeout 25 "$RUN" "$DYLD_CACHE" "$DYLD" "$ROOT/bin/ls" -la / | head -n 12
TAHOE_ROOT="$ROOT" TAHOE_LOGFILE=/tmp/fs_df.log timeout 25 "$RUN" "$DYLD_CACHE" "$DYLD" "$ROOT/bin/df" -h /
TAHOE_ROOT="$ROOT" TAHOE_LOGFILE=/tmp/fs_stat.log timeout 25 "$RUN" "$DYLD_CACHE" "$DYLD" "$ROOT/usr/bin/stat" / /dev/disk1s1 /bin/ls

echo "--- Recovery Perl FS syscalls probe ---"
cat > "$ROOT/private/tmp/probe_fs.pl" << "PERL"
use strict;
use warnings;
my $tmp = "/tmp/tahoe_fs_test_$$";
open(my $fh, "+>", $tmp) or die "open tmp: $!";
print $fh "hello world 0123456789\n";
seek($fh, 0, 0);
my $fd = fileno($fh);

# pread / pwrite (Darwin SYS_pread=153, SYS_pwrite=154)
my $wbuf = "TAHOE";
my $nw = syscall(154, $fd, $wbuf, 5, 6);
die "pwrite failed: $nw $!" unless $nw == 5;
my $rbuf = "\0" x 11;
my $nr = syscall(153, $fd, $rbuf, 11, 0);
die "pread failed: $nr $!" unless $nr == 11 && $rbuf eq "hello TAHOE";

# lseek Darwin: SEEK_HOLE=3, SEEK_DATA=4 (Darwin SYS_lseek=199)
my $h_off = syscall(199, $fd, 0, 3);
my $d_off = syscall(199, $fd, 0, 4);
die "lseek data/hole failed: d=$d_off h=$h_off" unless $d_off == 0 && $h_off >= 23;

# fcntl F_GETPATH (50), F_DUPFD_CLOEXEC (67), F_DUPFD >= 10240 -> EINVAL (22)
my $pbuf = "\0" x 1024;
my $rc = syscall(92, $fd, 50, $pbuf);
die "F_GETPATH failed: $rc $!" unless $rc == 0;
my ($gpath) = split(/\0/, $pbuf);
die "F_GETPATH mismatch: $gpath" unless $gpath =~ /tahoe_fs_test_/;

my $nfd = syscall(92, $fd, 67, 20);
die "F_DUPFD_CLOEXEC failed: $nfd $!" unless $nfd >= 20;
syscall(6, $nfd); # close

$! = 0;
my $bad_dup = syscall(92, $fd, 0, 10240);
die "F_DUPFD 10240 expected -1/EINVAL(22), got $bad_dup/$!" unless $bad_dup == -1 && ($! + 0) == 22;

$! = 0;
my $bad_dup2 = syscall(90, $fd, 10240);
die "dup2 10240 expected -1/EBADF(9), got $bad_dup2/$!" unless $bad_dup2 == -1 && ($! + 0) == 9;

# F_SETLK (8) / F_GETLK (7) flock struct (24 bytes: start q, len q, pid i, type s, whence s)
my $lk = pack("qqiss", 0, 10, 0, 3, 0); # F_WRLCK=3, SEEK_SET=0
die "F_SETLK failed: $!" unless syscall(92, $fd, 8, $lk) == 0;
my $glk = pack("qqiss", 0, 10, 0, 1, 0); # F_RDLCK=1
die "F_GETLK failed: $!" unless syscall(92, $fd, 7, $glk) == 0;
my (undef, undef, undef, $gtype) = unpack("qqiss", $glk);
die "F_GETLK expected F_UNLCK(2), got $gtype" unless $gtype == 2;

# xattr: fsetxattr(237), fgetxattr(235), flistxattr(241), fremovexattr(239)
my $xname = "user.tahoe_test";
my $xval = "valor42";
my $sx = syscall(237, $fd, $xname, $xval, length($xval), 0, 0);
my $xattr_ok = "skip";
if ($sx == 0) {
    my $gxbuf = "\0" x 64;
    my $gx = syscall(235, $fd, $xname, $gxbuf, 64, 0, 0);
    die "fgetxattr mismatch: $gx" unless $gx == length($xval) && substr($gxbuf, 0, $gx) eq $xval;
    my $lxbuf = "\0" x 256;
    my $lx = syscall(241, $fd, $lxbuf, 256, 0);
    die "flistxattr failed: $lx" unless $lx > 0 && index($lxbuf, $xname) >= 0;
    die "fremovexattr failed" unless syscall(239, $fd, $xname, 0) == 0;
    $! = 0;
    my $gx2 = syscall(235, $fd, $xname, $gxbuf, 64, 0, 0);
    die "expected ENOATTR(93), got $gx2 errno=" . ($!+0) unless $gx2 == -1 && ($!+0) == 93;
    $xattr_ok = "ok";
}

# getattrlist(220) + fgetattrlist(228) + volume attrs + unsupported -> ENOTSUP(45)
my $alist = pack("SSLLLLL", 5, 0, 0x00000009, 0, 0, 0, 0); # ATTR_CMN_NAME(1)|ATTR_CMN_OBJTYPE(8)
my $abuf = "\0" x 512;
my $ga = syscall(220, $tmp, $alist, $abuf, 512, 0);
die "getattrlist failed: $ga $!" unless $ga == 0;
my ($alen, $n_off, $n_len, $otype) = unpack("L l L L", $abuf);
die "getattrlist bad len=$alen otype=$otype" unless $alen > 16 && $otype == 1;

my $fga = syscall(228, $fd, $alist, $abuf, 512, 0);
die "fgetattrlist failed: $fga $!" unless $fga == 0;

my $valist = pack("SSLLLLL", 5, 0, 0, 0x80001001, 0, 0, 0); # VOL_INFO|VOL_MOUNTPOINT|VOL_FSTYPE
my $vga = syscall(220, "/", $valist, $abuf, 512, 0);
die "getattrlist vol failed: $vga $!" unless $vga == 0;
my ($valen, $vfstype) = unpack("L L", $abuf);
die "getattrlist vol bad fstype=$vfstype" unless $valen >= 16 && $vfstype == 0x1c;

my $bad_alist = pack("SSLLLLL", 5, 0, 0, 0, 0, 0x80000000, 0); # unsupported fork attr
$! = 0;
my $ga_err = syscall(220, $tmp, $bad_alist, $abuf, 512, 0);
die "getattrlist unsupported expected ENOTSUP(45), got $ga_err/" . ($!+0) unless $ga_err == -1 && ($!+0) == 45;

# fsgetpath(427) objid=2 -> "/"
my $fsid = pack("ll", 0, 0);
my $fpbuf = "\0" x 64;
my $fgr = syscall(427, $fpbuf, 64, $fsid, 2);
die "fsgetpath(2) failed: $fgr" unless $fgr == 2 && substr($fpbuf, 0, 2) eq "/\0";

# faccessat(466) AT_FDCWD=-2, F_OK=0
die "faccessat failed" unless syscall(466, -2, $tmp, 0, 0) == 0;

# mount(167) MNT_UPDATE(0x10000) "/" -> 0; unknown -> ENOTSUP(45); unmount(159) "/" -> EBUSY(16)
die "mount MNT_UPDATE / failed" unless syscall(167, "apfs", "/", 0x10000, 0) == 0;
$! = 0;
my $mr = syscall(167, "bogusfs", "/tmp", 0, 0);
die "mount bogus expected ENOTSUP(45), got $mr/" . ($!+0) unless $mr == -1 && ($!+0) == 45;
$! = 0;
my $ur = syscall(159, "/", 0);
die "unmount / expected EBUSY(16), got $ur/" . ($!+0) unless $ur == -1 && ($!+0) == 16;

close($fh);
unlink($tmp);
print "RECOVERY_FS_OK path=$gpath xattr=$xattr_ok alen=$alen otype=$otype vfstype=$vfstype\n";
PERL
TAHOE_ROOT="$ROOT" TAHOE_LOGFILE=/tmp/fs_perl.log timeout 25 "$RUN" "$DYLD_CACHE" "$DYLD" "$ROOT/usr/bin/perl" /tmp/probe_fs.pl
rm -f "$ROOT/private/tmp/probe_fs.pl"
