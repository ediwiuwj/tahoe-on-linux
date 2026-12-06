//! Frontera FFI común entre `tahoe_run.c` y los módulos del núcleo migrados a Rust.
//!
//! Define el espejo `#[repr(C)]` de `struct ctx` (comprobado en compilación tanto en Rust
//! como mediante `_Static_assert` en `tahoe.h`), los códigos de error de Darwin, ayudantes
//! seguros para leer y escribir memoria invitada sin crear referencias Rust a direcciones
//! del invitado, y un cerrojo `no_std` respaldado por `candado` (resistente a `fork` directo).
#![deny(unsafe_op_in_unsafe_fn)]
#![allow(dead_code)]

use core::cell::UnsafeCell;
use core::ffi::{c_char, c_int, c_long, c_uint, c_void};
use core::mem;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::AtomicU32;

use super::candado::{soltar, tomar};

/// Códigos de error de Darwin (`sys/errno.h`).
pub const D_EPERM: c_long = 1;
pub const D_ENOENT: c_long = 2;
pub const D_ESRCH: c_long = 3;
pub const D_EINTR: c_long = 4;
pub const D_EBADF: c_long = 9;
pub const D_ENOMEM: c_long = 12;
pub const D_EACCES: c_long = 13;
pub const D_EFAULT: c_long = 14;
pub const D_EEXIST: c_long = 17;
pub const D_EINVAL: c_long = 22;
pub const D_EMFILE: c_long = 24;
pub const D_ENOTTY: c_long = 25;
pub const D_EROFS: c_long = 30;
pub const D_ERANGE: c_long = 34;
pub const D_EAGAIN: c_long = 35;
pub const D_EINPROGRESS: c_long = 36;
pub const D_ENOPROTOOPT: c_long = 42;
pub const D_ENOTSUP: c_long = 45;
pub const D_EAFNOSUPPORT: c_long = 47;
pub const D_ETIMEDOUT: c_long = 60;
pub const D_ESTALE: c_long = 70;
pub const D_ENOSYS: c_long = 78;
pub const D_ENOATTR: c_long = 93;

/// Tipos de objetos del núcleo compartidos (`tahoe.h`).
pub const KO_TASK: c_int = 1;
pub const KO_TASK_NAME: c_int = 2;
pub const KO_IDENTITY_TOKEN: c_int = 3;
pub const KO_FILEPORT: c_int = 4;
pub const KO_THREAD: c_int = 5;
pub const KO_AUDIT_SESSION: c_int = 6;
pub const KO_PSET: c_int = 7;

/// Base de descriptores internos reservados al emulador (`tahoe.h`).
pub const FD_INTERNAL_BASE: c_int = 10240;
pub const FD_INTERNAL_LIMIT: c_int = 16384;

/// Espejo ABI exacto de `struct ctx` en `tahoe.h`.
#[repr(C)]
pub struct Ctx {
    pub nr: u64,
    pub a: [u64; 6],
    pub uc: *mut c_void,
    pub ret2: u64,
    pub has_ret2: c_int,
    pub raw_ret: c_int,
    pub ind: c_int,
    pub context_restored: c_int,
}

const _: () = {
    assert!(mem::size_of::<Ctx>() == 88);
    assert!(mem::align_of::<Ctx>() == 8);
    assert!(mem::offset_of!(Ctx, nr) == 0);
    assert!(mem::offset_of!(Ctx, a) == 8);
    assert!(mem::offset_of!(Ctx, uc) == 56);
    assert!(mem::offset_of!(Ctx, ret2) == 64);
    assert!(mem::offset_of!(Ctx, has_ret2) == 72);
    assert!(mem::offset_of!(Ctx, raw_ret) == 76);
    assert!(mem::offset_of!(Ctx, ind) == 80);
    assert!(mem::offset_of!(Ctx, context_restored) == 84);
};

/// Firma de los manejadores BSD/Mach registrados con `reg_bsd` / `reg_mach`.
pub type EmuFn = unsafe extern "C" fn(*mut Ctx) -> c_long;

