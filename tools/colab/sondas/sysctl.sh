
set -e
cat > /tmp/check_sysctl_abi.c << "EOF"
#define _GNU_SOURCE
#include <stddef.h>
#include <stdio.h>
#include <unistd.h>
#include <time.h>
#include <ifaddrs.h>
#include <net/if.h>
#include <sys/socket.h>
#include <linux/if_packet.h>

_Static_assert(sizeof(struct ifaddrs) == 56, "ifaddrs size");
_Static_assert(offsetof(struct ifaddrs, ifa_next) == 0, "ifa_next");
_Static_assert(offsetof(struct ifaddrs, ifa_name) == 8, "ifa_name");
_Static_assert(offsetof(struct ifaddrs, ifa_flags) == 16, "ifa_flags");
_Static_assert(offsetof(struct ifaddrs, ifa_addr) == 24, "ifa_addr");
_Static_assert(offsetof(struct ifaddrs, ifa_netmask) == 32, "ifa_netmask");
_Static_assert(offsetof(struct ifaddrs, ifa_ifu) == 40, "ifa_ifu");
_Static_assert(offsetof(struct sockaddr_ll, sll_halen) == 11, "sll_halen");
_Static_assert(offsetof(struct sockaddr_ll, sll_addr) == 12, "sll_addr");
_Static_assert(AF_PACKET == 17, "AF_PACKET");
_Static_assert(IFF_BROADCAST == 0x2, "IFF_BROADCAST");
_Static_assert(IFF_LOOPBACK == 0x8, "IFF_LOOPBACK");
_Static_assert(IFF_POINTOPOINT == 0x10, "IFF_POINTOPOINT");
_Static_assert(IFF_MULTICAST == 0x1000, "IFF_MULTICAST");
_Static_assert(_SC_CLK_TCK == 2, "_SC_CLK_TCK");
_Static_assert(_SC_PAGESIZE == 30, "_SC_PAGESIZE");
_Static_assert(_SC_NPROCESSORS_ONLN == 84, "_SC_NPROCESSORS_ONLN");
_Static_assert(_SC_PHYS_PAGES == 85, "_SC_PHYS_PAGES");
_Static_assert(CLOCK_BOOTTIME == 7, "CLOCK_BOOTTIME");

int main(void) { puts("SYSCTL_ABI_OK"); return 0; }
EOF
clang -O2 /tmp/check_sysctl_abi.c -o /tmp/check_sysctl_abi && /tmp/check_sysctl_abi

run_guest() {
  timeout 25 "$RUN" --root "$ROOT" --dyld-cache "$DYLD_CACHE" --dyld "$DYLD" "$@"
}

echo "--- Recovery sysctl CLI ---"
run_guest "$ROOT/usr/bin/sw_vers"
if [ -x "$ROOT/usr/sbin/sysctl" ]; then
  run_guest "$ROOT/usr/sbin/sysctl" hw.ncpu hw.memsize kern.ostype kern.osversion hw.model hw.target kern.boottime vm.loadavg vm.swapusage kern.bootsessionuuid
  OST=$(run_guest "$ROOT/usr/sbin/sysctl" -n kern.ostype)
  echo "kern.ostype=$OST"
  test "$OST" = "Darwin"
  NCPU=$(run_guest "$ROOT/usr/sbin/sysctl" -n hw.ncpu)
  echo "hw.ncpu=$NCPU"
  test "$NCPU" -ge 1
  run_guest "$ROOT/usr/sbin/sysctl" -a | head -n 15
  if run_guest "$ROOT/usr/sbin/sysctl" kern.no_existe_seguro_12345 2>/dev/null; then
    echo "ERROR: unknown sysctl succeeded!" >&2
    exit 1
  else
    echo "SYSCTL_UNKNOWN_ERR_OK"
  fi
else
  echo "sysctl binary not in Recovery"
fi

if [ -x "$ROOT/bin/ps" ]; then
  echo "--- Recovery ps ---"
  run_guest "$ROOT/bin/ps" ax | head -n 10
fi
if [ -x "$ROOT/sbin/ifconfig" ]; then
  echo "--- Recovery ifconfig ---"
  run_guest "$ROOT/sbin/ifconfig" -a | head -n 20
fi
if [ -x "$ROOT/usr/sbin/netstat" ]; then
  echo "--- Recovery netstat ---"
  run_guest "$ROOT/usr/sbin/netstat" -rn | head -n 15
fi

