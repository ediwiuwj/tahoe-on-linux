//! Prueba invitada Mach-O de máscaras de señales y `siginfo_t` (reemplazo de `signalprobe.c`).
//!
//! Declaraciones ABI Darwin LP64 sin SDK ni encabezados de Apple; solo prueba de regresión.
#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use core::panic::PanicInfo;
use core::ptr;
use core::sync::atomic::{AtomicI32, Ordering};

type SigsetT = c_uint;

#[repr(C)]
struct SigactionD {
    handler: extern "C" fn(c_int, *const c_void, *const c_void),
    mask: SigsetT,
    flags: c_int,
}

extern "C" {
    fn sigaction(sig: c_int, act: *const SigactionD, oact: *mut SigactionD) -> c_int;
    fn sigprocmask(how: c_int, set: *const SigsetT, oset: *mut SigsetT) -> c_int;
    fn sigpending(set: *mut SigsetT) -> c_int;
    fn kill(pid: c_int, sig: c_int) -> c_int;
    fn getpid() -> c_int;
    fn printf(fmt: *const c_char, ...) -> c_int;
    fn write(fd: c_int, buf: *const c_void, n: c_ulong) -> isize;
    fn abort() -> !;
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    // SAFETY: `abort` de `libSystem` termina el proceso.
    unsafe { abort() }
}

static UNO: AtomicI32 = AtomicI32::new(0);
static DOS: AtomicI32 = AtomicI32::new(0);
static FALLO_INFO: AtomicI32 = AtomicI32::new(0);
static CRUZAR: AtomicI32 = AtomicI32::new(0);
static EXTERNA_INT: AtomicI32 = AtomicI32::new(0);

static PID_ESPERADO: AtomicI32 = AtomicI32::new(0);
static UID_ESPERADO: AtomicI32 = AtomicI32::new(0);
static PID_OBSERVADO: AtomicI32 = AtomicI32::new(0);
static UID_OBSERVADO: AtomicI32 = AtomicI32::new(0);
static CODIGO_OBSERVADO: AtomicI32 = AtomicI32::new(0);

/// Convierte una cadena ASCII decimal terminada en NUL a `c_int`.
///
/// # Safety
/// `s` debe apuntar a una cadena C válida terminada en NUL.
unsafe fn decimal(mut s: *const c_char) -> c_int {
    let mut n: c_int = 0;
    loop {
        // SAFETY: `s` proviene de `argv` NUL-terminado.
        let ch = unsafe { *s as u8 };
        if !ch.is_ascii_digit() {
            break;
        }
        n = n * 10 + c_int::from(ch - b'0');
        // SAFETY: avanzamos dentro de la cadena C válida.
        s = unsafe { s.add(1) };
    }
    n
}

extern "C" fn recibir(signo: c_int, info: *const c_void, contexto: *const c_void) {
    if info.is_null() || contexto.is_null() {
        FALLO_INFO.store(1, Ordering::SeqCst);
        return;
    }
    let campos = info.cast::<c_int>();
    // SAFETY: `siginfo_t` de Darwin tiene `si_signo` [0], `si_code` [2], `si_pid` [3], `si_uid` [4].
    let (si_signo, si_code, si_pid, si_uid) = unsafe { (*campos, *campos.add(2), *campos.add(3), *campos.add(4)) };
    if si_signo != signo {
        FALLO_INFO.store(1, Ordering::SeqCst);
        return;
    }
    if signo == 2 {
        CODIGO_OBSERVADO.store(si_code, Ordering::SeqCst);
        PID_OBSERVADO.store(si_pid, Ordering::SeqCst);
        UID_OBSERVADO.store(si_uid, Ordering::SeqCst);
        if si_code != 0x10001
            || si_pid != PID_ESPERADO.load(Ordering::SeqCst)
            || si_uid != UID_ESPERADO.load(Ordering::SeqCst)
        {
            FALLO_INFO.store(1, Ordering::SeqCst);
        }
        EXTERNA_INT.fetch_add(1, Ordering::SeqCst);
    } else if si_code != 0x10001 {
        FALLO_INFO.store(1, Ordering::SeqCst);
    }
    if signo == 30 {
        UNO.fetch_add(1, Ordering::SeqCst);
        if CRUZAR.load(Ordering::SeqCst) != 0 {
            // SAFETY: `getpid` y `kill` son async-signal-safe.
            if unsafe { kill(getpid(), 31) } != 0 {
                FALLO_INFO.store(1, Ordering::SeqCst);
            }
        }
    } else if signo == 31 {
        DOS.fetch_add(1, Ordering::SeqCst);
    } else if signo != 2 {
        FALLO_INFO.store(1, Ordering::SeqCst);
    }
}

macro_rules! exigir {
    ($cond:expr) => {
        if !($cond) {
            printf(c"FALLO linea %u\n".as_ptr(), line!());
            return 1;
        }
    };
}

