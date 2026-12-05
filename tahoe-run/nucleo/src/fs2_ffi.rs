//! Frontera FFI de llamadas de modificación de archivos y E/S (reemplazo completo de `emu_fs2.c`).
//!
//! Exporta `emu_fs2_init` y registra las 35 syscalls BSD (`poll`, `*at`, `setattrlist*`,
//! `mkdir`, `rmdir`, `unlink`, `chmod`, `chown`, `rename`, `symlink`, `flock`, `readv`/`writev`,
//! `utimes`, `select`/`pselect`, `gethostuuid`, etc.).
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::{CStr, c_char, c_int, c_long, c_uint, c_void};
use core::ptr;

use super::archivos::{dirfd_a_linux, nofollow_a_linux, renombrar_a_linux, unlinkat_a_linux};
use super::candado::Timespec;
use super::fs2::{
    ErrorSetattr, decodificar_select_plazo, decodificar_utimes, flock_a_linux, parsear_setattrlist,
    tahoe_resolve_skip, uuid_desde_machine_id,
};
use super::fs_ffi::{dfd_en_raiz_linux, linux_guest_es_ro, tahoe_linux_path};
use super::poll_ffi::nucleo_poll;
use super::runtime_ffi::{
    Ctx, D_EFAULT, D_EINTR, D_EINVAL, D_ENOATTR, D_ENOTSUP, D_EROFS, D_ESRCH, __errno_location,
    err_darwin, escribir_invitado, getpid, leer_invitado, leer_u32, logf_, reg_bsd, safe_read,
    safe_string,
};

const AT_FDCWD_LINUX: c_int = -100;
const AT_SYMLINK_NOFOLLOW_LINUX: c_int = 0x100;
const EINVAL_LINUX: c_int = 22;
const EPERM_LINUX: c_int = 1;
const O_RDONLY_CLOEXEC: c_int = 0x80000;
const O_WRONLY_CREAT_EXCL_CLOEXEC: c_int = 1 | 0o100 | 0o200 | 0x80000;
const SYS_WRITE: c_long = 1;
const SYS_IOCTL: c_long = 16;
const SYS_MINCORE: c_long = 27;
const SYS_SYNC: c_long = 162;
const SYS_OPENAT: c_long = 257;
const SYS_NEWFSTATAT: c_long = 262;
const SYS_READLINKAT: c_long = 267;
const SYS_RENAMEAT2: c_long = 316;
const FICLONE_IOCTL: c_long = 0x4004_9409;
const S_IFMT: u32 = 0o170000;
const S_IFREG: u32 = 0o100000;
const S_IFLNK: u32 = 0o120000;

#[repr(C)]
struct Timeval {
    tv_sec: i64,
    tv_usec: i64,
}

extern "C" {
    static tahoe_root: *const c_char;
    fn tahoe_metal_path(guest: *const c_char, out: *mut c_char, cap: usize) -> c_int;
    fn tahoe_host_passthrough(p: *const c_char) -> c_int;
    fn tahoe_dev_alias(p: *const c_char, buf: *mut c_char, cap: usize) -> *const c_char;
    fn diag_target() -> c_int;

    fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
    fn read(fd: c_int, buf: *mut u8, n: usize) -> isize;
    fn close(fd: c_int) -> c_int;
    fn mkdir(path: *const c_char, mode: c_uint) -> c_int;
    fn rmdir(path: *const c_char) -> c_int;
    fn unlink(path: *const c_char) -> c_int;
    fn chmod(path: *const c_char, mode: c_uint) -> c_int;
    fn chown(path: *const c_char, uid: c_uint, gid: c_uint) -> c_int;
    fn lchown(path: *const c_char, uid: c_uint, gid: c_uint) -> c_int;
    fn fchmod(fd: c_int, mode: c_uint) -> c_int;
    fn fchown(fd: c_int, uid: c_uint, gid: c_uint) -> c_int;
    fn truncate(path: *const c_char, len: i64) -> c_int;
    fn ftruncate(fd: c_int, len: i64) -> c_int;
    fn mkfifo(path: *const c_char, mode: c_uint) -> c_int;
    fn rename(old: *const c_char, new: *const c_char) -> c_int;
    fn link(old: *const c_char, new: *const c_char) -> c_int;
    fn symlink(target: *const c_char, linkpath: *const c_char) -> c_int;
    fn fsync(fd: c_int) -> c_int;
    fn flock(fd: c_int, op: c_int) -> c_int;
    fn readv(fd: c_int, iov: *const c_void, iovcnt: c_int) -> isize;
    fn writev(fd: c_int, iov: *const c_void, iovcnt: c_int) -> isize;
    fn utimensat(dirfd: c_int, path: *const c_char, times: *const Timespec, flags: c_int) -> c_int;
    fn getgroups(size: c_int, list: *mut c_uint) -> c_int;
    fn select(
        nfds: c_int,
        readfds: *mut c_void,
        writefds: *mut c_void,
        exceptfds: *mut c_void,
        timeout: *mut Timeval,
    ) -> c_int;
    fn renameat(olddfd: c_int, old: *const c_char, newdfd: c_int, new: *const c_char) -> c_int;
    fn unlinkat(dfd: c_int, path: *const c_char, flags: c_int) -> c_int;
    fn mkdirat(dfd: c_int, path: *const c_char, mode: c_uint) -> c_int;
    fn symlinkat(target: *const c_char, newdfd: c_int, linkpath: *const c_char) -> c_int;
    fn fchmodat(dfd: c_int, path: *const c_char, mode: c_uint, flags: c_int) -> c_int;
    fn fchownat(
        dfd: c_int,
        path: *const c_char,
        uid: c_uint,
        gid: c_uint,
        flags: c_int,
    ) -> c_int;
    fn linkat(
        olddfd: c_int,
        old: *const c_char,
        newdfd: c_int,
        new: *const c_char,
        flags: c_int,
    ) -> c_int;
    fn fsetxattr(
        fd: c_int,
        name: *const c_char,
        value: *const c_void,
        size: usize,
        flags: c_int,
    ) -> c_int;
    fn lsetxattr(
        path: *const c_char,
        name: *const c_char,
        value: *const c_void,
        size: usize,
        flags: c_int,
    ) -> c_int;
    fn lremovexattr(path: *const c_char, name: *const c_char) -> c_int;
    fn syscall(n: c_long, ...) -> c_long;
}

