set -euo pipefail

cat > /tmp/check_mach_iokit_abi.c << "EOF"
#define _GNU_SOURCE
#include <stddef.h>
#include <sys/stat.h>
#include <sys/statfs.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <asm/prctl.h>
#include <unistd.h>
#include <fcntl.h>
_Static_assert(sizeof(struct stat) == 144, "stat");
_Static_assert(offsetof(struct stat, st_size) == 48, "st_size");
_Static_assert(sizeof(struct statfs) == 120, "statfs");
_Static_assert(offsetof(struct statfs, f_bsize) == 8, "f_bsize");
_Static_assert(offsetof(struct statfs, f_blocks) == 16, "f_blocks");
_Static_assert(offsetof(struct statfs, f_bfree) == 24, "f_bfree");
_Static_assert(sizeof(struct sockaddr_un) == 110, "sockaddr_un");
_Static_assert(MREMAP_MAYMOVE == 1 && MREMAP_FIXED == 2, "mremap");
_Static_assert(MAP_FIXED_NOREPLACE == 0x100000, "MAP_FIXED_NOREPLACE");
_Static_assert(ARCH_GET_GS == 0x1004, "ARCH_GET_GS");
_Static_assert(_SC_CLK_TCK == 2 && _SC_PAGESIZE == 30 && _SC_NPROCESSORS_ONLN == 84 && _SC_PHYS_PAGES == 85, "sysconf");
_Static_assert(SYS_fstat == 5 && SYS_mremap == 25 && SYS_socket == 41 && SYS_recvfrom == 45 && SYS_bind == 49 && SYS_statfs == 137 && SYS_arch_prctl == 158 && SYS_gettid == 186 && SYS_getdents64 == 217, "syscalls");
int main(void) { return 0; }
EOF
clang -fsyntax-only /tmp/check_mach_iokit_abi.c && echo "MACH_IOKIT_ABI_OK"

echo "--- build macos probes ---"
bash "$WORK/tools/macos/build.sh"

