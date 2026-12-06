//! Frontera FFI del subsistema de sistema de archivos, memoria y volúmenes (reemplazo completo de `emu_fs.c`).
//!
//! Exporta los 16 símbolos C declarados en `tahoe.h` (`darwin_dev`, `guest_uid`, `guest_gid`,
//! `tahoe_host_passthrough`, `tahoe_dev_alias`, `sys_volume_present`, `sys_volumes_mount`,
//! `tahoe_metal_path`, `tahoe_metal_guest`, `tahoe_flags_fd`, `tahoe_flags_path`, `vfs_fsids`,
//! `populate_data_volume`, `data_log_storage`, `emu_fs_init`, `emu_fs_xattr_init`) y registra las
//! 43 syscalls BSD del módulo.
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::{CStr, c_char, c_int, c_long, c_uint, c_ulong, c_void};
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use core::{mem, ptr, slice};

use super::archivos::{
    acceso_a_linux, dirfd_a_linux, estado_fd_a_darwin, estado_fd_a_linux, nofollow_a_linux,
};
use super::candado::{Timespec, soltar, tomar};
use super::errno::a_darwin;
use super::fs::{
    A_CMN_FULLPATH, A_CMN_PARENTID, A_CMN_PAROBJID, AMFI_SYSCALL_CHECK_DYLD_POLICY_SELF,
    AttrObjetoMeta, AttrVolumenMeta, EMU_DISK_MAJOR, EMU_DISKS, FID_N, FirmlinkTabla,
    KNOWN_BULK_COMMON, KNOWN_BULK_FILE, KNOWN_VOL_ATTRS, KNOWN_VOL_COMMON, LINUX_DISK_MINOR,
    LINUX_MOUNT_GUEST, LinuxRootMode, METAL_GUEST, MNT_DONTBROWSE, MNT_DOVOLFS, MNT_JOURNALED,
    MNT_LOCAL, MNT_MULTILABEL, MNT_NODEV, MNT_NOSUID, MNT_RDONLY, MNT_ROOTFS, MNT_UPDATE,
    ROOT_VOLUME_MINOR, accessx_a_modo, amfi_dyld_policy_flags, codificar_dirent_darwin,
    darwin_dev_calc, decodificar_fstore, emu_disk_node, es_host_passthrough, fid_hash, filtrar_listxattr,
    flock_tipo_a_darwin, flock_tipo_a_linux, indice_sysvol_en_host, linux_major, linux_makedev,
    linux_minor, lseek_whence_a_linux, mmap_flags_a_linux, mwl_resolver_entrada, pack_entry,
    pack_volumen, parsear_dev_ttys, parsear_linea_mountinfo_tmpfs, parsear_linux_root_mode,
    sufijo_linux_invitado, sufijo_metal_anfitrion, sufijo_metal_invitado,
};
use super::fs2::tahoe_resolve_skip as resolve_skip;
use super::iokit_linux::{parsear_volsize_texto, repartir_espacio_apfs};
use super::runtime_ffi::{
    Cerrojo, Ctx, D_EACCES, D_EBADF, D_EFAULT, D_EINVAL, D_ENOATTR, D_ENOENT, D_ENOMEM, D_ENOSYS,
    D_ENOTSUP, D_ERANGE, D_EROFS, FD_INTERNAL_BASE, __errno_location, access, err_darwin,
    escribir_invitado, escribir_u64, getpid, leer_invitado, leer_u64, logf_, reg_bsd, safe_string,
    trace_all,
};
use super::stat_darwin::{StatDatos, StatfsDatos, codificar as codificar_stat, codificar_statfs};

const D_E2BIG: c_long = 7;
const D_EBUSY: c_long = 16;

// Constantes Linux x86_64 verificadas mediante `_Static_assert` en Colab.
const AT_FDCWD: c_int = -100;
const AT_SYMLINK_NOFOLLOW: c_int = 0x100;
const AT_EACCESS: c_int = 0x200;
const AT_NO_AUTOMOUNT: c_int = 0x800;
const AT_EMPTY_PATH: c_int = 0x1000;
const STATX_MNT_ID: c_uint = 0x1000;

const O_RDONLY: c_int = 0;
const O_WRONLY: c_int = 1;
const O_RDWR: c_int = 2;
const O_CREAT: c_int = 0x40;
const O_EXCL: c_int = 0x80;
const O_TRUNC: c_int = 0x200;
const O_APPEND: c_int = 0x400;
const O_NONBLOCK: c_int = 0x800;
const O_DIRECTORY: c_int = 0x10000;
const O_NOFOLLOW: c_int = 0x20000;
const O_CLOEXEC: c_int = 0x80000;
const LINUX_VOL_MARK: u64 = 0xffff_ffff_ffff_fffc;

const PROT_READ: c_int = 1;
const PROT_WRITE: c_int = 2;
const MAP_SHARED: c_int = 0x01;
const MADV_FREE: c_int = 8;

const F_DUPFD: c_int = 0;
const F_GETFD: c_int = 1;
const F_SETFD: c_int = 2;
const F_GETFL: c_int = 3;
const F_SETFL: c_int = 4;
const F_GETLK: c_int = 5;
const F_SETLK: c_int = 6;
const F_SETLKW: c_int = 7;
const F_OFD_GETLK: c_int = 36;
const F_OFD_SETLK: c_int = 37;
const F_OFD_SETLKW: c_int = 38;
const F_SETLEASE: c_int = 1024;
const F_GETLEASE: c_int = 1025;
const F_DUPFD_CLOEXEC: c_int = 1030;

const FALLOC_FL_KEEP_SIZE: c_int = 1;
const FALLOC_FL_PUNCH_HOLE: c_int = 2;
const XATTR_CREATE: c_int = 1;
const XATTR_REPLACE: c_int = 2;

const LINUX_ERANGE: c_int = 34;
const LINUX_ENOSYS: c_int = 38;
const LINUX_ENODATA: c_int = 61;
const LINUX_ENOTSUP: c_int = 95;
const LINUX_TMPFS_MAGIC: i64 = 0x0102_1994;

const SYS_FSTAT: c_long = 5;
const SYS_PREAD64: c_long = 17;
const SYS_PWRITE64: c_long = 18;
const SYS_STATFS: c_long = 137;
const SYS_FSTATFS: c_long = 138;
const SYS_MOUNT: c_long = 165;
const SYS_UMOUNT2: c_long = 166;
const SYS_GETDENTS64: c_long = 217;
const SYS_OPENAT: c_long = 257;
const SYS_NEWFSTATAT: c_long = 262;
const SYS_STATX: c_long = 332;
const SYS_FACCESSAT2: c_long = 439;

const S_IFMT: u32 = 0o17_0000;
const S_IFCHR: u32 = 0o02_0000;
const S_IFDIR: u32 = 0o04_0000;
const S_IFBLK: u32 = 0o06_0000;
const S_IFREG: u32 = 0o10_0000;
const S_IFLNK: u32 = 0o12_0000;

const DT_CHR: u8 = 2;
const DT_DIR: u8 = 4;
const DT_BLK: u8 = 6;
const DT_LNK: u8 = 10;

const XATTR_VAL_MAX: usize = 65536;

/// Espejo exacto de `struct stat` de Linux x86_64 (144 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
struct LinuxStat {
    st_dev: u64,
    st_ino: u64,
    st_nlink: u64,
    st_mode: u32,
    st_uid: u32,
    st_gid: u32,
    _pad0: i32,
    st_rdev: u64,
    st_size: i64,
    st_blksize: i64,
    st_blocks: i64,
    st_atim: Timespec,
    st_mtim: Timespec,
    st_ctim: Timespec,
    _reserved: [i64; 3],
}

/// Espejo exacto de `struct statfs` de Linux x86_64 (120 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
struct LinuxStatfs {
    f_type: i64,
    f_bsize: i64,
    f_blocks: u64,
    f_bfree: u64,
    f_bavail: u64,
    f_files: u64,
    f_ffree: u64,
    f_fsid: [i32; 2],
    f_namelen: i64,
    f_frsize: i64,
    f_flags: i64,
    f_spare: [i64; 4],
}

/// Espejo de `struct statx` de Linux x86_64 (256 bytes; solo se usan `stx_mask` y `stx_mnt_id`).
#[repr(C)]
struct LinuxStatx {
    stx_mask: u32,
    _mid: [u8; 140],
    stx_mnt_id: u64,
    _tail: [u8; 104],
}

/// Espejo exacto de `struct flock` de Linux x86_64 (32 bytes).
#[repr(C)]
struct LinuxFlock {
    l_type: i16,
    l_whence: i16,
    _pad: i32,
    l_start: i64,
    l_len: i64,
    l_pid: i32,
    _pad2: i32,
}

/// Entrada y cabecera de la tabla compartida `fid_shm` (`/dev/shm/tahoe.<tag>.fid`).
const FID_PATH: usize = 248;

#[repr(C)]
struct FidEnt {
    ino: u64,
    path: [u8; FID_PATH],
}

#[repr(C)]
struct FidShm {
    lk: AtomicU32,
    _pad: u32,
    e: [FidEnt; FID_N],
}

const _: () = {
    assert!(mem::size_of::<LinuxStat>() == 144);
    assert!(mem::offset_of!(LinuxStat, st_mode) == 24);
    assert!(mem::offset_of!(LinuxStat, st_size) == 48);
    assert!(mem::offset_of!(LinuxStat, st_atim) == 72);
    assert!(mem::size_of::<LinuxStatfs>() == 120);
    assert!(mem::offset_of!(LinuxStatfs, f_fsid) == 56);
    assert!(mem::size_of::<LinuxStatx>() == 256);
    assert!(mem::offset_of!(LinuxStatx, stx_mnt_id) == 144);
    assert!(mem::size_of::<LinuxFlock>() == 32);
    assert!(mem::offset_of!(LinuxFlock, l_start) == 8);
    assert!(mem::offset_of!(LinuxFlock, l_pid) == 24);
    assert!(mem::size_of::<FidEnt>() == 256);
};

extern "C" {
    static tahoe_root: *const c_char;
    static cache_guest_path: [c_char; 1024];
    static cache_ino: u64;

    fn darwin_open_flags(darwin_flags: c_int) -> c_int;
    fn open_symlink(dfd: c_int, p: *const c_char, dflags: c_int, lflags: c_int, fd: c_long) -> c_long;
    fn cs_file_platform(fd: c_int) -> c_int;
    fn fsevents_open() -> c_int;
    fn vfs_event_signal(vq: u32);
    fn diag_target() -> c_int;
    fn diag_all() -> c_int;

    fn getenv(name: *const c_char) -> *const c_char;
    fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
    fn openat(dfd: c_int, path: *const c_char, oflag: c_int, ...) -> c_int;
    fn read(fd: c_int, buf: *mut u8, n: usize) -> isize;
    fn write(fd: c_int, buf: *const u8, n: usize) -> isize;
    fn close(fd: c_int) -> c_int;
    fn lseek(fd: c_int, off: i64, whence: c_int) -> i64;
    fn readlink(path: *const c_char, buf: *mut c_char, bufsiz: usize) -> isize;
    fn realpath(path: *const c_char, resolved: *mut c_char) -> *mut c_char;
    fn getcwd(buf: *mut c_char, size: usize) -> *mut c_char;
    fn mkdir(path: *const c_char, mode: c_uint) -> c_int;
    fn rmdir(path: *const c_char) -> c_int;
    fn unlink(path: *const c_char) -> c_int;
    fn symlink(target: *const c_char, linkpath: *const c_char) -> c_int;
    fn chmod(path: *const c_char, mode: c_uint) -> c_int;
    fn chdir(path: *const c_char) -> c_int;
    fn fchdir(fd: c_int) -> c_int;
    fn dup(oldfd: c_int) -> c_int;
    fn dup2(oldfd: c_int, newfd: c_int) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn fdatasync(fd: c_int) -> c_int;
    fn ftruncate(fd: c_int, len: i64) -> c_int;
    fn fallocate(fd: c_int, mode: c_int, off: i64, len: i64) -> c_int;
    fn faccessat(dfd: c_int, path: *const c_char, mode: c_int, flags: c_int) -> c_int;
    fn mmap(addr: *mut u8, len: usize, prot: c_int, flags: c_int, fd: c_int, off: i64) -> *mut u8;
    fn munmap(addr: *mut c_void, len: usize) -> c_int;
    fn mprotect(addr: *mut c_void, len: usize, prot: c_int) -> c_int;
    fn madvise(addr: *mut c_void, len: usize, advice: c_int) -> c_int;
    fn getuid() -> c_uint;
    fn geteuid() -> c_uint;
    fn getgid() -> c_uint;
    fn getegid() -> c_uint;

    fn fgetxattr(fd: c_int, name: *const c_char, value: *mut c_void, size: usize) -> isize;
    fn lgetxattr(path: *const c_char, name: *const c_char, value: *mut c_void, size: usize) -> isize;
    fn getxattr(path: *const c_char, name: *const c_char, value: *mut c_void, size: usize) -> isize;
    fn fsetxattr(fd: c_int, name: *const c_char, value: *const c_void, size: usize, flags: c_int) -> c_int;
    fn lsetxattr(path: *const c_char, name: *const c_char, value: *const c_void, size: usize, flags: c_int) -> c_int;
    fn setxattr(path: *const c_char, name: *const c_char, value: *const c_void, size: usize, flags: c_int) -> c_int;
    fn fremovexattr(fd: c_int, name: *const c_char) -> c_int;
    fn lremovexattr(path: *const c_char, name: *const c_char) -> c_int;
    fn removexattr(path: *const c_char, name: *const c_char) -> c_int;
    fn flistxattr(fd: c_int, list: *mut c_char, size: usize) -> isize;
    fn llistxattr(path: *const c_char, list: *mut c_char, size: usize) -> isize;
    fn listxattr(path: *const c_char, list: *mut c_char, size: usize) -> isize;

    fn malloc(size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    fn strerror(errnum: c_int) -> *const c_char;
    fn syscall(n: c_long, ...) -> c_long;
}

// ---- Ayudantes básicos ----

struct BufMalloc {
    ptr: *mut u8,
    len: usize,
}

impl BufMalloc {
    fn nuevo(len: usize) -> Option<Self> {
        let alloc = len.max(1);
        // SAFETY: `malloc(alloc)` con `alloc >= 1` devuelve NULL o memoria válida.
        let p = unsafe { malloc(alloc) }.cast::<u8>();
        if p.is_null() { None } else { Some(Self { ptr: p, len }) }
    }

    fn as_slice(&self) -> &[u8] {
        if self.len == 0 {
            &[]
        } else {
            // SAFETY: `self.ptr` tiene al menos `self.len` bytes válidos.
            unsafe { slice::from_raw_parts(self.ptr, self.len) }
        }
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        if self.len == 0 {
            &mut []
        } else {
            // SAFETY: acceso exclusivo `&mut self` sobre `self.len` bytes.
            unsafe { slice::from_raw_parts_mut(self.ptr, self.len) }
        }
    }
}

impl Drop for BufMalloc {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: `self.ptr` fue asignado por `malloc` y se libera una sola vez.
            unsafe { free(self.ptr.cast()) };
        }
    }
}

fn errno_linux() -> c_int {
    // SAFETY: `__errno_location` devuelve el errno del hilo actual.
    unsafe { *__errno_location() }
}

fn cstr_bytes(buf: &[u8]) -> &[u8] {
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    &buf[..n]
}

fn escribir_cstr(dst: &mut [u8], partes: &[&[u8]]) -> usize {
    if dst.is_empty() {
        return 0;
    }
    let max = dst.len() - 1;
    let mut pos = 0usize;
    for p in partes {
        let k = p.len().min(max - pos);
        dst[pos..pos + k].copy_from_slice(&p[..k]);
        pos += k;
    }
    dst[pos] = 0;
    pos
}

fn fmt_u32(mut v: u32, buf: &mut [u8; 16]) -> &[u8] {
    let mut k = buf.len();
    loop {
        k -= 1;
        buf[k] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    &buf[k..]
}

fn fmt_i32(v: i32, buf: &mut [u8; 16]) -> &[u8] {
    if v >= 0 {
        return fmt_u32(v as u32, buf);
    }
    let mut tmp = [0u8; 16];
    let mag = fmt_u32(v.unsigned_abs(), &mut tmp);
    let k = buf.len() - mag.len() - 1;
    buf[k] = b'-';
    buf[k + 1..].copy_from_slice(mag);
    &buf[k..]
}

fn root_bytes() -> &'static [u8] {
    // SAFETY: `tahoe_root` se inicializa antes de crear hilos y no cambia durante la ejecución.
    let p = unsafe { tahoe_root };
    if p.is_null() {
        b""
    } else {
        // SAFETY: cadena C de vida estática terminada en NUL.
        unsafe { CStr::from_ptr(p) }.to_bytes()
    }
}

fn leer_archivo(path: *const c_char, dst: &mut [u8]) -> Option<usize> {
    if dst.is_empty() {
        return None;
    }
    // SAFETY: `path` termina en NUL.
    let fd = unsafe { open(path, O_RDONLY | O_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    let mut total = 0usize;
    let max = dst.len() - 1;
    while total < max {
        // SAFETY: `total < max < dst.len()` y `fd` está abierto.
        let n = unsafe { read(fd, dst.as_mut_ptr().add(total), max - total) };
        if n <= 0 {
            break;
        }
        total += n as usize;
    }
    // SAFETY: cierra `fd`.
    unsafe { close(fd) };
    dst[total] = 0;
    Some(total)
}

fn leer_cadena_invitado(addr: u64, out: &mut [u8]) -> Result<usize, c_long> {
    // SAFETY: `out` es escribible con `out.len()` bytes; `safe_string` valida `addr` y pone NUL.
    if unsafe { safe_string(addr, out.as_mut_ptr().cast(), out.len()) } != 0 {
        return Err(-D_EFAULT);
    }
    Ok(cstr_bytes(out).len())
}

fn linux_stat_zero() -> LinuxStat {
    // SAFETY: `LinuxStat` es un struct C POD compuesto únicamente por enteros.
    unsafe { mem::zeroed() }
}

fn linux_statfs_zero() -> LinuxStatfs {
    // SAFETY: `LinuxStatfs` es un struct C POD compuesto únicamente por enteros.
    unsafe { mem::zeroed() }
}

fn sys_fstatat(dfd: c_int, path: *const c_char, st: &mut LinuxStat, flags: c_int) -> c_int {
    // SAFETY: `path` es NUL-terminado y `st` es un `LinuxStat` válido de 144 bytes.
    unsafe { syscall(SYS_NEWFSTATAT, dfd as c_long, path, st as *mut LinuxStat, flags as c_long) as c_int }
}

fn sys_stat(path: *const c_char, st: &mut LinuxStat) -> c_int {
    sys_fstatat(AT_FDCWD, path, st, 0)
}

fn sys_lstat(path: *const c_char, st: &mut LinuxStat) -> c_int {
    sys_fstatat(AT_FDCWD, path, st, AT_SYMLINK_NOFOLLOW)
}

fn sys_fstat(fd: c_int, st: &mut LinuxStat) -> c_int {
    // SAFETY: `st` es un `LinuxStat` válido de 144 bytes.
    unsafe { syscall(SYS_FSTAT, fd as c_long, st as *mut LinuxStat) as c_int }
}

fn sys_statfs(path: *const c_char, sf: &mut LinuxStatfs) -> c_int {
    // SAFETY: `path` termina en NUL y `sf` es un `LinuxStatfs` válido de 120 bytes.
    unsafe { syscall(SYS_STATFS, path, sf as *mut LinuxStatfs) as c_int }
}

fn sys_fstatfs(fd: c_int, sf: &mut LinuxStatfs) -> c_int {
    // SAFETY: `sf` es un `LinuxStatfs` válido de 120 bytes.
    unsafe { syscall(SYS_FSTATFS, fd as c_long, sf as *mut LinuxStatfs) as c_int }
}

// ---- Dispositivos, volúmenes del sistema, Metal y firmlinks ----

/// Convierte `(major, minor)` a `dev_t` de Darwin (`tahoe.h`).
// SAFETY: símbolo único que coincide con `uint32_t darwin_dev(unsigned, unsigned)`.
#[unsafe(no_mangle)]
pub extern "C" fn darwin_dev(ma: c_uint, mi: c_uint) -> u32 {
    darwin_dev_calc(ma, mi)
}

/// Traduce un UID del anfitrión al visto por macOS (`getuid() -> 0`).
// SAFETY: símbolo único que coincide con `uint32_t guest_uid(uint32_t)`.
#[unsafe(no_mangle)]
pub extern "C" fn guest_uid(u: u32) -> u32 {
    // SAFETY: `getuid` no dereferencia punteros.
    if u == unsafe { getuid() } { 0 } else { u }
}

/// Traduce un GID del anfitrión al visto por macOS (`getgid() -> 0`).
// SAFETY: símbolo único que coincide con `uint32_t guest_gid(uint32_t)`.
#[unsafe(no_mangle)]
pub extern "C" fn guest_gid(g: u32) -> u32 {
    // SAFETY: `getgid` no dereferencia punteros.
    if g == unsafe { getgid() } { 0 } else { g }
}

/// Indica (`1`/`0`) si `p` pasa directo al `/dev` del anfitrión.
///
/// # Safety
/// `p` debe ser una cadena C válida terminada en NUL.
// SAFETY: símbolo único que coincide con `int tahoe_host_passthrough(const char*)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tahoe_host_passthrough(p: *const c_char) -> c_int {
    if p.is_null() {
        return 0;
    }
    // SAFETY: precondición del llamador: `p` es una cadena C válida.
    c_int::from(es_host_passthrough(unsafe { CStr::from_ptr(p) }.to_bytes()))
}

/// Alias `/dev/ttysNNN` -> `/dev/pts/N` en `buf`, devolviendo `buf` o `p`.
///
/// # Safety
/// `p` debe ser una cadena C válida; `buf` debe tener `cap` bytes escribibles.
// SAFETY: símbolo único que coincide con `const char* tahoe_dev_alias(const char*, char*, size_t)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tahoe_dev_alias(p: *const c_char, buf: *mut c_char, cap: usize) -> *const c_char {
    if p.is_null() || buf.is_null() || cap == 0 {
        return p;
    }
    // SAFETY: precondición del llamador: `p` es una cadena C válida.
    let bytes = unsafe { CStr::from_ptr(p) }.to_bytes();
    let Some(n) = parsear_dev_ttys(bytes) else {
        return p;
    };
    let mut num = [0u8; 16];
    let s = fmt_u32(n, &mut num);
    // SAFETY: `buf` tiene `cap` bytes escribibles según precondición.
    let dst = unsafe { slice::from_raw_parts_mut(buf.cast::<u8>(), cap) };
    escribir_cstr(dst, &[b"/dev/pts/", s]);
    buf
}

fn emu_disk_stat(minor: usize, raw: bool) -> LinuxStat {
    let mut s = linux_stat_zero();
    let mut d = linux_stat_zero();
    if sys_stat(c"/dev".as_ptr(), &mut d) == 0 {
        s.st_dev = d.st_dev;
        s.st_atim = d.st_ctim;
        s.st_mtim = d.st_ctim;
        s.st_ctim = d.st_ctim;
    }
    s.st_mode = (if raw { S_IFCHR } else { S_IFBLK }) | 0o640;
    s.st_nlink = 1;
    s.st_uid = 0;
    s.st_gid = 5;
    s.st_rdev = linux_makedev(EMU_DISK_MAJOR, minor as u32);
    s.st_ino = 0x7ffe_0000 + (minor as u64) * 2 + u64::from(raw);
    s.st_blksize = 4096;
    s
}