/// Punto de entrada Mach-O: modo `e <pid> <uid>` (SIGINT externa) o prueba de máscaras/siginfo.
///
/// # Safety
/// `argv` es entregado por el cargador Mach-O con al menos `argc` cadenas C válidas.
// SAFETY: símbolo `main` estándar de Mach-O.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn main(argc: c_int, argv: *const *const c_char) -> c_int {
    if argc > 1 {
        // SAFETY: `argc > 1` garantiza que `argv[1]` existe y es una cadena C válida.
        let arg1 = unsafe { *argv.add(1) };
        if !arg1.is_null() && unsafe { *arg1 as u8 } == b'e' {
            if argc < 4 {
                return 9;
            }
            // SAFETY: `argc >= 4` garantiza `argv[2]` y `argv[3]`.
            unsafe {
                PID_ESPERADO.store(decimal(*argv.add(2)), Ordering::SeqCst);
                UID_ESPERADO.store(decimal(*argv.add(3)), Ordering::SeqCst);
            }
            let int_action = SigactionD { handler: recibir, mask: 0, flags: 0x40 };
            // SAFETY: `int_action` es válido; `oact` nulo es admitido por `sigaction`.
            if unsafe { sigaction(2, &int_action, ptr::null_mut()) } != 0 {
                return 10;
            }
            // SAFETY: búfer estático de 13 bytes.
            if unsafe { write(1, b"SIGINT_LISTA\n".as_ptr().cast(), 13) } != 13 {
                return 13;
            }
            for _ in 0..1_000_000 {
                if EXTERNA_INT.load(Ordering::SeqCst) != 0 {
                    break;
                }
                // SAFETY: `kill(getpid(), 0)` no envía señal y permite entregar pendientes.
                if unsafe { kill(getpid(), 0) } != 0 {
                    return 11;
                }
            }
            let got = EXTERNA_INT.load(Ordering::SeqCst);
            let fail = FALLO_INFO.load(Ordering::SeqCst);
            if got != 1 || fail != 0 {
                // SAFETY: formato literal con argumentos `c_int` coincidentes.
                unsafe {
                    printf(
                        c"SIGINT_DBG got=%d fail=%d pid=%d/%d uid=%d/%d code=%x\n".as_ptr(),
                        got,
                        fail,
                        PID_OBSERVADO.load(Ordering::SeqCst),
                        PID_ESPERADO.load(Ordering::SeqCst),
                        UID_OBSERVADO.load(Ordering::SeqCst),
                        UID_ESPERADO.load(Ordering::SeqCst),
                        CODIGO_OBSERVADO.load(Ordering::SeqCst),
                    );
                }
                return 12;
            }
            // SAFETY: literal C válido.
            unsafe { printf(c"SIGINT_EXTERNA_INFO_OK\n".as_ptr()) };
            return 0;
        }
    }

    let action = SigactionD { handler: recibir, mask: 0, flags: 0x40 };
    // SAFETY: `action` y las máscaras locales son punteros válidos en la pila.
    unsafe {
        exigir!(sigaction(30, &action, ptr::null_mut()) == 0);
        exigir!(sigaction(31, &action, ptr::null_mut()) == 0);
        let bloqueadas: SigsetT = (1u32 << 29) | (1u32 << 30);
        let mut original: SigsetT = 0;
        let mut pendientes: SigsetT = 0;
        exigir!(sigprocmask(1, &bloqueadas, &mut original) == 0);
        exigir!(kill(getpid(), 30) == 0);
        exigir!(kill(getpid(), 31) == 0);
        exigir!(UNO.load(Ordering::SeqCst) == 0 && DOS.load(Ordering::SeqCst) == 0);
        exigir!(sigpending(&mut pendientes) == 0);
        exigir!((pendientes & bloqueadas) == bloqueadas);
        let mut bit: SigsetT = 1u32 << 30;
        exigir!(sigprocmask(2, &bit, ptr::null_mut()) == 0);
        exigir!(UNO.load(Ordering::SeqCst) == 0 && DOS.load(Ordering::SeqCst) == 1);
        exigir!(sigpending(&mut pendientes) == 0);
        exigir!((pendientes & bloqueadas) == (1u32 << 29));
        bit = 1u32 << 29;
        exigir!(sigprocmask(2, &bit, ptr::null_mut()) == 0);
        exigir!(UNO.load(Ordering::SeqCst) == 1 && DOS.load(Ordering::SeqCst) == 1 && FALLO_INFO.load(Ordering::SeqCst) == 0);
        exigir!(sigpending(&mut pendientes) == 0);
        exigir!((pendientes & bloqueadas) == 0);
        exigir!(sigprocmask(3, &original, ptr::null_mut()) == 0);
        CRUZAR.store(1, Ordering::SeqCst);
        exigir!(kill(getpid(), 30) == 0);
        exigir!(UNO.load(Ordering::SeqCst) == 2 && DOS.load(Ordering::SeqCst) == 2 && FALLO_INFO.load(Ordering::SeqCst) == 0);
        printf(c"SENALES_MASCARAS_SIGINFO_OK\n".as_ptr());
    }
    0
}