run_guest() { TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$@"; }

echo "--- sw_vers & ps ---"
run_guest "$ROOT/usr/bin/sw_vers"
run_guest "$ROOT/bin/ps" ax | head -n 5

echo "--- machprobe & spawnprobe ---"
run_guest "$WORK/tools/macos/bin/machprobe"
run_guest "$WORK/tools/macos/bin/spawnprobe"

echo "--- ioreg (si existe en Recovery) ---"
if [ -x "$ROOT/usr/sbin/ioreg" ]; then
    run_guest "$ROOT/usr/sbin/ioreg" -p IODeviceTree -d 2 | head -n 25
    run_guest "$ROOT/usr/sbin/ioreg" -p IOService -c AppleAPFSVolume -r | grep -E 'AppleAPFSVolume|BSD Name|macOS Base System' | head -n 10
else
    echo "ioreg no disponible en Recovery"
fi

echo "--- Rust Mach-O probe (mach_ffi + iokit_ffi) ---"
cat > /tmp/probe_mach_iokit.rs << "EOF"
#![no_std]
#![no_main]
use core::arch::asm;
use core::ffi::c_int;
use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! { exit_raw(99) }

fn exit_raw(code: i32) -> ! {
    unsafe {
        asm!("syscall", in("rax") 0x2000001u64, in("rdi") code as u64, options(noreturn));
    }
}

fn write_str(s: &[u8]) {
    unsafe {
        let _r: isize;
        asm!("syscall", in("rax") 0x2000004u64, in("rdi") 1u64, in("rsi") s.as_ptr(), in("rdx") s.len(), lateout("rax") _r, lateout("rcx") _, lateout("r11") _);
    }
}

fn fail(code: i32, msg: &[u8]) -> ! {
    write_str(b"FAIL: ");
    write_str(msg);
    write_str(b"\n");
    exit_raw(code);
}

#[link(name = "System")]
extern "C" {
    fn getpid() -> c_int;
    fn mach_port_allocate(task: u32, right: u32, name: *mut u32) -> c_int;
    fn mach_port_destroy(task: u32, name: u32) -> c_int;
}

unsafe fn trap0(nr: u64) -> u32 {
    let ret: u64;
    asm!("syscall", in("rax") nr, lateout("rax") ret, lateout("rcx") _, lateout("r11") _);
    ret as u32
}

unsafe fn mach_msg2_kobj(buf: *mut u8, ssize: u32, rcvsize: u32, remote: u32, id: i32, complex: bool) -> i32 {
    let bits: u32 = 0x1513 | if complex { 0x8000_0000 } else { 0 };
    let opts: u64 = 3 | 0x2_0000_0000; // SEND|RCV|SEND_KOBJECT_CALL
    let a2: u64 = (bits as u64) | ((ssize as u64) << 32);
    let a3: u64 = remote as u64;
    let a4: u64 = (id as u32 as u64) << 32;
    let a5: u64 = 0;
    let ret: i64;
    asm!(
        "push {arg7}",
        "push {arg6}",
        "push 0",
        "syscall",
        "add rsp, 24",
        arg6 = in(reg) rcvsize as u64,
        arg7 = in(reg) 0u64,
        in("rax") 0x100002fu64,
        in("rdi") buf,
        in("rsi") opts,
        in("rdx") a2,
        in("r10") a3,
        in("r8") a4,
        in("r9") a5,
        lateout("rax") ret,
        lateout("rcx") _,
        lateout("r11") _,
    );
    ret as i32
}

unsafe fn iokit_trap(conn: u32, idx: u32, p0: u64) -> i32 {
    let ret: i64;
    asm!(
        "push 0",
        "push 0",
        "push 0",
        "syscall",
        "add rsp, 24",
        in("rax") 0x1000064u64,
        in("rdi") conn as u64,
        in("rsi") idx as u64,
        in("rdx") p0,
        in("r10") 0u64,
        in("r8") 0u64,
        in("r9") 0u64,
        lateout("rax") ret,
        lateout("rcx") _,
        lateout("r11") _,
    );
    ret as i32
}

fn rd_u32(b: &[u8], off: usize) -> u32 { u32::from_le_bytes([b[off], b[off+1], b[off+2], b[off+3]]) }
fn rd_i32(b: &[u8], off: usize) -> i32 { i32::from_le_bytes([b[off], b[off+1], b[off+2], b[off+3]]) }
fn rd_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([b[off], b[off+1], b[off+2], b[off+3], b[off+4], b[off+5], b[off+6], b[off+7]])
}
fn wr_u32(b: &mut [u8], off: usize, v: u32) { b[off..off+4].copy_from_slice(&v.to_le_bytes()); }
fn wr_u64(b: &mut [u8], off: usize, v: u64) { b[off..off+8].copy_from_slice(&v.to_le_bytes()); }
fn wr_ndr(b: &mut [u8], off: usize) { b[off..off+8].copy_from_slice(&[0,0,0,0,1,0,0,0]); }
fn wr_mig_str(b: &mut [u8], off: usize, s: &[u8]) -> usize {
    let cnt = (s.len() + 1) as u32;
    let pad = (cnt as usize + 3) & !3;
    wr_u32(b, off, 0);
    wr_u32(b, off + 4, cnt);
    b[off + 8..off + 8 + pad].fill(0);
    b[off + 8..off + 8 + s.len()].copy_from_slice(s);
    off + 8 + pad
}

