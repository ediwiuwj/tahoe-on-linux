//! Núcleo de tahoe-run en Rust: las partes del «kernel» emulado que más fallaban en C se reescriben aquí, una a una
//! (ver README, «criterio de lenguaje»). Se enlaza en tahoe-run como biblioteca estática y se llama desde C con
//! funciones `extern "C"` cuyo prototipo está en `nucleo.h`.
//!
//! Todo esto se ejecuta dentro del manejador de SIGSYS (y en procesos de macOS), así que la biblioteca no usa la
//! biblioteca estándar ni memoria dinámica: trabaja sobre los búferes que le pasa el C y comprueba siempre los límites.
#![cfg_attr(not(test), no_std)]

pub mod candado;
pub mod cred;
mod cred_ffi;
pub mod cs;
mod cs_ffi;
pub mod desborde;
pub mod mensaje;
pub mod rwlock;
mod runtime_ffi;
pub mod red;
mod red_ffi;
pub mod net;
mod net_ffi;
mod errno;
mod errno_ffi;
pub mod archivos;
mod archivos_ffi;
pub mod dsmos;
mod dsmos_ffi;
pub mod fileport;
mod fileport_ffi;
pub mod fs;
mod fs_ffi;
pub mod fs2;
mod fs2_ffi;
mod poll_ffi;
pub mod stat_darwin;
mod stat_darwin_ffi;
pub mod sysctl;
mod sysctl_ffi;
pub mod kqueue;
mod kqueue_ffi;
pub mod senales;
pub mod proc;
mod proc_ffi;
pub mod proc_info;
mod proc_info_ffi;
pub mod marco_senal;
pub mod entrega_senal;
mod senal_ffi;
pub mod spawn;
pub mod marcos_activos;
mod spawn_ffi;
pub mod mach_puerto;
pub mod port;
mod port_ffi;
pub mod mach_notificacion;
mod mach_notificacion_ffi;
pub mod mach_cola;
mod mach_cola_ffi;
pub mod mach_derechos;
mod mach_derechos_ffi;
pub mod mach_mig;
pub mod mach_recepcion;
mod mach_recepcion_ffi;
pub mod mach_planificacion;
mod mach_mig_ffi;
mod mach_puerto_ffi;
pub mod mach_semaforo;
mod mach_semaforo_ffi;
mod sem_ffi;
pub mod iokit;
pub mod iokit_linux;
mod iokit_ffi;
mod mach_ffi;
pub mod psynch;
mod psynch_ffi;
pub mod runtime;
mod main_ffi;

/// Un pánico en el núcleo es un error de programación: se anota y se aborta el proceso, como haría un fallo en C, pero
/// sin corromper memoria antes.
#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    extern "C" {
        fn abort() -> !;
    }
    // SAFETY: abort de la libc no vuelve y no necesita nada.
    unsafe { abort() }
}

/// La biblioteca `core` precompilada hace referencia a la rutina de desenrollado de pila aunque aquí un pánico aborta
/// (panic = "abort"): nunca se llama, pero el enlazador necesita el símbolo.
#[cfg(not(test))]
#[no_mangle]
pub extern "C" fn rust_eh_personality() {}
