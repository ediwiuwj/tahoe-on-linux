#!/usr/bin/env bash
# Sonda de validación integral del runtime 100% Rust (lote final: retiro de tahoe_run.c).
set -euo pipefail

echo "--- 3a. Verificar ELF estático sin PIE ---"
file "$RUN"
readelf -h "$RUN" | grep -E 'Type:|Entry point address:'
readelf -h "$RUN" | grep -q 'Type:[[:space:]]*EXEC'

echo "--- 3b. Verificar ABI de Linux x86_64 usada en main_ffi.rs ---"
cat > /tmp/check_runtime_abi.c <<'EOF'
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/prctl.h>
#include <signal.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/personality.h>
#include <sys/prctl.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/sysmacros.h>
#include <ucontext.h>

_Static_assert(PR_SET_SYSCALL_USER_DISPATCH == 59, "PR_SET_SYSCALL_USER_DISPATCH");
_Static_assert(PR_SYS_DISPATCH_OFF == 0 && PR_SYS_DISPATCH_ON == 1, "PR_SYS_DISPATCH");
_Static_assert(SYSCALL_DISPATCH_FILTER_ALLOW == 0 && SYSCALL_DISPATCH_FILTER_BLOCK == 1, "SUD_FILTER");
_Static_assert(ADDR_NO_RANDOMIZE == 0x40000, "ADDR_NO_RANDOMIZE");
_Static_assert(RLIMIT_NOFILE == 7, "RLIMIT_NOFILE");
_Static_assert(sizeof(stack_t) == 24 && offsetof(stack_t, ss_sp) == 0 && offsetof(stack_t, ss_flags) == 8 && offsetof(stack_t, ss_size) == 16, "stack_t");
_Static_assert(offsetof(ucontext_t, uc_mcontext.gregs) == 40, "uc_mcontext.gregs");
_Static_assert(offsetof(siginfo_t, si_code) == 8 && offsetof(siginfo_t, si_addr) == 16, "siginfo_t");
_Static_assert(sizeof(struct stat) == 144 && offsetof(struct stat, st_dev) == 0 && offsetof(struct stat, st_ino) == 8 && offsetof(struct stat, st_mode) == 24 && offsetof(struct stat, st_rdev) == 40 && offsetof(struct stat, st_size) == 48 && offsetof(struct stat, st_mtime) == 88, "struct stat");
_Static_assert(sizeof(struct rusage) == 144 && offsetof(struct rusage, ru_utime) == 0 && offsetof(struct rusage, ru_stime) == 16, "struct rusage");
_Static_assert(SYS_rt_sigaction == 13 && SYS_getrusage == 98 && SYS_arch_prctl == 158 && SYS_gettid == 186 && SYS_getdents64 == 217 && SYS_openat == 257 && SYS_dup3 == 292 && SYS_getrandom == 318, "SYS_misc");
_Static_assert(_SC_CLK_TCK == 2 && _SC_PAGESIZE == 30 && _SC_NPROCESSORS_ONLN == 84 && _SC_PHYS_PAGES == 85, "sysconf");
_Static_assert(SA_SIGINFO == 4 && SA_ONSTACK == 0x08000000 && SA_NODEFER == 0x40000000, "SA_*");

int main(void) { if (makedev(1, 3) != 259) return 1; puts("RUNTIME_ABI_OK"); return 0; }
EOF
clang -Wall -Wextra -o /tmp/check_runtime_abi /tmp/check_runtime_abi.c
/tmp/check_runtime_abi
rm -f /tmp/check_runtime_abi /tmp/check_runtime_abi.c

echo "--- 3c. Compilar y ejecutar sondas Mach-O de tools/macos/ en Recovery ---"
bash "$WORK/tools/macos/build.sh"
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/machprobe"
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/signalprobe"
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/signaljumpprobe"
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/spawnprobe"
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/decmpfs" "$ROOT/usr/bin/sw_vers" | head -n 5

echo "--- 3d. Sonda Mach-O dedicada al núcleo principal (proc_info, getlogin, getentropy, shared_region, vm_*, timebase, reboot, open) ---"
cat > /tmp/probe_runtime_main.rs <<'EOF'
#![no_std]
#![no_main]

use core::arch::asm;
use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    unsafe { bsd_exit(99) }
}

unsafe fn bsd_raw(num: u64, a0: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64) -> (u64, bool) {
    let ret: u64;
    let cf: u8;
    unsafe {
        asm!(
            "syscall",
            "setc {cf}",
            inlateout("rax") (0x0200_0000u64 | num) => ret,
            in("rdi") a0,
            in("rsi") a1,
            in("rdx") a2,
            in("r10") a3,
            in("r8") a4,
            in("r9") a5,
            cf = out(reg_byte) cf,
            out("rcx") _,
            out("r11") _,
            options(nostack),
        );
    }
    (ret, cf != 0)
}