struct SysVolume {
    on: &'static [u8],
    need: &'static [u8],
    minor: u32,
    mark: u64,
}

const SYS_VOLUMES: [SysVolume; 2] = [
    SysVolume {
        on: b"/System/Volumes/Data",
        need: b"/private",
        minor: 4,
        mark: 0xffff_ffff_ffff_fffe,
    },
    SysVolume {
        on: b"/System/Volumes/Preboot",
        need: b"/Cryptexes",
        minor: 5,
        mark: 0xffff_ffff_ffff_fffd,
    },
];

struct CacheVols {
    root_known: bool,
    root_dev: u64,
    root_mnt_id: u64,
    sysvol_known: bool,
    sysvol_id: [u64; 2],
    metal_dir_known: bool,
    metal_dir: *const c_char,
    metal_dev_known: bool,
    metal_dev: u64,
    linux_mode_known: bool,
    linux_mode: LinuxRootMode,
    volumes_known: bool,
    volumes_dev: u64,
    volumes_ino: u64,
}

// SAFETY: `metal_dir` proviene de `getenv` (entorno del proceso); todo acceso está serializado bajo `Cerrojo`.
unsafe impl Send for CacheVols {}

static VOLS: Cerrojo<CacheVols> = Cerrojo::nuevo(CacheVols {
    root_known: false,
    root_dev: u64::MAX,
    root_mnt_id: 0,
    sysvol_known: false,
    sysvol_id: [0; 2],
    metal_dir_known: false,
    metal_dir: ptr::null(),
    metal_dev_known: false,
    metal_dev: u64::MAX,
    linux_mode_known: false,
    linux_mode: LinuxRootMode::Ro,
    volumes_known: false,
    volumes_dev: u64::MAX,
    volumes_ino: 0,
});

/// Devuelve el modo de exposición de la raíz Linux en `/Volumes/Linux` (`Off`, `Ro` o `Rw`).
pub(crate) fn linux_root_mode() -> LinuxRootMode {
    let mut st = VOLS.bloquear();
    if !st.linux_mode_known {
        st.linux_mode_known = true;
        // SAFETY: literal C estático NUL-terminado.
        let p = unsafe { getenv(c"TAHOE_LINUX_ROOT".as_ptr()) };
        let val = if p.is_null() {
            None
        } else {
            // SAFETY: cadena C válida devuelta por `getenv`.
            Some(unsafe { CStr::from_ptr(p) }.to_bytes())
        };
        st.linux_mode = parsear_linux_root_mode(val);
    }
    st.linux_mode
}

pub(crate) fn linux_guest_es_ro() -> bool {
    linux_root_mode() == LinuxRootMode::Ro
}

pub(crate) fn es_open_escritura(flags: c_int) -> bool {
    let acc = flags & 3;
    acc == O_WRONLY || acc == O_RDWR || (flags & (O_CREAT | O_TRUNC | O_APPEND)) != 0
}

fn linux_mount_flags() -> u32 {
    let base = MNT_LOCAL | MNT_DOVOLFS | MNT_MULTILABEL;
    if linux_guest_es_ro() { base | MNT_RDONLY } else { base }
}

/// Si `guest` apunta a `/Volumes/Linux[/...]` y el puente está activo, escribe la ruta real en
/// Linux dentro de `out` (con NUL) y devuelve su longitud.
pub(crate) fn tahoe_linux_path(guest: &[u8], out: &mut [u8]) -> Option<usize> {
    if linux_root_mode() == LinuxRootMode::Off || root_bytes().is_empty() {
        return None;
    }
    let suf = sufijo_linux_invitado(guest)?;
    Some(escribir_cstr(out, &[suf]))
}

fn host_en_tahoe(host: &[u8]) -> bool {
    let rb = root_bytes();
    !rb.is_empty() && host.starts_with(rb) && (host.len() == rb.len() || host[rb.len()] == b'/')
}

fn host_en_metal(host: &[u8]) -> bool {
    let dir = metal_dir_cached();
    if dir.is_null() {
        return false;
    }
    // SAFETY: `dir` es una cadena C válida del entorno.
    let db = unsafe { CStr::from_ptr(dir) }.to_bytes();
    !db.is_empty() && host.starts_with(db) && (host.len() == db.len() || host[db.len()] == b'/')
}

fn host_es_raiz_linux(host: &[u8]) -> bool {
    if linux_root_mode() == LinuxRootMode::Off || root_bytes().is_empty() {
        return false;
    }
    host.first() == Some(&b'/')
        && !host_en_tahoe(host)
        && !host_en_metal(host)
        && !es_host_passthrough(host)
}

/// Comprueba si `dfd` (o `getcwd()` cuando `dfd == AT_FDCWD`) apunta a una ruta del anfitrión
/// Linux expuesta fuera de `TAHOE_ROOT`.
pub(crate) fn dfd_en_raiz_linux(dfd: c_int) -> bool {
    if linux_root_mode() == LinuxRootMode::Off || root_bytes().is_empty() {
        return false;
    }
    let mut path = [0u8; 4096];
    let len = if dfd == AT_FDCWD {
        // SAFETY: `path` es escribible con 4.096 bytes.
        if unsafe { getcwd(path.as_mut_ptr().cast(), path.len()) }.is_null() {
            return false;
        }
        cstr_bytes(&path).len()
    } else if dfd >= 0 {
        let mut link = [0u8; 64];
        let mut nb = [0u8; 16];
        escribir_cstr(&mut link, &[b"/proc/thread-self/fd/", fmt_i32(dfd, &mut nb)]);
        // SAFETY: `link` termina en NUL y `path` es escribible.
        let n = unsafe { readlink(link.as_ptr().cast(), path.as_mut_ptr().cast(), path.len() - 1) };
        if n <= 0 {
            return false;
        }
        path[n as usize] = 0;
        n as usize
    } else {
        return false;
    };
    host_es_raiz_linux(&path[..len])
}

/// Traduce una ruta del anfitrión Linux a la ruta canónica vista por macOS.
fn host_a_guest(host: &[u8], out: &mut [u8]) -> usize {
    let rb = root_bytes();
    if !rb.is_empty() && host.starts_with(rb) && (host.len() == rb.len() || host[rb.len()] == b'/') {
        let g = if host.len() == rb.len() { b"/" } else { &host[rb.len()..] };
        return escribir_cstr(out, &[g]);
    }
    let mut host_c = [0u8; 4096];
    escribir_cstr(&mut host_c, &[host]);
    // SAFETY: `host_c` termina en NUL y `out` tiene `out.len()` bytes escribibles.
    if unsafe { tahoe_metal_guest(host_c.as_ptr().cast(), out.as_mut_ptr().cast(), out.len()) } != 0 {
        return cstr_bytes(out).len();
    }
    if host_es_raiz_linux(host) {
        return if host == b"/" {
            escribir_cstr(out, &[LINUX_MOUNT_GUEST])
        } else {
            escribir_cstr(out, &[LINUX_MOUNT_GUEST, host])
        };
    }
    escribir_cstr(out, &[if host.is_empty() { b"/" } else { host }])
}

fn emu_disk_activo(guest: &[u8]) -> Option<(usize, bool)> {
    let (dm, raw) = emu_disk_node(guest)?;
    if dm >= 6 && linux_root_mode() == LinuxRootMode::Off {
        return None;
    }
    Some((dm, raw))
}

fn volumes_dir_id() -> Option<(u64, u64)> {
    let mut st = VOLS.bloquear();
    if !st.volumes_known {
        let rb = root_bytes();
        if !rb.is_empty() {
            st.volumes_known = true;
            let mut vp = [0u8; 4200];
            escribir_cstr(&mut vp, &[rb, b"/Volumes"]);
            let mut s = linux_stat_zero();
            if sys_stat(vp.as_ptr().cast(), &mut s) == 0 {
                st.volumes_dev = s.st_dev;
                st.volumes_ino = s.st_ino;
            }
        }
    }
    if st.volumes_ino != 0 {
        Some((st.volumes_dev, st.volumes_ino))
    } else {
        None
    }
}

fn dfd_es_volumes(dfd: c_int) -> bool {
    if linux_root_mode() == LinuxRootMode::Off {
        return false;
    }
    let Some((vd, vi)) = volumes_dir_id() else {
        return false;
    };
    let mut ds = linux_stat_zero();
    let ok = if dfd == AT_FDCWD {
        sys_stat(c".".as_ptr(), &mut ds) == 0
    } else if dfd >= 0 {
        sys_fstat(dfd, &mut ds) == 0
    } else {
        false
    };
    ok && ds.st_dev == vd && ds.st_ino == vi
}

/// Resuelve rutas relativas `Linux` o `Linux/...` cuando el directorio base (`dfd` o `cwd`) es `/Volumes`.
fn resolver_rel_volumes_linux(dfd: c_int, rel: &[u8], out: &mut [u8]) -> Option<usize> {
    if rel.len() < 5 || !rel[..5].eq_ignore_ascii_case(b"Linux") {
        return None;
    }
    if rel.len() > 5 && rel[5] != b'/' {
        return None;
    }
    if !dfd_es_volumes(dfd) {
        return None;
    }
    let suf = if rel.len() == 5 { b"/" } else { &rel[5..] };
    Some(escribir_cstr(out, &[suf]))
}

fn sumar_dir_acotado(dir_c: &[u8], depth: usize, rem: &mut usize) -> u64 {
    if depth == 0 || *rem == 0 {
        return 0;
    }
    // SAFETY: `dir_c` termina en NUL.
    let fd = unsafe { open(dir_c.as_ptr().cast(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC) };
    if fd < 0 {
        return 0;
    }
    let mut total: u64 = 0;
    let mut buf = [0u8; 4096];
    let mut child = [0u8; 4400];
    loop {
        if *rem == 0 {
            break;
        }
        // SAFETY: `fd` es un directorio válido y `buf` tiene 4.096 bytes.
        let n = unsafe { syscall(SYS_GETDENTS64, fd as c_long, buf.as_mut_ptr(), buf.len()) };
        if n <= 0 {
            break;
        }
        let mut pos = 0usize;
        let tot = n as usize;
        while pos + 19 <= tot && *rem > 0 {
            let rl = u16::from_ne_bytes([buf[pos + 16], buf[pos + 17]]) as usize;
            if rl < 19 || pos + rl > tot {
                break;
            }
            let name = cstr_bytes(&buf[pos + 19..pos + rl]);
            pos += rl;
            if name == b"." || name == b".." {
                continue;
            }
            *rem -= 1;
            escribir_cstr(&mut child, &[cstr_bytes(dir_c), b"/", name]);
            let mut st = linux_stat_zero();
            if sys_lstat(child.as_ptr().cast(), &mut st) != 0 {
                continue;
            }
            let ft = st.st_mode & S_IFMT;
            if ft == S_IFREG {
                total = total.saturating_add(st.st_blocks.max(0) as u64 * 512);
            } else if ft == S_IFDIR && depth > 1 {
                total = total.saturating_add(sumar_dir_acotado(&child, depth - 1, rem));
            }
        }
    }
    // SAFETY: cierra `fd`.
    unsafe { close(fd) };
    total
}

fn leer_volsize_cache() -> Option<(u64, u64)> {
    let mut buf = [0u8; 512];
    let mut p = [0u8; 4300];
    // 1. $TAHOE_VOLFILE
    // SAFETY: literal C NUL-terminado.
    let vf = unsafe { getenv(c"TAHOE_VOLFILE".as_ptr()) };
    if !vf.is_null() {
        if let Some(n) = leer_archivo(vf, &mut buf) {
            if let Some(v) = parsear_volsize_texto(&buf[..n]) {
                return Some(v);
            }
        }
    }
    // 2. $TAHOE_ROOT/.tahoe-volsize
    let rb = root_bytes();
    if !rb.is_empty() {
        escribir_cstr(&mut p, &[rb, b"/.tahoe-volsize"]);
        if let Some(n) = leer_archivo(p.as_ptr().cast(), &mut buf) {
            if let Some(v) = parsear_volsize_texto(&buf[..n]) {
                return Some(v);
            }
        }
    }
    // 3. $TAHOE_CACHE_DIR/volsize
    // SAFETY: literal C NUL-terminado.
    let cd = unsafe { getenv(c"TAHOE_CACHE_DIR".as_ptr()) };
    if !cd.is_null() {
        // SAFETY: `cd` es cadena C válida.
        let cdb = unsafe { CStr::from_ptr(cd) }.to_bytes();
        if !cdb.is_empty() {
            escribir_cstr(&mut p, &[cdb, b"/volsize"]);
            if let Some(n) = leer_archivo(p.as_ptr().cast(), &mut buf) {
                if let Some(v) = parsear_volsize_texto(&buf[..n]) {
                    return Some(v);
                }
            }
        }
    }
    // 4. $HOME/.config/tahoe-run/volsize
    // SAFETY: literal C NUL-terminado.
    let hm = unsafe { getenv(c"HOME".as_ptr()) };
    if !hm.is_null() {
        // SAFETY: `hm` es cadena C válida.
        let hmb = unsafe { CStr::from_ptr(hm) }.to_bytes();
        if !hmb.is_empty() {
            escribir_cstr(&mut p, &[hmb, b"/.config/tahoe-run/volsize"]);
            if let Some(n) = leer_archivo(p.as_ptr().cast(), &mut buf) {
                if let Some(v) = parsear_volsize_texto(&buf[..n]) {
                    return Some(v);
                }
            }
        }
    }
    None
}

/// Devuelve `(size, used, [system, data, preboot], [q0, q1, q2])` para `AppleAPFSContainer`.
pub(crate) fn apfs_vol_space() -> (u64, u64, [u64; 3], [u64; 3]) {
    let rb = root_bytes();
    let mut sf = linux_statfs_zero();
    let root_p = if !rb.is_empty() {
        // SAFETY: `tahoe_root` no es nulo cuando `rb` no es vacío.
        unsafe { tahoe_root }
    } else {
        c"/".as_ptr()
    };
    let (size, used) = if sys_statfs(root_p, &mut sf) == 0 && sf.f_blocks > 0 {
        let bs = sf.f_bsize.max(4096) as u64;
        let sz = sf.f_blocks.saturating_mul(bs) & !4095u64;
        let us = sf.f_blocks.saturating_sub(sf.f_bfree).saturating_mul(bs) & !4095u64;
        (sz, us.min(sz))
    } else {
        (64u64 << 30, 8u64 << 30)
    };
    if sys_volume_present(0) == 0 || sys_volume_present(1) == 0 {
        return (size, used, [used, 0, 0], [0, 0, 0]);
    }
    let (med_data, med_preboot) = if let Some(v) = leer_volsize_cache() {
        v
    } else {
        // Estimación rápida (<2 ms): mide la caché dyld de Preboot (archivos enormes) + muestra acotada de Data.
        let mut p = [0u8; 4300];
        escribir_cstr(&mut p, &[rb, b"/System/Volumes/Preboot/Cryptexes/OS/System/Library/dyld"]);
        let mut rem_p = 128usize;
        let dyld_b = sumar_dir_acotado(&p, 2, &mut rem_p);
        let pre_est = dyld_b.max(16u64 << 20);

        escribir_cstr(&mut p, &[rb, b"/System/Volumes/Data"]);
        let mut rem_d = 384usize;
        let data_b = sumar_dir_acotado(&p, 4, &mut rem_d);
        let data_est = data_b.max(64u64 << 20);
        (data_est, pre_est)
    };
    let (vused, quotas) = repartir_espacio_apfs(size, used, med_data, med_preboot);
    (size, used, vused, quotas)
}

fn mnt_id_of(dfd: c_int, p: *const c_char, fl: c_int) -> u64 {
    // SAFETY: `LinuxStatx` es POD de 256 bytes.
    let mut x: LinuxStatx = unsafe { mem::zeroed() };
    // SAFETY: `p` es NUL-terminado y `x` es escribible con 256 bytes.
    let r = unsafe {
        syscall(
            SYS_STATX,
            dfd as c_long,
            p,
            (fl | AT_NO_AUTOMOUNT) as c_long,
            STATX_MNT_ID as c_long,
            &mut x as *mut LinuxStatx,
        )
    };
    if r != 0 || (x.stx_mask & STATX_MNT_ID) == 0 {
        0
    } else {
        x.stx_mnt_id
    }
}

fn root_dev_y_mnt() -> (u64, u64) {
    let mut st = VOLS.bloquear();
    if !st.root_known {
        st.root_known = true;
        // SAFETY: `tahoe_root` es inmutable tras el arranque.
        let r = unsafe { tahoe_root };
        let mut rs = linux_stat_zero();
        if !r.is_null() && sys_stat(r, &mut rs) == 0 {
            st.root_dev = rs.st_dev;
            st.root_mnt_id = mnt_id_of(AT_FDCWD, r, 0);
        } else {
            st.root_dev = u64::MAX;
            st.root_mnt_id = 0;
        }
    }
    (st.root_dev, st.root_mnt_id)
}

fn root_dev() -> u64 {
    root_dev_y_mnt().0
}

const SYSVOL_VIRT_MNT: u64 = u64::MAX;

fn sysvol_mnt(i: usize) -> u64 {
    let mut st = VOLS.bloquear();
    if !st.sysvol_known {
        let rb = root_bytes();
        if !rb.is_empty() {
            st.sysvol_known = true;
            // SAFETY: `tahoe_root` no es nulo cuando `rb` no es vacío.
            let r = mnt_id_of(AT_FDCWD, unsafe { tahoe_root }, 0);
            for (k, sv) in SYS_VOLUMES.iter().enumerate() {
                let mut h = [0u8; 4200];
                escribir_cstr(&mut h, &[rb, sv.on]);
                let d = mnt_id_of(AT_FDCWD, h.as_ptr().cast(), 0);
                let mut sf = linux_statfs_zero();
                if sys_statfs(h.as_ptr().cast(), &mut sf) == 0 && sf.f_type != LINUX_TMPFS_MAGIC {
                    if d != 0 && r != 0 && d != r {
                        st.sysvol_id[k] = d;
                    } else {
                        // Sin `mount --bind` (ejecución sin `--launchd` / PID != 1): detectar
                        // Data/Preboot por su directorio centinela para evitar colisión de
                        // `device id 0x1000003` en CarbonCore (`FileIDTree`).
                        let mut need = [0u8; 4300];
                        escribir_cstr(&mut need, &[rb, sv.on, sv.need]);
                        let mut lst = linux_stat_zero();
                        if sys_lstat(need.as_ptr().cast(), &mut lst) == 0
                            && (lst.st_mode & S_IFMT) == S_IFDIR
                        {
                            st.sysvol_id[k] = SYSVOL_VIRT_MNT;
                        }
                    }
                }
            }
        }
    }
    st.sysvol_id[i]
}

/// Indica (`1`/`0`) si el volumen `k` (`0 = Data`, `1 = Preboot`) está montado como bind.
// SAFETY: símbolo único que coincide con `int sys_volume_present(int)`.
#[unsafe(no_mangle)]
pub extern "C" fn sys_volume_present(k: c_int) -> c_int {
    c_int::from(k >= 0 && (k as usize) < SYS_VOLUMES.len() && sysvol_mnt(k as usize) != 0)
}

/// Monta `--bind` los volúmenes `Data` y `Preboot` en un macOS completo (solo en PID 1).
// SAFETY: símbolo único que coincide con `void sys_volumes_mount(void)`.
#[unsafe(no_mangle)]
pub extern "C" fn sys_volumes_mount() {
    let rb = root_bytes();
    if rb.is_empty() {
        return;
    }
    // SAFETY: `tahoe_root` no es nulo cuando `rb` no es vacío.
    let r = mnt_id_of(AT_FDCWD, unsafe { tahoe_root }, 0);
    for sv in &SYS_VOLUMES {
        let mut h = [0u8; 4200];
        let mut need = [0u8; 4300];
        escribir_cstr(&mut h, &[rb, sv.on]);
        escribir_cstr(&mut need, &[rb, sv.on, sv.need]);
        let mut st = linux_stat_zero();
        if sys_lstat(need.as_ptr().cast(), &mut st) != 0 || (st.st_mode & S_IFMT) != S_IFDIR {
            continue;
        }
        if mnt_id_of(AT_FDCWD, h.as_ptr().cast(), 0) != r {
            continue;
        }
        // SAFETY: `h` es NUL-terminado; `MS_BIND == 4096`.
        let mr = unsafe {
            syscall(
                SYS_MOUNT,
                h.as_ptr().cast::<c_char>(),
                h.as_ptr().cast::<c_char>(),
                ptr::null::<c_char>(),
                4096usize,
                ptr::null::<c_void>(),
            )
        };
        if mr != 0 {
            let mut on_c = [0u8; 64];
            escribir_cstr(&mut on_c, &[sv.on]);
            // SAFETY: cadenas NUL-terminadas con `%s`.
            unsafe {
                logf_(
                    c"    volumen %s: mount --bind falló: %s\n".as_ptr(),
                    on_c.as_ptr().cast::<c_char>(),
                    strerror(errno_linux()),
                );
            }
        }
    }
}

fn metal_dir_cached() -> *const c_char {
    let mut st = VOLS.bloquear();
    if !st.metal_dir_known {
        st.metal_dir_known = true;
        // SAFETY: literal C estático NUL-terminado.
        let d = unsafe { getenv(c"TAHOE_METAL".as_ptr()) };
        if !d.is_null() {
            // SAFETY: `d` es una cadena C válida del entorno.
            if !unsafe { CStr::from_ptr(d) }.to_bytes().is_empty() {
                st.metal_dir = d;
            }
        }
    }
    st.metal_dir
}

fn metal_overlay_dev() -> u64 {
    let mut st = VOLS.bloquear();
    if !st.metal_dev_known {
        st.metal_dev_known = true;
        st.metal_dev = u64::MAX;
        // SAFETY: literal C estático NUL-terminado.
        let d = unsafe { getenv(c"TAHOE_METAL".as_ptr()) };
        let mut s = linux_stat_zero();
        if !d.is_null() && sys_stat(d, &mut s) == 0 {
            st.metal_dev = s.st_dev;
        }
    }
    st.metal_dev
}

/// Redirige `/System/Library/Extensions/TahoeMetal.bundle[/...]` hacia `TAHOE_METAL`.
///
/// # Safety
/// `guest` debe ser una cadena C válida y `out` escribible con `cap` bytes.
// SAFETY: símbolo único que coincide con `int tahoe_metal_path(const char*, char*, size_t)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tahoe_metal_path(guest: *const c_char, out: *mut c_char, cap: usize) -> c_int {
    if guest.is_null() || out.is_null() || cap == 0 {
        return 0;
    }
    let dir = metal_dir_cached();
    if dir.is_null() {
        return 0;
    }
    // SAFETY: `guest` y `dir` son cadenas C válidas.
    let (gb, db) = unsafe { (CStr::from_ptr(guest).to_bytes(), CStr::from_ptr(dir).to_bytes()) };
    let Some(suf) = sufijo_metal_invitado(gb) else {
        return 0;
    };
    // SAFETY: `out` tiene `cap` bytes escribibles según precondición.
    let dst = unsafe { slice::from_raw_parts_mut(out.cast::<u8>(), cap) };
    escribir_cstr(dst, &[db, b"/TahoeMetal.bundle", suf]);
    1
}

