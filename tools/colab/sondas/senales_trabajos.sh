#!/usr/bin/env bash
# Sonda integral de señales, EINTR/SA_RESTART, bucle CPU, multihilo, SIGCHLD/SIGPIPE y control de trabajos PTY.
set -euo pipefail

echo "--- 3a. Compilar y ejecutar sondas Mach-O base (tools/macos/) ---"
bash "$WORK/tools/macos/build.sh"
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/signalprobe"
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/signaljumpprobe"
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/spawnprobe"
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$WORK/tools/macos/bin/machprobe"

echo "--- 3b. Señales externas desde Linux (probar-senales-externas.py) ---"
rm -rf /tmp/out-ext && python3 "$WORK/tools/probar-senales-externas.py" --root "$ROOT" --run "$RUN" --salida /tmp/out-ext
rm -rf /tmp/out-ext

echo "--- 3c. PTY interactivo: espera, Ctrl-C prompt, Ctrl-C foreground y Ctrl-Z/jobs/bg/fg ---"
rm -rf /tmp/out-pty1 /tmp/out-pty2 /tmp/out-pty3 /tmp/out-pty4
python3 "$WORK/tools/probar-shell-pty.py" --root "$ROOT" --run "$RUN" --salida /tmp/out-pty1
python3 "$WORK/tools/probar-shell-pty.py" --root "$ROOT" --run "$RUN" --salida /tmp/out-pty2 --ctrl-c --repeticiones 5
python3 "$WORK/tools/probar-shell-pty.py" --root "$ROOT" --run "$RUN" --salida /tmp/out-pty3 --foreground --repeticiones 3
python3 "$WORK/tools/probar-shell-pty.py" --root "$ROOT" --run "$RUN" --salida /tmp/out-pty4 --job-control
rm -rf /tmp/out-pty1 /tmp/out-pty2 /tmp/out-pty3 /tmp/out-pty4

echo "--- 3d. Sonda Mach-O avanzada: bucle CPU sin syscalls, EINTR/SA_RESTART, SIGCHLD, SIGPIPE, SA_ONSTACK, SA_RESETHAND, sigsuspend, kill(0), multihilo ---"
cat > /tmp/probe_senales_avanzado.rs <<'EOF'
#![no_std]
#![no_main]

use core::arch::asm;
use core::ffi::c_int;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicI32, AtomicU64, Ordering};

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    unsafe { bsd_exit(99) }
}

const SIG_DFL: u64 = 0;
const SA_ONSTACK: u32 = 0x0001;
const SA_RESTART: u32 = 0x0002;
const SA_RESETHAND: u32 = 0x0004;
const SA_SIGINFO: u32 = 0x0040;

const SIGHUP: i32 = 1;
const SIGPIPE: i32 = 13;
const SIGALRM: i32 = 14;
const SIGTERM: i32 = 15;
const SIGCHLD: i32 = 20;
const SIGWINCH: i32 = 28;
const SIGUSR1: i32 = 30;
const SIGUSR2: i32 = 31;

const SIG_BLOCK: u64 = 1;
const SIG_UNBLOCK: u64 = 2;
const SIG_SETMASK: u64 = 3;

#[repr(C)]
struct DarwinSigAction {
    handler: u64,
    tramp: u64,
    mask: u32,
    flags: u32,
}

#[repr(C)]
struct DarwinOldSigAction {
    handler: u64,
    mask: u32,
    flags: u32,
}

#[repr(C)]
struct DarwinItimerval {
    it_interval_sec: i64,
    it_interval_usec: i32,
    _pad0: i32,
    it_value_sec: i64,
    it_value_usec: i32,
    _pad1: i32,
}

#[repr(C)]
struct DarwinStackT {
    ss_sp: u64,
    ss_size: u64,
    ss_flags: i32,
    _pad: i32,
}

