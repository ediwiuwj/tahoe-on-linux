//! Espera `poll` del anfitrión y copia de descriptores del invitado.
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::{c_int, c_long, c_ulong, c_void};
use core::{mem, ptr, slice};

use super::archivos::{poll_a_darwin, poll_a_linux};

#[repr(C)]
struct Descriptor {
    fd: c_int,
    eventos: i16,
    recibidos: i16,
}

const _: () = {
    assert!(mem::size_of::<Descriptor>() == 8);
    assert!(mem::offset_of!(Descriptor, recibidos) == 6);
};

extern "C" {
    fn calloc(n: usize, tam: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    fn poll(p: *mut Descriptor, n: c_ulong, ms: c_int) -> c_int;
    fn __errno_location() -> *mut c_int;
    fn safe_read(addr: u64, buf: *mut c_void, len: usize) -> isize;
    fn safe_write(addr: u64, buf: *const c_void, len: usize) -> isize;
}

struct Tabla(*mut Descriptor);

impl Drop for Tabla {
    fn drop(&mut self) {
        // SAFETY: Tabla posee exclusivamente el búfer devuelto por calloc.
        unsafe { free(self.0.cast()) }
    }
}

fn esperar(p: *mut Descriptor, n: u32, ms: c_int) -> Result<c_int, c_long> {
    // SAFETY: los únicos llamadores pasan un búfer válido de n elementos o
    // un puntero nulo con n == 0; libc no conserva el puntero tras la espera.
    let r = unsafe { poll(p, n.into(), ms) };
    if r < 0 {
        // SAFETY: libc devuelve el errno válido del hilo actual. Se toma
        // antes de que se libere el búfer u ocurra otra llamada a libc.
        let e = unsafe { *__errno_location() };
        Err(-c_long::from(super::errno::a_darwin(e)))
    } else {
        Ok(r)
    }
}

// SAFETY: símbolo único con el prototipo por valor de nucleo.h.
#[unsafe(no_mangle)]
pub extern "C" fn nucleo_poll(addr: u64, n: u32, ms: c_int) -> c_long {
    if n > 4096 {
        return -22; // EINVAL de Darwin
    }
    if n == 0 {
        return esperar(ptr::null_mut(), 0, ms).map_or_else(|e| e, c_long::from);
    }
    let len = n as usize * mem::size_of::<Descriptor>();
    // SAFETY: n está acotado y calloc devuelve un búfer alineado e inicializado.
    let p = Tabla(unsafe { calloc(n as usize, mem::size_of::<Descriptor>()) }.cast());
    if p.0.is_null() {
        return -12; // ENOMEM de Darwin
    }
    // SAFETY: solo se pasa un puntero propio a safe_read; addr es una dirección
    // numérica del invitado y no se convierte en una referencia de Rust.
    if unsafe { safe_read(addr, p.0.cast(), len) } != len as isize {
        return -14; // EFAULT de Darwin
    }
    // SAFETY: la tabla tiene n elementos inicializados; todos los patrones
    // de bits de Descriptor son válidos. El préstamo termina antes de poll.
    for d in unsafe { slice::from_raw_parts_mut(p.0, n as usize) } {
        d.eventos = poll_a_linux(d.eventos);
    }
    let r = match esperar(p.0, n, ms) {
        Ok(r) => r,
        Err(e) => return e,
    };
    // SAFETY: poll acaba de devolver el control y no retuvo ningún puntero.
    for d in unsafe { slice::from_raw_parts_mut(p.0, n as usize) } {
        d.recibidos = poll_a_darwin(d.recibidos);
    }
    // SAFETY: el origen es el búfer propio; safe_write comprueba el destino.
    if unsafe { safe_write(addr, p.0.cast(), len) } != len as isize {
        return -14;
    }
    c_long::from(r)
}