/// Convierte una ruta del anfitrión dentro de `TAHOE_METAL` a su ruta en macOS.
///
/// # Safety
/// `host` debe ser una cadena C válida y `out` escribible con `cap` bytes.
// SAFETY: símbolo único que coincide con `int tahoe_metal_guest(const char*, char*, size_t)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tahoe_metal_guest(host: *const c_char, out: *mut c_char, cap: usize) -> c_int {
    if host.is_null() || out.is_null() || cap == 0 {
        return 0;
    }
    // SAFETY: literal C estático NUL-terminado.
    let dir = unsafe { getenv(c"TAHOE_METAL".as_ptr()) };
    if dir.is_null() {
        return 0;
    }
    // SAFETY: `dir` y `host` son cadenas C válidas.
    let (db, hb) = unsafe { (CStr::from_ptr(dir).to_bytes(), CStr::from_ptr(host).to_bytes()) };
    if db.is_empty() || db.len() + 18 >= 4200 {
        return 0;
    }
    let Some(suf) = sufijo_metal_anfitrion(hb, db) else {
        return 0;
    };
    if METAL_GUEST.len() + suf.len() >= cap {
        return 0;
    }
    // SAFETY: `out` tiene `cap` bytes escribibles.
    let dst = unsafe { slice::from_raw_parts_mut(out.cast::<u8>(), cap) };
    escribir_cstr(dst, &[METAL_GUEST, suf]);
    1
}

fn vol_fix_sysvol_virt(s: &mut LinuxStat, dfd: c_int, p: *const c_char) -> bool {
    let rb = root_bytes();
    if rb.is_empty() {
        return false;
    }
    if !p.is_null() {
        // SAFETY: `p` es cadena C válida cuando no es nulo.
        let pb = unsafe { CStr::from_ptr(p) }.to_bytes();
        if pb.starts_with(b"/") {
            if let Some(k) = indice_sysvol_en_host(pb, rb) {
                if sysvol_mnt(k) == SYSVOL_VIRT_MNT {
                    s.st_dev = SYS_VOLUMES[k].mark;
                    return true;
                }
            }
            return false;
        }
    }
    let mut base = [0u8; 4096];
    let blen = if dfd == AT_FDCWD {
        // SAFETY: `base` tiene 4.096 bytes escribibles.
        if unsafe { getcwd(base.as_mut_ptr().cast(), base.len()) }.is_null() {
            return false;
        }
        cstr_bytes(&base).len()
    } else if dfd >= 0 {
        let mut link = [0u8; 64];
        let mut nb = [0u8; 16];
        escribir_cstr(&mut link, &[b"/proc/thread-self/fd/", fmt_i32(dfd, &mut nb)]);
        // SAFETY: `link` termina en NUL y `base` es escribible.
        let n = unsafe { readlink(link.as_ptr().cast(), base.as_mut_ptr().cast(), base.len() - 1) };
        if n <= 0 {
            return false;
        }
        base[n as usize] = 0;
        n as usize
    } else {
        return false;
    };
    let mut full = [0u8; 4300];
    let flen = if !p.is_null() {
        // SAFETY: `p` es cadena C válida.
        let pb = unsafe { CStr::from_ptr(p) }.to_bytes();
        if pb.is_empty() {
            escribir_cstr(&mut full, &[&base[..blen]])
        } else {
            escribir_cstr(&mut full, &[&base[..blen], b"/", pb])
        }
    } else {
        escribir_cstr(&mut full, &[&base[..blen]])
    };
    if let Some(k) = indice_sysvol_en_host(&full[..flen], rb) {
        if sysvol_mnt(k) == SYSVOL_VIRT_MNT {
            s.st_dev = SYS_VOLUMES[k].mark;
            return true;
        }
    }
    false
}

fn vol_fix(s: &mut LinuxStat, dfd: c_int, p: *const c_char, fl: c_int) {
    if root_bytes().is_empty() || s.st_dev == LINUX_VOL_MARK {
        return;
    }
    let (rdev, rmnt) = root_dev_y_mnt();
    // En overlayfs (p. ej. Colab/Docker), los archivos regulares dentro de TAHOE_ROOT pueden tener
    // un `st_dev` distinto al directorio raíz, pero comparten `stx_mnt_id`.
    let m = mnt_id_of(dfd, p, fl);
    if m != 0 {
        let mut tiene_virt = false;
        for (k, sv) in SYS_VOLUMES.iter().enumerate() {
            let id = sysvol_mnt(k);
            if id == SYSVOL_VIRT_MNT {
                tiene_virt = true;
            } else if id != 0 && m == id {
                s.st_dev = sv.mark;
                return;
            }
        }
        if rmnt != 0 && m == rmnt {
            if tiene_virt && vol_fix_sysvol_virt(s, dfd, p) {
                return;
            }
            s.st_dev = rdev;
            return;
        }
    }
}

fn vol_fix_host(s: &mut LinuxStat, hp: &[u8]) -> bool {
    if host_es_raiz_linux(hp) {
        s.st_dev = LINUX_VOL_MARK;
        return true;
    }
    if let Some(k) = indice_sysvol_en_host(hp, root_bytes()) {
        if sysvol_mnt(k) != 0 {
            s.st_dev = SYS_VOLUMES[k].mark;
            return true;
        }
    }
    false
}

fn guest_dev(d: u64) -> u32 {
    if d == LINUX_VOL_MARK {
        return darwin_dev_calc(EMU_DISK_MAJOR, LINUX_DISK_MINOR);
    }
    for sv in &SYS_VOLUMES {
        if d == sv.mark {
            return darwin_dev_calc(EMU_DISK_MAJOR, sv.minor);
        }
    }
    if !root_bytes().is_empty() && (d == root_dev() || d == metal_overlay_dev()) {
        return darwin_dev_calc(EMU_DISK_MAJOR, ROOT_VOLUME_MINOR);
    }
    darwin_dev_calc(linux_major(d), linux_minor(d))
}

fn linux_stat_a_vinfo(s: &LinuxStat) -> super::proc_info::VinfoStat {
    super::proc_info::VinfoStat {
        dev: guest_dev(s.st_dev),
        mode: s.st_mode as u16,
        nlink: s.st_nlink as u16,
        ino: s.st_ino,
        uid: guest_uid(s.st_uid),
        gid: guest_gid(s.st_gid),
        atime: s.st_atim.tv_sec,
        atimensec: s.st_atim.tv_nsec,
        mtime: s.st_mtim.tv_sec,
        mtimensec: s.st_mtim.tv_nsec,
        ctime: s.st_ctim.tv_sec,
        ctimensec: s.st_ctim.tv_nsec,
        birthtime: s.st_ctim.tv_sec,
        birthtimensec: s.st_ctim.tv_nsec,
        size: s.st_size,
        blocks: s.st_blocks,
        blksize: s.st_blksize as i32,
        flags: 0,
        gen: 0,
        rdev: darwin_dev_calc(linux_major(s.st_rdev), linux_minor(s.st_rdev)),
    }
}

/// Traduce una ruta del anfitrión Linux a la ruta canónica de macOS (incluyendo `/dev/ttysNNN`,
/// `/Volumes/Linux` y firmlinks). Devuelve la longitud sin el NUL final.
pub(crate) fn traducir_ruta_host_a_guest(host: &[u8], out_guest: &mut [u8]) -> usize {
    if let Some(n) = super::proc_info::formatear_ttys_desde_pts(host, out_guest) {
        return n;
    }
    host_a_guest(host, out_guest);
    fl_canon_in_place(out_guest);
    cstr_bytes(out_guest).len()
}

/// Obtiene `VinfoStat`, `fsid` y ruta invitada coherentes con `stat64`/`getfsstat64`/`F_GETPATH`.
/// `stat_path` puede ser `/proc/<pid>/fd/<n>` (sigue el enlace mágico incluso si el archivo fue
/// borrado) o una ruta directa del anfitrión; `host_target` es la ruta real del objetivo.
pub(crate) fn vinfo_de_proc_link(
    stat_path: &[u8],
    host_target: &[u8],
    out_guest: &mut [u8],
) -> Option<(super::proc_info::VinfoStat, [i32; 2], usize)> {
    let mut sp_c = [0u8; 4200];
    escribir_cstr(&mut sp_c, &[stat_path]);
    let mut st = linux_stat_zero();
    if sys_stat(sp_c.as_ptr().cast(), &mut st) != 0 {
        return None;
    }
    if !vol_fix_host(&mut st, host_target) {
        vol_fix(&mut st, AT_FDCWD, sp_c.as_ptr().cast(), 0);
    }
    let mut sf = linux_statfs_zero();
    let fsid = if sys_statfs(sp_c.as_ptr().cast(), &mut sf) == 0 {
        let mut on_buf = [0u8; 1024];
        let (_, from, _, ftype, _, _) = resolver_gmount_de_dev(&sf, st.st_dev, &mut on_buf);
        let raw = fsid_of(&sf, from, ftype);
        [raw[0] as i32, raw[1] as i32]
    } else {
        [guest_dev(st.st_dev) as i32, 0]
    };
    let vinfo = linux_stat_a_vinfo(&st);
    let glen = if host_target.is_empty() {
        escribir_cstr(out_guest, &[b""])
    } else {
        traducir_ruta_host_a_guest(host_target, out_guest)
    };
    Some((vinfo, fsid, glen))
}

/// Obtiene `VinfoStat` y `fsid` de la raíz del sistema invitado (`/`).
pub(crate) fn vinfo_de_raiz_guest(
    out_guest: &mut [u8],
) -> Option<(super::proc_info::VinfoStat, [i32; 2], usize)> {
    let rb = root_bytes();
    let host_root = if rb.is_empty() { b"/".as_slice() } else { rb };
    let (vinfo, fsid, _) = vinfo_de_proc_link(host_root, host_root, out_guest)?;
    let glen = escribir_cstr(out_guest, &[b"/"]);
    Some((vinfo, fsid, glen))
}

fn resolve_bytes<'a>(guest: &'a [u8], buf: &'a mut [u8]) -> &'a [u8] {
    let skip = resolve_skip(guest);
    let g = &guest[skip..];
    if let Some(n) = tahoe_linux_path(g, buf) {
        return &buf[..n];
    }
    if g.first() != Some(&b'/') {
        if let Some(n) = resolver_rel_volumes_linux(AT_FDCWD, g, buf) {
            return &buf[..n];
        }
    }
    let dir = metal_dir_cached();
    if !dir.is_null() {
        // SAFETY: `dir` es una cadena C válida del entorno.
        let db = unsafe { CStr::from_ptr(dir) }.to_bytes();
        if let Some(suf) = sufijo_metal_invitado(g) {
            let n = escribir_cstr(buf, &[db, b"/TahoeMetal.bundle", suf]);
            return &buf[..n];
        }
    }
    let rb = root_bytes();
    if !rb.is_empty() && g.first() == Some(&b'/') && !es_host_passthrough(g) {
        let n = escribir_cstr(buf, &[rb, g]);
        return &buf[..n];
    }
    if let Some(num) = parsear_dev_ttys(g) {
        let mut nb = [0u8; 16];
        let s = fmt_u32(num, &mut nb);
        let n = escribir_cstr(buf, &[b"/dev/pts/", s]);
        return &buf[..n];
    }
    let n = escribir_cstr(buf, &[g]);
    &buf[..n]
}

static FIRMLINKS: Cerrojo<FirmlinkTabla> = Cerrojo::nuevo(FirmlinkTabla::vacia());

fn asegurar_firmlinks(fl: &mut FirmlinkTabla) {
    if fl.cargado {
        return;
    }
    fl.cargado = true;
    let rb = root_bytes();
    if rb.is_empty() {
        return;
    }
    let mut p = [0u8; 4200];
    escribir_cstr(&mut p, &[rb, b"/usr/share/firmlinks"]);
    let mut buf = [0u8; 16384];
    if let Some(n) = leer_archivo(p.as_ptr().cast(), &mut buf) {
        fl.cargar_bytes(&buf[..n]);
    }
}

fn host_is_firmlink(host: &[u8]) -> bool {
    let rb = root_bytes();
    if rb.is_empty() || !host.starts_with(rb) || host.get(rb.len()) != Some(&b'/') {
        return false;
    }
    let mut fl = FIRMLINKS.bloquear();
    asegurar_firmlinks(&mut fl);
    fl.es_firmlink_invitado(&host[rb.len()..])
}

fn fl_canon_in_place(buf: &mut [u8]) {
    let mut fl = FIRMLINKS.bloquear();
    asegurar_firmlinks(&mut fl);
    let g = cstr_bytes(buf);
    let mut tmp = [0u8; 4400];
    if let Some(n) = fl.canonizar(g, &mut tmp) {
        escribir_cstr(buf, &[&tmp[..n]]);
    }
}

// ---- Banderas BSD (`user.tahoe.flags`), `put_stat` y tabla `fid_tab` ----

/// Lee `user.tahoe.flags` (4 bytes) desde un descriptor abierto; 0 si no existe.
// SAFETY: símbolo único que coincide con `uint32_t tahoe_flags_fd(int)`.
#[unsafe(no_mangle)]
pub extern "C" fn tahoe_flags_fd(fd: c_int) -> u32 {
    let mut v = 0u32;
    // SAFETY: `v` es escribible de 4 bytes y la clave termina en NUL.
    if unsafe { fgetxattr(fd, c"user.tahoe.flags".as_ptr(), (&mut v as *mut u32).cast(), 4) } != 4 {
        0
    } else {
        v
    }
}

/// Lee `user.tahoe.flags` (4 bytes) de una ruta sin seguir enlaces; 0 si no existe.
///
/// # Safety
/// `p` debe ser una cadena C válida terminada en NUL.
// SAFETY: símbolo único que coincide con `uint32_t tahoe_flags_path(const char*)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tahoe_flags_path(p: *const c_char) -> u32 {
    if p.is_null() {
        return 0;
    }
    let mut v = 0u32;
    // SAFETY: `p` y la clave terminan en NUL; `v` tiene 4 bytes escribibles.
    if unsafe { lgetxattr(p, c"user.tahoe.flags".as_ptr(), (&mut v as *mut u32).cast(), 4) } != 4 {
        0
    } else {
        v
    }
}

fn put_stat(out: u64, s: &LinuxStat, flags: u32) {
    let datos = StatDatos {
        dev: guest_dev(s.st_dev) as i32,
        modo: s.st_mode as u16,
        enlaces: s.st_nlink as u16,
        inodo: s.st_ino,
        uid: guest_uid(s.st_uid),
        gid: guest_gid(s.st_gid),
        rdev: darwin_dev_calc(linux_major(s.st_rdev), linux_minor(s.st_rdev)) as i32,
        tiempos: [
            s.st_atim.tv_sec,
            s.st_atim.tv_nsec,
            s.st_mtim.tv_sec,
            s.st_mtim.tv_nsec,
            s.st_ctim.tv_sec,
            s.st_ctim.tv_nsec,
        ],
        tamano: s.st_size,
        bloques: s.st_blocks,
        tamano_bloque: s.st_blksize as i32,
        flags,
    };
    let d = codificar_stat(datos);
    let _ = escribir_invitado(out, &d.bytes);
}

static FID_INIT: AtomicBool = AtomicBool::new(false);
static FID_INIT_LOCK: Cerrojo<()> = Cerrojo::nuevo(());
static FID_TAB: AtomicPtr<FidShm> = AtomicPtr::new(ptr::null_mut());

fn fid_get() -> *mut FidShm {
    if FID_INIT.load(Ordering::Acquire) {
        return FID_TAB.load(Ordering::Relaxed);
    }
    let _g = FID_INIT_LOCK.bloquear();
    if FID_INIT.load(Ordering::Relaxed) {
        return FID_TAB.load(Ordering::Relaxed);
    }
    // SAFETY: literal C estático NUL-terminado.
    let tag_p = unsafe { getenv(c"TAHOE_PORTS_OWNER".as_ptr()) };
    if !tag_p.is_null() {
        // SAFETY: `tag_p` es una cadena C válida del entorno.
        let tag = unsafe { CStr::from_ptr(tag_p) }.to_bytes();
        if !tag.is_empty() && !tag.contains(&b'/') {
            let mut path = [0u8; 128];
            escribir_cstr(&mut path, &[b"/dev/shm/tahoe.", tag, b".fid"]);
            // SAFETY: `path` termina en NUL.
            let fd = unsafe { open(path.as_ptr().cast(), O_RDWR | O_CREAT | O_CLOEXEC, 0o600) };
            if fd >= 0 {
                let mut st = linux_stat_zero();
                let sz = mem::size_of::<FidShm>() as i64;
                let ok = sys_fstat(fd, &mut st) == 0
                    // SAFETY: `fd` está abierto en lectura/escritura.
                    && (st.st_size >= sz || unsafe { ftruncate(fd, sz) } == 0);
                if ok {
                    // SAFETY: proyecta `FidShm` compartida con longitud exacta `sz`.
                    let m = unsafe { mmap(ptr::null_mut(), sz as usize, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0) };
                    if m != (usize::MAX as *mut u8) {
                        FID_TAB.store(m.cast::<FidShm>(), Ordering::Relaxed);
                    }
                }
                // SAFETY: cierra el descriptor tras `mmap`.
                unsafe { close(fd) };
            }
        }
    }
    FID_INIT.store(true, Ordering::Release);
    FID_TAB.load(Ordering::Relaxed)
}

fn fid_note(ino: u64, gpath: &[u8]) {
    if ino == 0 || gpath.first() != Some(&b'/') || gpath.len() >= FID_PATH {
        return;
    }
    let tab = fid_get();
    if tab.is_null() {
        return;
    }
    let h = fid_hash(ino);
    // SAFETY: `tab` apunta a la proyección `FidShm` válida de vida de proceso; `h < FID_N`.
    // Se usa `candado::tomar`/`soltar` sobre `tab->lk` antes de modificar la ranura compartida.
    unsafe {
        let e = ptr::addr_of_mut!((*tab).e[h]);
        if ptr::read_volatile(ptr::addr_of!((*e).ino)) == ino {
            let mut cur = [0u8; FID_PATH];
            ptr::copy_nonoverlapping(ptr::addr_of!((*e).path) as *const u8, cur.as_mut_ptr(), FID_PATH);
            if cstr_bytes(&cur) == gpath {
                return;
            }
        }
        let _ = tomar(&(*tab).lk);
        ptr::write_volatile(ptr::addr_of_mut!((*e).ino), ino);
        let mut copy = [0u8; FID_PATH];
        escribir_cstr(&mut copy, &[gpath]);
        ptr::copy_nonoverlapping(copy.as_ptr(), ptr::addr_of_mut!((*e).path) as *mut u8, FID_PATH);
        soltar(&(*tab).lk);
    }
}

fn fid_lookup(ino: u64, out: &mut [u8]) -> Option<usize> {
    let tab = fid_get();
    if tab.is_null() {
        return None;
    }
    let h = fid_hash(ino);
    let mut found = None;
    // SAFETY: `tab` apunta a la proyección `FidShm` válida; lectura serializada con `tab->lk`.
    unsafe {
        let _ = tomar(&(*tab).lk);
        let e = ptr::addr_of!((*tab).e[h]);
        if ptr::read_volatile(ptr::addr_of!((*e).ino)) == ino {
            let mut copy = [0u8; FID_PATH];
            ptr::copy_nonoverlapping(ptr::addr_of!((*e).path) as *const u8, copy.as_mut_ptr(), FID_PATH);
            let s = cstr_bytes(&copy);
            if !s.is_empty() {
                found = Some(escribir_cstr(out, &[s]));
            }
        }
        soltar(&(*tab).lk);
    }
    found
}

// ---- Montajes y `statfs` ----

struct GMount {
    on: &'static [u8],
    from: &'static [u8],
    fstype: &'static [u8],
    ftype: u32,
    flags: u32,
    iosize: u32,
}

const GMOUNTS: [GMount; 2] = [
    GMount {
        on: b"/",
        from: b"/dev/disk1s1",
        fstype: b"apfs",
        ftype: 0x18,
        flags: MNT_LOCAL | MNT_ROOTFS | MNT_DOVOLFS | MNT_JOURNALED | MNT_MULTILABEL,
        iosize: 1_048_576,
    },
    GMount {
        on: b"/dev",
        from: b"devfs",
        fstype: b"devfs",
        ftype: 0x13,
        flags: MNT_LOCAL | MNT_DONTBROWSE | MNT_MULTILABEL,
        iosize: 512,
    },
];

const SYSVOL_GMOUNTS: [GMount; 2] = [
    GMount {
        on: b"/System/Volumes/Data",
        from: b"/dev/disk1s2",
        fstype: b"apfs",
        ftype: 0x18,
        flags: MNT_LOCAL | MNT_DOVOLFS | MNT_JOURNALED | MNT_DONTBROWSE | MNT_MULTILABEL,
        iosize: 1_048_576,
    },
    GMount {
        on: b"/System/Volumes/Preboot",
        from: b"/dev/disk1s3",
        fstype: b"apfs",
        ftype: 0x18,
        flags: MNT_LOCAL | MNT_DOVOLFS | MNT_JOURNALED | MNT_DONTBROWSE | MNT_MULTILABEL,
        iosize: 1_048_576,
    },
];

struct DMount {
    on: [u8; 1024],
    on_len: usize,
    host: [u8; 1100],
    from: &'static [u8],
    fstype: &'static [u8],
    ftype: u32,
    flags: u32,
    iosize: u32,
}

fn is_devfs_host(s: &LinuxStatfs) -> bool {
    s.f_type == 0x1373 || s.f_type == 0x1cd1
}

fn fsid_of(s: &LinuxStatfs, from: &[u8], ftype: u32) -> [u32; 2] {
    if let Some((dm, _)) = emu_disk_node(from) {
        [darwin_dev_calc(EMU_DISK_MAJOR, dm as u32), ftype]
    } else {
        [s.f_fsid[0] as u32, s.f_fsid[1] as u32]
    }
}

fn put_statfs(out: u64, s: &LinuxStatfs, on: &[u8], from: &[u8], fstype: &[u8], ftype: u32, flags: u32, iosize: u32) {
    let mut nombre_tipo = [0u8; 16];
    let mut donde = [0u8; 1024];
    let mut desde = [0u8; 1024];
    escribir_cstr(&mut nombre_tipo, &[fstype]);
    escribir_cstr(&mut donde, &[on]);
    escribir_cstr(&mut desde, &[from]);
    let datos = StatfsDatos {
        bloque: s.f_bsize as u32,
        iosize: iosize as i32,
        contadores: [s.f_blocks, s.f_bfree, s.f_bavail, s.f_files, s.f_ffree],
        id: fsid_of(s, from, ftype),
        tipo: ftype,
        flags,
        nombre_tipo,
        donde,
        desde,
    };
    let d = codificar_statfs(datos);
    let _ = escribir_invitado(out, &d.bytes);
}

