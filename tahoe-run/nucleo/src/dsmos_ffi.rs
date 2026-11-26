//! Frontera FFI para `dsmos_unprotect` (descifrado Apple Protect al cargar Mach-O).
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::{c_char, c_int, c_void};
use core::{mem, ptr, slice};

use super::dsmos::{Blowfish, EstadoSegmento, KEY_LEN, inspeccionar_segmento};

const O_RDONLY_CLOEXEC: c_int = 0x80000; // O_RDONLY (0) | O_CLOEXEC (02000000) en Linux x86_64

extern "C" {
    fn getenv(name: *const c_char) -> *const c_char;
    fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
    fn read(fd: c_int, buf: *mut u8, n: usize) -> isize;
    fn close(fd: c_int) -> c_int;
    fn calloc(nmemb: usize, size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    fn logf_(fmt: *const c_char, ...);
}

fn borrar_memoria(ptr: *mut u8, len: usize) {
    for i in 0..len {
        // SAFETY: los llamadores pasan un búfer válido y escribible de `len` bytes.
        unsafe { ptr::write_volatile(ptr.add(i), 0) };
    }
}

struct EstadoBf(*mut Blowfish);

impl Drop for EstadoBf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            borrar_memoria(self.0.cast::<u8>(), mem::size_of::<Blowfish>());
            // SAFETY: `self.0` fue reservado con `calloc` y pertenece exclusivamente a `EstadoBf`.
            unsafe { free(self.0.cast()) };
        }
    }
}

fn leer_clave_osk(key: &mut [u8; KEY_LEN]) -> bool {
    // SAFETY: cadena terminada en NUL; `getenv` devuelve NULL o un puntero válido en el entorno.
    let kf = unsafe { getenv(c"TAHOE_OSK_FILE".as_ptr()) };
    if kf.is_null() {
        return false;
    }
    // SAFETY: `kf` es una cadena C válida del entorno y `O_RDONLY_CLOEXEC` no requiere modo.
    let fd = unsafe { open(kf, O_RDONLY_CLOEXEC) };
    if fd < 0 {
        return false;
    }
    // SAFETY: `key` es un búfer escribible de `KEY_LEN` bytes.
    let n = unsafe { read(fd, key.as_mut_ptr(), KEY_LEN) };
    // SAFETY: `fd` es un descriptor abierto válido.
    unsafe { close(fd) };
    n == KEY_LEN as isize
}

/// Descifra en sitio el segmento `__TEXT` protegido de un ejecutable Mach-O ya mapeado.
///
/// # Safety
/// `seg` debe apuntar a un mapeo escribible de al menos `filesize` bytes (o ser nulo con `filesize == 0`),
/// y `path` debe ser una cadena C terminada en NUL válida para el registro.
// SAFETY: símbolo único con el prototipo `void dsmos_unprotect(uint8_t*, uint64_t, uint64_t, const char*)` en tahoe.h.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsmos_unprotect(
    seg: *mut u8,
    fileoff: u64,
    filesize: u64,
    path: *const c_char,
) {
    if seg.is_null() || filesize == 0 {
        return;
    }
    let Ok(len) = usize::try_from(filesize) else {
        return;
    };
    let ruta = if path.is_null() {
        c"(sin ruta)".as_ptr()
    } else {
        path
    };
    // SAFETY: `load_macho` pasa el segmento ya mapeado con permisos de lectura y escritura de longitud `filesize`.
    let bytes = unsafe { slice::from_raw_parts_mut(seg, len) };
    let start = match inspeccionar_segmento(bytes, fileoff) {
        EstadoSegmento::SinZonaCifrada => return,
        EstadoSegmento::MarcaDesconocida(magic) => {
            // SAFETY: formato literal con dos argumentos `%s` y `%08x` coincidentes.
            unsafe {
                logf_(
                    c"    %s: segmento protegido con marca 0x%08x desconocida: sin descifrar\n".as_ptr(),
                    ruta,
                    magic,
                );
            }
            return;
        }
        EstadoSegmento::Listo(s) => s,
    };

    let mut key = [0u8; KEY_LEN];
    if !leer_clave_osk(&mut key) {
        borrar_memoria(key.as_mut_ptr(), key.len());
        // SAFETY: formato literal con un argumento `%s` válido.
        unsafe {
            logf_(
                c"    %s: código protegido y sin clave OSK (TAHOE_OSK_FILE): no se puede descifrar\n".as_ptr(),
                ruta,
            );
        }
        return;
    }

    // 4 KiB fuera de la pila, igual que el `static struct bf` anterior pero reentrante.
    // SAFETY: asignación de un `Blowfish` inicializado a cero, alineado por `calloc`.
    let bf = EstadoBf(unsafe { calloc(1, mem::size_of::<Blowfish>()) }.cast());
    if bf.0.is_null() {
        borrar_memoria(key.as_mut_ptr(), key.len());
        return;
    }
    // SAFETY: `bf.0` no es nulo, está alineado y pertenece en exclusiva a `bf` durante esta llamada.
    let estado = unsafe { &mut *bf.0 };
    estado.inicializar(&key);
    borrar_memoria(key.as_mut_ptr(), key.len());
    estado.descifrar_paginas(&mut bytes[start..]);
}