extern "C" {
    pub fn reg_bsd(num: c_uint, fn_: EmuFn);
    pub fn reg_mach(num: c_uint, fn_: EmuFn);
    pub fn ctx_arg(c: *mut Ctx, i: c_int) -> u64;
    pub fn safe_read(addr: u64, buf: *mut c_void, len: usize) -> isize;
    pub fn safe_write(addr: u64, buf: *const c_void, len: usize) -> isize;
    pub fn safe_string(addr: u64, out: *mut c_char, max: usize) -> c_int;
    pub fn logf_(fmt: *const c_char, ...);
    pub fn kobj_make(kind: c_int, pid: i32) -> u32;
    pub fn kobj_new(kind: c_int, pid: i32) -> u32;
    pub fn kobj_free(name: u32);
    pub fn kobj_lookup(name: u32, kind: *mut c_int, pid: *mut i32) -> c_int;
    pub fn alloc_port() -> u32;
    pub fn fd_hi(fd: c_int) -> c_int;
    pub fn __errno_location() -> *mut c_int;
    pub fn getpid() -> c_int;
    pub fn access(path: *const c_char, mode: c_int) -> c_int;
    pub fn trace_file_on(file: *const c_char) -> c_int;
    pub static trace_all: c_int;
}

/// Comprueba (cacheado como `mach_trace()` en `tahoe.h`) si `/dev/shm/tahoe-mach-trace` existe.
pub fn mach_trace() -> bool {
    use core::sync::atomic::{AtomicI8, Ordering};
    static CACHE: AtomicI8 = AtomicI8::new(-1);
    let v = CACHE.load(Ordering::Relaxed);
    if v >= 0 {
        return v != 0;
    }
    // SAFETY: cadena literal terminada en NUL; `F_OK == 0`.
    let on = unsafe { access(c"/dev/shm/tahoe-mach-trace".as_ptr(), 0) == 0 };
    CACHE.store(i8::from(on), Ordering::Relaxed);
    on
}

/// Comprueba (cacheado como `wl_trace_on()` en `tahoe.h`) si está activa la traza de workloops.
pub fn wl_trace_on() -> bool {
    use core::sync::atomic::{AtomicI8, Ordering};
    static CACHE: AtomicI8 = AtomicI8::new(-1);
    let v = CACHE.load(Ordering::Relaxed);
    if v >= 0 {
        return v != 0;
    }
    // SAFETY: cadena literal terminada en NUL pasada a `trace_file_on`.
    let on = mach_trace() || unsafe { trace_file_on(c"/dev/shm/tahoe-wl-trace".as_ptr()) != 0 };
    CACHE.store(i8::from(on), Ordering::Relaxed);
    on
}

/// Obtiene el errno actual de Linux y lo traduce a error negativo de Darwin.
pub fn err_darwin() -> c_long {
    // SAFETY: `__errno_location` devuelve un puntero válido al errno del hilo actual.
    let e = unsafe { *__errno_location() };
    -c_long::from(super::errno::a_darwin(e))
}

/// Copia `dst.len()` bytes desde la dirección invitada `addr` sin crear referencias al invitado.
pub fn leer_invitado(addr: u64, dst: &mut [u8]) -> Result<(), c_long> {
    if dst.is_empty() {
        return Ok(());
    }
    // SAFETY: `dst` es un búfer propio y escribible de longitud `dst.len()`; `safe_read` valida `addr`.
    let n = unsafe { safe_read(addr, dst.as_mut_ptr().cast(), dst.len()) };
    if n == dst.len() as isize {
        Ok(())
    } else {
        Err(-D_EFAULT)
    }
}

/// Copia `src` hacia la dirección invitada `addr` mediante `safe_write`.
pub fn escribir_invitado(addr: u64, src: &[u8]) -> Result<(), c_long> {
    if src.is_empty() {
        return Ok(());
    }
    // SAFETY: `src` es un búfer propio y legible de longitud `src.len()`; `safe_write` valida `addr`.
    let n = unsafe { safe_write(addr, src.as_ptr().cast(), src.len()) };
    if n == src.len() as isize {
        Ok(())
    } else {
        Err(-D_EFAULT)
    }
}