echo "--- Recovery Perl syscall(202) sysctl probe ---"
run_guest "$ROOT/usr/bin/perl" -e '
use strict; use warnings;
# SYS_sysctl = 202
sub do_sysctl {
  my ($mib_ref, $out_ref, $len_ref, $new_buf, $new_len) = @_;
  my $mib = pack("l*", @$mib_ref);
  my $n = scalar(@$mib_ref);
  my $len_packed = pack("Q", $$len_ref);
  my $r = syscall(202, $mib, $n, (defined $out_ref ? $$out_ref : 0), $len_packed, (defined $new_buf ? $new_buf : 0), $new_len // 0);
  my $e = $! + 0;
  $$len_ref = unpack("Q", $len_packed);
  return ($r, $e);
}
# 1. kern.ostype [1, 1]
my $buf = "\0" x 64; my $len = 64;
my ($r, $e) = do_sysctl([1, 1], \$buf, \$len);
die "kern.ostype failed r=$r e=$e" if $r != 0;
my $ost = substr($buf, 0, $len - 1);
die "bad ostype=$ost" if $ost ne "Darwin";

# 2. sysctl name2oid [0, 3] for hw.ncpu
my $oid_buf = "\0" x 64; my $oid_len = 64;
my $name = "hw.ncpu";
($r, $e) = do_sysctl([0, 3], \$oid_buf, \$oid_len, $name, length($name));
die "name2oid hw.ncpu failed r=$r e=$e" if $r != 0 || $oid_len != 8;
my ($m0, $m1) = unpack("l2", $oid_buf);
die "unexpected oid ($m0,$m1)" if $m0 != 6 || $m1 != 3;

# 3. hw.ncpu value + short-buffer ENOMEM (12)
my $short = "\0"; my $slen = 1;
($r, $e) = do_sysctl([6, 3], \$short, \$slen);
die "short buf expected ENOMEM(12), got r=$r e=$e" if $r != -1 || $e != 12;
die "short buf should report needed len=4, got $slen" if $slen != 4;

# 4. unknown name -> ENOENT (2)
my $bad = "kern.no_existe_seguro_12345";
$oid_len = 64;
($r, $e) = do_sysctl([0, 3], \$oid_buf, \$oid_len, $bad, length($bad));
die "unknown expected ENOENT(2), got r=$r e=$e" if $r != -1 || $e != 2;

# 5. invalid mib len (0) -> EINVAL (22)
my $dummy = pack("l", 1); my $dlen = 4;
my $lp = pack("Q", $dlen);
$r = syscall(202, $dummy, 0, $buf, $lp, 0, 0);
$e = $! + 0;
die "namelen=0 expected EINVAL(22), got r=$r e=$e" if $r != -1 || $e != 22;

# 6. KERN_PROC_PID [1, 14, 1, $$] -> 648 bytes
my $pbuf = "\0" x 1024; my $plen = 1024;
($r, $e) = do_sysctl([1, 14, 1, $$], \$pbuf, \$plen);
die "KERN_PROC_PID failed r=$r e=$e plen=$plen" if $r != 0 || $plen != 648;

# 7. NET_RT_IFLIST [4, 17, 0, 0, 3, 0] -> size query then read
my $iflen = 0;
($r, $e) = do_sysctl([4, 17, 0, 0, 3, 0], undef, \$iflen);
die "NET_RT_IFLIST size failed r=$r e=$e len=$iflen" if $r != 0 || $iflen <= 0;
my $ifbuf = "\0" x $iflen;
($r, $e) = do_sysctl([4, 17, 0, 0, 3, 0], \$ifbuf, \$iflen);
die "NET_RT_IFLIST read failed r=$r e=$e len=$iflen" if $r != 0 || $iflen <= 0;

# 8. NET_RT_DUMP [4, 17, 0, 0, 1, 0] -> size query
my $rtlen = 0;
($r, $e) = do_sysctl([4, 17, 0, 0, 1, 0], undef, \$rtlen);
die "NET_RT_DUMP size failed r=$r e=$e" if $r != 0;

# 9. VFS_GENERIC VFS_CONF [2, 0, 1, 1] -> 64 bytes
my $vbuf = "\0" x 128; my $vlen = 128;
($r, $e) = do_sysctl([2, 0, 1, 1], \$vbuf, \$vlen);
die "VFS_CONF failed r=$r e=$e vlen=$vlen" if $r != 0 || $vlen != 64;

print "RECOVERY_SYSCTL_OK ost=$ost ncpu_oid=($m0,$m1) kinfo=$plen iflist=$iflen rtdump=$rtlen vfs=$vlen\n";
'