fn tmpfs_mounts(out: &mut [DMount]) -> usize {
    let rb = root_bytes();
    if rb.is_empty() {
        return 0;
    }
    let Some(mut buf) = BufMalloc::nuevo(65536) else {
        return 0;
    };
    let Some(nbytes) = leer_archivo(c"/proc/self/mountinfo".as_ptr(), buf.as_mut_slice()) else {
        return 0;
    };
    let mut n = 0usize;
    for linea in buf.as_slice()[..nbytes].split(|&b| b == b'\n') {
        if n >= out.len() {
            break;
        }
        let mut h = [0u8; 1100];
        let Some(hn) = parsear_linea_mountinfo_tmpfs(linea, rb, &mut h) else {
            continue;
        };
        let on_s = &h[rb.len()..hn];
        let on_len = escribir_cstr(&mut out[n].on, &[on_s]);
        out[n].on_len = on_len;
        escribir_cstr(&mut out[n].host, &[&h[..hn]]);
        out[n].from = b"tmpfs";
        out[n].fstype = b"tmpfs";
        out[n].ftype = 0x1d;
        out[n].flags = MNT_LOCAL | MNT_NOSUID | MNT_NODEV;
        out[n].iosize = 4096;
        n += 1;
    }
    n
}

fn dmount_vacio() -> DMount {
    DMount {
        on: [0; 1024],
        on_len: 0,
        host: [0; 1100],
        from: b"",
        fstype: b"",
        ftype: 0,
        flags: 0,
        iosize: 0,
    }
}

fn recolectar_montajes_extra(dm: &mut [DMount; 16]) -> usize {
    let mut nd = tmpfs_mounts(dm);
    let rb = root_bytes();
    for (k, sv) in SYS_VOLUMES.iter().enumerate() {
        if nd >= 16 || sysvol_mnt(k) == 0 {
            continue;
        }
        escribir_cstr(&mut dm[nd].host, &[rb, sv.on]);
        let gm = &SYSVOL_GMOUNTS[k];
        dm[nd].on_len = escribir_cstr(&mut dm[nd].on, &[gm.on]);
        dm[nd].from = gm.from;
        dm[nd].fstype = gm.fstype;
        dm[nd].ftype = gm.ftype;
        dm[nd].flags = gm.flags;
        dm[nd].iosize = gm.iosize;
        nd += 1;
    }
    if nd < 16 && !rb.is_empty() && linux_root_mode() != LinuxRootMode::Off {
        escribir_cstr(&mut dm[nd].host, &[b"/"]);
        dm[nd].on_len = escribir_cstr(&mut dm[nd].on, &[LINUX_MOUNT_GUEST]);
        dm[nd].from = b"/dev/disk2s1";
        dm[nd].fstype = b"virtiofs";
        dm[nd].ftype = 0x1e;
        dm[nd].flags = linux_mount_flags();
        dm[nd].iosize = 1_048_576;
        nd += 1;
    }
    nd
}

fn resolver_gmount_de_dev(s: &LinuxStatfs, dev: u64, on_buf: &mut [u8; 1024]) -> (usize, &'static [u8], &'static [u8], u32, u32, u32) {
    if dev == LINUX_VOL_MARK {
        let l = escribir_cstr(on_buf, &[LINUX_MOUNT_GUEST]);
        return (l, b"/dev/disk2s1", b"virtiofs", 0x1e, linux_mount_flags(), 1_048_576);
    }
    if s.f_type == LINUX_TMPFS_MAGIC {
        let mut dm: [DMount; 16] = core::array::from_fn(|_| dmount_vacio());
        let n = tmpfs_mounts(&mut dm);
        for item in &dm[..n] {
            let mut st = linux_stat_zero();
            if sys_stat(item.host.as_ptr().cast(), &mut st) == 0 && st.st_dev == dev {
                let l = escribir_cstr(on_buf, &[&item.on[..item.on_len]]);
                return (l, item.from, item.fstype, item.ftype, item.flags, item.iosize);
            }
        }
    }
    for (k, sv) in SYS_VOLUMES.iter().enumerate() {
        if dev == sv.mark {
            let gm = &SYSVOL_GMOUNTS[k];
            let l = escribir_cstr(on_buf, &[gm.on]);
            return (l, gm.from, gm.fstype, gm.ftype, gm.flags, gm.iosize);
        }
    }
    let gm = if is_devfs_host(s) { &GMOUNTS[1] } else { &GMOUNTS[0] };
    let l = escribir_cstr(on_buf, &[gm.on]);
    (l, gm.from, gm.fstype, gm.ftype, gm.flags, gm.iosize)
}

/// Rellena `out` con hasta `max` pares `(fsid0, fsid1)` en el mismo orden que `getfsstat64`.
///
/// # Safety
/// `out` debe ser escribible con al menos `2 * max` elementos `u32` (cuando `max > 0`).
// SAFETY: símbolo único que coincide con `int vfs_fsids(uint32_t*, int)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vfs_fsids(out: *mut u32, max: c_int) -> c_int {
    if out.is_null() || max <= 0 {
        return 0;
    }
    let mut dm: [DMount; 16] = core::array::from_fn(|_| dmount_vacio());
    let nd = recolectar_montajes_extra(&mut dm);
    let total = (GMOUNTS.len() + nd).min(max as usize);
    let rb = root_bytes();
    for i in 0..total {
        let mut s = linux_statfs_zero();
        let (from, ftype, hp_c) = if i < GMOUNTS.len() {
            let gm = &GMOUNTS[i];
            let p = if gm.on == b"/" {
                if !rb.is_empty() {
                    // SAFETY: `tahoe_root` no es nulo cuando `rb` no es vacío.
                    unsafe { tahoe_root }
                } else {
                    c"/".as_ptr()
                }
            } else {
                c"/dev".as_ptr()
            };
            (gm.from, gm.ftype, p)
        } else {
            let d = &dm[i - GMOUNTS.len()];
            (d.from, d.ftype, d.host.as_ptr().cast())
        };
        if sys_statfs(hp_c, &mut s) != 0 {
            s = linux_statfs_zero();
        }
        let id = fsid_of(&s, from, ftype);
        // SAFETY: `i < total <= max`, por lo que `2*i + 1 < 2*max` está dentro de `out`.
        unsafe {
            *out.add(2 * i) = id[0];
            *out.add(2 * i + 1) = id[1];
        }
    }
    total as c_int
}

