//! Prueba de ABI Mach original en Rust `#![no_std]` para macOS `x86_64` (reemplazo de `machprobe.c`).
//!
//! Solo lee estado propio y crea/destruye puertos, conjuntos y semáforos temporales.
//! Se compila en Linux con `tools/macos/build.sh` (`rustc --target x86_64-apple-darwin` + `ld64.lld`).
#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::panic::PanicInfo;

type PortT = u32;

#[repr(C)]
#[derive(Clone, Copy)]
struct Tiempo {
    sec: u32,
    nsec: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Mensaje {
    bits: u32,
    size: u32,
    remote: u32,
    local: u32,
    voucher: u32,
    id: i32,
    payload: u32,
    pad: u32,
    trailer: [u8; 64],
}

extern "C" {
    static mach_task_self_: PortT;
    fn mach_port_allocate(task: PortT, right: c_int, name: *mut PortT) -> c_int;
    fn mach_port_insert_member(task: PortT, name: PortT, pset: PortT) -> c_int;
    fn mach_port_extract_member(task: PortT, name: PortT, pset: PortT) -> c_int;
    fn mach_port_guard(task: PortT, name: PortT, guard: u64, strict: c_int) -> c_int;
    fn mach_port_unguard(task: PortT, name: PortT, guard: u64) -> c_int;
    fn mach_port_destroy(task: PortT, name: PortT) -> c_int;
    fn semaphore_create(task: PortT, sem: *mut PortT, policy: c_int, value: c_int) -> c_int;
    fn semaphore_destroy(task: PortT, sem: PortT) -> c_int;
    fn semaphore_wait(sem: PortT) -> c_int;
    fn semaphore_signal(sem: PortT) -> c_int;
    fn semaphore_signal_all(sem: PortT) -> c_int;
    fn semaphore_timedwait(sem: PortT, t: Tiempo) -> c_int;
    fn mach_msg(
        msg: *mut c_void,
        option: c_uint,
        send_size: c_uint,
        rcv_size: c_uint,
        rcv_name: PortT,
        timeout: c_uint,
        notify: PortT,
    ) -> c_int;
    fn printf(fmt: *const c_char, ...) -> c_int;
    fn abort() -> !;
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    // SAFETY: `abort` de `libSystem` termina el proceso de forma inmediata.
    unsafe { abort() }
}

macro_rules! exigir {
    ($cond:expr) => {
        if !($cond) {
            printf(c"MACH_FALLO linea=%u\n".as_ptr(), line!());
            return 1;
        }
    };
}

/// Punto de entrada Mach-O: ejercita puertos, conjuntos, guardas, `mach_msg` y semáforos Mach.
// SAFETY: símbolo `main` esperado por `dyld` / `libSystem` en macOS `x86_64`.
#[unsafe(no_mangle)]
pub extern "C" fn main() -> c_int {
    // SAFETY: `mach_task_self_` es inicializado por `libSystem` antes de `main`.
    let task = unsafe { mach_task_self_ };
    let (mut p, mut set, mut sem): (PortT, PortT, PortT) = (0, 0, 0);

    // SAFETY: todos los punteros apuntan a variables locales alineadas y válidas durante cada llamada.
    unsafe {
        exigir!(mach_port_allocate(task, 1, &mut p) == 0);
        exigir!(mach_port_allocate(task, 3, &mut set) == 0);
        exigir!(mach_port_insert_member(task, p, set) == 0);
        exigir!(mach_port_insert_member(task, p, set) == 17);
        exigir!(mach_port_extract_member(task, p, set) == 0);
        exigir!(mach_port_extract_member(task, p, set) == 18);
        exigir!(mach_port_guard(task, p, 0x1234_5678, 0) == 0);
        exigir!(mach_port_unguard(task, p, 0x1234_5678) == 0);

        let mut msg = Mensaje {
            bits: 20,
            size: 32,
            remote: p,
            local: 0,
            voucher: 0,
            id: 42,
            payload: 0x1234_5678,
            pad: 0,
            trailer: [0; 64],
        };
        exigir!(mach_msg((&mut msg as *mut Mensaje).cast(), 1, 32, 0, 0, 0, 0) == 0);

        let mut rx = Mensaje {
            bits: 0,
            size: 0,
            remote: 0,
            local: 0,
            voucher: 0,
            id: 0,
            payload: 0,
            pad: 0,
            trailer: [0; 64],
        };
        let rx_sz = core::mem::size_of::<Mensaje>() as c_uint;
        exigir!(mach_msg((&mut rx as *mut Mensaje).cast(), 2 | 0x100, 0, rx_sz, p, 10, 0) == 0);
        exigir!(rx.size == 32 && rx.id == 42 && rx.payload == 0x1234_5678);
        exigir!(mach_msg((&mut rx as *mut Mensaje).cast(), 2 | 0x100, 0, rx_sz, p, 0, 0) == 0x1000_4003);

        exigir!(semaphore_create(task, &mut sem, 0, 1) == 0 && sem != 0);
        exigir!(semaphore_wait(sem) == 0);
        let cero = Tiempo { sec: 0, nsec: 0 };
        exigir!(semaphore_timedwait(sem, cero) == 49);
        exigir!(semaphore_signal(sem) == 0);
        exigir!(semaphore_timedwait(sem, cero) == 0);
        exigir!(semaphore_signal_all(sem) == 0);
        exigir!(semaphore_timedwait(sem, cero) == 49);
        exigir!(semaphore_destroy(task, sem) == 0);
        exigir!(mach_port_destroy(task, p) == 0);
        exigir!(mach_port_destroy(task, set) == 0);
        printf(c"MACH_PUERTOS_SEMAFOROS_OK\n".as_ptr());
    }
    0
}
