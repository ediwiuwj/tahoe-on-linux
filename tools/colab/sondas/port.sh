
cat > /tmp/check_port_abi.c << "EOF"
#define _GNU_SOURCE
#include <stddef.h>
#include <stdint.h>
#include <errno.h>
#include <fcntl.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/mman.h>
#include <sys/timerfd.h>
#include <sys/syscall.h>
#include <pthread.h>
#include <stdio.h>

_Static_assert(sizeof(struct sockaddr_un) == 110 && offsetof(struct sockaddr_un, sun_path) == 2, "sockaddr_un");
_Static_assert(sizeof(struct itimerspec) == 32, "itimerspec");
_Static_assert(sizeof(pthread_t) == sizeof(unsigned long), "pthread_t");
_Static_assert(sizeof(pthread_key_t) == 4, "pthread_key_t");
_Static_assert(AF_UNIX == 1 && SOCK_DGRAM == 2 && SOCK_NONBLOCK == 04000 && SOCK_CLOEXEC == 02000000, "socket");
_Static_assert(MSG_DONTWAIT == 0x40, "MSG_DONTWAIT");
_Static_assert(MAP_SHARED == 1 && MAP_PRIVATE == 2 && MAP_FIXED == 0x10 && MAP_ANONYMOUS == 0x20, "mmap");
_Static_assert(TFD_CLOEXEC == 02000000 && TFD_TIMER_ABSTIME == 1, "timerfd");
_Static_assert(SYS_gettid == 186 && SYS_getdents64 == 217, "syscalls");
_Static_assert(EINTR == 4 && ESRCH == 3 && ETIMEDOUT == 110 && EOWNERDEAD == 130, "errno");
int main(void) { puts("PORT_ABI_OK"); return 0; }
EOF
cc -O2 /tmp/check_port_abi.c -o /tmp/check_port_abi && /tmp/check_port_abi

echo "--- Build & run Rust Mach-O probes in Recovery ---"
bash "$WORK/tools/macos/build.sh"
TAHOE_ROOT="$ROOT" TAHOE_LOGFILE=/tmp/port_machprobe.log timeout 25 "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/machprobe"
TAHOE_ROOT="$ROOT" TAHOE_LOGFILE=/tmp/port_spawnprobe.log timeout 25 "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/spawnprobe"
TAHOE_ROOT="$ROOT" TAHOE_LOGFILE=/tmp/port_ps.log timeout 25 "$RUN" "$DYLD_CACHE" "$DYLD" "$ROOT/bin/ps" ax | head -n 8
TAHOE_ROOT="$ROOT" TAHOE_LOGFILE=/tmp/port_swvers.log timeout 25 "$RUN" "$DYLD_CACHE" "$DYLD" "$ROOT/usr/bin/sw_vers"

echo "--- Extra Mach port traps probe (construct/guard/attrs/notify/mk_timer/task_for_pid) ---"
cat > /tmp/port_extra.rs << "RUST"
#![no_std]
#![no_main]
use core::arch::asm;
use core::panic::PanicInfo;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! { unsafe { _exit(99) } }

extern "C" {
    fn write(fd: i32, buf: *const u8, len: usize) -> isize;
    fn _exit(code: i32) -> !;
    fn getpid() -> i32;
}

unsafe fn mach_trap(nr: i64, a0: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64) -> i64 {
    let ret: i64;
    let num = (0x1000000i64 | nr) as u64;
    asm!(
        "syscall",
        in("rax") num,
        in("rdi") a0,
        in("rsi") a1,
        in("rdx") a2,
        in("r10") a3,
        in("r8") a4,
        in("r9") a5,
        lateout("rax") ret,
        lateout("rcx") _,
        lateout("r11") _,
    );
    ret
}

fn fail(msg: &[u8]) -> ! {
    unsafe { write(2, msg.as_ptr(), msg.len()); _exit(1); }
}