// ---- Syscalls de memoria y E/S básica ----

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_munmap(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido; `munmap` opera sobre el rango pedido por el invitado.
    let r = unsafe { munmap((*c).a[0] as *mut c_void, (*c).a[1] as usize) };
    if r < 0 { err_darwin() } else { c_long::from(r) }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_mprotect(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido; `mprotect` valida rango y permisos en el kernel Linux.
    let r = unsafe { mprotect((*c).a[0] as *mut c_void, (*c).a[1] as usize, ((*c).a[2] as c_int) & 7) };
    if r < 0 { err_darwin() } else { c_long::from(r) }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_madvise(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (addr, len, adv) = unsafe { ((*c).a[0], (*c).a[1], (*c).a[2] as c_int) };
    if adv == 5 || adv == 7 {
        let a = addr & !4095u64;
        let end = addr.wrapping_add(len).wrapping_add(4095) & !4095u64;
        if end > a {
            // SAFETY: rango alineado a página pasado a `madvise(MADV_FREE)`.
            unsafe { madvise(a as *mut c_void, (end - a) as usize, MADV_FREE) };
        }
    }
    0
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_mmap(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let a = unsafe { (*c).a };
    let (lf, anon) = mmap_flags_a_linux(a[3]);
    let fd = if anon { -1 } else { a[4] as c_int };
    // SAFETY: `mmap` valida argumentos en el kernel Linux y devuelve `MAP_FAILED` si falla.
    let p = unsafe { mmap(a[0] as *mut u8, a[1] as usize, (a[2] as c_int) & 7, lf, fd, a[5] as i64) };
    if p == (usize::MAX as *mut u8) { err_darwin() } else { p as c_long }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_lseek(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let a = unsafe { (*c).a };
    let wh = lseek_whence_a_linux(a[2] as i32);
    // SAFETY: `lseek` no dereferencia punteros.
    let r = unsafe { lseek(a[0] as c_int, a[1] as i64, wh) };
    if r < 0 { err_darwin() } else { r as c_long }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_pread(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido; el kernel Linux valida `a[1]` al ejecutar `SYS_pread64`.
    let a = unsafe { (*c).a };
    let r = unsafe { syscall(SYS_PREAD64, a[0] as c_long, a[1] as c_long, a[2] as c_long, a[3] as c_long) };
    if r < 0 { err_darwin() } else { r }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_pwrite(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido; el kernel Linux valida `a[1]` al ejecutar `SYS_pwrite64`.
    let a = unsafe { (*c).a };
    let r = unsafe { syscall(SYS_PWRITE64, a[0] as c_long, a[1] as c_long, a[2] as c_long, a[3] as c_long) };
    if r < 0 { err_darwin() } else { r }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_access(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (a0, a1) = unsafe { ((*c).a[0], (*c).a[1]) };
    let mut p = [0u8; 4096];
    let n = match leer_cadena_invitado(a0, &mut p) {
        Ok(n) => n,
        Err(e) => return e,
    };
    if emu_disk_activo(&p[..n]).is_some() {
        return if (a1 as c_int & 1) != 0 { -D_EACCES } else { 0 };
    }
    let mut b = [0u8; 4200];
    let hp = resolve_bytes(&p[..n], &mut b);
    if (a1 as c_int & 2) != 0 && linux_guest_es_ro()
        && (host_es_raiz_linux(hp) || (p.first() != Some(&b'/') && dfd_en_raiz_linux(AT_FDCWD)))
    {
        return -D_EROFS;
    }
    // SAFETY: `hp` termina en NUL dentro de `b`.
    let r = unsafe { access(hp.as_ptr().cast(), (a1 as c_int) & 7) };
    if r < 0 { err_darwin() } else { 0 }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_access_extended(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (base, size, out) = unsafe { ((*c).a[0], (*c).a[1] as usize, (*c).a[2]) };
    if !(16..=65536).contains(&size) {
        return -D_EINVAL;
    }
    let Some(mut buf) = BufMalloc::nuevo(size + 1) else {
        return -D_ENOMEM;
    };
    if leer_invitado(base, &mut buf.as_mut_slice()[..size]).is_err() {
        return -D_EFAULT;
    }
    buf.as_mut_slice()[size] = 0;
    let sl = buf.as_slice();
    let first = u32::from_ne_bytes([sl[0], sl[1], sl[2], sl[3]]) as usize;
    let n = first / 16;
    if n == 0 || first > size {
        return -D_EINVAL;
    }
    let mut name: Option<&[u8]> = None;
    for i in 0..n {
        let off = u32::from_ne_bytes([sl[i * 16], sl[i * 16 + 1], sl[i * 16 + 2], sl[i * 16 + 3]]) as usize;
        let fl = i32::from_ne_bytes([sl[i * 16 + 4], sl[i * 16 + 5], sl[i * 16 + 6], sl[i * 16 + 7]]);
        if off != 0 {
            if off >= size {
                return -D_EINVAL;
            }
            name = Some(cstr_bytes(&sl[off..]));
        }
        let mode = accessx_a_modo(fl);
        let mut b = [0u8; 4200];
        let res: i32 = match name {
            None => 2, // ENOENT
            Some(nm) => {
                let hp = resolve_bytes(nm, &mut b);
                // SAFETY: `hp` termina en NUL dentro de `b`.
                if unsafe { access(hp.as_ptr().cast(), mode) } != 0 {
                    a_darwin(errno_linux())
                } else {
                    0
                }
            }
        };
        if escribir_invitado(out.wrapping_add((i * 4) as u64), &res.to_ne_bytes()).is_err() {
            return -D_EFAULT;
        }
    }
    0
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_quotactl(_c: *mut Ctx) -> c_long {
    -D_ENOTSUP
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_faccessat(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let a = unsafe { (*c).a };
    let mut p = [0u8; 4096];
    let n = match leer_cadena_invitado(a[1], &mut p) {
        Ok(n) => n,
        Err(e) => return e,
    };
    if emu_disk_activo(&p[..n]).is_some() {
        return if (a[2] as c_int & 1) != 0 { -D_EACCES } else { 0 };
    }
    let dir = a[0] as c_int;
    let mode = (a[2] as c_int) & 7;
    let lf = acceso_a_linux(a[3] as u32);
    let mut b = [0u8; 4200];
    let (hd, hp_ptr): (c_int, *const c_char) = if p.first() == Some(&b'/') || dir == -2 {
        let hp = if p.first() != Some(&b'/') {
            if let Some(rn) = resolver_rel_volumes_linux(AT_FDCWD, &p[..n], &mut b) {
                &b[..rn]
            } else {
                resolve_bytes(&p[..n], &mut b)
            }
        } else {
            resolve_bytes(&p[..n], &mut b)
        };
        if (mode & 2) != 0 && linux_guest_es_ro()
            && (host_es_raiz_linux(hp) || (p.first() != Some(&b'/') && dfd_en_raiz_linux(AT_FDCWD)))
        {
            return -D_EROFS;
        }
        (AT_FDCWD, hp.as_ptr().cast())
    } else if let Some(rn) = resolver_rel_volumes_linux(dir, &p[..n], &mut b) {
        if (mode & 2) != 0 && linux_guest_es_ro() {
            return -D_EROFS;
        }
        let _ = rn;
        (AT_FDCWD, b.as_ptr().cast())
    } else {
        if (mode & 2) != 0 && linux_guest_es_ro() && dfd_en_raiz_linux(dir) {
            return -D_EROFS;
        }
        (dir, p.as_ptr().cast())
    };
    // SAFETY: `hp_ptr` termina en NUL.
    let mut r = unsafe { syscall(SYS_FACCESSAT2, hd as c_long, hp_ptr, mode as c_long, lf as c_long) };
    if r < 0 && errno_linux() == LINUX_ENOSYS {
        // SAFETY: `hp_ptr` termina en NUL; respaldo en kernels sin `faccessat2`.
        r = c_long::from(unsafe { faccessat(hd, hp_ptr, mode, lf & AT_EACCESS) });
    }
    if r < 0 { err_darwin() } else { 0 }
}

fn guest_link_target(host: *const c_char, out: &mut [u8], cap: usize) -> isize {
    let mut t = [0u8; 4400];
    // SAFETY: `host` termina en NUL y `t` tiene `len - 1` bytes escribibles.
    let n = unsafe { readlink(host, t.as_mut_ptr().cast(), t.len() - 1) };
    if n < 0 {
        return -1;
    }
    let tb = &t[..n as usize];
    let rb = root_bytes();
    let g = if !rb.is_empty() && tb.starts_with(rb) && tb.get(rb.len()) == Some(&b'/') {
        &tb[rb.len()..]
    } else {
        tb
    };
    let gl = g.len().min(cap).min(out.len());
    out[..gl].copy_from_slice(&g[..gl]);
    gl as isize
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_readlink(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let a = unsafe { (*c).a };
    let mut p = [0u8; 4096];
    let n = match leer_cadena_invitado(a[0], &mut p) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let mut b = [0u8; 4200];
    let hp = resolve_bytes(&p[..n], &mut b);
    if host_is_firmlink(hp) {
        return -D_EINVAL;
    }
    let mut out = [0u8; 4096];
    let cap = (a[2] as usize).min(out.len());
    let got = guest_link_target(hp.as_ptr().cast(), &mut out, cap);
    if got < 0 {
        return err_darwin();
    }
    if escribir_invitado(a[1], &out[..got as usize]).is_err() {
        return -D_EFAULT;
    }
    got as c_long
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_readlinkat(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let a = unsafe { (*c).a };
    let mut p = [0u8; 4096];
    let n = match leer_cadena_invitado(a[1], &mut p) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let dfd = dirfd_a_linux(a[0] as i32);
    let mut b = [0u8; 4200];
    let mut h = [0u8; 4400];
    let host_bytes = if p.first() == Some(&b'/') || dfd == AT_FDCWD {
        resolve_bytes(&p[..n], &mut b)
    } else {
        let mut lp = [0u8; 64];
        let mut nb = [0u8; 16];
        escribir_cstr(&mut lp, &[b"/proc/self/fd/", fmt_i32(dfd, &mut nb)]);
        let mut d = [0u8; 4096];
        // SAFETY: `lp` termina en NUL y `d` es escribible.
        let dl = unsafe { readlink(lp.as_ptr().cast(), d.as_mut_ptr().cast(), d.len() - 1) };
        if dl < 0 {
            return err_darwin();
        }
        let hl = escribir_cstr(&mut h, &[&d[..dl as usize], b"/", &p[..n]]);
        &h[..hl]
    };
    if host_is_firmlink(host_bytes) {
        return -D_EINVAL;
    }
    let mut out = [0u8; 4096];
    let cap = (a[3] as usize).min(out.len());
    let got = guest_link_target(host_bytes.as_ptr().cast(), &mut out, cap);
    if got < 0 {
        return err_darwin();
    }
    if escribir_invitado(a[2], &out[..got as usize]).is_err() {
        return -D_EFAULT;
    }
    got as c_long
}

// ---- `stat` y atributos extendidos (`xattr`) ----

fn do_stat(c: *mut Ctx, mut follow: bool) -> c_long {
    // SAFETY: `c` es válido.
    let (a0, a1) = unsafe { ((*c).a[0], (*c).a[1]) };
    let mut p = [0u8; 4096];
    let n = match leer_cadena_invitado(a0, &mut p) {
        Ok(n) => n,
        Err(e) => return e,
    };
    if let Some((dm, raw)) = emu_disk_activo(&p[..n]) {
        let s = emu_disk_stat(dm, raw);
        put_stat(a1, &s, 0);
        return 0;
    }
    let mut b = [0u8; 4200];
    let hp = resolve_bytes(&p[..n], &mut b);
    if !follow && host_is_firmlink(hp) {
        follow = true;
    }
    let mut s = linux_stat_zero();
    let r = if follow {
        sys_stat(hp.as_ptr().cast(), &mut s)
    } else {
        sys_lstat(hp.as_ptr().cast(), &mut s)
    };
    if r != 0 {
        // SAFETY: `trace_all` es de solo lectura tras el arranque; `p` y `strerror` terminan en NUL.
        if unsafe { trace_all != 0 } {
            unsafe { logf_(c"    stat(\"%s\") -> %s\n".as_ptr(), p.as_ptr().cast::<c_char>(), strerror(errno_linux())) };
        }
        return err_darwin();
    }
    if !vol_fix_host(&mut s, hp) {
        vol_fix(&mut s, AT_FDCWD, hp.as_ptr().cast(), if follow { 0 } else { AT_SYMLINK_NOFOLLOW });
        if p.first() != Some(&b'/') && dfd_en_raiz_linux(AT_FDCWD) {
            s.st_dev = LINUX_VOL_MARK;
        }
    }
    if p.first() == Some(&b'/') {
        fid_note(s.st_ino, &p[..n]);
    }
    // SAFETY: `hp` termina en NUL dentro de `b`.
    let fl = unsafe { tahoe_flags_path(hp.as_ptr().cast()) };
    put_stat(a1, &s, fl);
    0
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_stat64(c: *mut Ctx) -> c_long {
    do_stat(c, true)
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_lstat64(c: *mut Ctx) -> c_long {
    do_stat(c, false)
}

fn ext_tail(c: *mut Ctx, r: c_long) -> c_long {
    // SAFETY: `c` es válido.
    let a3 = unsafe { (*c).a[3] };
    if r == 0 && a3 != 0 {
        let _ = escribir_u64(a3, 0);
    }
    r
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_stat64_ext(c: *mut Ctx) -> c_long {
    ext_tail(c, do_stat(c, true))
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_lstat64_ext(c: *mut Ctx) -> c_long {
    ext_tail(c, do_stat(c, false))
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_fstat64(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (fd, out) = unsafe { ((*c).a[0] as c_int, (*c).a[1]) };
    let mut s = linux_stat_zero();
    if sys_fstat(fd, &mut s) != 0 {
        return err_darwin();
    }
    vol_fix(&mut s, fd, c"".as_ptr(), AT_EMPTY_PATH);
    if s.st_dev == root_dev() && dfd_en_raiz_linux(fd) {
        s.st_dev = LINUX_VOL_MARK;
    }
    put_stat(out, &s, tahoe_flags_fd(fd));
    0
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_fstat64_ext(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let r = unsafe { bsd_fstat64(c) };
    ext_tail(c, r)
}

fn xerr() -> c_long {
    match errno_linux() {
        LINUX_ENODATA => -D_ENOATTR,
        LINUX_ENOTSUP => -D_ENOTSUP,
        _ => err_darwin(),
    }
}

fn xname(addr: u64, out: &mut [u8; 300]) -> Result<(), c_long> {
    let mut n = [0u8; 256];
    let len = leer_cadena_invitado(addr, &mut n)?;
    escribir_cstr(out, &[b"user.", &n[..len]]);
    Ok(())
}

fn xget(c: *mut Ctx, byfd: bool) -> c_long {
    // SAFETY: `c` es válido.
    let a = unsafe { (*c).a };
    let mut nm = [0u8; 300];
    if let Err(e) = xname(a[1], &mut nm) {
        return e;
    }
    let sz = a[3] as usize;
    let cap = sz.min(XATTR_VAL_MAX);
    let mut v = if sz != 0 {
        let Some(b) = BufMalloc::nuevo(cap) else {
            return -D_ENOMEM;
        };
        Some(b)
    } else {
        None
    };
    let vptr = v.as_mut().map_or(ptr::null_mut(), |b| b.ptr.cast::<c_void>());
    let r = if byfd {
        // SAFETY: `nm` termina en NUL y `vptr` tiene `cap` bytes (o es nulo si `cap == 0`).
        unsafe { fgetxattr(a[0] as c_int, nm.as_ptr().cast(), vptr, cap) }
    } else {
        let mut p = [0u8; 4096];
        let n = match leer_cadena_invitado(a[0], &mut p) {
            Ok(n) => n,
            Err(e) => return e,
        };
        let mut b = [0u8; 4200];
        let hp = resolve_bytes(&p[..n], &mut b);
        // SAFETY: `hp` y `nm` terminan en NUL; `vptr` tiene `cap` bytes.
        if (a[5] & 1) != 0 {
            unsafe { lgetxattr(hp.as_ptr().cast(), nm.as_ptr().cast(), vptr, cap) }
        } else {
            unsafe { getxattr(hp.as_ptr().cast(), nm.as_ptr().cast(), vptr, cap) }
        }
    };
    if r < 0 {
        return if errno_linux() == LINUX_ERANGE { -D_ERANGE } else { xerr() };
    }
    if sz != 0 && r > 0 {
        if let Some(ref b) = v {
            if escribir_invitado(a[2], &b.as_slice()[..r as usize]).is_err() {
                return -D_EFAULT;
            }
        }
    }
    r as c_long
}

fn xset(c: *mut Ctx, byfd: bool) -> c_long {
    // SAFETY: `c` es válido.
    let a = unsafe { (*c).a };
    let mut nm = [0u8; 300];
    if let Err(e) = xname(a[1], &mut nm) {
        return e;
    }
    let sz = a[3] as usize;
    if sz > XATTR_VAL_MAX {
        return -D_E2BIG;
    }
    let Some(mut v) = BufMalloc::nuevo(sz) else {
        return -D_ENOMEM;
    };
    if sz != 0 && leer_invitado(a[2], v.as_mut_slice()).is_err() {
        return -D_EFAULT;
    }
    let fl = if (a[5] & 2) != 0 {
        XATTR_CREATE
    } else if (a[5] & 4) != 0 {
        XATTR_REPLACE
    } else {
        0
    };
    let r = if byfd {
        if linux_guest_es_ro() && dfd_en_raiz_linux(a[0] as c_int) {
            return -D_EROFS;
        }
        // SAFETY: `nm` termina en NUL y `v` contiene `sz` bytes válidos.
        unsafe { fsetxattr(a[0] as c_int, nm.as_ptr().cast(), v.ptr.cast(), sz, fl) }
    } else {
        let mut p = [0u8; 4096];
        let n = match leer_cadena_invitado(a[0], &mut p) {
            Ok(n) => n,
            Err(e) => return e,
        };
        let mut b = [0u8; 4200];
        let hp = resolve_bytes(&p[..n], &mut b);
        if linux_guest_es_ro()
            && (host_es_raiz_linux(hp) || (p.first() != Some(&b'/') && dfd_en_raiz_linux(AT_FDCWD)))
        {
            return -D_EROFS;
        }
        // SAFETY: `hp` y `nm` terminan en NUL y `v` tiene `sz` bytes.
        if (a[5] & 1) != 0 {
            unsafe { lsetxattr(hp.as_ptr().cast(), nm.as_ptr().cast(), v.ptr.cast(), sz, fl) }
        } else {
            unsafe { setxattr(hp.as_ptr().cast(), nm.as_ptr().cast(), v.ptr.cast(), sz, fl) }
        }
    };
    if r < 0 { xerr() } else { 0 }
}

fn xremove(c: *mut Ctx, byfd: bool) -> c_long {
    // SAFETY: `c` es válido.
    let a = unsafe { (*c).a };
    let mut nm = [0u8; 300];
    if let Err(e) = xname(a[1], &mut nm) {
        return e;
    }
    let r = if byfd {
        if linux_guest_es_ro() && dfd_en_raiz_linux(a[0] as c_int) {
            return -D_EROFS;
        }
        // SAFETY: `nm` termina en NUL.
        unsafe { fremovexattr(a[0] as c_int, nm.as_ptr().cast()) }
    } else {
        let mut p = [0u8; 4096];
        let n = match leer_cadena_invitado(a[0], &mut p) {
            Ok(n) => n,
            Err(e) => return e,
        };
        let mut b = [0u8; 4200];
        let hp = resolve_bytes(&p[..n], &mut b);
        if linux_guest_es_ro()
            && (host_es_raiz_linux(hp) || (p.first() != Some(&b'/') && dfd_en_raiz_linux(AT_FDCWD)))
        {
            return -D_EROFS;
        }
        // SAFETY: `hp` y `nm` terminan en NUL.
        if (a[2] & 1) != 0 {
            unsafe { lremovexattr(hp.as_ptr().cast(), nm.as_ptr().cast()) }
        } else {
            unsafe { removexattr(hp.as_ptr().cast(), nm.as_ptr().cast()) }
        }
    };
    if r < 0 { xerr() } else { 0 }
}

fn xlist(c: *mut Ctx, byfd: bool) -> c_long {
    // SAFETY: `c` es válido.
    let a = unsafe { (*c).a };
    let mut raw = [0u8; 8192];
    let r = if byfd {
        // SAFETY: `raw` es escribible de 8.192 bytes.
        unsafe { flistxattr(a[0] as c_int, raw.as_mut_ptr().cast(), raw.len()) }
    } else {
        let mut p = [0u8; 4096];
        let n = match leer_cadena_invitado(a[0], &mut p) {
            Ok(n) => n,
            Err(e) => return e,
        };
        let mut b = [0u8; 4200];
        let hp = resolve_bytes(&p[..n], &mut b);
        // SAFETY: `hp` termina en NUL y `raw` es escribible de 8.192 bytes.
        if (a[3] & 1) != 0 {
            unsafe { llistxattr(hp.as_ptr().cast(), raw.as_mut_ptr().cast(), raw.len()) }
        } else {
            unsafe { listxattr(hp.as_ptr().cast(), raw.as_mut_ptr().cast(), raw.len()) }
        }
    };
    if r < 0 {
        return if errno_linux() == LINUX_ENOTSUP { 0 } else { err_darwin() };
    }
    let mut out = [0u8; 8192];
    let o = filtrar_listxattr(&raw[..r as usize], &mut out);
    if a[1] == 0 || a[2] == 0 {
        return o as c_long;
    }
    if (a[2] as usize) < o {
        return -D_ERANGE;
    }
    if escribir_invitado(a[1], &out[..o]).is_err() {
        return -D_EFAULT;
    }
    o as c_long
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_getxattr(c: *mut Ctx) -> c_long { xget(c, false) }
/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_fgetxattr(c: *mut Ctx) -> c_long { xget(c, true) }
/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_setxattr(c: *mut Ctx) -> c_long { xset(c, false) }
/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_fsetxattr(c: *mut Ctx) -> c_long { xset(c, true) }
/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_removexattr(c: *mut Ctx) -> c_long { xremove(c, false) }
/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_fremovexattr(c: *mut Ctx) -> c_long { xremove(c, true) }
/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_listxattr(c: *mut Ctx) -> c_long { xlist(c, false) }
/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_flistxattr(c: *mut Ctx) -> c_long { xlist(c, true) }

// ---- `dup`, `fstatat64`, `fcntl` ----

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_dup(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido; `dup` no recibe punteros.
    let r = unsafe { dup((*c).a[0] as c_int) };
    if r < 0 { err_darwin() } else { c_long::from(r) }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_dup2(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (old, new) = unsafe { ((*c).a[0] as c_int, (*c).a[1] as c_int) };
    if new >= FD_INTERNAL_BASE {
        return -D_EBADF;
    }
    // SAFETY: `dup2` no recibe punteros.
    let r = unsafe { dup2(old, new) };
    if r < 0 { err_darwin() } else { c_long::from(r) }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_fstatat64(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let a = unsafe { (*c).a };
    let mut p = [0u8; 4096];
    let n = match leer_cadena_invitado(a[1], &mut p) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let dfd = dirfd_a_linux(a[0] as i32);
    let mut flags = nofollow_a_linux(a[3] as u32);
    if n == 0 {
        flags |= AT_EMPTY_PATH;
    }
    let mut b = [0u8; 4200];
    if (flags & AT_SYMLINK_NOFOLLOW) != 0 && p.first() == Some(&b'/') {
        let hp = resolve_bytes(&p[..n], &mut b);
        if host_is_firmlink(hp) {
            flags &= !AT_SYMLINK_NOFOLLOW;
        }
    }
    // Discos emulados (ruta absoluta o relativa dentro de `/dev`).
    let dm = if p.first() == Some(&b'/') {
        emu_disk_activo(&p[..n])
    } else if n > 0 && !p[..n].contains(&b'/') {
        let mut full = [0u8; 4200];
        let in_dev = if dfd == AT_FDCWD {
            // SAFETY: `full` es escribible con 4.200 bytes.
            !unsafe { getcwd(full.as_mut_ptr().cast(), full.len()) }.is_null() && cstr_bytes(&full) == b"/dev"
        } else {
            let mut ds = linux_stat_zero();
            let mut dd = linux_stat_zero();
            sys_fstat(dfd, &mut ds) == 0 && sys_stat(c"/dev".as_ptr(), &mut dd) == 0
                && ds.st_ino == dd.st_ino && ds.st_dev == dd.st_dev
        };
        if in_dev {
            let flen = escribir_cstr(&mut full, &[b"/dev/", &p[..n]]);
            emu_disk_activo(&full[..flen])
        } else {
            None
        }
    } else {
        None
    };
    if let Some((minor, raw)) = dm {
        let s = emu_disk_stat(minor, raw);
        put_stat(a[2], &s, 0);
        return 0;
    }

    let (eff_dfd, path_ptr, resolved_hp): (c_int, *const c_char, Option<&[u8]>) =
        if p.first() != Some(&b'/') {
            if let Some(rn) = resolver_rel_volumes_linux(dfd, &p[..n], &mut b) {
                (AT_FDCWD, b.as_ptr().cast(), Some(&b[..rn]))
            } else if dfd == AT_FDCWD {
                let hp = resolve_bytes(&p[..n], &mut b);
                (AT_FDCWD, hp.as_ptr().cast(), Some(hp))
            } else {
                (dfd, p.as_ptr().cast(), None)
            }
        } else {
            let hp = resolve_bytes(&p[..n], &mut b);
            (AT_FDCWD, hp.as_ptr().cast(), Some(hp))
        };
    let mut s = linux_stat_zero();
    if sys_fstatat(eff_dfd, path_ptr, &mut s, flags) != 0 {
        // SAFETY: `trace_all` es de solo lectura tras el arranque; `p` y `strerror` terminan en NUL.
        if unsafe { trace_all != 0 } {
            unsafe {
                logf_(
                    c"    fstatat(%d, \"%s\") -> %s\n".as_ptr(),
                    a[0] as c_int,
                    p.as_ptr().cast::<c_char>(),
                    strerror(errno_linux()),
                );
            }
        }
        return err_darwin();
    }
    if !resolved_hp.is_some_and(|hp| vol_fix_host(&mut s, hp)) {
        vol_fix(&mut s, eff_dfd, path_ptr, flags);
        if p.first() != Some(&b'/') && dfd_en_raiz_linux(eff_dfd) {
            s.st_dev = LINUX_VOL_MARK;
        }
    }
    let fl = if eff_dfd == AT_FDCWD || p.first() == Some(&b'/') {
        // SAFETY: `path_ptr` termina en NUL.
        unsafe { tahoe_flags_path(path_ptr) }
    } else if n == 0 {
        tahoe_flags_fd(eff_dfd)
    } else {
        // SAFETY: `path_ptr` termina en NUL.
        let tf = unsafe { openat(eff_dfd, path_ptr, O_RDONLY | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC) };
        if tf >= 0 {
            let v = tahoe_flags_fd(tf);
            // SAFETY: cierra el descriptor temporal.
            unsafe { close(tf) };
            v
        } else {
            0
        }
    };
    put_stat(a[2], &s, fl);
    0
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_fcntl(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let a = unsafe { (*c).a };
    let fd = a[0] as c_int;
    let cmd = a[1] as c_int;
    match cmd {
        0 => {
            let min = a[2] as c_int;
            if min >= FD_INTERNAL_BASE {
                return -D_EINVAL;
            }
            // SAFETY: `fcntl(F_DUPFD, min)` no dereferencia punteros.
            let r = unsafe { fcntl(fd, F_DUPFD, min) };
            if r < 0 { err_darwin() } else { c_long::from(r) }
        }
        1 => {
            // SAFETY: `F_GETFD` no toma argumentos adicionales.
            let r = unsafe { fcntl(fd, F_GETFD) };
            if r < 0 { err_darwin() } else { c_long::from(r) }
        }
        2 => {
            // SAFETY: `F_SETFD` recibe un `c_int`.
            let r = unsafe { fcntl(fd, F_SETFD, a[2] as c_int) };
            if r < 0 { err_darwin() } else { c_long::from(r) }
        }
        67 => {
            let min = a[2] as c_int;
            if min >= FD_INTERNAL_BASE {
                return -D_EINVAL;
            }
            // SAFETY: `F_DUPFD_CLOEXEC` recibe un `c_int`.
            let r = unsafe { fcntl(fd, F_DUPFD_CLOEXEC, min) };
            if r < 0 { err_darwin() } else { c_long::from(r) }
        }
        3 => {
            // SAFETY: `F_GETFL` no recibe punteros.
            let f = unsafe { fcntl(fd, F_GETFL) };
            if f < 0 { err_darwin() } else { c_long::from(estado_fd_a_darwin(f)) }
        }
        4 => {
            // SAFETY: `F_SETFL` recibe banderas enteras traducidas.
            let r = unsafe { fcntl(fd, F_SETFL, estado_fd_a_linux(a[2] as c_int)) };
            if r < 0 { err_darwin() } else { c_long::from(r) }
        }
        42 => {
            // F_PREALLOCATE (struct fstore de 32 bytes en Darwin x86_64).
            let mut raw = [0u8; 32];
            if leer_invitado(a[2], &mut raw).is_err() {
                return -D_EFAULT;
            }
            let mut st = linux_stat_zero();
            if sys_fstat(fd, &mut st) != 0 {
                return err_darwin();
            }
            let Some((start, len)) = decodificar_fstore(&raw, st.st_size) else {
                return -D_EINVAL;
            };
            if len > 0 {
                // SAFETY: `fallocate` no dereferencia punteros; `FALLOC_FL_KEEP_SIZE` preserva EOF.
                let r = unsafe { fallocate(fd, FALLOC_FL_KEEP_SIZE, start, len) };
                if r < 0 {
                    let e = errno_linux();
                    // En tmpfs/overlayfs/FUSE sin soporte de preasignación, aceptar sin fallo como en VFS no-APFS.
                    if e != 95 && e != 38 && e != 22 {
                        return -a_darwin(e) as c_long;
                    }
                }
            }
            raw[24..32].copy_from_slice(&len.to_ne_bytes());
            if escribir_invitado(a[2], &raw).is_err() { -D_EFAULT } else { 0 }
        }
        43 => {
            // F_SETSIZE: trunca/ajusta tamaño del archivo.
            let sz = a[2] as i64;
            if sz < 0 {
                return -D_EINVAL;
            }
            // SAFETY: `ftruncate` no dereferencia punteros.
            let r = unsafe { ftruncate(fd, sz) };
            if r < 0 { err_darwin() } else { 0 }
        }
        44 | 45 | 48 | 51 | 61 | 62 | 63 | 64 | 73 | 74 | 76 | 77 | 83 | 95 | 96 | 98 | 100 | 101 | 103 | 104 | 113 => 0,
        50 | 102 => {
            let mut link = [0u8; 64];
            let mut nb = [0u8; 16];
            escribir_cstr(&mut link, &[b"/proc/thread-self/fd/", fmt_i32(fd, &mut nb)]);
            let mut path = [0u8; 4096];
            // SAFETY: `link` termina en NUL y `path` es escribible.
            let n = unsafe { readlink(link.as_ptr().cast(), path.as_mut_ptr().cast(), path.len() - 1) };
            if n < 0 {
                // SAFETY: `trace_all` de solo lectura; `strerror` devuelve cadena C estática.
                if unsafe { trace_all != 0 } {
                    unsafe { logf_(c"    F_GETPATH(fd=%d) fallo: %s\n".as_ptr(), fd, strerror(errno_linux())) };
                }
                return err_darwin();
            }
            path[n as usize] = 0;
            let pb = &path[..n as usize];
            let mut gp = [0u8; 4400];
            host_a_guest(pb, &mut gp);
            if cmd != 102 {
                fl_canon_in_place(&mut gp);
            }
            // SAFETY: `trace_all` de solo lectura; `gp` termina en NUL.
            if unsafe { trace_all != 0 } {
                unsafe { logf_(c"    F_GETPATH(fd=%d) = \"%s\"\n".as_ptr(), fd, gp.as_ptr().cast::<c_char>()) };
            }
            let gl = cstr_bytes(&gp).len() + 1;
            if escribir_invitado(a[2], &gp[..gl]).is_err() { -D_EFAULT } else { 0 }
        }
        7 | 8 | 9 | 90 | 91 | 92 | 93 => {
            let mut df = [0u8; 24];
            if leer_invitado(a[2], &mut df).is_err() {
                return -D_EFAULT;
            }
            let start = i64::from_ne_bytes([df[0], df[1], df[2], df[3], df[4], df[5], df[6], df[7]]);
            let len = i64::from_ne_bytes([df[8], df[9], df[10], df[11], df[12], df[13], df[14], df[15]]);
            let dt = i16::from_ne_bytes([df[20], df[21]]);
            let dw = i16::from_ne_bytes([df[22], df[23]]);
            let mut lf = LinuxFlock {
                l_type: flock_tipo_a_linux(dt),
                l_whence: dw,
                _pad: 0,
                l_start: start,
                l_len: len,
                l_pid: 0,
                _pad2: 0,
            };
            let lc = match cmd {
                7 => F_GETLK,
                8 => F_SETLK,
                9 => F_SETLKW,
                92 => F_OFD_GETLK,
                90 => F_OFD_SETLK,
                _ => F_OFD_SETLKW,
            };
            // SAFETY: `lf` es un `struct flock` válido de 32 bytes.
            if unsafe { fcntl(fd, lc, &mut lf as *mut LinuxFlock) } != 0 {
                return err_darwin();
            }
            if cmd == 7 || cmd == 92 {
                let ot = flock_tipo_a_darwin(lf.l_type);
                let ow = lf.l_whence;
                df[0..8].copy_from_slice(&lf.l_start.to_ne_bytes());
                df[8..16].copy_from_slice(&lf.l_len.to_ne_bytes());
                df[16..20].copy_from_slice(&lf.l_pid.to_ne_bytes());
                df[20..22].copy_from_slice(&ot.to_ne_bytes());
                df[22..24].copy_from_slice(&ow.to_ne_bytes());
                if escribir_invitado(a[2], &df).is_err() {
                    return -D_EFAULT;
                }
            }
            0
        }
        97 => {
            let mut st = linux_stat_zero();
            if sys_fstat(fd, &mut st) != 0 {
                return err_darwin();
            }
            if escribir_u64(a[2], st.st_size as u64).is_err() { -D_EFAULT } else { 0 }
        }
        105 => {
            let mut g = [0u8; 16];
            if leer_invitado(a[2], &mut g).is_err() {
                return -D_EFAULT;
            }
            let req = i32::from_ne_bytes([g[8], g[9], g[10], g[11]]);
            if req != 1 {
                return -D_EINVAL;
            }
            // SAFETY: `cs_file_platform` consulta la firma Mach-O del descriptor `fd`.
            let pl = unsafe { cs_file_platform(fd) };
            if pl < 0 {
                return -D_ENOENT;
            }
            g[12..16].copy_from_slice(&pl.to_ne_bytes());
            if escribir_invitado(a[2], &g).is_err() { -D_EFAULT } else { 0 }
        }
        85 => {
            // SAFETY: `fdatasync` no recibe punteros.
            let r = unsafe { fdatasync(fd) };
            if r < 0 { err_darwin() } else { c_long::from(r) }
        }
        99 => {
            let mut raw = [0u8; 24];
            if leer_invitado(a[2], &mut raw).is_err() {
                return -D_EFAULT;
            }
            let off = i64::from_ne_bytes([raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15]]);
            let len = i64::from_ne_bytes([raw[16], raw[17], raw[18], raw[19], raw[20], raw[21], raw[22], raw[23]]);
            // SAFETY: `fallocate` no dereferencia punteros.
            let r = unsafe { fallocate(fd, FALLOC_FL_PUNCH_HOLE | FALLOC_FL_KEEP_SIZE, off, len) };
            if r < 0 { err_darwin() } else { c_long::from(r) }
        }
        106 => {
            let lt = flock_tipo_a_linux(a[2] as i16) as c_int;
            // SAFETY: `F_SETLEASE` toma un `c_int`.
            let r = unsafe { fcntl(fd, F_SETLEASE, lt) };
            if r < 0 { err_darwin() } else { c_long::from(r) }
        }
        107 => {
            // SAFETY: `F_GETLEASE` no toma argumentos adicionales.
            let l = unsafe { fcntl(fd, F_GETLEASE) };
            if l < 0 { err_darwin() } else { c_long::from(flock_tipo_a_darwin(l as i16)) }
        }
        _ => {
            // SAFETY: formato literal con dos `c_int`.
            unsafe { logf_(c"    fcntl: comando %d (fd=%d) sin implementar\n".as_ptr(), cmd, fd) };
            -D_EINVAL
        }
    }
}

// ---- `getfsstat64`, `statfs64`, `mount`, `unmount` ----

fn getfsstat_common(buf: u64, bufsize: u64) -> c_long {
    let mut dm: [DMount; 16] = core::array::from_fn(|_| dmount_vacio());
    let nd = recolectar_montajes_extra(&mut dm);
    if buf == 0 {
        return (GMOUNTS.len() + nd) as c_long;
    }
    let rb = root_bytes();
    let mut n = 0usize;
    let total = GMOUNTS.len() + nd;
    for i in 0..total {
        if ((n + 1) * 2168) as u64 > bufsize {
            break;
        }
        let mut s = linux_statfs_zero();
        if i < GMOUNTS.len() {
            let gm = &GMOUNTS[i];
            let hp = if gm.on == b"/" {
                if !rb.is_empty() {
                    // SAFETY: `tahoe_root` no es nulo cuando `rb` no es vacío.
                    unsafe { tahoe_root }
                } else {
                    c"/".as_ptr()
                }
            } else {
                c"/dev".as_ptr()
            };
            if sys_statfs(hp, &mut s) != 0 {
                s = linux_statfs_zero();
            }
            put_statfs(buf.wrapping_add((n * 2168) as u64), &s, gm.on, gm.from, gm.fstype, gm.ftype, gm.flags, gm.iosize);
        } else {
            let d = &dm[i - GMOUNTS.len()];
            if sys_statfs(d.host.as_ptr().cast(), &mut s) != 0 {
                s = linux_statfs_zero();
            }
            put_statfs(
                buf.wrapping_add((n * 2168) as u64),
                &s,
                &d.on[..d.on_len],
                d.from,
                d.fstype,
                d.ftype,
                d.flags,
                d.iosize,
            );
        }
        n += 1;
    }
    n as c_long
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_getfsstat64(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (a0, a1) = unsafe { ((*c).a[0], (*c).a[1]) };
    getfsstat_common(a0, a1)
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_statfs64(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (a0, a1) = unsafe { ((*c).a[0], (*c).a[1]) };
    let mut p = [0u8; 4096];
    let n = match leer_cadena_invitado(a0, &mut p) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let mut b = [0u8; 4200];
    let hp = resolve_bytes(&p[..n], &mut b);
    let mut s = linux_statfs_zero();
    let mut st = linux_stat_zero();
    if sys_statfs(hp.as_ptr().cast(), &mut s) != 0 || sys_stat(hp.as_ptr().cast(), &mut st) != 0 {
        return err_darwin();
    }
    if !vol_fix_host(&mut st, hp) {
        vol_fix(&mut st, AT_FDCWD, hp.as_ptr().cast(), 0);
        if p.first() != Some(&b'/') && dfd_en_raiz_linux(AT_FDCWD) {
            st.st_dev = LINUX_VOL_MARK;
        }
    }
    let mut on_buf = [0u8; 1024];
    let (on_len, from, fstype, ftype, flags, iosize) = resolver_gmount_de_dev(&s, st.st_dev, &mut on_buf);
    put_statfs(a1, &s, &on_buf[..on_len], from, fstype, ftype, flags, iosize);
    0
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_fstatfs64(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (fd, a1) = unsafe { ((*c).a[0] as c_int, (*c).a[1]) };
    let mut s = linux_statfs_zero();
    let mut st = linux_stat_zero();
    if sys_fstatfs(fd, &mut s) != 0 || sys_fstat(fd, &mut st) != 0 {
        return err_darwin();
    }
    if dfd_en_raiz_linux(fd) {
        st.st_dev = LINUX_VOL_MARK;
    } else {
        vol_fix(&mut st, fd, c"".as_ptr(), AT_EMPTY_PATH);
    }
    let mut on_buf = [0u8; 1024];
    let (on_len, from, fstype, ftype, flags, iosize) = resolver_gmount_de_dev(&s, st.st_dev, &mut on_buf);
    put_statfs(a1, &s, &on_buf[..on_len], from, fstype, ftype, flags, iosize);
    0
}

fn gmount_at(p: &[u8]) -> Option<&'static GMount> {
    GMOUNTS.iter().find(|m| m.on == p)
}

fn do_mount(tipo: &[u8], path: &[u8], flags: u32) -> c_long {
    let mut tc = [0u8; 64];
    let mut pc = [0u8; 4096];
    escribir_cstr(&mut tc, &[tipo]);
    escribir_cstr(&mut pc, &[path]);
    // SAFETY: `tc` y `pc` terminan en NUL.
    unsafe { logf_(c"    mount(\"%s\", \"%s\", 0x%x)\n".as_ptr(), tc.as_ptr().cast::<c_char>(), pc.as_ptr().cast::<c_char>(), flags) };
    let m = gmount_at(path);
    if tipo == b"tmpfs" && (flags & MNT_UPDATE) == 0 {
        let mut b = [0u8; 4200];
        let hp = resolve_bytes(path, &mut b);
        let lf: usize = usize::from((flags & MNT_RDONLY) != 0)
            | (usize::from((flags & MNT_NOSUID) != 0) << 1)
            | (usize::from((flags & MNT_NODEV) != 0) << 2);
        // SAFETY: todas las cadenas terminan en NUL.
        let r = unsafe {
            syscall(
                SYS_MOUNT,
                c"tmpfs".as_ptr(),
                hp.as_ptr().cast::<c_char>(),
                c"tmpfs".as_ptr(),
                lf,
                c"mode=0755".as_ptr(),
            )
        };
        if r != 0 {
            return err_darwin();
        }
        if path == b"/System/Volumes/Data" {
            // SAFETY: `hp` termina en NUL dentro de `b`.
            unsafe { data_log_storage(hp.as_ptr().cast()) };
        }
        // SAFETY: señaliza `VQ_MOUNT` (0x8) a los vigilantes `EVFILT_FS`.
        unsafe { vfs_event_signal(0x8) };
        return 0;
    }
    if (flags & MNT_UPDATE) != 0 {
        if m.is_none() {
            return -D_EINVAL;
        }
        // SAFETY: señaliza `VQ_UPDATE` (0x100).
        unsafe { vfs_event_signal(0x100) };
        return 0;
    }
    let mut b = [0u8; 4200];
    let hp = resolve_bytes(path, &mut b);
    let mut st = linux_stat_zero();
    if sys_stat(hp.as_ptr().cast(), &mut st) != 0 {
        return -D_ENOENT;
    }
    if m.is_some() { -D_EBUSY } else { -D_ENOTSUP }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_mount(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (a0, a1, a2) = unsafe { ((*c).a[0], (*c).a[1], (*c).a[2] as u32) };
    let mut t = [0u8; 64];
    let mut tl = 0usize;
    if a0 != 0 {
        tl = match leer_cadena_invitado(a0, &mut t) {
            Ok(n) => n,
            Err(e) => return e,
        };
    }
    let mut p = [0u8; 4096];
    let pl = match leer_cadena_invitado(a1, &mut p) {
        Ok(n) => n,
        Err(e) => return e,
    };
    do_mount(&t[..tl], &p[..pl], a2)
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_fmount(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (a0, a1, a2) = unsafe { ((*c).a[0], (*c).a[1], (*c).a[2]) };
    let mut t = [0u8; 64];
    if a0 != 0 && leer_cadena_invitado(a0, &mut t).is_err() {
        return -D_EFAULT;
    }
    // SAFETY: `t` termina en NUL.
    unsafe { logf_(c"    fmount(\"%s\", fd=%d, 0x%lx) -> ENOTSUP\n".as_ptr(), t.as_ptr().cast::<c_char>(), a1 as c_int, a2 as c_ulong) };
    if (a2 as u32 & MNT_UPDATE) != 0 { 0 } else { -D_ENOTSUP }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_unmount(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (a0, a1) = unsafe { ((*c).a[0], (*c).a[1]) };
    let mut p = [0u8; 4096];
    let pl = match leer_cadena_invitado(a0, &mut p) {
        Ok(n) => n,
        Err(e) => return e,
    };
    // SAFETY: `p` termina en NUL.
    unsafe { logf_(c"    unmount(\"%s\", 0x%lx)\n".as_ptr(), p.as_ptr().cast::<c_char>(), a1 as c_ulong) };
    let mut dm: [DMount; 16] = core::array::from_fn(|_| dmount_vacio());
    let nd = tmpfs_mounts(&mut dm);
    for item in &dm[..nd] {
        if &item.on[..item.on_len] == &p[..pl] {
            let fl: c_long = if (a1 & 0x8_0000) != 0 { 1 } else { 0 };
            // SAFETY: `item.host` termina en NUL.
            if unsafe { syscall(SYS_UMOUNT2, item.host.as_ptr().cast::<c_char>(), fl) } != 0 {
                return err_darwin();
            }
            // SAFETY: señaliza `VQ_UNMOUNT` (0x10).
            unsafe { vfs_event_signal(0x10) };
            return 0;
        }
    }
    if gmount_at(&p[..pl]).is_some() { -D_EBUSY } else { -D_EINVAL }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_funmount(_c: *mut Ctx) -> c_long {
    -D_EBUSY
}

// ---- `getattrlist`, `fgetattrlist`, `getattrlistbulk` ----

fn attr_copyout(dst: u64, size: u64, opts: u64, buf: &mut [u8], n: usize) -> c_long {
    let m = n.min(size as usize);
    let len = if (opts & 0x4) != 0 { n as u32 } else { m as u32 };
    buf[0..4].copy_from_slice(&len.to_ne_bytes());
    if escribir_invitado(dst, &buf[..m]).is_err() { -D_EFAULT } else { 0 }
}

fn es_punto_montaje_guest(fullpath: &[u8]) -> bool {
    if GMOUNTS.iter().any(|g| g.on == fullpath) {
        return true;
    }
    for (k, gm) in SYSVOL_GMOUNTS.iter().enumerate() {
        if sysvol_mnt(k) != 0 && gm.on == fullpath {
            return true;
        }
    }
    if linux_root_mode() != LinuxRootMode::Off && fullpath == LINUX_MOUNT_GUEST {
        return true;
    }
    if fullpath.starts_with(b"/System/Volumes/") {
        let mut dm: [DMount; 16] = core::array::from_fn(|_| dmount_vacio());
        let nd = tmpfs_mounts(&mut dm);
        for item in &dm[..nd] {
            if &item.on[..item.on_len] == fullpath {
                return true;
            }
        }
    }
    false
}

fn getattrlist_sobre_ruta(p: &[u8], al_addr: u64, dst: u64, dst_size: u64, opts: u64) -> c_long {
    let mut al_bytes = [0u8; 24];
    if leer_invitado(al_addr, &mut al_bytes).is_err() {
        return -D_EFAULT;
    }
    let mut al = [0u32; 6];
    for i in 0..6 {
        al[i] = u32::from_ne_bytes([al_bytes[i * 4], al_bytes[i * 4 + 1], al_bytes[i * 4 + 2], al_bytes[i * 4 + 3]]);
    }
    let (common, vol) = (al[1], al[2]);
    // SAFETY: `trace_all`/`diag_*` consultan configuración global; `p` se copia con NUL.
    if unsafe { trace_all != 0 || (diag_target() != 0 && diag_all() != 0) } {
        let mut pc = [0u8; 512];
        escribir_cstr(&mut pc, &[p]);
        // SAFETY: `pc` termina en NUL y coincide con los especificadores.
        unsafe {
            logf_(
                c"    getattrlist(\"%s\") common=0x%x vol=0x%x dir=0x%x file=0x%x fork=0x%x opts=0x%lx\n".as_ptr(),
                pc.as_ptr().cast::<c_char>(),
                common,
                vol,
                al[3],
                al[4],
                al[5],
                opts as c_long,
            );
        }
    }
    let mut b = [0u8; 4200];
    let rpth = resolve_bytes(p, &mut b);
    if vol == 0 {
        let mut nofollow = (opts & (1 | 0x800)) != 0;
        if nofollow && host_is_firmlink(rpth) {
            nofollow = false;
        }
        let mut st = linux_stat_zero();
        let r = if nofollow {
            sys_lstat(rpth.as_ptr().cast(), &mut st)
        } else {
            sys_stat(rpth.as_ptr().cast(), &mut st)
        };
        if r != 0 {
            return err_darwin();
        }
        if !vol_fix_host(&mut st, rpth) {
            vol_fix(&mut st, AT_FDCWD, rpth.as_ptr().cast(), if nofollow { AT_SYMLINK_NOFOLLOW } else { 0 });
        }

        let mut real = [0u8; 4096];
        // SAFETY: `rpth` termina en NUL y `real` tiene `PATH_MAX` (4.096) bytes.
        let rp_raw = if !unsafe { realpath(rpth.as_ptr().cast(), real.as_mut_ptr().cast()) }.is_null() {
            cstr_bytes(&real)
        } else {
            rpth
        };
        let mut gp2 = [0u8; 4096];
        host_a_guest(rp_raw, &mut gp2);
        let mut nofirm = [0u8; 4096];
        let nf_len = escribir_cstr(&mut nofirm, &[cstr_bytes(&gp2)]);
        fl_canon_in_place(&mut gp2);
        let gp_b = cstr_bytes(&gp2);
        let base = match gp_b.iter().rposition(|&ch| ch == b'/') {
            Some(pos) if pos + 1 < gp_b.len() => &gp_b[pos + 1..],
            _ => gp_b,
        };
        fid_note(st.st_ino, gp_b);
        let is_mp = (st.st_mode & S_IFMT) == S_IFDIR && es_punto_montaje_guest(gp_b);
        let mut par_ino = 1u64;
        if (common & (A_CMN_PAROBJID | A_CMN_PARENTID)) != 0 {
            if gp_b == b"/" || is_mp {
                par_ino = 1;
            } else {
                let mut trimmed = rp_raw;
                while trimmed.len() > 1 && trimmed.ends_with(b"/") {
                    trimmed = &trimmed[..trimmed.len() - 1];
                }
                let par_slice = match trimmed.iter().rposition(|&ch| ch == b'/') {
                    Some(0) => b"/".as_slice(),
                    Some(pos) => &trimmed[..pos],
                    None => b".".as_slice(),
                };
                let mut par_c = [0u8; 4300];
                escribir_cstr(&mut par_c, &[par_slice]);
                let mut ps = linux_stat_zero();
                if sys_stat(par_c.as_ptr().cast(), &mut ps) == 0 {
                    par_ino = ps.st_ino;
                    let mut par_gp = [0u8; 4096];
                    host_a_guest(par_slice, &mut par_gp);
                    fl_canon_in_place(&mut par_gp);
                    fid_note(par_ino, cstr_bytes(&par_gp));
                }
            }
        }
        // SAFETY: `geteuid` no recibe punteros.
        let euid_h = unsafe { geteuid() };
        let meta = AttrObjetoMeta {
            guest_dev: guest_dev(st.st_dev),
            mode: st.st_mode,
            ino: st.st_ino,
            par_ino,
            nlink: st.st_nlink,
            uid_guest: guest_uid(st.st_uid),
            gid_guest: guest_gid(st.st_gid),
            uid_raw: st.st_uid,
            euid_host: euid_h,
            size: st.st_size,
            blocks: st.st_blocks,
            blksize: st.st_blksize,
            rdev: st.st_rdev,
            atime: (st.st_atim.tv_sec, st.st_atim.tv_nsec),
            mtime: (st.st_mtim.tv_sec, st.st_mtim.tv_nsec),
            ctime: (st.st_ctim.tv_sec, st.st_ctim.tv_nsec),
            name: base,
            fullpath: gp_b,
            nofirm_path: &nofirm[..nf_len],
            is_mountpoint: is_mp,
        };
        let Some(mut buf) = BufMalloc::nuevo(8192) else {
            return -D_ENOMEM;
        };
        let n = pack_entry(
            buf.as_mut_slice(),
            common,
            al[3],
            al[4],
            if (opts & 0x20) != 0 { al[5] } else { 0 },
            &meta,
            (opts & 8) != 0,
        );
        return attr_copyout(dst, dst_size, opts, buf.as_mut_slice(), n);
    }

    if (common & !KNOWN_VOL_COMMON) != 0 || (vol & !KNOWN_VOL_ATTRS) != 0 || al[3] != 0 || al[4] != 0 || al[5] != 0 {
        let mut pc = [0u8; 512];
        escribir_cstr(&mut pc, &[p]);
        // SAFETY: `pc` termina en NUL y coincide con `%s`.
        unsafe {
            logf_(
                c"    getattrlist(\"%s\"): atributos sin implementar common=0x%x vol=0x%x dir=0x%x file=0x%x fork=0x%x\n".as_ptr(),
                pc.as_ptr().cast::<c_char>(),
                common,
                vol,
                al[3],
                al[4],
                al[5],
            );
        }
        return -D_ENOTSUP;
    }
    let mut s = linux_stat_zero();
    if sys_stat(rpth.as_ptr().cast(), &mut s) != 0 {
        return err_darwin();
    }
    if !vol_fix_host(&mut s, rpth) {
        vol_fix(&mut s, AT_FDCWD, rpth.as_ptr().cast(), 0);
    }
    let mut sf = linux_statfs_zero();
    if sys_statfs(rpth.as_ptr().cast(), &mut sf) != 0 {
        sf = linux_statfs_zero();
    }
    let mut on_buf = [0u8; 1024];
    let (on_len, from, fstype, _ftype, mflags, _iosize) = resolver_gmount_de_dev(&sf, s.st_dev, &mut on_buf);
    let on_b = &on_buf[..on_len];
    let vk = SYS_VOLUMES.iter().position(|sv| s.st_dev == sv.mark);
    let full = sysvol_mnt(0) != 0 && sysvol_mnt(1) != 0;
    let vname: &[u8] = if s.st_dev == LINUX_VOL_MARK {
        b"Linux"
    } else {
        match vk {
            Some(0) => b"Macintosh HD - Data",
            Some(1) => b"Preboot",
            _ if on_b == b"/" => if full { b"Macintosh HD" } else { b"macOS Base System" },
            _ => fstype,
        }
    };

    let mut par_ino = 1u64;
    if (common & A_CMN_PAROBJID) != 0 {
        let mut par = [0u8; 4300];
        escribir_cstr(&mut par, &[rpth, b"/.."]);
        let mut ps = linux_stat_zero();
        if sys_stat(par.as_ptr().cast(), &mut ps) == 0 {
            par_ino = ps.st_ino;
        }
    }
    let mut gpath = [0u8; 4096];
    let mut gplen = 0usize;
    if (common & A_CMN_FULLPATH) != 0 {
        let mut real = [0u8; 4096];
        // SAFETY: `rpth` termina en NUL y `real` tiene 4.096 bytes.
        let rp_raw = if !unsafe { realpath(rpth.as_ptr().cast(), real.as_mut_ptr().cast()) }.is_null() {
            cstr_bytes(&real)
        } else {
            rpth
        };
        host_a_guest(rp_raw, &mut gpath);
        fl_canon_in_place(&mut gpath);
        gplen = cstr_bytes(&gpath).len();
    }

    // SAFETY: `rpth` termina en NUL.
    let fl_obj = unsafe { tahoe_flags_path(rpth.as_ptr().cast()) };
    let vmeta = AttrVolumenMeta {
        guest_dev: guest_dev(s.st_dev),
        mode: s.st_mode,
        ino: s.st_ino,
        par_ino,
        uid_guest: guest_uid(s.st_uid),
        gid_guest: guest_gid(s.st_gid),
        flags_obj: fl_obj,
        fullpath: &gpath[..gplen],
        bsize: sf.f_bsize as u64,
        blocks: sf.f_blocks,
        bfree: sf.f_bfree,
        bavail: sf.f_bavail,
        files: sf.f_files,
        ffree: sf.f_ffree,
        mnt_on: on_b,
        mnt_from: from,
        mnt_type: fstype,
        mnt_flags: mflags,
        vol_name: vname,
        vol_uuid_last_byte: if s.st_dev == LINUX_VOL_MARK {
            0x21
        } else {
            vk.map_or(1, |k| (2 + k) as u8)
        },
    };
    let mut out = [0u8; 1024];
    let Some(n) = pack_volumen(&mut out, common, vol, &vmeta) else {
        return -D_ENOMEM;
    };
    attr_copyout(dst, dst_size, opts, &mut out, n)
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_getattrlist(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let a = unsafe { (*c).a };
    let mut p = [0u8; 4096];
    let n = match leer_cadena_invitado(a[0], &mut p) {
        Ok(n) => n,
        Err(e) => return e,
    };
    getattrlist_sobre_ruta(&p[..n], a[1], a[2], a[3], a[4])
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_fgetattrlist(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let a = unsafe { (*c).a };
    let fd = a[0] as c_int;
    let mut link = [0u8; 64];
    let mut nb = [0u8; 16];
    escribir_cstr(&mut link, &[b"/proc/thread-self/fd/", fmt_i32(fd, &mut nb)]);
    let mut path = [0u8; 4096];
    // SAFETY: `link` termina en NUL y `path` es escribible.
    let n = unsafe { readlink(link.as_ptr().cast(), path.as_mut_ptr().cast(), path.len() - 1) };
    if n < 0 {
        return err_darwin();
    }
    path[n as usize] = 0;
    let pb = &path[..n as usize];
    if pb.first() != Some(&b'/') {
        return -D_EINVAL;
    }
    let mut gp = [0u8; 4400];
    host_a_guest(pb, &mut gp);
    getattrlist_sobre_ruta(cstr_bytes(&gp), a[1], a[2], a[3], a[4])
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_getattrlistbulk(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let a = unsafe { (*c).a };
    let fd = a[0] as c_int;
    let mut al_bytes = [0u8; 24];
    if leer_invitado(a[1], &mut al_bytes).is_err() {
        return -D_EFAULT;
    }
    let mut al = [0u32; 6];
    for i in 0..6 {
        al[i] = u32::from_ne_bytes([al_bytes[i * 4], al_bytes[i * 4 + 1], al_bytes[i * 4 + 2], al_bytes[i * 4 + 3]]);
    }
    let (common, dir, file) = (al[1], al[3], al[4]);
    let cmnext = if (a[4] & 0x20) != 0 { al[5] } else { 0 };
    if (common & !KNOWN_BULK_COMMON) != 0
        || (file & !KNOWN_BULK_FILE) != 0
        || (dir & !7u32) != 0
        || al[2] != 0
        || (al[5] & !(cmnext & 0x1ffc)) != 0
    {
        // SAFETY: formato literal con 4 `u32`.
        unsafe {
            logf_(
                c"    getattrlistbulk: atributos sin implementar common=0x%x dir=0x%x file=0x%x fork=0x%x\n".as_ptr(),
                common,
                dir,
                file,
                al[5],
            );
        }
        return -D_ENOTSUP;
    }
    let (gbuf, gsize) = (a[2], a[3] as usize);
    if gsize > (1usize << 30) {
        return -D_EINVAL;
    }
    let Some(mut out) = BufMalloc::nuevo(gsize) else {
        return -D_ENOMEM;
    };
    let mut lin = [0u8; 4096];
    let mut used = 0usize;
    let mut count: c_long = 0;
    // SAFETY: `geteuid` no recibe punteros.
    let euid_h = unsafe { geteuid() };
    let pack_inval = (a[4] & 8) != 0;
    let mut dir_st = linux_stat_zero();
    let dir_ino = if sys_fstat(fd, &mut dir_st) == 0 { dir_st.st_ino } else { 1 };
    let mut dir_guest = [0u8; 4096];
    let mut dir_guest_len = 0usize;
    {
        let mut lp = [0u8; 64];
        let mut nb = [0u8; 16];
        escribir_cstr(&mut lp, &[b"/proc/self/fd/", fmt_i32(fd, &mut nb)]);
        let mut hd = [0u8; 4096];
        // SAFETY: `lp` termina en NUL y `hd` es escribible.
        let hl = unsafe { readlink(lp.as_ptr().cast(), hd.as_mut_ptr().cast(), hd.len() - 1) };
        if hl > 0 {
            host_a_guest(&hd[..hl as usize], &mut dir_guest);
            fl_canon_in_place(&mut dir_guest);
            dir_guest_len = cstr_bytes(&dir_guest).len();
            if dir_guest_len > 0 {
                fid_note(dir_ino, &dir_guest[..dir_guest_len]);
            }
        }
    }

    let is_volumes = (0..4096).contains(&fd) && dfd_es_volumes(fd);
    let mut saw_linux = false;
    loop {
        // SAFETY: `lseek(SEEK_CUR)` y `SYS_getdents64` sobre `fd` y `lin` válido.
        let start = unsafe { lseek(fd, 0, 1) };
        let n = unsafe { syscall(SYS_GETDENTS64, fd as c_long, lin.as_mut_ptr(), lin.len()) };
        if n < 0 {
            return err_darwin();
        }
        if is_volumes && n > 0 && start == 0 {
            VOL_SYNTH[fd as usize].store(false, Ordering::Relaxed);
        }
        if n == 0 {
            if is_volumes && !saw_linux && !VOL_SYNTH[fd as usize].swap(true, Ordering::Relaxed) {
                let mut s = linux_stat_zero();
                if sys_stat(c"/".as_ptr(), &mut s) == 0 {
                    s.st_dev = LINUX_VOL_MARK;
                    fid_note(s.st_ino, LINUX_MOUNT_GUEST);
                    let meta = AttrObjetoMeta {
                        guest_dev: guest_dev(s.st_dev),
                        mode: s.st_mode,
                        ino: s.st_ino,
                        par_ino: 1,
                        nlink: s.st_nlink,
                        uid_guest: guest_uid(s.st_uid),
                        gid_guest: guest_gid(s.st_gid),
                        uid_raw: s.st_uid,
                        euid_host: euid_h,
                        size: s.st_size,
                        blocks: s.st_blocks,
                        blksize: s.st_blksize,
                        rdev: s.st_rdev,
                        atime: (s.st_atim.tv_sec, s.st_atim.tv_nsec),
                        mtime: (s.st_mtim.tv_sec, s.st_mtim.tv_nsec),
                        ctime: (s.st_ctim.tv_sec, s.st_ctim.tv_nsec),
                        name: b"Linux",
                        fullpath: b"",
                        nofirm_path: b"",
                        is_mountpoint: true,
                    };
                    let mut ebuf = [0u8; 2048];
                    let en = pack_entry(&mut ebuf, common, dir, file, cmnext, &meta, pack_inval);
                    if used + en <= gsize {
                        out.as_mut_slice()[used..used + en].copy_from_slice(&ebuf[..en]);
                        used += en;
                        count += 1;
                    }
                }
            }
            break;
        }
        let mut full = false;
        let mut prev = start;
        let mut pos = 0usize;
        let total = n as usize;
        while pos + 19 <= total {
            let off = i64::from_ne_bytes([
                lin[pos + 8], lin[pos + 9], lin[pos + 10], lin[pos + 11],
                lin[pos + 12], lin[pos + 13], lin[pos + 14], lin[pos + 15],
            ]);
            let reclen = u16::from_ne_bytes([lin[pos + 16], lin[pos + 17]]) as usize;
            if reclen < 19 || pos + reclen > total {
                break;
            }
            let nsl = &lin[pos + 19..pos + reclen];
            let name = cstr_bytes(nsl);
            if name == b"." || name == b".." {
                prev = off;
                pos += reclen;
                continue;
            }
            if is_volumes && name.eq_ignore_ascii_case(b"Linux") {
                saw_linux = true;
                VOL_SYNTH[fd as usize].store(true, Ordering::Relaxed);
            }
            let mut name_c = [0u8; 256];
            escribir_cstr(&mut name_c, &[name]);
            let mut s = linux_stat_zero();
            if sys_fstatat(fd, name_c.as_ptr().cast(), &mut s, AT_SYMLINK_NOFOLLOW) != 0 {
                prev = off;
                pos += reclen;
                continue;
            }
            if (s.st_mode & S_IFMT) == S_IFLNK {
                let mut lp = [0u8; 64];
                let mut nb = [0u8; 16];
                escribir_cstr(&mut lp, &[b"/proc/self/fd/", fmt_i32(fd, &mut nb)]);
                let mut hd = [0u8; 4096];
                // SAFETY: `lp` termina en NUL y `hd` es escribible.
                let hl = unsafe { readlink(lp.as_ptr().cast(), hd.as_mut_ptr().cast(), hd.len() - 1) };
                if hl > 0 {
                    let mut hp = [0u8; 4400];
                    let hlen = escribir_cstr(&mut hp, &[&hd[..hl as usize], b"/", name]);
                    if host_is_firmlink(&hp[..hlen]) {
                        let _ = sys_fstatat(fd, name_c.as_ptr().cast(), &mut s, 0);
                    }
                }
            }
            vol_fix(&mut s, fd, name_c.as_ptr().cast(), AT_SYMLINK_NOFOLLOW);
            if dir_guest_len > 0 {
                let mut cg = [0u8; 4300];
                let dgb = &dir_guest[..dir_guest_len];
                let cgl = if dgb == b"/" {
                    escribir_cstr(&mut cg, &[b"/", name])
                } else {
                    escribir_cstr(&mut cg, &[dgb, b"/", name])
                };
                fid_note(s.st_ino, &cg[..cgl]);
            }
            let meta = AttrObjetoMeta {
                guest_dev: guest_dev(s.st_dev),
                mode: s.st_mode,
                ino: s.st_ino,
                par_ino: dir_ino,
                nlink: s.st_nlink,
                uid_guest: guest_uid(s.st_uid),
                gid_guest: guest_gid(s.st_gid),
                uid_raw: s.st_uid,
                euid_host: euid_h,
                size: s.st_size,
                blocks: s.st_blocks,
                blksize: s.st_blksize,
                rdev: s.st_rdev,
                atime: (s.st_atim.tv_sec, s.st_atim.tv_nsec),
                mtime: (s.st_mtim.tv_sec, s.st_mtim.tv_nsec),
                ctime: (s.st_ctim.tv_sec, s.st_ctim.tv_nsec),
                name,
                fullpath: b"",
                nofirm_path: b"",
                is_mountpoint: false,
            };
            let mut ebuf = [0u8; 2048];
            let en = pack_entry(&mut ebuf, common, dir, file, cmnext, &meta, pack_inval);
            if used + en > gsize {
                // SAFETY: rebobina el directorio a la entrada que no cupo.
                unsafe { lseek(fd, prev, 0) };
                full = true;
                break;
            }
            out.as_mut_slice()[used..used + en].copy_from_slice(&ebuf[..en]);
            used += en;
            count += 1;
            prev = off;
            pos += reclen;
        }
        if full || count > 0 {
            break;
        }
    }
    if used > 0 && escribir_invitado(gbuf, &out.as_slice()[..used]).is_err() {
        return -D_EFAULT;
    }
    count
}

// ---- `chdir`, `getdirentries64`, `fsctl`, `openat`, `fsgetpath`, identidad ----

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_chdir(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let a0 = unsafe { (*c).a[0] };
    let mut p = [0u8; 4096];
    let n = match leer_cadena_invitado(a0, &mut p) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let mut b = [0u8; 4200];
    let hp = resolve_bytes(&p[..n], &mut b);
    // SAFETY: `hp` termina en NUL.
    let r = unsafe { chdir(hp.as_ptr().cast()) };
    if r < 0 { err_darwin() } else { 0 }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_fchdir(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido; `fchdir` no recibe punteros.
    let r = unsafe { fchdir((*c).a[0] as c_int) };
    if r < 0 { err_darwin() } else { 0 }
}

static DEV_SYNTH: [AtomicBool; 4096] = [const { AtomicBool::new(false) }; 4096];
static VOL_SYNTH: [AtomicBool; 4096] = [const { AtomicBool::new(false) }; 4096];

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_getdirentries64(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let a = unsafe { (*c).a };
    let fd = a[0] as c_int;
    let (gbuf, gsize) = (a[1], a[2] as usize);
    if gsize > (1usize << 30) {
        return -D_EINVAL;
    }
    let Some(mut lin_buf) = BufMalloc::nuevo(16384) else {
        return -D_ENOMEM;
    };
    // SAFETY: `lseek(SEEK_CUR)` no recibe punteros.
    let start = unsafe { lseek(fd, 0, 1) };
    let want = ((gsize * 2) / 3).clamp(512, 16384);
    // SAFETY: `lin_buf` tiene `16384 >= want` bytes escribibles.
    let mut n = unsafe { syscall(SYS_GETDENTS64, fd as c_long, lin_buf.ptr, want) };
    if n < 0 {
        return err_darwin();
    }

    let mut ds = linux_stat_zero();
    let mut dd = linux_stat_zero();
    let have_ds = (0..4096).contains(&fd) && sys_fstat(fd, &mut ds) == 0;
    let is_dev = have_ds
        && sys_stat(c"/dev".as_ptr(), &mut dd) == 0
        && ds.st_ino == dd.st_ino
        && ds.st_dev == dd.st_dev;
    let is_volumes = have_ds
        && !is_dev
        && linux_root_mode() != LinuxRootMode::Off
        && volumes_dir_id().is_some_and(|(vd, vi)| ds.st_dev == vd && ds.st_ino == vi);
    if is_dev && n > 0 && start == 0 {
        DEV_SYNTH[fd as usize].store(false, Ordering::Relaxed);
    }
    if is_volumes && n > 0 && start == 0 {
        VOL_SYNTH[fd as usize].store(false, Ordering::Relaxed);
    }
    if is_volumes && n > 0 {
        // Si ya existe un directorio real `Linux` dentro de `/Volumes`, no lo duplicamos.
        let lin = lin_buf.as_slice();
        let mut p = 0usize;
        let tot = n as usize;
        while p + 19 <= tot {
            let rl = u16::from_ne_bytes([lin[p + 16], lin[p + 17]]) as usize;
            if rl < 19 || p + rl > tot {
                break;
            }
            if cstr_bytes(&lin[p + 19..p + rl]).eq_ignore_ascii_case(b"Linux") {
                VOL_SYNTH[fd as usize].store(true, Ordering::Relaxed);
                break;
            }
            p += rl;
        }
    }
    if is_volumes && n == 0 && !VOL_SYNTH[fd as usize].swap(true, Ordering::Relaxed) {
        let lin = lin_buf.as_mut_slice();
        let mut rstat = linux_stat_zero();
        let ino = if sys_stat(c"/".as_ptr(), &mut rstat) == 0 {
            rstat.st_ino
        } else {
            0x7ffd_0001
        };
        let nm = b"Linux";
        let rl = (19 + nm.len() + 1 + 7) & !7;
        if rl <= lin.len() {
            lin[..rl].fill(0);
            lin[0..8].copy_from_slice(&ino.to_ne_bytes());
            lin[8..16].copy_from_slice(&(0x7ffd_0001i64).to_ne_bytes());
            lin[16..18].copy_from_slice(&(rl as u16).to_ne_bytes());
            lin[18] = DT_DIR;
            lin[19..19 + nm.len()].copy_from_slice(nm);
            n = rl as c_long;
        }
    }
    if is_dev && n == 0 && !DEV_SYNTH[fd as usize].swap(true, Ordering::Relaxed) {
        let mut k = 0usize;
        let lin = lin_buf.as_mut_slice();
        // Listar `/dev/pts` con `SYS_getdents64` y sintetizar `ttysNNN`.
        // SAFETY: literal C NUL-terminado.
        let pfd = unsafe { open(c"/dev/pts".as_ptr(), O_RDONLY | O_DIRECTORY | O_CLOEXEC) };
        if pfd >= 0 {
            let mut pbuf = [0u8; 4096];
            loop {
                // SAFETY: `pfd` es un directorio válido y `pbuf` tiene 4.096 bytes.
                let pn = unsafe { syscall(SYS_GETDENTS64, pfd as c_long, pbuf.as_mut_ptr(), pbuf.len()) };
                if pn <= 0 {
                    break;
                }
                let mut pp = 0usize;
                let ptot = pn as usize;
                while pp + 19 <= ptot && k + 64 < lin.len() {
                    let pino = u64::from_ne_bytes([
                        pbuf[pp], pbuf[pp + 1], pbuf[pp + 2], pbuf[pp + 3],
                        pbuf[pp + 4], pbuf[pp + 5], pbuf[pp + 6], pbuf[pp + 7],
                    ]);
                    let prl = u16::from_ne_bytes([pbuf[pp + 16], pbuf[pp + 17]]) as usize;
                    if prl < 19 || pp + prl > ptot {
                        break;
                    }
                    let pname = cstr_bytes(&pbuf[pp + 19..pp + prl]);
                    pp += prl;
                    if !pname.is_empty() && pname.iter().all(|b| b.is_ascii_digit()) {
                        let mut num = 0u32;
                        for &b in pname {
                            num = num.saturating_mul(10).saturating_add(u32::from(b - b'0'));
                        }
                        let mut nm = [0u8; 16];
                        let mut nb = [0u8; 16];
                        let ds_s = fmt_u32(num, &mut nb);
                        let nl = if ds_s.len() == 1 {
                            escribir_cstr(&mut nm, &[b"ttys00", ds_s])
                        } else if ds_s.len() == 2 {
                            escribir_cstr(&mut nm, &[b"ttys0", ds_s])
                        } else {
                            escribir_cstr(&mut nm, &[b"ttys", ds_s])
                        };
                        let rl = (19 + nl + 1 + 7) & !7;
                        if k + rl <= lin.len() {
                            lin[k..k + rl].fill(0);
                            lin[k..k + 8].copy_from_slice(&pino.to_ne_bytes());
                            lin[k + 8..k + 16].copy_from_slice(&((0x7fff_0000i64) + i64::from(num)).to_ne_bytes());
                            lin[k + 16..k + 18].copy_from_slice(&(rl as u16).to_ne_bytes());
                            lin[k + 18] = DT_CHR;
                            lin[k + 19..k + 19 + nl].copy_from_slice(&nm[..nl]);
                            k += rl;
                        }
                    }
                }
            }
            // SAFETY: cierra `/dev/pts`.
            unsafe { close(pfd) };
        }
        // Discos emulados (`disk0`, `rdisk0`, ...; `disk2`/`disk2s1` solo si el puente Linux está activo).
        let ndisks = if linux_root_mode() != LinuxRootMode::Off { EMU_DISKS.len() } else { 6 };
        for i in 0..(ndisks * 2) {
            if k + 64 >= lin.len() {
                break;
            }
            let mut nm = [0u8; 16];
            let nl = if (i & 1) != 0 {
                escribir_cstr(&mut nm, &[b"r", EMU_DISKS[i / 2]])
            } else {
                escribir_cstr(&mut nm, &[EMU_DISKS[i / 2]])
            };
            let rl = (19 + nl + 1 + 7) & !7;
            if k + rl <= lin.len() {
                lin[k..k + rl].fill(0);
                let id = 0x7ffe_0000u64 + i as u64;
                lin[k..k + 8].copy_from_slice(&id.to_ne_bytes());
                lin[k + 8..k + 16].copy_from_slice(&(id as i64).to_ne_bytes());
                lin[k + 16..k + 18].copy_from_slice(&(rl as u16).to_ne_bytes());
                lin[k + 18] = if (i & 1) != 0 { DT_CHR } else { DT_BLK };
                lin[k + 19..k + 19 + nl].copy_from_slice(&nm[..nl]);
                k += rl;
            }
        }
        n = k as c_long;
    }

    let Some(mut out) = BufMalloc::nuevo(gsize) else {
        return -D_ENOMEM;
    };
    let lin = lin_buf.as_slice();
    let mut used = 0usize;
    let mut prev = start;
    let mut pos = 0usize;
    let total = n as usize;
    while pos + 19 <= total {
        let ino = u64::from_ne_bytes([
            lin[pos], lin[pos + 1], lin[pos + 2], lin[pos + 3],
            lin[pos + 4], lin[pos + 5], lin[pos + 6], lin[pos + 7],
        ]);
        let off = i64::from_ne_bytes([
            lin[pos + 8], lin[pos + 9], lin[pos + 10], lin[pos + 11],
            lin[pos + 12], lin[pos + 13], lin[pos + 14], lin[pos + 15],
        ]);
        let reclen = u16::from_ne_bytes([lin[pos + 16], lin[pos + 17]]) as usize;
        if reclen < 19 || pos + reclen > total {
            break;
        }
        let mut dtype = lin[pos + 18];
        let name = cstr_bytes(&lin[pos + 19..pos + reclen]);
        if dtype == DT_LNK {
            let mut lp = [0u8; 64];
            let mut nb = [0u8; 16];
            escribir_cstr(&mut lp, &[b"/proc/self/fd/", fmt_i32(fd, &mut nb)]);
            let mut hd = [0u8; 4096];
            // SAFETY: `lp` termina en NUL y `hd` es escribible.
            let hl = unsafe { readlink(lp.as_ptr().cast(), hd.as_mut_ptr().cast(), hd.len() - 1) };
            if hl > 0 {
                let mut hp = [0u8; 4400];
                let hlen = escribir_cstr(&mut hp, &[&hd[..hl as usize], b"/", name]);
                if host_is_firmlink(&hp[..hlen]) {
                    dtype = DT_DIR;
                }
            }
        }
        let Some(dr) = codificar_dirent_darwin(ino, off, dtype, name, &mut out.as_mut_slice()[used..]) else {
            // SAFETY: rebobina a `prev` porque la entrada no cabe en el búfer del invitado.
            unsafe { lseek(fd, prev, 0) };
            break;
        };
        used += dr;
        prev = off;
        pos += reclen;
    }

    if used > 0 && escribir_invitado(gbuf, &out.as_slice()[..used]).is_err() {
        return -D_EFAULT;
    }
    if a[3] != 0 {
        // SAFETY: `lseek(SEEK_CUR)` consulta el desplazamiento actual.
        let base = unsafe { lseek(fd, 0, 1) };
        let _ = escribir_u64(a[3], base as u64);
    }
    used as c_long
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_fsctl(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (cmd, data) = unsafe { ((*c).a[1], (*c).a[2]) };
    match cmd {
        0x4008_4a6a => if escribir_u64(data, 0).is_err() { -D_EFAULT } else { 0 },
        0x8004_6816 | 0xc008_4a44 => 0,
        0x4004_6812 => if escribir_invitado(data, &0u32.to_ne_bytes()).is_err() { -D_EFAULT } else { 0 },
        0xc010_4a0b => -D_ENOENT,
        _ => {
            // SAFETY: `trace_all` de solo lectura; evita saturar el registro con APFS `fsctl` no soportados.
            if unsafe { trace_all != 0 } {
                unsafe { logf_(c"    fsctl: comando 0x%lx sin implementar\n".as_ptr(), cmd as c_ulong) };
            }
            -D_ENOTSUP
        }
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_openat(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let a = unsafe { (*c).a };
    let mut path = [0u8; 4096];
    let n = match leer_cadena_invitado(a[1], &mut path) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let skip = resolve_skip(&path[..n]);
    let p = &path[skip..n];
    if p == b"/dev/fsevents" {
        // SAFETY: `fsevents_open` crea un descriptor emulado para `/dev/fsevents`.
        let f = unsafe { fsevents_open() };
        return if f < 0 { -D_ENOENT } else { c_long::from(f) };
    }
    if super::fs::es_dev_bpf(p) {
        let f = super::net_ffi::bpf_open();
        return if f < 0 { -D_ENOENT } else { c_long::from(f) };
    }
    let dfd = dirfd_a_linux(a[0] as i32);
    // SAFETY: `darwin_open_flags` es pura sobre enteros.
    let flags = unsafe { darwin_open_flags(a[2] as c_int) };
    let es_escritura = es_open_escritura(flags);
    let mut fd: c_long = -1;
    let rb = root_bytes();
    let mut full = [0u8; 4200];
    let mut p_c = [0u8; 4096];
    escribir_cstr(&mut p_c, &[p]);
    let mut handled = false;
    if tahoe_linux_path(p, &mut full).is_some()
        || (p.first() != Some(&b'/') && resolver_rel_volumes_linux(dfd, p, &mut full).is_some())
    {
        if es_escritura && linux_guest_es_ro() {
            return -D_EROFS;
        }
        // SAFETY: `full` termina en NUL.
        let raw_fd = unsafe { syscall(SYS_OPENAT, AT_FDCWD as c_long, full.as_ptr().cast::<c_char>(), flags as c_long, a[3] as c_int as c_long) };
        fd = unsafe { open_symlink(AT_FDCWD, full.as_ptr().cast(), a[2] as c_int, flags, raw_fd) };
        handled = true;
    } else if p.first() != Some(&b'/') && es_escritura && linux_guest_es_ro() && dfd_en_raiz_linux(dfd) {
        return -D_EROFS;
    } else if !rb.is_empty() && p.first() == Some(&b'/') && !es_host_passthrough(p) {
        // SAFETY: `p_c` termina en NUL y `full` es escribible.
        if unsafe { tahoe_metal_path(p_c.as_ptr().cast(), full.as_mut_ptr().cast(), full.len()) } == 0 {
            escribir_cstr(&mut full, &[rb, p]);
        }
        // SAFETY: `full` termina en NUL; `open_symlink` gestiona `O_SYMLINK` si hay `ELOOP`.
        let raw_fd = unsafe { syscall(SYS_OPENAT, dfd as c_long, full.as_ptr().cast::<c_char>(), flags as c_long, a[3] as c_int as c_long) };
        fd = unsafe { open_symlink(dfd, full.as_ptr().cast(), a[2] as c_int, flags, raw_fd) };
        handled = true;
    }
    if !handled && fd < 0 && (rb.is_empty() || p.first() != Some(&b'/') || es_host_passthrough(p)) {
        let mut al = [0u8; 64];
        // SAFETY: `p_c` termina en NUL y `al` es escribible.
        let q = unsafe { tahoe_dev_alias(p_c.as_ptr().cast(), al.as_mut_ptr().cast(), al.len()) };
        // SAFETY: `q` apunta a `p_c` o `al` (ambos NUL-terminados).
        let raw_fd = unsafe { syscall(SYS_OPENAT, dfd as c_long, q, flags as c_long, a[3] as c_int as c_long) };
        fd = unsafe { open_symlink(dfd, q, a[2] as c_int, flags, raw_fd) };
    }
    // SAFETY: `trace_all` de solo lectura; `p_c` y `strerror` terminan en NUL.
    if unsafe { trace_all != 0 } {
        unsafe {
            logf_(
                c"    openat(%d, \"%s\") -> %ld%s%s\n".as_ptr(),
                a[0] as c_int,
                p_c.as_ptr().cast::<c_char>(),
                fd,
                if fd < 0 { c" ".as_ptr() } else { c"".as_ptr() },
                if fd < 0 { strerror(errno_linux()) } else { c"".as_ptr() },
            );
        }
    }
    if fd < 0 { err_darwin() } else { fd }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_fsgetpath(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (dst, cap, objid) = unsafe { ((*c).a[0], (*c).a[1] as usize, (*c).a[3]) };
    // SAFETY: `cache_guest_path` y `cache_ino` se inicializan al arranque antes de ejecutar código invitado.
    let (cgp_ptr, cino) = unsafe { (cache_guest_path.as_ptr(), cache_ino) };
    // SAFETY: `cache_guest_path` es un arreglo estático NUL-terminado.
    let cgp = unsafe { CStr::from_ptr(cgp_ptr) }.to_bytes();
    if !cgp.is_empty() && (objid as u32) == (cino as u32) {
        let n = cgp.len() + 1;
        if n > cap {
            return -D_ENOMEM;
        }
        // SAFETY: `cgp_ptr` apunta a `cache_guest_path` NUL-terminado de longitud `n - 1`, por lo que `n` bytes son legibles.
        let bytes = unsafe { slice::from_raw_parts(cgp_ptr.cast::<u8>(), n) };
        return if escribir_invitado(dst, bytes).is_err() {
            -D_EFAULT
        } else {
            n as c_long
        };
    }
    let mut gp = [0u8; 4096];
    let found_len = if objid == 2 {
        Some(escribir_cstr(&mut gp, &[b"/"]))
    } else {
        fid_lookup(objid, &mut gp)
    };
    if let Some(len) = found_len {
        let n = len + 1;
        if n > cap {
            return -D_ENOMEM;
        }
        return if escribir_invitado(dst, &gp[..n]).is_err() { -D_EFAULT } else { n as c_long };
    }
    // SAFETY: formato literal con `c_ulong`.
    unsafe { logf_(c"    fsgetpath: identificador desconocido (objid=0x%lx)\n".as_ptr(), objid as c_ulong) };
    -D_ENOENT
}

/// # Safety
/// `_c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_getuid(_c: *mut Ctx) -> c_long {
    // SAFETY: `getuid` no dereferencia punteros.
    c_long::from(unsafe { getuid() } as i32)
}

/// # Safety
/// `_c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_geteuid(_c: *mut Ctx) -> c_long {
    // SAFETY: `geteuid` no dereferencia punteros.
    c_long::from(unsafe { geteuid() } as i32)
}

/// # Safety
/// `_c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_getgid(_c: *mut Ctx) -> c_long {
    // SAFETY: `getgid` no dereferencia punteros.
    c_long::from(unsafe { getgid() } as i32)
}

/// # Safety
/// `_c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_getegid(_c: *mut Ctx) -> c_long {
    // SAFETY: `getegid` no dereferencia punteros.
    c_long::from(unsafe { getegid() } as i32)
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_mac_syscall(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (a0, a1, a2) = unsafe { ((*c).a[0], (*c).a[1] as c_int, (*c).a[2]) };
    let mut pol = [0u8; 64];
    if leer_cadena_invitado(a0, &mut pol).is_err() {
        escribir_cstr(&mut pol, &[b"?"]);
    }
    let pol_len = pol.iter().position(|&b| b == 0).unwrap_or(pol.len());
    if &pol[..pol_len] == b"AMFI" && a1 == AMFI_SYSCALL_CHECK_DYLD_POLICY_SELF {
        if a2 == 0 {
            return -D_EINVAL;
        }
        let Ok(in_flags) = leer_u64(a2) else {
            return -D_EFAULT;
        };
        let Ok(out_ptr) = leer_u64(a2.wrapping_add(8)) else {
            return -D_EFAULT;
        };
        if out_ptr == 0 {
            return -D_EINVAL;
        }
        let out_flags = amfi_dyld_policy_flags(in_flags);
        if escribir_u64(out_ptr, out_flags).is_err() {
            return -D_EFAULT;
        }
        // SAFETY: `trace_all` de solo lectura; `pol` termina en NUL.
        if unsafe { trace_all != 0 } {
            unsafe {
                logf_(
                    c"    __mac_syscall(\"%s\", llamada=%d, in=0x%lx) -> out=0x%lx\n".as_ptr(),
                    pol.as_ptr().cast::<c_char>(),
                    a1,
                    in_flags,
                    out_flags,
                )
            };
        }
        return 0;
    }
    // SAFETY: `trace_all` de solo lectura; `pol` termina en NUL.
    if unsafe { trace_all != 0 } {
        unsafe { logf_(c"    __mac_syscall(\"%s\", llamada=%d) -> aceptada\n".as_ptr(), pol.as_ptr().cast::<c_char>(), a1) };
    }
    0
}

// ---- Volumen de datos (`populate_data_volume`, `data_log_storage`) ----

fn clear_dir_recursivo(dir_c: &[u8], depth: usize) {
    if depth > 32 {
        return;
    }
    // SAFETY: `dir_c` termina en NUL.
    let fd = unsafe { open(dir_c.as_ptr().cast(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC) };
    if fd < 0 {
        return;
    }
    let (Some(mut buf_m), Some(mut child_m)) = (BufMalloc::nuevo(4096), BufMalloc::nuevo(4400))
    else {
        // SAFETY: cierra el directorio antes de volver.
        unsafe { close(fd) };
        return;
    };
    let buf = buf_m.as_mut_slice();
    let child = child_m.as_mut_slice();
    loop {
        // SAFETY: `fd` es un directorio válido y `buf` tiene 4.096 bytes.
        let n = unsafe { syscall(SYS_GETDENTS64, fd as c_long, buf.as_mut_ptr(), buf.len()) };
        if n <= 0 {
            break;
        }
        let mut pos = 0usize;
        let tot = n as usize;
        while pos + 19 <= tot {
            let rl = u16::from_ne_bytes([buf[pos + 16], buf[pos + 17]]) as usize;
            if rl < 19 || pos + rl > tot {
                break;
            }
            let name = cstr_bytes(&buf[pos + 19..pos + rl]);
            pos += rl;
            if name == b"." || name == b".." {
                continue;
            }
            escribir_cstr(child, &[cstr_bytes(dir_c), b"/", name]);
            let mut st = linux_stat_zero();
            if sys_lstat(child.as_ptr().cast(), &mut st) != 0 {
                continue;
            }
            if (st.st_mode & S_IFMT) == S_IFDIR {
                clear_dir_recursivo(child, depth + 1);
                // SAFETY: `child` termina en NUL.
                unsafe { rmdir(child.as_ptr().cast()) };
            } else {
                // SAFETY: `child` termina en NUL.
                unsafe { unlink(child.as_ptr().cast()) };
            }
        }
    }
    // SAFETY: cierra el directorio.
    unsafe { close(fd) };
}

fn copy_template_recursivo(src_c: &[u8], dst_c: &[u8], depth: usize) {
    if depth > 32 {
        return;
    }
    // SAFETY: `src_c` termina en NUL.
    let fd = unsafe { open(src_c.as_ptr().cast(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC) };
    if fd < 0 {
        return;
    }
    // Los búferes viven en el montón (`BufMalloc`): esta función se llama desde `sigaltstack`
    // y un macOS completo tiene jerarquías de más de 15 niveles bajo `Templates/Data`.
    let (Some(mut buf_m), Some(mut sc_m), Some(mut dc_m)) =
        (BufMalloc::nuevo(4096), BufMalloc::nuevo(4400), BufMalloc::nuevo(4400))
    else {
        // SAFETY: cierra el directorio origen antes de volver.
        unsafe { close(fd) };
        return;
    };
    let buf = buf_m.as_mut_slice();
    let sc = sc_m.as_mut_slice();
    let dc = dc_m.as_mut_slice();
    loop {
        // SAFETY: `fd` es un directorio válido y `buf` tiene 4.096 bytes.
        let n = unsafe { syscall(SYS_GETDENTS64, fd as c_long, buf.as_mut_ptr(), buf.len()) };
        if n <= 0 {
            break;
        }
        let mut pos = 0usize;
        let tot = n as usize;
        while pos + 19 <= tot {
            let rl = u16::from_ne_bytes([buf[pos + 16], buf[pos + 17]]) as usize;
            if rl < 19 || pos + rl > tot {
                break;
            }
            let name = cstr_bytes(&buf[pos + 19..pos + rl]);
            pos += rl;
            if name == b"." || name == b".." {
                continue;
            }
            escribir_cstr(sc, &[cstr_bytes(src_c), b"/", name]);
            escribir_cstr(dc, &[cstr_bytes(dst_c), b"/", name]);
            let mut st = linux_stat_zero();
            if sys_lstat(sc.as_ptr().cast(), &mut st) != 0 {
                continue;
            }
            let mut ds = linux_stat_zero();
            let existe = sys_lstat(dc.as_ptr().cast(), &mut ds) == 0;
            let ftype = st.st_mode & S_IFMT;
            let mode = st.st_mode & 0o7777;
            if ftype == S_IFDIR {
                if !existe {
                    // SAFETY: `dc` termina en NUL.
                    if unsafe { mkdir(dc.as_ptr().cast(), mode) } == 0 {
                        // SAFETY: `dc` termina en NUL.
                        unsafe { chmod(dc.as_ptr().cast(), mode) };
                    }
                }
                copy_template_recursivo(sc, dc, depth + 1);
            } else if !existe && ftype == S_IFLNK {
                if let Some(mut t_m) = BufMalloc::nuevo(4096) {
                    let t = t_m.as_mut_slice();
                    // SAFETY: `sc` termina en NUL y `t` es escribible.
                    let tn = unsafe { readlink(sc.as_ptr().cast(), t.as_mut_ptr().cast(), t.len() - 1) };
                    if tn > 0 {
                        t[tn as usize] = 0;
                        // SAFETY: `t` y `dc` terminan en NUL.
                        unsafe { symlink(t.as_ptr().cast(), dc.as_ptr().cast()) };
                    }
                }
            } else if !existe && ftype == S_IFREG {
                // SAFETY: `sc` y `dc` terminan en NUL.
                let infd = unsafe { open(sc.as_ptr().cast(), O_RDONLY | O_CLOEXEC) };
                let outfd = if infd >= 0 {
                    unsafe { open(dc.as_ptr().cast(), O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, mode) }
                } else {
                    -1
                };
                if infd >= 0 && outfd >= 0 {
                    if let Some(cp) = BufMalloc::nuevo(65536) {
                        loop {
                            // SAFETY: `infd` y `outfd` están abiertos y `cp` tiene 65.536 bytes.
                            let r = unsafe { read(infd, cp.ptr, 65536) };
                            if r <= 0 {
                                break;
                            }
                            if unsafe { write(outfd, cp.ptr, r as usize) } != r {
                                break;
                            }
                        }
                    }
                }
                if infd >= 0 {
                    // SAFETY: cierra `infd`.
                    unsafe { close(infd) };
                }
                if outfd >= 0 {
                    // SAFETY: cierra `outfd`.
                    unsafe { close(outfd) };
                }
            }
        }
    }
    // SAFETY: cierra el directorio origen.
    unsafe { close(fd) };
}

/// Prepara `/private/var/db/diagnostics` (enlace a carpeta escribible) y `/private/var/db/uuidtext`.
///
/// # Safety
/// `data_root` debe ser una cadena C válida terminada en NUL.
// SAFETY: símbolo único que coincide con `void data_log_storage(const char*)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn data_log_storage(data_root: *const c_char) {
    if data_root.is_null() {
        return;
    }
    // SAFETY: precondición del llamador: `data_root` es una cadena C válida.
    let dr = unsafe { CStr::from_ptr(data_root) }.to_bytes();
    let mut p = [0u8; 4400];
    let mut q = [0u8; 4400];
    let mut st = linux_stat_zero();

    escribir_cstr(&mut p, &[dr, b"/private/var/db"]);
    if sys_stat(p.as_ptr().cast(), &mut st) != 0 {
        let mut a = [0u8; 4400];
        escribir_cstr(&mut a, &[dr, b"/private"]);
        // SAFETY: `a` y `p` terminan en NUL.
        unsafe { mkdir(a.as_ptr().cast(), 0o755) };
        escribir_cstr(&mut a, &[dr, b"/private/var"]);
        unsafe { mkdir(a.as_ptr().cast(), 0o755) };
        unsafe { mkdir(p.as_ptr().cast(), 0o755) };
    }
    escribir_cstr(&mut p, &[dr, b"/private/var/db/diagnostics"]);
    if sys_lstat(p.as_ptr().cast(), &mut st) != 0 {
        escribir_cstr(&mut q, &[dr, b"/private/var/db/diagnostics.storage"]);
        // SAFETY: `q`, literal y `p` terminan en NUL.
        unsafe {
            mkdir(q.as_ptr().cast(), 0o755);
            symlink(c"diagnostics.storage".as_ptr(), p.as_ptr().cast());
        }
    }
    escribir_cstr(&mut p, &[dr, b"/private/var/db/uuidtext"]);
    if sys_lstat(p.as_ptr().cast(), &mut st) != 0 {
        // SAFETY: `p` termina en NUL.
        unsafe { mkdir(p.as_ptr().cast(), 0o755) };
    }
}

/// Puebla la plantilla `/System/Library/Templates/Data` sin sobrescribir archivos existentes.
// SAFETY: símbolo único que coincide con `void populate_data_volume(void)` invocado por `emu_port.c`.
#[unsafe(no_mangle)]
pub extern "C" fn populate_data_volume() {
    let rb = root_bytes();
    if rb.is_empty() {
        return;
    }
    // SAFETY: `getpid` no dereferencia punteros.
    if unsafe { getpid() } == 1 {
        let mut run_p = [0u8; 4400];
        escribir_cstr(&mut run_p, &[rb, b"/private/var/run"]);
        clear_dir_recursivo(&run_p, 0);
    }
    let mut tmpl = [0u8; 4300];
    escribir_cstr(&mut tmpl, &[rb, b"/System/Library/Templates/Data"]);
    let mut st = linux_stat_zero();
    if sys_stat(tmpl.as_ptr().cast(), &mut st) != 0 {
        return;
    }
    let mut dst_root = [0u8; 4300];
    escribir_cstr(&mut dst_root, &[rb]);
    copy_template_recursivo(&tmpl, &dst_root, 0);
    // SAFETY: `tahoe_root` es válido y no nulo cuando `rb` no es vacío.
    unsafe { data_log_storage(tahoe_root) };
}

// ---- `map_with_linking_np` (syscall 550) ----

#[repr(C)]
#[derive(Clone, Copy)]
struct MwlRegion {
    fd: i32,
    prot: i32,
    off: u64,
    addr: u64,
    size: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MwlHdr {
    version: u32,
    page_size: u16,
    ptr_format: u16,
    binds_off: u32,
    binds_count: u32,
    chains_off: u32,
    chains_size: u32,
    slide: u64,
    image_address: u64,
}

const _: () = {
    assert!(mem::size_of::<MwlRegion>() == 32);
    assert!(mem::size_of::<MwlHdr>() == 40);
};

fn u16_le(b: &[u8], off: usize) -> u16 {
    u16::from_ne_bytes([b[off], b[off + 1]])
}
fn u32_le(b: &[u8], off: usize) -> u32 {
    u32::from_ne_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
fn u64_le(b: &[u8], off: usize) -> u64 {
    u64::from_ne_bytes([
        b[off], b[off + 1], b[off + 2], b[off + 3], b[off + 4], b[off + 5], b[off + 6], b[off + 7],
    ])
}

/// # Safety
/// `page` apunta a una página mapeada en RW de al menos `pagesz` bytes dentro de una región de `r`.
unsafe fn mwl_fixup_page(
    page: *mut u8,
    pagesz: u64,
    start: u16,
    fmt: u16,
    binds: &[u64],
    h: &MwlHdr,
) -> bool {
    let mut off = u64::from(start);
    loop {
        if off.saturating_add(8) > pagesz {
            return false;
        }
        // SAFETY: `off + 8 <= pagesz` y la página fue puesta en `PROT_READ | PROT_WRITE`.
        let v = unsafe { ptr::read_unaligned(page.add(off as usize).cast::<u64>()) };
        let Some((nv, next)) = mwl_resolver_entrada(v, fmt, binds, h.slide, h.image_address) else {
            return false;
        };
        // SAFETY: misma dirección validada arriba.
        unsafe { ptr::write_unaligned(page.add(off as usize).cast::<u64>(), nv) };
        if next == 0 {
            return true;
        }
        off = off.saturating_add(next * 4);
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_map_with_linking(c: *mut Ctx) -> c_long {
    // SAFETY: literal C estático NUL-terminado.
    if unsafe { access(c"/dev/shm/tahoe-mwl-off".as_ptr(), 0) } == 0 {
        return -D_ENOSYS;
    }
    // SAFETY: `c` es válido.
    let a = unsafe { (*c).a };
    let nreg = a[1] as usize;
    let bsz = a[3] as usize;
    if nreg == 0 || nreg > 5 || bsz < mem::size_of::<MwlHdr>() || bsz > (1usize << 24) {
        return -D_EINVAL;
    }
    let mut r_raw = [0u8; 5 * 32];
    if leer_invitado(a[0], &mut r_raw[..nreg * 32]).is_err() {
        return -D_EFAULT;
    }
    let mut regs = [MwlRegion { fd: 0, prot: 0, off: 0, addr: 0, size: 0 }; 5];
    for i in 0..nreg {
        let base = i * 32;
        regs[i] = MwlRegion {
            fd: u32_le(&r_raw, base) as i32,
            prot: u32_le(&r_raw, base + 4) as i32,
            off: u64_le(&r_raw, base + 8),
            addr: u64_le(&r_raw, base + 16),
            size: u64_le(&r_raw, base + 24),
        };
    }
    let Some(mut blob) = BufMalloc::nuevo(bsz) else {
        return -D_ENOMEM;
    };
    if leer_invitado(a[2], blob.as_mut_slice()).is_err() {
        return -D_EFAULT;
    }
    let sl = blob.as_slice();
    let h = MwlHdr {
        version: u32_le(sl, 0),
        page_size: u16_le(sl, 4),
        ptr_format: u16_le(sl, 6),
        binds_off: u32_le(sl, 8),
        binds_count: u32_le(sl, 12),
        chains_off: u32_le(sl, 16),
        chains_size: u32_le(sl, 20),
        slide: u64_le(sl, 24),
        image_address: u64_le(sl, 32),
    };
    // SAFETY: `diag_target` consulta configuración global; literales de formato exactos.
    if unsafe { diag_target() != 0 } {
        unsafe {
            logf_(
                c"    MWL <%d> v=%u pág=0x%x fmt=%u binds=%u@0x%x cadenas=0x%x@0x%x slide=0x%lx imagen=0x%lx regiones=%u\n".as_ptr(),
                getpid(),
                h.version,
                c_uint::from(h.page_size),
                c_uint::from(h.ptr_format),
                h.binds_count,
                h.binds_off,
                h.chains_size,
                h.chains_off,
                h.slide as c_ulong,
                h.image_address as c_ulong,
                nreg as c_uint,
            );
            for r in &regs[..nreg] {
                logf_(
                    c"      región fd=%d prot=%d off=0x%lx dir=0x%lx tam=0x%lx\n".as_ptr(),
                    r.fd,
                    r.prot,
                    r.off as c_ulong,
                    r.addr as c_ulong,
                    r.size as c_ulong,
                );
            }
        }
    }
    let binds_end = u64::from(h.binds_off).saturating_add(u64::from(h.binds_count) * 8);
    let chains_end = u64::from(h.chains_off).saturating_add(u64::from(h.chains_size));
    if binds_end > bsz as u64 || chains_end > bsz as u64 || (h.ptr_format != 2 && h.ptr_format != 6) {
        // SAFETY: formato literal con `c_long`.
        unsafe { logf_(c"    map_with_linking_np: fallo %ld\n".as_ptr(), -D_EINVAL) };
        return -D_EINVAL;
    }

    for r in &regs[..nreg] {
        // SAFETY: `mprotect` sobre cada región de la imagen solicitada por dyld.
        if unsafe { mprotect(r.addr as *mut c_void, r.size as usize, PROT_READ | PROT_WRITE) } != 0 {
            let rc = err_darwin();
            // SAFETY: formato literal con `c_long`.
            unsafe { logf_(c"    map_with_linking_np: fallo %ld\n".as_ptr(), rc) };
            return rc;
        }
    }

    // Copiamos la tabla de binds alineada a un búfer propio si hace falta, o la leemos con `u64_le`.
    let bcount = h.binds_count as usize;
    let Some(mut binds_buf) = BufMalloc::nuevo(bcount.saturating_mul(8)) else {
        return -D_ENOMEM;
    };
    let boff = h.binds_off as usize;
    if bcount > 0 {
        binds_buf.as_mut_slice().copy_from_slice(&sl[boff..boff + bcount * 8]);
    }
    // SAFETY: `malloc` garantiza alineación >= 8 bytes en Linux x86_64; `binds_buf` tiene `bcount * 8` bytes.
    let binds = if bcount == 0 {
        &[][..]
    } else {
        unsafe { slice::from_raw_parts(binds_buf.ptr.cast::<u64>(), bcount) }
    };

    let ch = &sl[h.chains_off as usize..chains_end as usize];
    let mut rc = 0 as c_long;
    if ch.len() >= 4 {
        let segc = u32_le(ch, 0) as usize;
        'outer: for sgi in 0..segc {
            if 4 + (sgi + 1) * 4 > ch.len() {
                break;
            }
            let so = u32_le(ch, 4 + sgi * 4) as usize;
            if so == 0 || so + 22 > ch.len() {
                continue;
            }
            let sg = &ch[so..];
            let psz = u16_le(sg, 4);
            let fmt = u16_le(sg, 6);
            let segoff = u64_le(sg, 8);
            let pcount = u16_le(sg, 20) as usize;
            for pi in 0..pcount {
                if 22 + (pi + 1) * 2 > sg.len() {
                    break;
                }
                let st = u16_le(sg, 22 + pi * 2);
                if st == 0xffff {
                    continue;
                }
                let pa = h.image_address.wrapping_add(segoff).wrapping_add((pi as u64) * u64::from(psz));
                let inside = regs[..nreg]
                    .iter()
                    .any(|r| pa >= r.addr && pa.saturating_add(u64::from(psz)) <= r.addr.saturating_add(r.size));
                if !inside {
                    continue;
                }
                // SAFETY: `pa..pa+psz` está contenido íntegramente dentro de una región de `regs` puesta en RW.
                if !unsafe { mwl_fixup_page(pa as *mut u8, u64::from(psz), st, fmt, binds, &h) } {
                    rc = -D_EINVAL;
                    break 'outer;
                }
            }
        }
    }

    if rc == 0 {
        for r in &regs[..nreg] {
            // SAFETY: restaura los permisos finales de cada región.
            unsafe { mprotect(r.addr as *mut c_void, r.size as usize, r.prot & 7) };
        }
    } else {
        // SAFETY: formato literal con `c_long`.
        unsafe { logf_(c"    map_with_linking_np: fallo %ld\n".as_ptr(), rc) };
    }
    rc
}

// ---- Registro de syscalls ----

/// Registra `map_with_linking_np`, los 8 handlers de `xattr` y `stat64_extended`.
// SAFETY: símbolo único que coincide con `void emu_fs_xattr_init(void)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn emu_fs_xattr_init() {
    // SAFETY: registro inicial en la tabla de syscalls BSD antes de ejecutar código invitado.
    unsafe {
        reg_bsd(550, bsd_map_with_linking);
        reg_bsd(234, bsd_getxattr);
        reg_bsd(235, bsd_fgetxattr);
        reg_bsd(236, bsd_setxattr);
        reg_bsd(237, bsd_fsetxattr);
        reg_bsd(238, bsd_removexattr);
        reg_bsd(239, bsd_fremovexattr);
        reg_bsd(240, bsd_listxattr);
        reg_bsd(241, bsd_flistxattr);
        reg_bsd(341, bsd_stat64_ext);
        reg_bsd(342, bsd_lstat64_ext);
        reg_bsd(343, bsd_fstat64_ext);
    }
}

/// Registra las 31 syscalls BSD de memoria, archivos, `stat`, `fcntl`, `statfs`, `mount` y `getattrlist`.
// SAFETY: símbolo único que coincide con `void emu_fs_init(void)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn emu_fs_init() {
    // SAFETY: registro inicial en la tabla de syscalls BSD antes de ejecutar código invitado.
    unsafe {
        reg_bsd(73, bsd_munmap);
        reg_bsd(74, bsd_mprotect);
        reg_bsd(75, bsd_madvise);
        reg_bsd(197, bsd_mmap);
        reg_bsd(199, bsd_lseek);
        reg_bsd(153, bsd_pread);
        reg_bsd(154, bsd_pwrite);
        reg_bsd(33, bsd_access);
        reg_bsd(466, bsd_faccessat);
        reg_bsd(284, bsd_access_extended);
        reg_bsd(165, bsd_quotactl);
        reg_bsd(58, bsd_readlink);
        reg_bsd(473, bsd_readlinkat);
        reg_bsd(92, bsd_fcntl);
        reg_bsd(338, bsd_stat64);
        reg_bsd(339, bsd_fstat64);
        reg_bsd(340, bsd_lstat64);
        reg_bsd(24, bsd_getuid);
        reg_bsd(25, bsd_geteuid);
        reg_bsd(47, bsd_getgid);
        reg_bsd(43, bsd_getegid);
        reg_bsd(381, bsd_mac_syscall);
        reg_bsd(347, bsd_getfsstat64);
        reg_bsd(345, bsd_statfs64);
        reg_bsd(346, bsd_fstatfs64);
        reg_bsd(426, bsd_getfsstat64);
        reg_bsd(167, bsd_mount);
        reg_bsd(424, bsd_mount);
        reg_bsd(526, bsd_fmount);
        reg_bsd(159, bsd_unmount);
        reg_bsd(164, bsd_funmount);
        reg_bsd(242, bsd_fsctl);
        reg_bsd(220, bsd_getattrlist);
        reg_bsd(228, bsd_fgetattrlist);
        reg_bsd(12, bsd_chdir);
        reg_bsd(13, bsd_fchdir);
        reg_bsd(344, bsd_getdirentries64);
        reg_bsd(461, bsd_getattrlistbulk);
        reg_bsd(41, bsd_dup);
        reg_bsd(90, bsd_dup2);
        reg_bsd(470, bsd_fstatat64);
        reg_bsd(463, bsd_openat);
        reg_bsd(464, bsd_openat);
        reg_bsd(427, bsd_fsgetpath);
    }
}