pub fn leer_u32(addr: u64) -> Result<u32, c_long> {
    let mut b = [0u8; 4];
    leer_invitado(addr, &mut b)?;
    Ok(u32::from_ne_bytes(b))
}

pub fn leer_i32(addr: u64) -> Result<i32, c_long> {
    let mut b = [0u8; 4];
    leer_invitado(addr, &mut b)?;
    Ok(i32::from_ne_bytes(b))
}

pub fn leer_u64(addr: u64) -> Result<u64, c_long> {
    let mut b = [0u8; 8];
    leer_invitado(addr, &mut b)?;
    Ok(u64::from_ne_bytes(b))
}

pub fn escribir_u32(addr: u64, v: u32) -> Result<(), c_long> {
    escribir_invitado(addr, &v.to_ne_bytes())
}

pub fn escribir_u64(addr: u64, v: u64) -> Result<(), c_long> {
    escribir_invitado(addr, &v.to_ne_bytes())
}

/// Cerrojo exclusivo `no_std` sobre futex (`candado::tomar`/`soltar`), seguro frente a `fork`
/// directo porque identifica al dueño con `gettid` y no con la caché interna de glibc.
pub struct Cerrojo<T> {
    candado: AtomicU32,
    valor: UnsafeCell<T>,
}

// SAFETY: `Cerrojo<T>` serializa el acceso exclusivo a `T` mediante adquisición/liberación atómica.
unsafe impl<T: Send> Sync for Cerrojo<T> {}
// SAFETY: mover un `Cerrojo<T>` entre hilos es seguro si `T` es `Send`.
unsafe impl<T: Send> Send for Cerrojo<T> {}

pub struct GuardiaCerrojo<'a, T> {
    cerrojo: &'a Cerrojo<T>,
}

impl<T> Cerrojo<T> {
    pub const fn nuevo(valor: T) -> Self {
        Self {
            candado: AtomicU32::new(0),
            valor: UnsafeCell::new(valor),
        }
    }

    pub fn bloquear(&self) -> GuardiaCerrojo<'_, T> {
        let _ = tomar(&self.candado);
        GuardiaCerrojo { cerrojo: self }
    }

    /// Restablece el candado tras un `fork` en el proceso hijo (único hilo vivo en el hijo).
    ///
    /// # Safety
    /// Solo debe invocarse inmediatamente después de `fork` en el proceso hijo, cuando no existen
    /// otros hilos compartiendo este `Cerrojo`.
    pub unsafe fn reiniciar_tras_fork(&self) {
        self.candado.store(0, core::sync::atomic::Ordering::Relaxed);
    }
}

impl<T> GuardiaCerrojo<'_, T> {
    /// Suelta temporalmente el cerrojo, duerme sobre `cv` hasta un `candado::avisar` y lo retoma.
    pub fn esperar(&mut self, cv: &AtomicU32) {
        let _ = super::candado::esperar(cv, &self.cerrojo.candado, None);
    }

    /// Suelta temporalmente el cerrojo y duerme sobre `cv` hasta un aviso o el plazo absoluto
    /// `hasta` (`CLOCK_MONOTONIC`), devolviendo `0`, `candado::ETIMEDOUT` o `candado::EOWNERDEAD`.
    pub fn esperar_hasta(&mut self, cv: &AtomicU32, hasta: &super::candado::Timespec) -> i32 {
        super::candado::esperar(cv, &self.cerrojo.candado, Some(hasta))
    }
}

impl<T> Deref for GuardiaCerrojo<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: poseemos el candado de forma exclusiva durante la vida de `GuardiaCerrojo`.
        unsafe { &*self.cerrojo.valor.get() }
    }
}

impl<T> DerefMut for GuardiaCerrojo<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: poseemos el candado de forma exclusiva durante la vida de `GuardiaCerrojo`.
        unsafe { &mut *self.cerrojo.valor.get() }
    }
}

impl<T> Drop for GuardiaCerrojo<'_, T> {
    fn drop(&mut self) {
        soltar(&self.cerrojo.candado);
    }
}