#[repr(C)]
struct DarwinPollFd {
    fd: i32,
    events: i16,
    revents: i16,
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

unsafe fn bsd_fork_raw() -> (i32, i32) {
    let pid: u64;
    let is_child: u64;
    let cf: u8;
    unsafe {
        asm!(
            "syscall",
            "setc {cf}",
            inlateout("rax") (0x0200_0000u64 | 2u64) => pid,
            out("rdx") is_child,
            cf = out(reg_byte) cf,
            out("rcx") _,
            out("r11") _,
            options(nostack),
        );
    }
    if cf != 0 {
        (-1, 0)
    } else if is_child != 0 {
        (0, 1)
    } else {
        (pid as i32, 0)
    }
}

unsafe fn bsd_pipe_raw() -> Option<(i32, i32)> {
    let rfd: u64;
    let wfd: u64;
    let cf: u8;
    unsafe {
        asm!(
            "syscall",
            "setc {cf}",
            inlateout("rax") (0x0200_0000u64 | 42u64) => rfd,
            out("rdx") wfd,
            cf = out(reg_byte) cf,
            out("rcx") _,
            out("r11") _,
            options(nostack),
        );
    }
    if cf != 0 { None } else { Some((rfd as i32, wfd as i32)) }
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

// Trampolín estilo Darwin: llama handler(signo, sip, uctx) y devuelve con sigreturn(uctx, 30, token).
#[unsafe(naked)]
extern "C" fn my_tramp() {
    core::arch::naked_asm!(
        "push r9",       // guardar token
        "push r8",       // guardar uctx
        "sub rsp, 8",    // alinear pila a 16 antes de call
        "mov rax, rdi",  // handler
        "mov rdi, rdx",  // arg0 = signo
        "mov rsi, rcx",  // arg1 = sip
        "mov rdx, r8",   // arg2 = uctx
        "call rax",
        "add rsp, 8",
        "pop rdi",       // uctx
        "pop rdx",       // token
        "mov esi, 30",   // UC_FLAVOR
        "mov eax, 0x020000b8", // SYS_sigreturn (184)
        "syscall",
        "ud2",
    );
}

static ALRM_COUNT: AtomicI32 = AtomicI32::new(0);
static CHLD_COUNT: AtomicI32 = AtomicI32::new(0);
static PIPE_COUNT: AtomicI32 = AtomicI32::new(0);
static CROSS_SUM: AtomicI32 = AtomicI32::new(0);
static ALT_SP_SEEN: AtomicU64 = AtomicU64::new(0);
static MISC_MASK: AtomicI32 = AtomicI32::new(0);
static SUSPEND_GOT: AtomicI32 = AtomicI32::new(0);
static RESET_COUNT: AtomicI32 = AtomicI32::new(0);
static PGRP_GOT: AtomicI32 = AtomicI32::new(0);
static MY_PID: AtomicI32 = AtomicI32::new(0);

extern "C" fn h_alrm(_s: i32, _si: u64, _uc: u64) {
    ALRM_COUNT.fetch_add(1, Ordering::SeqCst);
}
extern "C" fn h_chld(_s: i32, _si: u64, _uc: u64) {
    CHLD_COUNT.fetch_add(1, Ordering::SeqCst);
}
extern "C" fn h_pipe(_s: i32, _si: u64, _uc: u64) {
    PIPE_COUNT.fetch_add(1, Ordering::SeqCst);
}
extern "C" fn h_cross_usr1(_s: i32, _si: u64, _uc: u64) {
    CROSS_SUM.fetch_add(1, Ordering::SeqCst);
    unsafe {
        let _ = bsd_raw(37, MY_PID.load(Ordering::SeqCst) as u64, SIGUSR2 as u64, 0, 0, 0, 0);
    }
}
extern "C" fn h_cross_usr2(_s: i32, _si: u64, _uc: u64) {
    CROSS_SUM.fetch_add(10, Ordering::SeqCst);
}
extern "C" fn h_altstack(_s: i32, _si: u64, _uc: u64) {
    let local: u64 = 0x1234;
    ALT_SP_SEEN.store(&local as *const u64 as u64, Ordering::SeqCst);
}
extern "C" fn h_misc(s: i32, _si: u64, _uc: u64) {
    MISC_MASK.fetch_or(1 << s, Ordering::SeqCst);
}
extern "C" fn h_suspend(s: i32, _si: u64, _uc: u64) {
    SUSPEND_GOT.store(s, Ordering::SeqCst);
}
extern "C" fn h_reset(_s: i32, _si: u64, _uc: u64) {
    RESET_COUNT.fetch_add(1, Ordering::SeqCst);
}
extern "C" fn h_pgrp(_s: i32, _si: u64, _uc: u64) {
    PGRP_GOT.fetch_add(1, Ordering::SeqCst);
}

static mut ALT_BUF: [u8; 32768] = [0u8; 32768];

unsafe fn install(sig: i32, handler: extern "C" fn(i32, u64, u64), flags: u32) {
    let act = DarwinSigAction {
        handler: handler as usize as u64,
        tramp: my_tramp as usize as u64,
        mask: 0,
        flags: flags | SA_SIGINFO,
    };
    let (r, cf) = unsafe { bsd_raw(46, sig as u64, &act as *const DarwinSigAction as u64, 0, 0, 0, 0) };
    if cf || r != 0 {
        fail(10 + sig, b"sigaction install");
    }
}

unsafe fn set_itimer_ms(ms: i32) {
    let tv = DarwinItimerval {
        it_interval_sec: 0,
        it_interval_usec: 0,
        _pad0: 0,
        it_value_sec: (ms / 1000) as i64,
        it_value_usec: (ms % 1000) * 1000,
        _pad1: 0,
    };
    let (r, cf) = unsafe { bsd_raw(83, 0, &tv as *const DarwinItimerval as u64, 0, 0, 0, 0) };
    if cf || r != 0 {
        fail(50, b"setitimer");
    }
}

#[no_mangle]
pub extern "C" fn main() -> c_int {
    unsafe {
        let (pid, _) = bsd_raw(20, 0, 0, 0, 0, 0, 0);
        MY_PID.store(pid as i32, Ordering::SeqCst);

        // 1. Señales cruzadas USR1 -> USR2 en el emulador (sin el bug de Bash 3.2)
        install(SIGUSR1, h_cross_usr1, 0);
        install(SIGUSR2, h_cross_usr2, 0);
        let (_, cf) = bsd_raw(37, pid, SIGUSR1 as u64, 0, 0, 0, 0);
        if cf || CROSS_SUM.load(Ordering::SeqCst) != 11 {
            fail(1, b"crossed USR1->USR2");
        }

        // 2. Bucle CPU puro (CERO syscalls) interrumpido asíncronamente por SIGALRM!
        install(SIGALRM, h_alrm, 0);
        ALRM_COUNT.store(0, Ordering::SeqCst);
        set_itimer_ms(40);
        let mut spins: u64 = 0;
        while ALRM_COUNT.load(Ordering::SeqCst) == 0 {
            spins = spins.wrapping_add(1);
            core::hint::black_box(spins);
            if spins > 4_000_000_000 {
                fail(2, b"cpu loop not interrupted by SIGALRM");
            }
        }

        // 3. EINTR sin SA_RESTART en read() bloqueante
        let (rfd, wfd) = bsd_pipe_raw().unwrap_or_else(|| fail(3, b"pipe"));
        install(SIGALRM, h_alrm, 0); // sin SA_RESTART
        ALRM_COUNT.store(0, Ordering::SeqCst);
        set_itimer_ms(40);
        let mut byte = [0u8; 1];
        let (r, cf) = bsd_raw(3, rfd as u64, byte.as_mut_ptr() as u64, 1, 0, 0, 0);
        if !cf || r != 4 || ALRM_COUNT.load(Ordering::SeqCst) != 1 {
            fail(4, b"read EINTR without SA_RESTART");
        }

        // 4. SA_RESTART en read() bloqueante: un hijo dispara SIGALRM y luego escribe un byte -> read debe reiniciarse y devolver 1!
        install(SIGALRM, h_alrm, SA_RESTART);
        ALRM_COUNT.store(0, Ordering::SeqCst);
        let (cpid, is_child) = bsd_fork_raw();
        if cpid < 0 {
            fail(5, b"fork restart");
        }
        if is_child != 0 {
            // Hijo: esperar 30ms con poll(0), enviar SIGALRM al padre, esperar 30ms, escribir 'Z' en pipe y salir.
            let _ = bsd_raw(230, 0, 0, 30, 0, 0, 0);
            let _ = bsd_raw(37, pid, SIGALRM as u64, 0, 0, 0, 0);
            let _ = bsd_raw(230, 0, 0, 30, 0, 0, 0);
            let z = b"Z";
            let _ = bsd_raw(4, wfd as u64, z.as_ptr() as u64, 1, 0, 0, 0);
            bsd_exit(0);
        }
        let (r, cf) = bsd_raw(3, rfd as u64, byte.as_mut_ptr() as u64, 1, 0, 0, 0);
        if cf || r != 1 || byte[0] != b'Z' || ALRM_COUNT.load(Ordering::SeqCst) < 1 {
            fail(6, b"read SA_RESTART");
        }
        let mut wst: i32 = 0;
        let _ = bsd_raw(7, cpid as u64, &mut wst as *mut i32 as u64, 0, 0, 0, 0);

        // 5. poll() NUNCA se reinicia aunque el manejador tenga SA_RESTART -> debe devolver EINTR (4)
        ALRM_COUNT.store(0, Ordering::SeqCst);
        set_itimer_ms(40);
        let mut pfd = DarwinPollFd { fd: rfd, events: 1, revents: 0 };
        let (r, cf) = bsd_raw(230, &mut pfd as *mut DarwinPollFd as u64, 1, 2000, 0, 0, 0);
        if !cf || r != 4 || ALRM_COUNT.load(Ordering::SeqCst) != 1 {
            fail(7, b"poll must return EINTR even with SA_RESTART");
        }
        let _ = bsd_raw(6, rfd as u64, 0, 0, 0, 0, 0);
        let _ = bsd_raw(6, wfd as u64, 0, 0, 0, 0, 0);

        // 6. SIGCHLD asíncrono al terminar un hijo
        install(SIGCHLD, h_chld, SA_RESTART);
        CHLD_COUNT.store(0, Ordering::SeqCst);
        let (cpid2, is_child2) = bsd_fork_raw();
        if cpid2 < 0 {
            fail(8, b"fork chld");
        }
        if is_child2 != 0 {
            bsd_exit(7);
        }
        // Esperar al hijo; el SIGCHLD debe entregarse y wait4(SA_RESTART) recogerlo.
        let mut wst2: i32 = 0;
        let (wr, cf) = bsd_raw(7, cpid2 as u64, &mut wst2 as *mut i32 as u64, 0, 0, 0, 0);
        if cf || wr != cpid2 as u64 || ((wst2 >> 8) & 0xff) != 7 {
            fail(9, b"wait4 after SIGCHLD");
        }
        // Dar un respiro corto si SIGCHLD llegó justo en paralelo al wait4
        if CHLD_COUNT.load(Ordering::SeqCst) == 0 {
            let _ = bsd_raw(230, 0, 0, 20, 0, 0, 0);
        }
        if CHLD_COUNT.load(Ordering::SeqCst) < 1 {
            fail(10, b"SIGCHLD handler not delivered");
        }

        // 7. SIGPIPE al invitado al escribir en tubería cerrada
        install(SIGPIPE, h_pipe, 0);
        PIPE_COUNT.store(0, Ordering::SeqCst);
        let (pr, pw) = bsd_pipe_raw().unwrap_or_else(|| fail(11, b"pipe2"));
        let _ = bsd_raw(6, pr as u64, 0, 0, 0, 0, 0);
        let (r, cf) = bsd_raw(4, pw as u64, b"x".as_ptr() as u64, 1, 0, 0, 0);
        let _ = bsd_raw(6, pw as u64, 0, 0, 0, 0, 0);
        if !cf || r != 32 || PIPE_COUNT.load(Ordering::SeqCst) != 1 {
            fail(12, b"SIGPIPE delivery + EPIPE");
        }

        // 8. SA_ONSTACK: el manejador corre sobre la pila alterna
        let alt_base = core::ptr::addr_of_mut!(ALT_BUF) as u64;
        let ss = DarwinStackT { ss_sp: alt_base, ss_size: 32768, ss_flags: 0, _pad: 0 };
        let (r, cf) = bsd_raw(53, &ss as *const DarwinStackT as u64, 0, 0, 0, 0, 0);
        if cf || r != 0 {
            fail(13, b"sigaltstack");
        }
        install(SIGUSR1, h_altstack, SA_ONSTACK);
        ALT_SP_SEEN.store(0, Ordering::SeqCst);
        let _ = bsd_raw(37, pid, SIGUSR1 as u64, 0, 0, 0, 0);
        let seen = ALT_SP_SEEN.load(Ordering::SeqCst);
        if seen < alt_base || seen >= alt_base + 32768 {
            fail(14, b"SA_ONSTACK not used");
        }

        // 9. SA_RESETHAND: corre una vez y vuelve a SIG_DFL
        install(SIGUSR2, h_reset, SA_RESETHAND);
        RESET_COUNT.store(0, Ordering::SeqCst);
        let _ = bsd_raw(37, pid, SIGUSR2 as u64, 0, 0, 0, 0);
        let mut old = DarwinOldSigAction { handler: 99, mask: 0, flags: 0 };
        let _ = bsd_raw(46, SIGUSR2 as u64, 0, &mut old as *mut DarwinOldSigAction as u64, 0, 0, 0);
        if RESET_COUNT.load(Ordering::SeqCst) != 1 || old.handler != SIG_DFL {
            fail(15, b"SA_RESETHAND");
        }

        // 10. Otras señales de terminal/sesión: SIGHUP, SIGTERM, SIGWINCH
        install(SIGHUP, h_misc, 0);
        install(SIGTERM, h_misc, 0);
        install(SIGWINCH, h_misc, 0);
        let _ = bsd_raw(37, pid, SIGHUP as u64, 0, 0, 0, 0);
        let _ = bsd_raw(37, pid, SIGTERM as u64, 0, 0, 0, 0);
        let _ = bsd_raw(37, pid, SIGWINCH as u64, 0, 0, 0, 0);
        let expected_misc = (1 << SIGHUP) | (1 << SIGTERM) | (1 << SIGWINCH);
        if MISC_MASK.load(Ordering::SeqCst) != expected_misc {
            fail(16, b"SIGHUP/SIGTERM/SIGWINCH");
        }

        // 11. sigsuspend(mask): bloquea USR1, la encola, sigsuspend(0) la desbloquea y restaura la máscara
        install(SIGUSR1, h_suspend, 0);
        let mut block_usr1: u32 = 1u32 << (SIGUSR1 - 1);
        let _ = bsd_raw(48, SIG_BLOCK, &block_usr1 as *const u32 as u64, 0, 0, 0, 0);
        let _ = bsd_raw(37, pid, SIGUSR1 as u64, 0, 0, 0, 0);
        if SUSPEND_GOT.load(Ordering::SeqCst) != 0 {
            fail(17, b"USR1 delivered while blocked");
        }
        let (r, cf) = bsd_raw(111, 0, 0, 0, 0, 0, 0); // sigsuspend(0)
        if !cf || r != 4 || SUSPEND_GOT.load(Ordering::SeqCst) != SIGUSR1 {
            fail(18, b"sigsuspend delivery");
        }
        // Comprobar que la máscara original (USR1 bloqueada) fue restaurada tras sigreturn!
        let mut cur_mask: u32 = 0;
        let _ = bsd_raw(48, SIG_SETMASK, 0, &mut cur_mask as *mut u32 as u64, 0, 0, 0);
        if (cur_mask & block_usr1) == 0 {
            fail(19, b"sigsuspend did not restore original mask");
        }
        let _ = bsd_raw(48, SIG_UNBLOCK, &block_usr1 as *const u32 as u64, 0, 0, 0, 0);

        // 12. kill(0, SIGUSR1) al grupo de procesos PROPIO (aislado con setpgid(0, 0)) con manejador instalado
        let _ = bsd_raw(82, 0, 0, 0, 0, 0, 0); // setpgid(0, 0)
        install(SIGUSR1, h_pgrp, 0);
        PGRP_GOT.store(0, Ordering::SeqCst);
        let (r, cf) = bsd_raw(37, 0, SIGUSR1 as u64, 0, 0, 0, 0);
        if cf || r != 0 || PGRP_GOT.load(Ordering::SeqCst) < 1 {
            fail(20, b"kill(0, SIGUSR1) process group");
        }

        // 13. pthread_kill(0, SIGUSR1) con manejador instalado (antes devolvía ENOTSUP)
        PGRP_GOT.store(0, Ordering::SeqCst);
        let (r, cf) = bsd_raw(328, 0, SIGUSR1 as u64, 0, 0, 0, 0);
        if cf || r != 0 || PGRP_GOT.load(Ordering::SeqCst) != 1 {
            fail(21, b"pthread_kill(0, SIGUSR1)");
        }

        // 14. pselect(0, ..., &tmp_mask=0) desbloquea temporalmente una señal pendiente y restaura la máscara
        install(SIGUSR1, h_suspend, 0);
        SUSPEND_GOT.store(0, Ordering::SeqCst);
        let _ = bsd_raw(48, SIG_BLOCK, &block_usr1 as *const u32 as u64, 0, 0, 0, 0);
        let _ = bsd_raw(37, pid, SIGUSR1 as u64, 0, 0, 0, 0);
        let zero_mask: u32 = 0;
        let ts = [0i64, 10_000_000i64]; // 10ms
        let (r, cf) = bsd_raw(394, 0, 0, 0, 0, ts.as_ptr() as u64, &zero_mask as *const u32 as u64);
        if !cf || r != 4 || SUSPEND_GOT.load(Ordering::SeqCst) != SIGUSR1 {
            fail(22, b"pselect temp sigmask delivery");
        }
        cur_mask = 0;
        let _ = bsd_raw(48, SIG_SETMASK, 0, &mut cur_mask as *mut u32 as u64, 0, 0, 0);
        if (cur_mask & block_usr1) == 0 {
            fail(23, b"pselect did not restore original mask");
        }
        let _ = bsd_raw(48, SIG_UNBLOCK, &block_usr1 as *const u32 as u64, 0, 0, 0, 0);

        // 15. fork + setsid() + getsid()
        let (spid, is_sc) = bsd_fork_raw();
        if spid < 0 {
            fail(24, b"fork setsid");
        }
        if is_sc != 0 {
            let (sid, cf) = bsd_raw(147, 0, 0, 0, 0, 0, 0); // setsid()
            if cf || sid == 0 {
                bsd_exit(2);
            }
            let (gsid, cf2) = bsd_raw(310, 0, 0, 0, 0, 0, 0); // getsid(0)
            if cf2 || gsid != sid {
                bsd_exit(3);
            }
            bsd_exit(0);
        }
        let mut wst3: i32 = 0;
        let (wr3, cf3) = bsd_raw(7, spid as u64, &mut wst3 as *mut i32 as u64, 0, 0, 0, 0);
        if cf3 || wr3 != spid as u64 || wst3 != 0 {
            fail(25, b"setsid child failed");
        }

        write_str(b"RECOVERY_SENALES_TRABAJOS_OK\n");
        bsd_exit(0);
    }
}
EOF
rustc --edition 2021 --target x86_64-apple-darwin --crate-type bin -C opt-level=1 \
    -C panic=abort -C linker=rust-lld -C linker-flavor=ld64.lld \
    -C link-arg=-platform_version -C link-arg=macos -C link-arg=15.0 -C link-arg=15.0 \
    -C link-arg=-arch -C link-arg=x86_64 -C link-arg=-e -C link-arg=_main \
    -C link-arg="$WORK/tools/macos/obj/libSystem.tbd" \
    -o /tmp/probe_senales_avanzado /tmp/probe_senales_avanzado.rs
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" setsid "$RUN" "$DYLD_CACHE" "$DYLD" /tmp/probe_senales_avanzado
rm -f /tmp/probe_senales_avanzado /tmp/probe_senales_avanzado.rs

echo "--- 3e. Pruebas extra en Bash de Recovery (SIGHUP/SIGTERM/SIGPIPE/jobs/pipelines) ---"
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$GUEST_BASH" --noprofile --norc -c \
    'trap "printf HUP_OK" HUP; kill -HUP $$' | grep -q HUP_OK
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$GUEST_BASH" --noprofile --norc -c \
    'trap "printf TERM_OK" TERM; kill -TERM $$' | grep -q TERM_OK
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$GUEST_BASH" --noprofile --norc -c \
    'set -m; /bin/sleep 0.1 & /bin/sleep 0.1 & wait; printf JOBS_BG_OK' | grep -q JOBS_BG_OK
# Herencia de SIG_IGN tras execve (POSIX) y pipeline largo
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$GUEST_BASH" --noprofile --norc -c \
    'trap "" USR1; /bin/bash --noprofile --norc -c "kill -USR1 \$\$; printf IGN_HEREDADO_OK"' | grep -q IGN_HEREDADO_OK
TAHOE_ROOT="$ROOT" TAHOE_CACHE_DIR="$CACHE_DIR" "$RUN" "$DYLD_CACHE" "$DYLD" "$GUEST_BASH" --noprofile --norc -c \
    'printf "hola mundo\n" | /usr/bin/tr a-z A-Z | /usr/bin/sed "s/MUNDO/TAHOE/" | /bin/cat' | grep -q "HOLA TAHOE"
echo "BASH_SENALES_EXTRA_OK"