#[inline]
fn ret_cint(r: c_int) -> c_long {
    if r < 0 { err_darwin() } else { c_long::from(r) }
}

#[inline]
fn ret_isize(r: isize) -> c_long {
    if r < 0 { err_darwin() } else { r as c_long }
}

fn chown_result(r: c_int) -> c_long {
    if r < 0 {
        // SAFETY: lectura del errno del hilo actual.
        let e = unsafe { *__errno_location() };
        if e == EINVAL_LINUX || e == EPERM_LINUX {
            return 0;
        }
        return err_darwin();
    }
    0
}

fn escribir_cstr(dst: &mut [u8], partes: &[&[u8]]) {
    if dst.is_empty() {
        return;
    }
    let max = dst.len() - 1;
    let mut pos = 0usize;
    for p in partes {
        let k = p.len().min(max - pos);
        dst[pos..pos + k].copy_from_slice(&p[..k]);
        pos += k;
    }
    dst[pos] = 0;
}

fn fmt_i32(v: i32, buf: &mut [u8; 16]) -> &[u8] {
    let mut k = buf.len();
    let neg = v < 0;
    let mut n = v.unsigned_abs();
    loop {
        k -= 1;
        buf[k] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    if neg {
        k -= 1;
        buf[k] = b'-';
    }
    &buf[k..]
}

/// Resuelve una ruta del invitado bajo `TAHOE_ROOT` (conservando passthrough, alias `/dev`,
/// `/Volumes/Linux` y prefijo `/.resolve/`). Bloquea mutaciones sobre `/Volumes/Linux` en modo `ro`.
fn resolver_ruta_dfd_modo(dfd: c_int, addr: u64, solo_lectura: bool, out: &mut [u8; 4400]) -> Result<(), c_long> {
    let mut g = [0u8; 4096];
    // SAFETY: `safe_string` copia la cadena invitada con NUL final dentro de `g`.
    if unsafe { safe_string(addr, g.as_mut_ptr().cast(), g.len()) } != 0 {
        return Err(-D_EFAULT);
    }
    // SAFETY: `safe_string` devolvió 0, luego `g` termina en NUL.
    let g_bytes = unsafe { CStr::from_ptr(g.as_ptr().cast()) }.to_bytes();
    let skip = tahoe_resolve_skip(g_bytes);
    let clean = &g_bytes[skip..];
    if tahoe_linux_path(clean, out).is_some() {
        if !solo_lectura && linux_guest_es_ro() {
            return Err(-D_EROFS);
        }
        return Ok(());
    }
    if !solo_lectura && clean.first() != Some(&b'/') && linux_guest_es_ro() && dfd_en_raiz_linux(dfd) {
        return Err(-D_EROFS);
    }
    let mut g_limpia = [0u8; 4096];
    escribir_cstr(&mut g_limpia, &[clean]);

    // SAFETY: `g_limpia` termina en NUL y `out` tiene 4400 bytes escribibles.
    if unsafe { tahoe_metal_path(g_limpia.as_ptr().cast(), out.as_mut_ptr().cast(), out.len()) }
        != 0
    {
        return Ok(());
    }
    // SAFETY: `tahoe_root` es inmutable tras el arranque; `g_limpia` termina en NUL.
    let root_ptr = unsafe { tahoe_root };
    if !root_ptr.is_null()
        && clean.first() == Some(&b'/')
        && unsafe { tahoe_host_passthrough(g_limpia.as_ptr().cast()) } == 0
    {
        // SAFETY: `root_ptr` es una cadena C válida.
        let root_bytes = unsafe { CStr::from_ptr(root_ptr) }.to_bytes();
        escribir_cstr(out, &[root_bytes, clean]);
    } else {
        let mut al = [0u8; 64];
        // SAFETY: `g_limpia` termina en NUL y `al` tiene 64 bytes.
        let alias_ptr =
            unsafe { tahoe_dev_alias(g_limpia.as_ptr().cast(), al.as_mut_ptr().cast(), al.len()) };
        // SAFETY: `tahoe_dev_alias` devuelve `g_limpia` o `al`, ambos terminados en NUL.
        let alias_bytes = unsafe { CStr::from_ptr(alias_ptr) }.to_bytes();
        escribir_cstr(out, &[alias_bytes]);
    }
    Ok(())
}

fn resolver_ruta(addr: u64, out: &mut [u8; 4400]) -> Result<(), c_long> {
    resolver_ruta_dfd(AT_FDCWD_LINUX, addr, out)
}

fn host_link_target(tgt: &[u8], out: &mut [u8; 4400]) {
    let mut tgt_c = [0u8; 4096];
    escribir_cstr(&mut tgt_c, &[tgt]);
    // SAFETY: `tahoe_root` y `tgt_c` son cadenas C válidas.
    let root_ptr = unsafe { tahoe_root };
    if !root_ptr.is_null()
        && tgt.first() == Some(&b'/')
        && unsafe { tahoe_host_passthrough(tgt_c.as_ptr().cast()) } == 0
    {
        // SAFETY: `root_ptr` es una cadena C válida.
        let root_bytes = unsafe { CStr::from_ptr(root_ptr) }.to_bytes();
        escribir_cstr(out, &[root_bytes, tgt]);
    } else {
        escribir_cstr(out, &[tgt]);
    }
}

unsafe extern "C" fn bsd_mkdir(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador BSD.
    let (a0, mode) = unsafe { ((*c).a[0], (*c).a[1] as c_uint) };
    let mut p = [0u8; 4400];
    if let Err(e) = resolver_ruta(a0, &mut p) {
        return e;
    }
    // SAFETY: `p` está terminado en NUL.
    ret_cint(unsafe { mkdir(p.as_ptr().cast(), mode) })
}

unsafe extern "C" fn bsd_rmdir(c: *mut Ctx) -> c_long {
    let mut p = [0u8; 4400];
    if let Err(e) = resolver_ruta(unsafe { (*c).a[0] }, &mut p) {
        return e;
    }
    ret_cint(unsafe { rmdir(p.as_ptr().cast()) })
}

unsafe extern "C" fn bsd_unlink(c: *mut Ctx) -> c_long {
    let mut p = [0u8; 4400];
    if let Err(e) = resolver_ruta(unsafe { (*c).a[0] }, &mut p) {
        return e;
    }
    ret_cint(unsafe { unlink(p.as_ptr().cast()) })
}

unsafe extern "C" fn bsd_chmod(c: *mut Ctx) -> c_long {
    let (a0, mode) = unsafe { ((*c).a[0], (*c).a[1] as c_uint) };
    let mut p = [0u8; 4400];
    if let Err(e) = resolver_ruta(a0, &mut p) {
        return e;
    }
    ret_cint(unsafe { chmod(p.as_ptr().cast(), mode) })
}

unsafe extern "C" fn bsd_chmod_extended(c: *mut Ctx) -> c_long {
    let (a0, uid, gid, mode) = unsafe {
        ((*c).a[0], (*c).a[1] as c_uint, (*c).a[2] as c_uint, (*c).a[3] as c_int)
    };
    let mut p = [0u8; 4400];
    if let Err(e) = resolver_ruta(a0, &mut p) {
        return e;
    }
    if uid != u32::MAX || gid != u32::MAX {
        let r = chown_result(unsafe { chown(p.as_ptr().cast(), uid, gid) });
        if r != 0 {
            return r;
        }
    }
    if mode != -1 {
        return ret_cint(unsafe { chmod(p.as_ptr().cast(), (mode as c_uint) & 0o7777) });
    }
    0
}

unsafe extern "C" fn bsd_chown(c: *mut Ctx) -> c_long {
    let (a0, uid, gid) = unsafe { ((*c).a[0], (*c).a[1] as c_uint, (*c).a[2] as c_uint) };
    let mut p = [0u8; 4400];
    if let Err(e) = resolver_ruta(a0, &mut p) {
        return e;
    }
    chown_result(unsafe { chown(p.as_ptr().cast(), uid, gid) })
}

unsafe extern "C" fn bsd_lchown(c: *mut Ctx) -> c_long {
    let (a0, uid, gid) = unsafe { ((*c).a[0], (*c).a[1] as c_uint, (*c).a[2] as c_uint) };
    let mut p = [0u8; 4400];
    if let Err(e) = resolver_ruta(a0, &mut p) {
        return e;
    }
    chown_result(unsafe { lchown(p.as_ptr().cast(), uid, gid) })
}

unsafe extern "C" fn bsd_fchflags(c: *mut Ctx) -> c_long {
    let (fd, v) = unsafe { ((*c).a[0] as c_int, (*c).a[1] as u32) };
    if linux_guest_es_ro() && dfd_en_raiz_linux(fd) {
        return -D_EROFS;
    }
    // SAFETY: sin soporte de xattr se acepta igualmente, igual que `emu_fs2.c`.
    unsafe {
        let _ = fsetxattr(fd, c"user.tahoe.flags".as_ptr(), (&v as *const u32).cast(), 4, 0);
    }
    0
}

unsafe extern "C" fn bsd_chflags(c: *mut Ctx) -> c_long {
    let (a0, v) = unsafe { ((*c).a[0], (*c).a[1] as u32) };
    let mut p = [0u8; 4400];
    if let Err(e) = resolver_ruta(a0, &mut p) {
        return e;
    }
    unsafe {
        let _ = lsetxattr(
            p.as_ptr().cast(),
            c"user.tahoe.flags".as_ptr(),
            (&v as *const u32).cast(),
            4,
            0,
        );
    }
    0
}

unsafe extern "C" fn bsd_no_xattr(_c: *mut Ctx) -> c_long {
    -D_ENOATTR
}

unsafe extern "C" fn bsd_gethostuuid(c: *mut Ctx) -> c_long {
    let dst = unsafe { (*c).a[0] };
    let mut id = [0u8; 40];
    // SAFETY: ruta literal terminada en NUL.
    let fd = unsafe { open(c"/etc/machine-id".as_ptr(), O_RDONLY_CLOEXEC) };
    if fd >= 0 {
        let _ = unsafe { read(fd, id.as_mut_ptr(), id.len() - 1) };
        unsafe { close(fd) };
    }
    let u = uuid_desde_machine_id(&id);
    escribir_invitado(dst, &u).map_or_else(|e| e, |()| 0)
}

unsafe extern "C" fn bsd_truncate(c: *mut Ctx) -> c_long {
    let (a0, len) = unsafe { ((*c).a[0], (*c).a[1] as i64) };
    let mut p = [0u8; 4400];
    if let Err(e) = resolver_ruta(a0, &mut p) {
        return e;
    }
    ret_cint(unsafe { truncate(p.as_ptr().cast(), len) })
}

unsafe extern "C" fn bsd_mkfifo(c: *mut Ctx) -> c_long {
    let (a0, mode) = unsafe { ((*c).a[0], (*c).a[1] as c_uint) };
    let mut p = [0u8; 4400];
    if let Err(e) = resolver_ruta(a0, &mut p) {
        return e;
    }
    ret_cint(unsafe { mkfifo(p.as_ptr().cast(), mode) })
}

unsafe extern "C" fn bsd_rename(c: *mut Ctx) -> c_long {
    let (a0, a1) = unsafe { ((*c).a[0], (*c).a[1]) };
    let mut a = [0u8; 4400];
    let mut b = [0u8; 4400];
    if let Err(e) = resolver_ruta(a0, &mut a) {
        return e;
    }
    if let Err(e) = resolver_ruta(a1, &mut b) {
        return e;
    }
    ret_cint(unsafe { rename(a.as_ptr().cast(), b.as_ptr().cast()) })
}

unsafe extern "C" fn bsd_link(c: *mut Ctx) -> c_long {
    let (a0, a1) = unsafe { ((*c).a[0], (*c).a[1]) };
    let mut a = [0u8; 4400];
    let mut b = [0u8; 4400];
    if let Err(e) = resolver_ruta(a0, &mut a) {
        return e;
    }
    if let Err(e) = resolver_ruta(a1, &mut b) {
        return e;
    }
    ret_cint(unsafe { link(a.as_ptr().cast(), b.as_ptr().cast()) })
}

unsafe extern "C" fn bsd_symlink(c: *mut Ctx) -> c_long {
    let (a0, a1) = unsafe { ((*c).a[0], (*c).a[1]) };
    let mut tgt = [0u8; 4096];
    if unsafe { safe_string(a0, tgt.as_mut_ptr().cast(), tgt.len()) } != 0 {
        return -D_EFAULT;
    }
    let mut l = [0u8; 4400];
    if let Err(e) = resolver_ruta(a1, &mut l) {
        return e;
    }
    let tgt_bytes = unsafe { CStr::from_ptr(tgt.as_ptr().cast()) }.to_bytes();
    let mut ht = [0u8; 4400];
    host_link_target(tgt_bytes, &mut ht);
    ret_cint(unsafe { symlink(ht.as_ptr().cast(), l.as_ptr().cast()) })
}

unsafe extern "C" fn bsd_fchmod(c: *mut Ctx) -> c_long {
    let (fd, mode) = unsafe { ((*c).a[0] as c_int, (*c).a[1] as c_uint) };
    if linux_guest_es_ro() && dfd_en_raiz_linux(fd) {
        return -D_EROFS;
    }
    ret_cint(unsafe { fchmod(fd, mode) })
}

unsafe extern "C" fn bsd_fchmod_extended(c: *mut Ctx) -> c_long {
    let (fd, uid, gid, mode) = unsafe {
        ((*c).a[0] as c_int, (*c).a[1] as c_uint, (*c).a[2] as c_uint, (*c).a[3] as c_int)
    };
    if linux_guest_es_ro() && dfd_en_raiz_linux(fd) {
        return -D_EROFS;
    }
    if uid != u32::MAX || gid != u32::MAX {
        let r = chown_result(unsafe { fchown(fd, uid, gid) });
        if r != 0 {
            return r;
        }
    }
    if mode != -1 {
        return ret_cint(unsafe { fchmod(fd, (mode as c_uint) & 0o7777) });
    }
    0
}

unsafe extern "C" fn bsd_fchown(c: *mut Ctx) -> c_long {
    let (fd, uid, gid) = unsafe { ((*c).a[0] as c_int, (*c).a[1] as c_uint, (*c).a[2] as c_uint) };
    if linux_guest_es_ro() && dfd_en_raiz_linux(fd) {
        return -D_EROFS;
    }
    chown_result(unsafe { fchown(fd, uid, gid) })
}

unsafe extern "C" fn bsd_ftruncate(c: *mut Ctx) -> c_long {
    let (fd, len) = unsafe { ((*c).a[0] as c_int, (*c).a[1] as i64) };
    if linux_guest_es_ro() && dfd_en_raiz_linux(fd) {
        return -D_EROFS;
    }
    ret_cint(unsafe { ftruncate(fd, len) })
}

unsafe extern "C" fn bsd_fsync(c: *mut Ctx) -> c_long {
    ret_cint(unsafe { fsync((*c).a[0] as c_int) })
}

unsafe extern "C" fn bsd_flock(c: *mut Ctx) -> c_long {
    let (fd, op) = unsafe { ((*c).a[0] as c_int, (*c).a[1] as i32) };
    ret_cint(unsafe { flock(fd, flock_a_linux(op)) })
}

unsafe extern "C" fn bsd_getdtablesize(_c: *mut Ctx) -> c_long {
    10240
}

unsafe extern "C" fn bsd_readv(c: *mut Ctx) -> c_long {
    let (fd, iov, cnt) = unsafe { ((*c).a[0] as c_int, (*c).a[1], (*c).a[2] as c_int) };
    // SAFETY: `readv` pasa el vector invitado directamente al kernel Linux, que valida las direcciones.
    ret_isize(unsafe { readv(fd, iov as usize as *const c_void, cnt) })
}

fn leer_iovecs_invitado(iov_addr: u64, cnt: c_int, dst: &mut [u8]) -> usize {
    let mut k = 0usize;
    let max_i = cnt.clamp(0, 8) as usize;
    for i in 0..max_i {
        if k >= dst.len() {
            break;
        }
        let mut iv_bytes = [0u8; 16];
        if leer_invitado(iov_addr.wrapping_add((i * 16) as u64), &mut iv_bytes).is_err() {
            break;
        }
        let iov_base = u64::from_ne_bytes([
            iv_bytes[0], iv_bytes[1], iv_bytes[2], iv_bytes[3],
            iv_bytes[4], iv_bytes[5], iv_bytes[6], iv_bytes[7],
        ]);
        let iov_len = usize::from_ne_bytes([
            iv_bytes[8], iv_bytes[9], iv_bytes[10], iv_bytes[11],
            iv_bytes[12], iv_bytes[13], iv_bytes[14], iv_bytes[15],
        ]);
        let n = iov_len.min(dst.len() - k);
        // SAFETY: `dst[k..k+n]` es un búfer propio escribible; `safe_read` valida `iov_base`.
        if unsafe { safe_read(iov_base, dst[k..].as_mut_ptr().cast(), n) } == n as isize {
            k += n;
        }
    }
    k
}

unsafe extern "C" fn bsd_writev(c: *mut Ctx) -> c_long {
    let (fd, iov_addr, cnt) = unsafe { ((*c).a[0] as c_int, (*c).a[1], (*c).a[2] as c_int) };
    if fd == 2 && unsafe { diag_target() } != 0 {
        let mut t = [0u8; 1024];
        let k = leer_iovecs_invitado(iov_addr, cnt, &mut t[..1023]);
        t[k] = 0;
        let nl = if k > 0 && t[k - 1] == b'\n' {
            c"".as_ptr()
        } else {
            c"\n".as_ptr()
        };
        unsafe {
            logf_(c"    stderr <%d>: %s%s".as_ptr(), getpid(), t.as_ptr().cast::<c_char>(), nl);
        }
    }
    // SAFETY: el kernel Linux valida las direcciones del vector invitado en `writev`.
    let r = ret_isize(unsafe { writev(fd, iov_addr as usize as *const c_void, cnt) });
    if r >= 42 && super::net_ffi::bpf_activo() {
        let mut hdr = [0u8; 64];
        let want = (r as usize).min(hdr.len());
        let got = leer_iovecs_invitado(iov_addr, cnt, &mut hdr[..want]);
        if got >= 42 {
            super::net_ffi::bpf_post_write(fd, &hdr[..got]);
        }
    }
    r
}

unsafe extern "C" fn bsd_utimes(c: *mut Ctx) -> c_long {
    let (a0, a1) = unsafe { ((*c).a[0], (*c).a[1]) };
    let mut p = [0u8; 4400];
    if let Err(e) = resolver_ruta(a0, &mut p) {
        return e;
    }
    if a1 != 0 {
        let mut tv = [0u8; 32];
        if let Err(e) = leer_invitado(a1, &mut tv) {
            return e;
        }
        let pares = decodificar_utimes(&tv);
        let ts = [
            Timespec { tv_sec: pares[0].0, tv_nsec: pares[0].1 },
            Timespec { tv_sec: pares[1].0, tv_nsec: pares[1].1 },
        ];
        return ret_cint(unsafe { utimensat(AT_FDCWD_LINUX, p.as_ptr().cast(), ts.as_ptr(), 0) });
    }
    ret_cint(unsafe { utimensat(AT_FDCWD_LINUX, p.as_ptr().cast(), ptr::null(), 0) })
}

unsafe extern "C" fn bsd_gettid(_c: *mut Ctx) -> c_long {
    -D_ESRCH
}

unsafe extern "C" fn bsd_getgroups_provisional(c: *mut Ctx) -> c_long {
    let (n, dst) = unsafe { ((*c).a[0] as c_int, (*c).a[1]) };
    let mut g = [0 as c_uint; 64];
    let cap = if n > 64 { 64 } else { n };
    let ptr_g = if n != 0 { g.as_mut_ptr() } else { ptr::null_mut() };
    let r = unsafe { getgroups(cap, ptr_g) };
    if r < 0 {
        return err_darwin();
    }
    if n != 0 {
        let mut bytes = [0u8; 64 * 4];
        let count = (r as usize).min(64);
        for i in 0..count {
            bytes[i * 4..i * 4 + 4].copy_from_slice(&(g[i] as u32).to_ne_bytes());
        }
        if let Err(e) = escribir_invitado(dst, &bytes[..count * 4]) {
            return e;
        }
    }
    c_long::from(r)
}

unsafe extern "C" fn bsd_ok(_c: *mut Ctx) -> c_long {
    0
}

unsafe fn do_select(c: *mut Ctx, es_pselect: bool) -> c_long {
    let n = unsafe { (*c).a[0] } as c_int;
    if !(0..=1024).contains(&n) {
        return -D_EINVAL;
    }
    let bytes = ((n as usize) + 7) / 8;
    let mut sets = [[0u8; 128]; 3];
    let mut have = [false; 3];
    for i in 0..3 {
        let addr = unsafe { (*c).a[1 + i] };
        have[i] = addr != 0;
        if have[i] && bytes > 0 {
            if let Err(e) = leer_invitado(addr, &mut sets[i][..bytes]) {
                return e;
            }
        }
    }
    let mut tv;
    let tp = if unsafe { (*c).a[4] } != 0 {
        let mut t = [0u8; 16];
        if let Err(e) = leer_invitado(unsafe { (*c).a[4] }, &mut t) {
            return e;
        }
        let (s, us) = decodificar_select_plazo(&t, es_pselect);
        tv = Timeval { tv_sec: s, tv_usec: us };
        &mut tv as *mut Timeval
    } else {
        ptr::null_mut()
    };
    let p0 = if have[0] { sets[0].as_mut_ptr().cast() } else { ptr::null_mut() };
    let p1 = if have[1] { sets[1].as_mut_ptr().cast() } else { ptr::null_mut() };
    let p2 = if have[2] { sets[2].as_mut_ptr().cast() } else { ptr::null_mut() };
    // SAFETY: `sets` y `tv` son búferes propios válidos durante toda la llamada a `select`.
    let r = unsafe { select(n, p0, p1, p2, tp) };
    if r < 0 {
        return err_darwin();
    }
    for i in 0..3 {
        if have[i] && bytes > 0 {
            if let Err(e) = escribir_invitado(unsafe { (*c).a[1 + i] }, &sets[i][..bytes]) {
                return e;
            }
        }
    }
    c_long::from(r)
}

unsafe extern "C" fn bsd_select(c: *mut Ctx) -> c_long {
    unsafe { do_select(c, false) }
}

unsafe extern "C" fn bsd_pselect(c: *mut Ctx) -> c_long {
    extern "C" {
        fn emu_signal_temp_mask_enter(mask: u32) -> c_int;
    }
    let a5 = unsafe { (*c).a[5] };
    if a5 != 0 {
        let mask = match leer_u32(a5) {
            Ok(v) => v,
            Err(e) => return e,
        };
        // SAFETY: instala temporalmente la máscara Darwin solicitada por `pselect`; el epílogo de
        // señales la restaura al terminar la syscall (o al volver del manejador).
        if unsafe { emu_signal_temp_mask_enter(mask) } != 0 {
            return -D_EINTR;
        }
    }
    unsafe { do_select(c, true) }
}

fn setattr_common(hp: *const c_char, nofollow: bool, alp: u64, buf: u64, size: u64) -> c_long {
    let mut al_bytes = [0u8; 24];
    if let Err(e) = leer_invitado(alp, &mut al_bytes) {
        return e;
    }
    let mut al = [0u32; 6];
    for i in 0..6 {
        al[i] = u32::from_ne_bytes([
            al_bytes[i * 4],
            al_bytes[i * 4 + 1],
            al_bytes[i * 4 + 2],
            al_bytes[i * 4 + 3],
        ]);
    }
    let n = (size as usize).min(512);
    let mut b = [0u8; 512];
    if n > 0 {
        if let Err(e) = leer_invitado(buf, &mut b[..n]) {
            return e;
        }
    }
    let plan = match parsear_setattrlist(al, &b[..n]) {
        Ok(p) => p,
        Err(ErrorSetattr::AtributosNoModificables) => {
            unsafe {
                logf_(
                    c"    setattrlist: atributos no modificables common=0x%x vol=0x%x dir=0x%x file=0x%x fork=0x%x\n".as_ptr(),
                    al[1], al[2], al[3], al[4], al[5],
                );
            }
            return -D_EINVAL;
        }
        Err(ErrorSetattr::BuferCorto) => return -D_EINVAL,
    };

    // Comprobar existencia y si es enlace simbólico vía `SYS_newfstatat` (struct stat Linux x86_64: 144 bytes, st_mode en +24).
    let mut st = [0u8; 144];
    let st_flags = if nofollow { AT_SYMLINK_NOFOLLOW_LINUX } else { 0 };
    // SAFETY: `hp` termina en NUL y `st` es un búfer propio de 144 bytes.
    if unsafe { syscall(SYS_NEWFSTATAT, AT_FDCWD_LINUX, hp, st.as_mut_ptr(), st_flags) } != 0 {
        return err_darwin();
    }
    let st_mode = u32::from_ne_bytes([st[24], st[25], st[26], st[27]]);
    let es_enlace = (st_mode & S_IFMT) == S_IFLNK;

    if plan.actualizar_chown {
        let r = chown_result(if nofollow {
            unsafe { lchown(hp, plan.uid, plan.gid) }
        } else {
            unsafe { chown(hp, plan.uid, plan.gid) }
        });
        if r != 0 {
            return r;
        }
    }
    if let Some(mode) = plan.mode {
        if !es_enlace && unsafe { chmod(hp, mode) } != 0 {
            return err_darwin();
        }
    }
    if let Some(flags) = plan.flags {
        unsafe {
            let _ = lsetxattr(hp, c"user.tahoe.flags".as_ptr(), (&flags as *const u32).cast(), 4, 0);
        }
    }
    if let Some(fi) = plan.finder_info {
        if fi != [0u8; 32] {
            unsafe {
                let _ = lsetxattr(hp, c"user.com.apple.FinderInfo".as_ptr(), fi.as_ptr().cast(), 32, 0);
            }
        } else {
            unsafe {
                let _ = lremovexattr(hp, c"user.com.apple.FinderInfo".as_ptr());
            }
        }
    }
    if plan.actualizar_tiempos {
        let ts = [
            Timespec { tv_sec: plan.ts_acceso.0, tv_nsec: plan.ts_acceso.1 },
            Timespec { tv_sec: plan.ts_mod.0, tv_nsec: plan.ts_mod.1 },
        ];
        if unsafe { utimensat(AT_FDCWD_LINUX, hp, ts.as_ptr(), st_flags) } != 0 {
            return err_darwin();
        }
    }
    0
}

unsafe extern "C" fn bsd_setattrlist(c: *mut Ctx) -> c_long {
    let (a0, a1, a2, a3, a4) = unsafe { ((*c).a[0], (*c).a[1], (*c).a[2], (*c).a[3], (*c).a[4]) };
    let mut p = [0u8; 4400];
    if let Err(e) = resolver_ruta(a0, &mut p) {
        return e;
    }
    setattr_common(p.as_ptr().cast(), (a4 & (1 | 0x800)) != 0, a1, a2, a3)
}

unsafe extern "C" fn bsd_fsetattrlist(c: *mut Ctx) -> c_long {
    let (fd, a1, a2, a3) = unsafe { ((*c).a[0] as i32, (*c).a[1], (*c).a[2], (*c).a[3]) };
    if linux_guest_es_ro() && dfd_en_raiz_linux(fd) {
        return -D_EROFS;
    }
    let mut num = [0u8; 16];
    let mut p = [0u8; 64];
    escribir_cstr(&mut p, &[b"/proc/self/fd/", fmt_i32(fd, &mut num)]);
    setattr_common(p.as_ptr().cast(), false, a1, a2, a3)
}

unsafe extern "C" fn bsd_setattrlistat(c: *mut Ctx) -> c_long {
    let (a0, a1, a2, a3, a4, a5) =
        unsafe { ((*c).a[0], (*c).a[1], (*c).a[2], (*c).a[3], (*c).a[4], (*c).a[5]) };
    let d = dirfd_a_linux(a0 as i32);
    let mut g = [0u8; 4400];
    if let Err(e) = resolver_ruta_dfd(d, a1, &mut g) {
        return e;
    }
    let g_bytes = unsafe { CStr::from_ptr(g.as_ptr().cast()) }.to_bytes();
    let mut p = [0u8; 4500];
    if g_bytes.first() != Some(&b'/') && d != AT_FDCWD_LINUX {
        let mut num = [0u8; 16];
        escribir_cstr(&mut p, &[b"/proc/self/fd/", fmt_i32(d, &mut num), b"/", g_bytes]);
    } else {
        escribir_cstr(&mut p, &[g_bytes]);
    }
    setattr_common(p.as_ptr().cast(), (a5 & (1 | 0x800)) != 0, a2, a3, a4)
}

unsafe extern "C" fn bsd_renameat(c: *mut Ctx) -> c_long {
    let (d0, a1, d2, a3) = unsafe { ((*c).a[0] as i32, (*c).a[1], (*c).a[2] as i32, (*c).a[3]) };
    let ld0 = dirfd_a_linux(d0);
    let ld2 = dirfd_a_linux(d2);
    let mut a = [0u8; 4400];
    let mut b = [0u8; 4400];
    if let Err(e) = resolver_ruta_dfd(ld0, a1, &mut a) {
        return e;
    }
    if let Err(e) = resolver_ruta_dfd(ld2, a3, &mut b) {
        return e;
    }
    ret_cint(unsafe { renameat(ld0, a.as_ptr().cast(), ld2, b.as_ptr().cast()) })
}

unsafe extern "C" fn bsd_renameatx(c: *mut Ctx) -> c_long {
    let (d0, a1, d2, a3, flags) = unsafe {
        ((*c).a[0] as i32, (*c).a[1], (*c).a[2] as i32, (*c).a[3], (*c).a[4] as u32)
    };
    let ld0 = dirfd_a_linux(d0);
    let ld2 = dirfd_a_linux(d2);
    let mut a = [0u8; 4400];
    let mut b = [0u8; 4400];
    if let Err(e) = resolver_ruta_dfd(ld0, a1, &mut a) {
        return e;
    }
    if let Err(e) = resolver_ruta_dfd(ld2, a3, &mut b) {
        return e;
    }
    let lf = renombrar_a_linux(flags);
    let r = unsafe {
        syscall(
            SYS_RENAMEAT2,
            ld0,
            a.as_ptr().cast::<c_char>(),
            ld2,
            b.as_ptr().cast::<c_char>(),
            lf,
        )
    };
    if r < 0 { err_darwin() } else { r }
}

unsafe extern "C" fn bsd_unlinkat(c: *mut Ctx) -> c_long {
    let (d0, a1, flags) = unsafe { ((*c).a[0] as i32, (*c).a[1], (*c).a[2] as u32) };
    let ld0 = dirfd_a_linux(d0);
    let mut p = [0u8; 4400];
    if let Err(e) = resolver_ruta_dfd(ld0, a1, &mut p) {
        return e;
    }
    ret_cint(unsafe { unlinkat(ld0, p.as_ptr().cast(), unlinkat_a_linux(flags)) })
}

unsafe extern "C" fn bsd_mkdirat(c: *mut Ctx) -> c_long {
    let (d0, a1, mode) = unsafe { ((*c).a[0] as i32, (*c).a[1], (*c).a[2] as c_uint) };
    let ld0 = dirfd_a_linux(d0);
    let mut p = [0u8; 4400];
    if let Err(e) = resolver_ruta_dfd(ld0, a1, &mut p) {
        return e;
    }
    ret_cint(unsafe { mkdirat(ld0, p.as_ptr().cast(), mode) })
}

unsafe extern "C" fn bsd_symlinkat(c: *mut Ctx) -> c_long {
    let (a0, d1, a2) = unsafe { ((*c).a[0], (*c).a[1] as i32, (*c).a[2]) };
    let ld1 = dirfd_a_linux(d1);
    let mut tgt = [0u8; 4096];
    if unsafe { safe_string(a0, tgt.as_mut_ptr().cast(), tgt.len()) } != 0 {
        return -D_EFAULT;
    }
    let mut l = [0u8; 4400];
    if let Err(e) = resolver_ruta_dfd(ld1, a2, &mut l) {
        return e;
    }
    let tgt_bytes = unsafe { CStr::from_ptr(tgt.as_ptr().cast()) }.to_bytes();
    let mut ht = [0u8; 4400];
    host_link_target(tgt_bytes, &mut ht);
    ret_cint(unsafe { symlinkat(ht.as_ptr().cast(), ld1, l.as_ptr().cast()) })
}

unsafe extern "C" fn bsd_fchmodat(c: *mut Ctx) -> c_long {
    let (d0, a1, mode) = unsafe { ((*c).a[0] as i32, (*c).a[1], (*c).a[2] as c_uint) };
    let ld0 = dirfd_a_linux(d0);
    let mut p = [0u8; 4400];
    if let Err(e) = resolver_ruta_dfd(ld0, a1, &mut p) {
        return e;
    }
    ret_cint(unsafe { fchmodat(ld0, p.as_ptr().cast(), mode, 0) })
}

unsafe extern "C" fn bsd_fchownat(c: *mut Ctx) -> c_long {
    let (d0, a1, uid, gid, flags) = unsafe {
        (
            (*c).a[0] as i32,
            (*c).a[1],
            (*c).a[2] as c_uint,
            (*c).a[3] as c_uint,
            (*c).a[4] as u32,
        )
    };
    let ld0 = dirfd_a_linux(d0);
    let mut p = [0u8; 4400];
    if let Err(e) = resolver_ruta_dfd(ld0, a1, &mut p) {
        return e;
    }
    chown_result(unsafe {
        fchownat(ld0, p.as_ptr().cast(), uid, gid, nofollow_a_linux(flags))
    })
}

unsafe extern "C" fn bsd_linkat(c: *mut Ctx) -> c_long {
    let (d0, a1, d2, a3) = unsafe { ((*c).a[0] as i32, (*c).a[1], (*c).a[2] as i32, (*c).a[3]) };
    let ld0 = dirfd_a_linux(d0);
    let ld2 = dirfd_a_linux(d2);
    let mut a = [0u8; 4400];
    let mut b = [0u8; 4400];
    if let Err(e) = resolver_ruta_dfd(ld0, a1, &mut a) {
        return e;
    }
    if let Err(e) = resolver_ruta_dfd(ld2, a3, &mut b) {
        return e;
    }
    ret_cint(unsafe { linkat(ld0, a.as_ptr().cast(), ld2, b.as_ptr().cast(), 0) })
}

fn resolver_ruta_dfd(dfd: c_int, addr: u64, out: &mut [u8; 4400]) -> Result<(), c_long> {
    resolver_ruta_dfd_modo(dfd, addr, false, out)
}

unsafe extern "C" fn bsd_poll(c: *mut Ctx) -> c_long {
    let (addr, n, ms) = unsafe { ((*c).a[0], (*c).a[1] as u32, (*c).a[2] as c_int) };
    nucleo_poll(addr, n, ms)
}

unsafe extern "C" fn bsd_mincore(c: *mut Ctx) -> c_long {
    let (addr, len, vec) = unsafe { ((*c).a[0], (*c).a[1], (*c).a[2]) };
    // SAFETY: el kernel Linux valida las direcciones `addr` y `vec`; el bit 0 (`MINCORE_INCORE`) coincide con Darwin.
    let r = unsafe { syscall(SYS_MINCORE, addr as usize, len as usize, vec as usize) };
    if r < 0 { err_darwin() } else { 0 }
}

unsafe extern "C" fn bsd_vfs_purge(_c: *mut Ctx) -> c_long {
    // SAFETY: `sync` no tiene argumentos ni precondiciones.
    unsafe { syscall(SYS_SYNC) };
    0
}

unsafe extern "C" fn bsd_ffsctl(_c: *mut Ctx) -> c_long {
    -D_ENOTSUP
}

unsafe extern "C" fn bsd_clonefileat(c: *mut Ctx) -> c_long {
    let (src_dfd_raw, src_addr, dst_dfd_raw, dst_addr, flags) = unsafe {
        (
            (*c).a[0] as i32,
            (*c).a[1],
            (*c).a[2] as i32,
            (*c).a[3],
            (*c).a[4] as u32,
        )
    };
    let src_dfd = dirfd_a_linux(src_dfd_raw);
    let dst_dfd = dirfd_a_linux(dst_dfd_raw);
    let mut src_p = [0u8; 4400];
    if let Err(e) = resolver_ruta_dfd_modo(src_dfd, src_addr, true, &mut src_p) {
        return e;
    }
    let mut dst_p = [0u8; 4400];
    if let Err(e) = resolver_ruta_dfd_modo(dst_dfd, dst_addr, false, &mut dst_p) {
        return e;
    }
    let nofollow = (flags & 1) != 0;
    let mut st = [0u8; 144];
    let st_flags = if nofollow { AT_SYMLINK_NOFOLLOW_LINUX } else { 0 };
    // SAFETY: `src_p` termina en NUL y `st` tiene 144 bytes.
    if unsafe { syscall(SYS_NEWFSTATAT, src_dfd, src_p.as_ptr(), st.as_mut_ptr(), st_flags) } != 0 {
        return err_darwin();
    }
    let st_mode = u32::from_ne_bytes([st[24], st[25], st[26], st[27]]);
    let ftype = st_mode & S_IFMT;
    if ftype == S_IFLNK {
        let mut target = [0u8; 4096];
        // SAFETY: `src_p` termina en NUL y `target` tiene 4096 bytes.
        let n = unsafe { syscall(SYS_READLINKAT, src_dfd, src_p.as_ptr(), target.as_mut_ptr(), target.len() - 1) };
        if n < 0 {
            return err_darwin();
        }
        target[n as usize] = 0;
        // SAFETY: ambas rutas terminan en NUL.
        return ret_cint(unsafe { symlinkat(target.as_ptr().cast(), dst_dfd, dst_p.as_ptr().cast()) });
    }
    if ftype != S_IFREG {
        // Para directorios u otros nodos especiales devolvemos ENOTSUP (copyfile recurre a copia recursiva).
        return -D_ENOTSUP;
    }
    // SAFETY: `src_p` termina en NUL.
    let sfd = unsafe { syscall(SYS_OPENAT, src_dfd, src_p.as_ptr(), O_RDONLY_CLOEXEC, 0) } as c_int;
    if sfd < 0 {
        return err_darwin();
    }
    let mode = (st_mode & 0o7777) as c_uint;
    // SAFETY: `dst_p` termina en NUL; `O_EXCL` exige que el destino no exista (semántica de `clonefileat`).
    let dfd = unsafe { syscall(SYS_OPENAT, dst_dfd, dst_p.as_ptr(), O_WRONLY_CREAT_EXCL_CLOEXEC, mode) } as c_int;
    if dfd < 0 {
        let err = err_darwin();
        // SAFETY: cierra `sfd`.
        unsafe { close(sfd) };
        return err;
    }
    // Intento de reflink real (`FICLONE`); si el filesystem no lo soporta, copiamos los datos.
    // SAFETY: ambos fds están abiertos.
    let mut ok = unsafe { syscall(SYS_IOCTL, dfd, FICLONE_IOCTL, sfd) } == 0;
    let mut err_copia: c_long = 0;
    if !ok {
        ok = true;
        let mut buf = [0u8; 32768];
        loop {
            // SAFETY: `sfd` abierto y `buf` escribible.
            let nr = unsafe { read(sfd, buf.as_mut_ptr(), buf.len()) };
            if nr == 0 {
                break;
            }
            if nr < 0 {
                err_copia = err_darwin();
                ok = false;
                break;
            }
            let mut off = 0usize;
            let total = nr as usize;
            while off < total {
                // SAFETY: `dfd` abierto y `buf[off..total]` legible.
                let nw = unsafe { syscall(SYS_WRITE, dfd, buf.as_ptr().add(off), total - off) };
                if nw <= 0 {
                    err_copia = err_darwin();
                    ok = false;
                    break;
                }
                off += nw as usize;
            }
            if !ok {
                break;
            }
        }
    }
    // SAFETY: cierra ambos descriptores.
    unsafe {
        close(dfd);
        close(sfd);
    }
    if !ok {
        // SAFETY: limpia el destino incompleto si la copia falló.
        unsafe { unlinkat(dst_dfd, dst_p.as_ptr().cast(), 0) };
        return if err_copia != 0 { err_copia } else { -D_EFAULT };
    }
    0
}

/// Registra todas las syscalls BSD de `emu_fs2` en el mismo orden que `emu_fs2.c`.
// SAFETY: símbolo único que coincide con `void emu_fs2_init(void)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn emu_fs2_init() {
    // SAFETY: registro de manejadores `EmuFn` durante la inicialización.
    unsafe {
        reg_bsd(230, bsd_poll);
        reg_bsd(417, bsd_poll);
        reg_bsd(465, bsd_renameat);
        reg_bsd(488, bsd_renameatx);
        reg_bsd(472, bsd_unlinkat);
        reg_bsd(475, bsd_mkdirat);
        reg_bsd(221, bsd_setattrlist);
        reg_bsd(229, bsd_fsetattrlist);
        reg_bsd(524, bsd_setattrlistat);
        reg_bsd(474, bsd_symlinkat);
        reg_bsd(467, bsd_fchmodat);
        reg_bsd(468, bsd_fchownat);
        reg_bsd(471, bsd_linkat);
        reg_bsd(136, bsd_mkdir);
        reg_bsd(137, bsd_rmdir);
        reg_bsd(10, bsd_unlink);
        reg_bsd(15, bsd_chmod);
        reg_bsd(282, bsd_chmod_extended);
        reg_bsd(283, bsd_fchmod_extended);
        reg_bsd(36, bsd_ok); // sync
        reg_bsd(78, bsd_mincore);
        reg_bsd(180, bsd_ok); // kdebug_trace
        reg_bsd(245, bsd_ffsctl);
        reg_bsd(455, bsd_vfs_purge);
        reg_bsd(462, bsd_clonefileat);
        reg_bsd(364, bsd_lchown);
        reg_bsd(34, bsd_chflags);
        reg_bsd(35, bsd_fchflags);
        reg_bsd(234, bsd_no_xattr);
        reg_bsd(142, bsd_gethostuuid);
        reg_bsd(16, bsd_chown);
        reg_bsd(254, bsd_lchown);
        reg_bsd(200, bsd_truncate);
        reg_bsd(132, bsd_mkfifo);
        reg_bsd(128, bsd_rename);
        reg_bsd(9, bsd_link);
        reg_bsd(57, bsd_symlink);
        reg_bsd(124, bsd_fchmod);
        reg_bsd(123, bsd_fchown);
        reg_bsd(201, bsd_ftruncate);
        reg_bsd(95, bsd_fsync);
        reg_bsd(131, bsd_flock);
        reg_bsd(89, bsd_getdtablesize);
        reg_bsd(120, bsd_readv);
        reg_bsd(121, bsd_writev);
        reg_bsd(138, bsd_utimes);
        reg_bsd(286, bsd_gettid);
        reg_bsd(79, bsd_getgroups_provisional);
        reg_bsd(93, bsd_select);
        reg_bsd(394, bsd_pselect);
        reg_bsd(203, bsd_ok);
        reg_bsd(204, bsd_ok);
        reg_bsd(80, bsd_ok);
        reg_bsd(23, bsd_ok);
        reg_bsd(181, bsd_ok);
        reg_bsd(182, bsd_ok);
        reg_bsd(183, bsd_ok);
    }
}