#[no_mangle]
pub extern "C" fn main() -> i32 {
    unsafe {
        // 1. mach_port_construct_trap(0x103, &opts{MPO_CONTEXT_AS_GUARD|MPO_QLIMIT, qlimit=7}, guard=0xCAFE, &p)
        let opts: [u32; 6] = [0x1 | 0x2, 7, 0, 0, 0, 0];
        let mut p: u32 = 0;
        let kr = mach_trap(24, 0x103, opts.as_ptr() as u64, 0xCAFE, &mut p as *mut u32 as u64, 0, 0);
        if kr != 0 || p == 0 { fail(b"FAIL construct\n"); }

        // 2. mach_port_get_attributes_trap(0x103, p, LIMITS_INFO=1, &out, &cnt)
        let mut out = [0u32; 17];
        let mut cnt: u32 = 17;
        if mach_trap(40, 0x103, p as u64, 1, out.as_mut_ptr() as u64, &mut cnt as *mut u32 as u64, 0) != 0
            || cnt != 1 || out[0] != 7 { fail(b"FAIL attrs limits\n"); }

        // 3. GUARD_INFO=8
        cnt = 17;
        if mach_trap(40, 0x103, p as u64, 8, out.as_mut_ptr() as u64, &mut cnt as *mut u32 as u64, 0) != 0
            || cnt != 2 || out[0] != 0xCAFE || out[1] != 0 { fail(b"FAIL attrs guard\n"); }

        // 4. mach_port_unguard_trap wrong guard -> error (4), right guard -> 0
        if mach_trap(42, 0x103, p as u64, 0xDEAD, 0, 0, 0) != 4 { fail(b"FAIL unguard wrong\n"); }
        if mach_trap(42, 0x103, p as u64, 0xCAFE, 0, 0, 0) != 0 { fail(b"FAIL unguard right\n"); }

        // 5. mach_port_type_trap: valid port -> SEND|RECEIVE (0x30000), invalid -> KERN_INVALID_NAME (15)
        let mut ptype: u32 = 0;
        if mach_trap(76, 0x103, p as u64, &mut ptype as *mut u32 as u64, 0, 0, 0) != 0 || ptype != 0x30000 {
            fail(b"FAIL type valid\n");
        }
        if mach_trap(76, 0x103, 0x999903, &mut ptype as *mut u32 as u64, 0, 0, 0) != 15 {
            fail(b"FAIL type invalid\n");
        }

        // 6. port set allocate + insert_member + extract_member + destruct
        let mut pset: u32 = 0;
        if mach_trap(16, 0x103, 3, &mut pset as *mut u32 as u64, 0, 0, 0) != 0 || pset == 0 {
            fail(b"FAIL alloc pset\n");
        }
        if mach_trap(22, 0x103, p as u64, pset as u64, 0, 0, 0) != 0 { fail(b"FAIL insert_member\n"); }
        // duplicate insert -> KERN_INVALID_RIGHT (17)
        if mach_trap(22, 0x103, p as u64, pset as u64, 0, 0, 0) != 17 { fail(b"FAIL dup insert\n"); }
        if mach_trap(23, 0x103, p as u64, pset as u64, 0, 0, 0) != 0 { fail(b"FAIL extract_member\n"); }

        // 7. task_for_pid(self) -> 0x103, pid_for_task(0x103) -> getpid(), task_for_pid(999999) -> 5
        let mut tport: u32 = 0;
        let me = getpid();
        if mach_trap(45, 0x103, me as u64, &mut tport as *mut u32 as u64, 0, 0, 0) != 0 || tport != 0x103 {
            fail(b"FAIL task_for_pid self\n");
        }
        let mut got_pid: i32 = 0;
        if mach_trap(46, 0x103, &mut got_pid as *mut i32 as u64, 0, 0, 0, 0) != 0 || got_pid != me {
            fail(b"FAIL pid_for_task\n");
        }
        if mach_trap(45, 0x103, 999999, &mut tport as *mut u32 as u64, 0, 0, 0) != 5 {
            fail(b"FAIL task_for_pid invalid\n");
        }

        // 8. special_reply_port reuses same port; activity_id increments; mk_timer create/cancel/destroy
        let sr1 = mach_trap(50, 0, 0, 0, 0, 0, 0);
        let sr2 = mach_trap(50, 0, 0, 0, 0, 0, 0);
        if sr1 <= 0 || sr1 != sr2 { fail(b"FAIL special_reply\n"); }
        let mut act1: u64 = 0;
        let mut act2: u64 = 0;
        if mach_trap(43, 0x103, 1, &mut act1 as *mut u64 as u64, 0, 0, 0) != 0
            || mach_trap(43, 0x103, 1, &mut act2 as *mut u64 as u64, 0, 0, 0) != 0
            || act2 != act1 + 1 { fail(b"FAIL activity_id\n"); }
        let tm = mach_trap(91, 0, 0, 0, 0, 0, 0);
        if tm <= 0 { fail(b"FAIL mk_timer_create\n"); }
        let mut res: u64 = 99;
        if mach_trap(94, tm as u64, &mut res as *mut u64 as u64, 0, 0, 0, 0) != 0 { fail(b"FAIL mk_cancel\n"); }
        if mach_trap(92, tm as u64, 0, 0, 0, 0, 0) != 0 { fail(b"FAIL mk_destroy\n"); }

        // 9. destruct p & pset
        let _ = mach_trap(25, 0x103, p as u64, 0, 0, 0, 0);
        let _ = mach_trap(25, 0x103, pset as u64, 0, 0, 0, 0);

        let ok = b"RECOVERY_PORT_EXTRA_OK\n";
        write(1, ok.as_ptr(), ok.len());
        0
    }
}
RUST
RUST_LLD="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | awk "/^host:/{print \$2}")/bin/rust-lld"
MACOSX_DEPLOYMENT_TARGET=13.0 rustc --target x86_64-apple-darwin -O -C panic=abort \
    -C linker="$RUST_LLD" -C linker-flavor=ld64.lld \
    -C link-arg=-arch -C link-arg=x86_64 \
    -C link-arg=-platform_version -C link-arg=macos -C link-arg=13.0 -C link-arg=13.0 \
    -C link-arg=-L"$WORK/tools/macos/obj" -C link-arg=-lSystem -C link-arg=-e -C link-arg=_main \
    /tmp/port_extra.rs -o /tmp/port_extra
TAHOE_ROOT="$ROOT" TAHOE_LOGFILE=/tmp/port_extra.log timeout 25 "$RUN" "$DYLD_CACHE" "$DYLD" /tmp/port_extra