unsafe fn mach_raw(num: u64, a0: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64) -> i64 {
    let ret: i64;
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") (0x0100_0000u64 | num) => ret,
            in("rdi") a0,
            in("rsi") a1,
            in("rdx") a2,
            in("r10") a3,
            in("r8") a4,
            in("r9") a5,
            out("rcx") _,
            out("r11") _,
            options(nostack),
        );
    }
    ret
}

unsafe fn bsd_exit(code: i32) -> ! {
    unsafe {
        let _ = bsd_raw(1, code as u64, 0, 0, 0, 0, 0);
        loop {
            asm!("ud2", options(noreturn));
        }
    }
}

unsafe fn write_str(s: &[u8]) {
    unsafe {
        let _ = bsd_raw(4, 1, s.as_ptr() as u64, s.len() as u64, 0, 0, 0);
    }
}

fn fail(code: i32, msg: &[u8]) -> ! {
    unsafe {
        write_str(b"FAIL: ");
        write_str(msg);
        write_str(b"\n");
        bsd_exit(code);
    }
}

#[no_mangle]
pub extern "C" fn main() -> i32 {
    unsafe {
        // 1. getpid + thread_selfid + issetugid
        let (pid, cf) = bsd_raw(20, 0, 0, 0, 0, 0, 0);
        if cf || pid == 0 {
            fail(1, b"getpid");
        }
        let (tid, cf) = bsd_raw(372, 0, 0, 0, 0, 0, 0);
        if cf || tid == 0 {
            fail(2, b"thread_selfid");
        }
        let (ug, cf) = bsd_raw(327, 0, 0, 0, 0, 0, 0);
        if cf || ug != 0 {
            fail(3, b"issetugid");
        }

        // 2. getlogin: caso normal ("root") y límite (búfer corto -> ERANGE=34)
        let mut login = [0u8; 16];
        let (r, cf) = bsd_raw(49, login.as_mut_ptr() as u64, login.len() as u64, 0, 0, 0, 0);
        if cf || r != 0 || &login[..5] != b"root\0" {
            fail(4, b"getlogin ok");
        }
        let (r, cf) = bsd_raw(49, login.as_mut_ptr() as u64, 3, 0, 0, 0, 0);
        if !cf || r != 34 {
            fail(5, b"getlogin ERANGE");
        }

        // 3. getentropy: llena 32 bytes distintos de cero
        let mut ent = [0u8; 32];
        let (r, cf) = bsd_raw(500, ent.as_mut_ptr() as u64, ent.len() as u64, 0, 0, 0, 0);
        if cf || r != 0 || ent.iter().all(|&b| b == 0) {
            fail(6, b"getentropy");
        }

        // 4. shared_region_check_np -> CACHE_BASE (0x7ff800000000)
        let mut base = 0u64;
        let (r, cf) = bsd_raw(294, &mut base as *mut u64 as u64, 0, 0, 0, 0, 0);
        if cf || r != 0 || base != 0x0000_7ff8_0000_0000 {
            fail(7, b"shared_region_check_np");
        }

        // 5. reboot fuera de PID 1 -> EPERM (1)
        let (r, cf) = bsd_raw(55, 0, 0, 0, 0, 0, 0);
        if !cf || r != 1 {
            fail(8, b"reboot EPERM");
        }

        // 6. open("/dev/console") -> fd válido; close(10240) -> EBADF (9)
        let con = b"/dev/console\0";
        let (fd, cf) = bsd_raw(5, con.as_ptr() as u64, 2, 0, 0, 0, 0);
        if cf || (fd as i64) < 0 {
            fail(9, b"open /dev/console");
        }
        let (_, cf) = bsd_raw(6, fd, 0, 0, 0, 0, 0);
        if cf {
            fail(10, b"close /dev/console");
        }
        let (r, cf) = bsd_raw(6, 10240, 0, 0, 0, 0, 0);
        if !cf || r != 9 {
            fail(11, b"close internal fd EBADF");
        }

        // 7. proc_info: LISTPIDS, BSDINFO (136), SHORTBSDINFO (64), PIDUNIQIDENTIFIERINFO (56),
        //    BSDINFOWITHUNIQID (192), PIDCOALITIONINFO (40), llamada inválida -> EINVAL (22)
        let (est, cf) = bsd_raw(336, 1, 1, 0, 0, 0, 0);
        if cf || est < 64 {
            fail(12, b"proc_info listpids est");
        }
        let mut pids = [0i32; 64];
        let (nbytes, cf) = bsd_raw(336, 1, 1, 0, 0, pids.as_mut_ptr() as u64, 256);
        if cf || nbytes < 4 || !pids[..(nbytes as usize / 4)].contains(&(pid as i32)) {
            fail(13, b"proc_info listpids self");
        }
        let mut bsdinfo = [0u8; 136];
        let (r, cf) = bsd_raw(336, 2, pid, 3, 0, bsdinfo.as_mut_ptr() as u64, 136);
        if cf || r != 136 || u32::from_le_bytes([bsdinfo[12], bsdinfo[13], bsdinfo[14], bsdinfo[15]]) != pid as u32 {
            fail(14, b"proc_info bsdinfo");
        }
        let mut shortinfo = [0u8; 64];
        let (r, cf) = bsd_raw(336, 2, pid, 13, 0, shortinfo.as_mut_ptr() as u64, 64);
        if cf || r != 64 || u32::from_le_bytes([shortinfo[0], shortinfo[1], shortinfo[2], shortinfo[3]]) != pid as u32 {
            fail(15, b"proc_info shortbsdinfo");
        }
        let mut uniq = [0u8; 56];
        let (r, cf) = bsd_raw(336, 2, pid, 17, 0, uniq.as_mut_ptr() as u64, 56);
        if cf || r != 56 || u64::from_le_bytes(uniq[16..24].try_into().unwrap()) != pid {
            fail(16, b"proc_info uniq");
        }
        let mut fulluniq = [0u8; 192];
        let (r, cf) = bsd_raw(336, 2, pid, 18, 0, fulluniq.as_mut_ptr() as u64, 192);
        if cf || r != 192 || u64::from_le_bytes(fulluniq[152..160].try_into().unwrap()) != pid {
            fail(17, b"proc_info bsdinfowithuniqid");
        }
        let mut coal = [0u64; 5];
        let (r, cf) = bsd_raw(336, 2, pid, 20, 0, coal.as_mut_ptr() as u64, 40);
        if cf || r != 40 || coal[0] != 1 || coal[1] != 1 {
            fail(18, b"proc_info coalition");
        }
        let (r, cf) = bsd_raw(336, 99, pid, 0, 0, 0, 0);
        if !cf || r != 22 {
            fail(19, b"proc_info EINVAL");
        }

        // 8. Trampas Mach base: task/thread/host_self, timebase_info, vm_allocate/protect/purgable/deallocate
        let task = mach_raw(28, 0, 0, 0, 0, 0, 0);
        let thread = mach_raw(27, 0, 0, 0, 0, 0, 0);
        let host = mach_raw(29, 0, 0, 0, 0, 0, 0);
        if task != 0x103 || thread != 0x203 || host != 0x303 {
            fail(20, b"mach self traps");
        }
        let mut tb = [0u32; 2];
        if mach_raw(89, tb.as_mut_ptr() as u64, 0, 0, 0, 0, 0) != 0 || tb != [1, 1] {
            fail(21, b"mach_timebase_info");
        }
        let mut addr = 0u64;
        if mach_raw(10, task as u64, &mut addr as *mut u64 as u64, 8192, 1, 0, 0) != 0 || addr == 0 {
            fail(22, b"mach_vm_allocate");
        }
        let mut st: i32 = 7;
        if mach_raw(11, task as u64, addr, 0, &mut st as *mut i32 as u64, 0, 0) != 0 || st != 0 {
            fail(23, b"mach_vm_purgable");
        }
        if mach_raw(14, task as u64, addr, 8192, 0, 1, 0) != 0 {
            fail(24, b"mach_vm_protect");
        }
        if mach_raw(12, task as u64, addr, 8192, 0, 0, 0) != 0 {
            fail(25, b"mach_vm_deallocate");
        }

        write_str(b"RECOVERY_RUNTIME_RUST_OK\n");
        bsd_exit(0);
    }
}
EOF
rustc --edition 2021 --target x86_64-apple-darwin --crate-type bin -C opt-level=1 \
    -C panic=abort -C linker=rust-lld -C linker-flavor=ld64.lld \
    -C link-arg=-platform_version -C link-arg=macos -C link-arg=15.0 -C link-arg=15.0 \
    -C link-arg=-arch -C link-arg=x86_64 -C link-arg=-e -C link-arg=_main \
    -C link-arg="$WORK/tools/macos/obj/libSystem.tbd" \
    -o /tmp/probe_runtime_main /tmp/probe_runtime_main.rs
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" /tmp/probe_runtime_main
rm -f /tmp/probe_runtime_main /tmp/probe_runtime_main.rs

echo "--- 3e. Comandos reales de macOS en Recovery (sw_vers, ps, ioreg) ---"
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$ROOT/usr/bin/sw_vers"
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$ROOT/bin/ps" ax | head -n 6
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$ROOT/usr/sbin/ioreg" -p IODeviceTree -d 2 | head -n 8

echo "--- 3f. Pruebas del anfitrión en Rust (test/sud y test/run_add_arrays con llvmpipe) ---"
cargo run --release --locked --manifest-path "$WORK/test/sud/Cargo.toml"
cargo test --locked --manifest-path "$WORK/test/run_add_arrays/Cargo.toml"
cargo run --release --locked --manifest-path "$WORK/test/run_add_arrays/Cargo.toml" -- "$WORK/test/add_arrays.vulkan1.2.spv"