#[no_mangle]
pub unsafe extern "C" fn main(_argc: c_int, _argv: *const *const u8) -> c_int {
    let task = trap0(0x100001c);
    let host = trap0(0x100001d);
    let thread = trap0(0x100001b);
    let mut b = [0u8; 4096];

    // 1. host_info(HOST_BASIC_INFO=1) + flavor invalido (99 -> KERN_INVALID_ARGUMENT=4)
    b[..64].fill(0); wr_ndr(&mut b, 24); wr_u32(&mut b, 32, 1); wr_u32(&mut b, 36, 12);
    if mach_msg2_kobj(b.as_mut_ptr(), 40, 256, host, 200, false) != 0 || rd_i32(&b, 32) != 0 || rd_u32(&b, 40) == 0 {
        fail(1, b"host_info basic");
    }
    b[..64].fill(0); wr_ndr(&mut b, 24); wr_u32(&mut b, 32, 99); wr_u32(&mut b, 36, 12);
    if mach_msg2_kobj(b.as_mut_ptr(), 40, 256, host, 200, false) != 0 || rd_i32(&b, 32) != 4 {
        fail(2, b"host_info invalid");
    }

    // 2. host_statistics64(HOST_VM_INFO64=4) & host_statistics(HOST_LOAD_INFO=1)
    b[..64].fill(0); wr_ndr(&mut b, 24); wr_u32(&mut b, 32, 4); wr_u32(&mut b, 36, 38);
    if mach_msg2_kobj(b.as_mut_ptr(), 40, 512, host, 219, false) != 0 || rd_i32(&b, 32) != 0 || rd_u32(&b, 36) != 38 {
        fail(3, b"host_statistics64");
    }
    b[..64].fill(0); wr_ndr(&mut b, 24); wr_u32(&mut b, 32, 1); wr_u32(&mut b, 36, 6);
    if mach_msg2_kobj(b.as_mut_ptr(), 40, 256, host, 216, false) != 0 || rd_i32(&b, 32) != 0 || rd_u32(&b, 36) != 6 {
        fail(4, b"host_statistics load");
    }

    // 3. host_get_clock_service (206) + clock_get_time (1000)
    b[..64].fill(0); wr_ndr(&mut b, 24); wr_u32(&mut b, 32, 0);
    if mach_msg2_kobj(b.as_mut_ptr(), 36, 128, host, 206, false) != 0 { fail(5, b"clock_service"); }
    let clk = rd_u32(&b, 28);
    if clk == 0 { fail(5, b"clock_port_zero"); }
    b[..64].fill(0);
    if mach_msg2_kobj(b.as_mut_ptr(), 24, 128, clk, 1000, false) != 0 || rd_i32(&b, 32) != 0 || rd_u32(&b, 36) < 1_700_000_000 {
        fail(6, b"clock_get_time");
    }

    // 4. task_info(TASK_AUDIT_TOKEN=15) -> pid == getpid()
    b[..64].fill(0); wr_ndr(&mut b, 24); wr_u32(&mut b, 32, 15); wr_u32(&mut b, 36, 8);
    if mach_msg2_kobj(b.as_mut_ptr(), 40, 256, task, 3405, false) != 0 || rd_i32(&b, 32) != 0 || rd_i32(&b, 40 + 5*4) != getpid() {
        fail(7, b"task_info audit_token");
    }

    // 5. mach_vm_copy (4807): normal + solapado + dirección inválida -> 1
    let mut mem = [0u8; 64];
    mem[0..8].copy_from_slice(b"ABCDEFGH");
    b[..64].fill(0); wr_ndr(&mut b, 24);
    wr_u64(&mut b, 32, mem.as_ptr() as u64);
    wr_u64(&mut b, 40, 8);
    wr_u64(&mut b, 48, mem.as_mut_ptr().add(4) as u64);
    if mach_msg2_kobj(b.as_mut_ptr(), 56, 128, task, 4807, false) != 0 || rd_i32(&b, 32) != 0 || &mem[4..12] != b"ABCDEFGH" {
        fail(8, b"mach_vm_copy overlap");
    }
    b[..64].fill(0); wr_ndr(&mut b, 24); wr_u64(&mut b, 32, 0x1000); wr_u64(&mut b, 40, 8); wr_u64(&mut b, 48, mem.as_mut_ptr() as u64);
    if mach_msg2_kobj(b.as_mut_ptr(), 56, 128, task, 4807, false) != 0 || rd_i32(&b, 32) != 1 {
        fail(9, b"mach_vm_copy bad_addr");
    }

    // 6. mach_vm_read (4804) + mach_vm_read_overwrite (4808)
    let mut dst = [0u8; 16];
    b[..64].fill(0); wr_ndr(&mut b, 24); wr_u64(&mut b, 32, mem.as_ptr().add(4) as u64); wr_u64(&mut b, 40, 8); wr_u64(&mut b, 48, dst.as_mut_ptr() as u64);
    if mach_msg2_kobj(b.as_mut_ptr(), 56, 128, task, 4808, false) != 0 || rd_i32(&b, 32) != 0 || rd_u64(&b, 36) != 8 || &dst[..8] != b"ABCDEFGH" {
        fail(10, b"mach_vm_read_overwrite");
    }
    b[..64].fill(0); wr_ndr(&mut b, 24); wr_u64(&mut b, 32, mem.as_ptr().add(4) as u64); wr_u64(&mut b, 40, 8);
    if mach_msg2_kobj(b.as_mut_ptr(), 48, 128, task, 4804, false) != 0 || rd_u32(&b, 52) != 8 {
        fail(11, b"mach_vm_read");
    }
    let ool_p = rd_u64(&b, 28) as *const u8;
    if core::slice::from_raw_parts(ool_p, 8) != b"ABCDEFGH" { fail(11, b"mach_vm_read bytes"); }

    // 7. mach_port_extract_right (3215) + thread_policy_set/get (3617/3618) + MIG_BAD_ID (-303)
    let mut p = 0u32;
    if mach_port_allocate(task, 1, &mut p) != 0 { fail(12, b"port_alloc"); }
    b[..64].fill(0); wr_ndr(&mut b, 24); wr_u32(&mut b, 32, p); wr_u32(&mut b, 36, 21);
    if mach_msg2_kobj(b.as_mut_ptr(), 40, 128, task, 3215, false) != 0 || rd_u32(&b, 28) != p || b[38] != 18 {
        fail(12, b"extract_right");
    }
    b[..64].fill(0); wr_ndr(&mut b, 24); wr_u32(&mut b, 32, 0xdead03); wr_u32(&mut b, 36, 21);
    if mach_msg2_kobj(b.as_mut_ptr(), 40, 128, task, 3215, false) != 0 || rd_i32(&b, 32) != 15 {
        fail(13, b"extract_right invalid");
    }
    let _ = mach_port_destroy(task, p);

    b[..64].fill(0); wr_ndr(&mut b, 24); wr_u32(&mut b, 32, 2); wr_u32(&mut b, 36, 4);
    wr_u32(&mut b, 40, 11); wr_u32(&mut b, 44, 22); wr_u32(&mut b, 48, 33); wr_u32(&mut b, 52, 1);
    if mach_msg2_kobj(b.as_mut_ptr(), 56, 128, thread, 3617, false) != 0 || rd_i32(&b, 32) != 0 { fail(14, b"tpol_set"); }
    b[..64].fill(0); wr_ndr(&mut b, 24); wr_u32(&mut b, 32, 2); wr_u32(&mut b, 36, 4); wr_u32(&mut b, 40, 0);
    if mach_msg2_kobj(b.as_mut_ptr(), 44, 128, thread, 3618, false) != 0 || rd_i32(&b, 32) != 0 || rd_u32(&b, 44) != 22 || rd_u32(&b, 56) != 0 {
        fail(15, b"tpol_get");
    }
    b[..64].fill(0);
    if mach_msg2_kobj(b.as_mut_ptr(), 24, 128, host, 9999, false) != 0 || rd_i32(&b, 32) != -303 {
        fail(16, b"mig_bad_id");
    }

    // 8. IOKit: io_server_version (2877), root (2827), get_class (2800), from_path (2809), AppleSMC + IOSurfaceRoot
    b[..64].fill(0);
    if mach_msg2_kobj(b.as_mut_ptr(), 24, 128, host, 2877, false) != 0 || rd_u64(&b, 36) != 1 { fail(17, b"io_server_version"); }
    b[..64].fill(0);
    if mach_msg2_kobj(b.as_mut_ptr(), 24, 128, host, 2827, false) != 0 { fail(18, b"io_root"); }
    let root = rd_u32(&b, 28);
    if root == 0 { fail(18, b"io_root_zero"); }
    b[..64].fill(0);
    if mach_msg2_kobj(b.as_mut_ptr(), 24, 256, root, 2800, false) != 0 || &b[44..59] != b"IORegistryEntry" {
        fail(19, b"io_get_class");
    }
    b[..128].fill(0); wr_ndr(&mut b, 24);
    let end = wr_mig_str(&mut b, 32, b"IODeviceTree:/options");
    if mach_msg2_kobj(b.as_mut_ptr(), end as u32, 128, host, 2809, false) != 0 { fail(20, b"from_path_opt"); }
    let opt = rd_u32(&b, 28);
    if opt == 0 { fail(20, b"opt_zero"); }
    b[..128].fill(0); wr_ndr(&mut b, 24);
    let end = wr_mig_str(&mut b, 32, b"IODeviceTree:/no_existe");
    if mach_msg2_kobj(b.as_mut_ptr(), end as u32, 128, host, 2809, false) != 0 || rd_u32(&b, 32) != 0xe000_02f0 {
        fail(21, b"from_path_notfound");
    }

    // Match AppleSMC -> open_extended -> connect_method(selector=2, 80B) -> outband[40] == 0x84
    b[..256].fill(0); wr_ndr(&mut b, 24);
    let end = wr_mig_str(&mut b, 32, b"<dict><key>IOProviderClass</key><string>AppleSMC</string></dict>");
    if mach_msg2_kobj(b.as_mut_ptr(), end as u32, 128, host, 2873, false) != 0 { fail(22, b"match_smc"); }
    let smc = rd_u32(&b, 28);
    if smc == 0 { fail(22, b"smc_zero"); }
    b[..64].fill(0); wr_ndr(&mut b, 24); wr_u32(&mut b, 32, 0);
    if mach_msg2_kobj(b.as_mut_ptr(), 36, 128, smc, 2862, false) != 0 || rd_i32(&b, 48) != 0 { fail(23, b"open_smc"); }
    let smc_conn = rd_u32(&b, 28);
    b[..256].fill(0); wr_ndr(&mut b, 24);
    wr_u32(&mut b, 32, 2); // selector 2
    wr_u32(&mut b, 36, 0); // nsin = 0
    wr_u32(&mut b, 40, 80); // ninband = 80
    wr_u64(&mut b, 124, 0); // ool_in
    wr_u64(&mut b, 132, 0); // ool_in_size
    wr_u32(&mut b, 140, 80); // want_out
    wr_u32(&mut b, 144, 0);  // want_sout
    wr_u64(&mut b, 148, 0); // ool_out
    wr_u64(&mut b, 156, 0); // ool_out_size
    if mach_msg2_kobj(b.as_mut_ptr(), 164, 512, smc_conn, 2865, false) != 0 || rd_i32(&b, 32) != 0 || rd_u32(&b, 36) != 80 || b[40 + 40] != 0x84 {
        fail(24, b"smc_method");
    }

    // Match IOSurfaceRoot -> open_extended -> selector 0xd (u16@+0x22 == 1) -> iokit_user_client_trap(0 -> 0, 63 -> 0xe00002c7)
    b[..256].fill(0); wr_ndr(&mut b, 24);
    let end = wr_mig_str(&mut b, 32, b"<dict><key>IONameMatch</key><string>IOSurfaceRoot</string></dict>");
    if mach_msg2_kobj(b.as_mut_ptr(), end as u32, 128, host, 2873, false) != 0 { fail(25, b"match_iosurf"); }
    let sroot = rd_u32(&b, 28);
    b[..64].fill(0); wr_ndr(&mut b, 24); wr_u32(&mut b, 32, 0);
    if mach_msg2_kobj(b.as_mut_ptr(), 36, 128, sroot, 2862, false) != 0 || rd_i32(&b, 48) != 0 { fail(26, b"open_iosurf"); }
    let sconn = rd_u32(&b, 28);
    b[..128].fill(0); wr_ndr(&mut b, 24);
    wr_u32(&mut b, 32, 0xd); wr_u32(&mut b, 36, 0); wr_u32(&mut b, 40, 0);
    wr_u64(&mut b, 44, 0); wr_u64(&mut b, 52, 0);
    wr_u32(&mut b, 60, 0x28); wr_u32(&mut b, 64, 0);
    wr_u64(&mut b, 68, 0); wr_u64(&mut b, 76, 0);
    if mach_msg2_kobj(b.as_mut_ptr(), 84, 256, sconn, 2865, false) != 0 || rd_i32(&b, 32) != 0 || rd_u32(&b, 36) != 0x28 || b[40 + 0x22] != 1 {
        fail(27, b"iosurf_info");
    }
    if iokit_trap(sconn, 0, 0) != 0 { fail(28, b"iokit_trap_0"); }
    if (iokit_trap(sconn, 63, 0) as u32) != 0xe000_02c7 { fail(29, b"iokit_trap_unsup"); }

    write_str(b"RECOVERY_MACH_IOKIT_OK\n");
    exit_raw(0)
}
EOF
rustc --target x86_64-apple-darwin -O -C panic=abort -C linker=rust-lld -C link-arg=-L"$WORK/tools/macos/obj" -C link-arg=-lSystem -C link-arg=-platform_version -C link-arg=macos -C link-arg=15.0 -C link-arg=15.0 -C link-arg=-e -C link-arg=_main /tmp/probe_mach_iokit.rs -o /tmp/probe_mach_iokit
run_guest /tmp/probe_mach_iokit
rm -f /tmp/probe_mach_iokit /tmp/probe_mach_iokit.rs /tmp/check_mach_iokit_abi.c
