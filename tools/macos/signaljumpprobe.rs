//! Regresión Mach-O de `siglongjmp` fuera del manejador de señales (reemplazo de `signaljumpprobe.c`).
//!
//! Usa búferes opacos alineados a 64 bytes (4.096 bytes) para `sigjmp_buf` de `libplatform` x86_64
//! y llama directamente a `_sigsetjmp` mediante ensamblador en línea en el mismo marco de pila
//! (evitando que el compilador asuma retorno único o mueva variables locales a registros volátiles).
#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

use core::arch::asm;
use core::cell::UnsafeCell;
use core::ffi::{c_char, c_int, c_uint, c_void};
use core::panic::PanicInfo;
use core::ptr;
use core::sync::atomic::{AtomicI32, Ordering};

#[repr(C)]
struct Action {
    handler: extern "C" fn(c_int, *const c_void, *const c_void),
    mask: c_uint,
    flags: c_int,
}

#[repr(C, align(64))]
struct JmpBuf(UnsafeCell<[u8; 4096]>);

// SAFETY: prueba monohilo; los búferes solo se acceden secuencialmente entre `main` y `recibir`.
unsafe impl Sync for JmpBuf {}

static SALTO: JmpBuf = JmpBuf(UnsafeCell::new([0u8; 4096]));
static SALTO_INTERNO: JmpBuf = JmpBuf(UnsafeCell::new([0u8; 4096]));
static VECES: AtomicI32 = AtomicI32::new(0);
static MODO: AtomicI32 = AtomicI32::new(0);
static INTERNAS: AtomicI32 = AtomicI32::new(0);
static FALLO: AtomicI32 = AtomicI32::new(0);

extern "C" {
    fn siglongjmp(buf: *mut c_void, val: c_int) -> !;
    fn sigaction(sig: c_int, act: *const Action, oact: *mut Action) -> c_int;
    fn sigprocmask(how: c_int, set: *const c_uint, oset: *mut c_uint) -> c_int;
    fn kill(pid: c_int, sig: c_int) -> c_int;
    fn getpid() -> c_int;
    fn printf(fmt: *const c_char, ...) -> c_int;
    fn abort() -> !;
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    // SAFETY: `abort` de `libSystem` termina el proceso.
    unsafe { abort() }
}

/// Invoca `_sigsetjmp(buf, 1)` directamente en el marco de pila actual.
macro_rules! llamar_sigsetjmp {
    ($buf:expr) => {{
        let ret: c_int;
        // SAFETY: `$buf` es un búfer estático alineado a 64 bytes de 4.096 bytes; el estado
        // persistente vive en `static AtomicI32` y `clobber_abi("C")` preserva la ABI SysV.
        unsafe {
            asm!(
                "call _sigsetjmp",
                in("rdi") $buf,
                in("esi") 1i32,
                lateout("eax") ret,
                clobber_abi("C"),
            );
        }
        ret
    }};
}

extern "C" fn recibir(signo: c_int, _info: *const c_void, _contexto: *const c_void) {
    if signo == 31 && MODO.load(Ordering::SeqCst) == 2 {
        INTERNAS.fetch_add(1, Ordering::SeqCst);
        // SAFETY: `SALTO_INTERNO` fue inicializado por `llamar_sigsetjmp!` en el marco exterior activo.
        unsafe { siglongjmp(SALTO_INTERNO.0.get().cast(), 9) };
    }
    if signo == 30 {
        VECES.fetch_add(1, Ordering::SeqCst);
        if MODO.load(Ordering::SeqCst) == 2 {
            let vuelta = llamar_sigsetjmp!(SALTO_INTERNO.0.get().cast::<c_void>());
            if vuelta == 0 {
                // SAFETY: `getpid` y `kill` son async-signal-safe.
                if unsafe { kill(getpid(), 31) } != 0 {
                    FALLO.store(1, Ordering::SeqCst);
                }
            } else if vuelta != 9 {
                FALLO.store(1, Ordering::SeqCst);
            }
            return;
        }
        // SAFETY: `SALTO` fue inicializado por `llamar_sigsetjmp!` en `main`.
        unsafe { siglongjmp(SALTO.0.get().cast(), 7) };
    }
}

/// Punto de entrada Mach-O: 12 saltos `siglongjmp` directos + 12 saltos anidados en handler.
// SAFETY: símbolo `main` estándar de Mach-O.
#[unsafe(no_mangle)]
pub extern "C" fn main() -> c_int {
    let a = Action { handler: recibir, mask: 0, flags: 0x40 };
    // SAFETY: `a` es un `Action` válido.
    if unsafe { sigaction(30, &a, ptr::null_mut()) } != 0 {
        return 1;
    }
    while VECES.load(Ordering::SeqCst) < 12 {
        let vuelta = llamar_sigsetjmp!(SALTO.0.get().cast::<c_void>());
        if vuelta == 0 {
            // SAFETY: `kill(getpid(), 30)` dispara `recibir` que hace `siglongjmp`.
            let error = unsafe { kill(getpid(), 30) };
            // SAFETY: literal C válido con argumentos `c_int`.
            unsafe { printf(c"SALTO_NO_REALIZADO veces=%d kill=%d\n".as_ptr(), VECES.load(Ordering::SeqCst), error) };
            return 2;
        }
        if vuelta != 7 {
            return 3;
        }
        let mut mask: c_uint = 0;
        // SAFETY: `mask` es escribible; `set` nulo consulta la máscara actual.
        if unsafe { sigprocmask(1, ptr::null(), &mut mask) } != 0 || (mask & (1u32 << 29)) != 0 {
            return 4;
        }
    }
    MODO.store(2, Ordering::SeqCst);
    // SAFETY: `a` es un `Action` válido.
    if unsafe { sigaction(31, &a, ptr::null_mut()) } != 0 {
        return 5;
    }
    let mut i: c_int = 0;
    while i < 12 {
        // SAFETY: dispara `SIGUSR1` que anida `SIGUSR2` -> `siglongjmp` interno.
        if unsafe { kill(getpid(), 30) } != 0 {
            return 6;
        }
        if FALLO.load(Ordering::SeqCst) != 0 || INTERNAS.load(Ordering::SeqCst) != i + 1 {
            return 7;
        }
        i += 1;
    }
    let v = VECES.load(Ordering::SeqCst);
    let n = INTERNAS.load(Ordering::SeqCst);
    if v != 24 {
        return 8;
    }
    // SAFETY: literal C válido con dos argumentos `c_int`.
    unsafe { printf(c"SIGLONGJMP_REPETIDO_OK veces=%d internas=%d\n".as_ptr(), v, n) };
    0
}
