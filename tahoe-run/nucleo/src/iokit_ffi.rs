//! Servidor MIG de IOKit (`device.defs`, ids 2800-2890) y *user clients* (reemplazo de `emu_iokit.inc`).
//!
//! Implementa el registro de E/S en memoria con los planos `IOService`, `IODeviceTree` e
//! `IOPower`, los codecs binario y XML de `OSSerialize`, la evaluación de diccionarios de
//! coincidencia, iteradores y notificaciones, la emulación de discos virtuales APFS y NVRAM
//! EFI, la pantalla `IONDRVFramebuffer` (1280×800 BGRX en `/dev/shm`), las colas HID de
//! teclado/ratón conectadas a `tahoe-view`, las superficies compartidas `IOSurface`, y los
//! *user clients* de `AppleSMC`, `IOHIDSystem`, `IOHIDEventDriver`, `AppleLIFSUserClient`,
//! `IOWatchdog`, `EndpointSecurityDriver`, `AppleAPFSContainer`, `AppleGPUWrangler`,
//! `IONDRVFramebuffer` e `IOSurfaceRoot`.
//!
//! Toda la lógica pura sin FFI vive en [`super::iokit`] (`#![forbid(unsafe_code)]`).
//! Las direcciones de memoria del invitado nunca se convierten en referencias de Rust: se
//! leen y escriben a través de `leer_invitado` / `escribir_invitado` (`safe_read` / `safe_write`).
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::{CStr, c_char, c_int, c_long, c_uint, c_void};
use core::mem;
use core::ptr;
use core::slice;
use core::sync::atomic::{AtomicI8, AtomicU32, Ordering};

use super::candado;
use super::fs::{LINUX_MOUNT_GUEST, LinuxRootMode};
use super::iokit::{
    FB_BPR, FB_H, FB_MODE, FB_SHMEM_SIZE, FB_VRAM, FB_W, K_IO_RETURN_BAD_ARGUMENT,
    K_IO_RETURN_NO_DEVICE, K_IO_RETURN_NO_MEMORY, K_IO_RETURN_NOT_FOUND, K_IO_RETURN_UNSUPPORTED,
    PL_DT, PL_POWER, PL_SERVICE, base64_decode_byte, edid_make, efi_guid, ent_conforms_str,
    es_clave_match_ignorada, fb_cursor_shmem_size, io_name_of, parsear_gpu_env, parsear_hex_par,
    parsear_u64_auto, plane_of_bytes,
};
use super::iokit_linux::{
    BateriaLinux, es_bloque_linux_visible, parsear_bateria_sysfs, parsear_meminfo_bytes,
    parsear_os_release_nombre,
};
use super::mach_mig;
use super::runtime_ffi::{
    Cerrojo, __errno_location, alloc_port, escribir_invitado, getpid, leer_invitado, logf_,
    trace_all, trace_file_on,
};

/// Cabecera Mach LP64 (`mach_msg_header_t`, 24 bytes) compartida con `mach_ffi.rs`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct MachHdr {
    pub bits: u32,
    pub size: u32,
    pub remote: u32,
    pub local: u32,
    pub voucher: u32,
    pub id: i32,
}

pub(crate) const NDR_LE: [u8; 8] = [0, 0, 0, 0, 1, 0, 0, 0];
const KERN_SUCCESS: i32 = 0;

// Constantes Linux x86_64 verificadas mediante `_Static_assert` en Colab.
const O_RDONLY: c_int = 0;
const O_RDWR: c_int = 2;
const O_CREAT: c_int = 0o100;
const O_DIRECTORY: c_int = 0o200000;
const O_CLOEXEC: c_int = 0o2000000;
const PROT_READ: c_int = 1;
const PROT_WRITE: c_int = 2;
const MAP_SHARED: c_int = 0x01;
const MAP_PRIVATE: c_int = 0x02;
const MAP_ANONYMOUS: c_int = 0x20;
const MAP_FAILED: *mut u8 = usize::MAX as *mut u8;
const AF_UNIX: u16 = 1;
const SOCK_DGRAM: c_int = 2;
const SOCK_CLOEXEC: c_int = 0o2000000;
const PTHREAD_CREATE_DETACHED: c_int = 1;
const CLOCK_MONOTONIC: c_int = 1;
const SC_PAGESIZE: c_int = 30;
const SC_PHYS_PAGES: c_int = 85;
const SC_NPROCESSORS_ONLN: c_int = 84;
const EINTR: c_int = 4;

const SYS_FSTAT: c_long = 5;
const SYS_SOCKET: c_long = 41;
const SYS_RECVFROM: c_long = 45;
const SYS_BIND: c_long = 49;
const SYS_STATFS: c_long = 137;
const SYS_GETDENTS64: c_long = 217;

const FB_CLASS: &[u8] = b"IONDRVFramebuffer";
const DISK_BSD_MAJOR: u64 = 1;
const BOOT_VOLUME_UUID: &[u8] = b"B0070000-0000-4000-8000-000000000001";
const EFI_GLOBAL_GUID: &[u8] = b"8BE4DF61-93CA-11D2-AA0D-00E098032B8C";
const HIDQ_SIZE: usize = 16384;
const HID_SHM_SIZE: usize = 0x10000;
const EVG_SIZE: i32 = 23264;
const SF_MAX: usize = 4096;
const IO_MAXENT: usize = 192;
const IO_MAXOBJ: usize = 2048;

const G_ENUM: usize = 4;
const G_CURSORLOC: usize = 20;
const G_WORKBOUNDS: usize = 28;
const G_VERSION: usize = 44;
const G_STRUCTSIZE: usize = 48;
const G_LLEHEAD: usize = 212;
const G_LLETAIL: usize = 216;
const G_LLELAST: usize = 220;
const G_LLEQ: usize = 224;
const LLEQSIZE: usize = 240;
const EQELEM_SIZE: usize = 96;

#[repr(C, align(8))]
struct PthreadAttr {
    datos: [u64; 7],
}

#[repr(C)]
struct SockaddrUn {
    sun_family: u16,
    sun_path: [u8; 108],
}

extern "C" {
    fn syscall(n: c_long, ...) -> c_long;
    fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
    fn read(fd: c_int, buf: *mut u8, n: usize) -> isize;
    fn close(fd: c_int) -> c_int;
    fn unlink(path: *const c_char) -> c_int;
    fn chmod(path: *const c_char, mode: c_uint) -> c_int;
    fn ftruncate(fd: c_int, len: i64) -> c_int;
    fn mmap(addr: *mut u8, len: usize, prot: c_int, flags: c_int, fd: c_int, off: i64) -> *mut u8;
    fn munmap(addr: *mut c_void, len: usize) -> c_int;
    fn malloc(size: usize) -> *mut c_void;
    fn calloc(nmemb: usize, size: usize) -> *mut c_void;
    fn realloc(p: *mut c_void, size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    fn getenv(name: *const c_char) -> *const c_char;
    fn sysconf(name: c_int) -> c_long;
    fn strerror(e: c_int) -> *const c_char;
    fn pthread_attr_init(attr: *mut PthreadAttr) -> c_int;
    fn pthread_attr_destroy(attr: *mut PthreadAttr) -> c_int;
    fn pthread_attr_setdetachstate(attr: *mut PthreadAttr, state: c_int) -> c_int;
    fn pthread_create(
        th: *mut usize,
        attr: *const PthreadAttr,
        start: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
        arg: *mut c_void,
    ) -> c_int;

    fn sys_volume_present(k: c_int) -> c_int;
    fn smbios(key: *const c_char, def: *const c_char) -> *const c_char;
    fn smbios_target(ap: c_int) -> *const c_char;
    fn port_send(dest: u32, msg: *const u8, size: u32) -> c_int;
}

// ------------------------------------------------------------------ utilidades de formato/copia

fn pid_actual() -> c_int {
    // SAFETY: `getpid` no tiene precondiciones.
    unsafe { getpid() }
}

fn errno_linux() -> c_int {
    // SAFETY: `__errno_location` devuelve un puntero válido al errno del hilo actual.
    unsafe { *__errno_location() }
}

fn cstr_bytes(buf: &[u8]) -> &[u8] {
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    &buf[..n]
}

fn copiar_cstr(dst: &mut [u8], partes: &[&[u8]]) -> usize {
    if dst.is_empty() {
        return 0;
    }
    let lim = dst.len() - 1;
    let mut pos = 0usize;
    for p in partes {
        let take = p.len().min(lim - pos);
        dst[pos..pos + take].copy_from_slice(&p[..take]);
        pos += take;
    }
    dst[pos] = 0;
    pos
}

fn fmt_u64_dec(mut v: u64, out: &mut [u8; 24]) -> &[u8] {
    let mut i = 24;
    loop {
        i -= 1;
        out[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    &out[i..]
}

fn fmt_u64_hex(mut v: u64, out: &mut [u8; 20]) -> &[u8] {
    const DIG: &[u8; 16] = b"0123456789abcdef";
    let mut i = 20;
    loop {
        i -= 1;
        out[i] = DIG[(v & 0xf) as usize];
        v >>= 4;
        if v == 0 {
            break;
        }
    }
    &out[i..]
}

fn dup_bytes_nul(s: &[u8]) -> *mut u8 {
    // SAFETY: reserva `s.len() + 1` bytes con `malloc` y copia `s` seguido de NUL.
    unsafe {
        let p = malloc(s.len() + 1).cast::<u8>();
        if p.is_null() {
            return ptr::null_mut();
        }
        if !s.is_empty() {
            ptr::copy_nonoverlapping(s.as_ptr(), p, s.len());
        }
        *p.add(s.len()) = 0;
        p
    }
}

fn dup_bytes_raw(s: &[u8]) -> *mut u8 {
    let alloc = if s.is_empty() { 1 } else { s.len() };
    // SAFETY: reserva al menos 1 byte y copia `s`.
    unsafe {
        let p = malloc(alloc).cast::<u8>();
        if p.is_null() {
            return ptr::null_mut();
        }
        if !s.is_empty() {
            ptr::copy_nonoverlapping(s.as_ptr(), p, s.len());
        }
        p
    }
}

fn getenv_bytes(name: &CStr) -> Option<&'static [u8]> {
    // SAFETY: `name` termina en NUL; si `getenv` devuelve no-nulo apunta a cadena C válida.
    let p = unsafe { getenv(name.as_ptr()) };
    if p.is_null() {
        None
    } else {
        // SAFETY: `p` es cadena C válida devuelta por `getenv`.
        Some(unsafe { CStr::from_ptr(p) }.to_bytes())
    }
}

fn rd_sys(path: &CStr, out: &mut [u8]) -> Option<usize> {
    if out.is_empty() {
        return None;
    }
    // SAFETY: `path` termina en NUL.
    let fd = unsafe { open(path.as_ptr(), O_RDONLY | O_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    let max = out.len() - 1;
    // SAFETY: `fd` abierto y `out` escribible.
    let n = unsafe { read(fd, out.as_mut_ptr(), max) };
    // SAFETY: cierra `fd`.
    unsafe { close(fd) };
    if n <= 0 {
        return None;
    }
    let mut len = n as usize;
    if let Some(nl) = out[..len].iter().position(|&b| b == b'\n') {
        len = nl;
    }
    out[len] = 0;
    Some(len)
}

fn rd_file_all(path: &CStr, out: &mut [u8]) -> Option<usize> {
    if out.is_empty() {
        return None;
    }
    // SAFETY: `path` termina en NUL.
    let fd = unsafe { open(path.as_ptr(), O_RDONLY | O_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    let mut tot = 0usize;
    let max = out.len() - 1;
    while tot < max {
        // SAFETY: `fd` abierto y `tot < max < out.len()`.
        let n = unsafe { read(fd, out.as_mut_ptr().add(tot), max - tot) };
        if n <= 0 {
            break;
        }
        tot += n as usize;
    }
    // SAFETY: cierra `fd`.
    unsafe { close(fd) };
    out[tot] = 0;
    if tot == 0 { None } else { Some(tot) }
}

fn leer_bateria_linux() -> (BateriaLinux, bool) {
    // SAFETY: literal C estático NUL-terminado.
    let dfd = unsafe { open(c"/sys/class/power_supply".as_ptr(), O_RDONLY | O_DIRECTORY | O_CLOEXEC) };
    if dfd < 0 {
        return (BateriaLinux::default(), false);
    }
    let mut bat_name = [0u8; 64];
    let mut bat_len = 0usize;
    let mut ac_name = [0u8; 64];
    let mut ac_len = 0usize;
    let mut dbuf = [0u8; 2048];
    loop {
        // SAFETY: `dfd` abierto y `dbuf` escribible.
        let n = unsafe { syscall(SYS_GETDENTS64, dfd as c_long, dbuf.as_mut_ptr(), dbuf.len()) };
        if n <= 0 {
            break;
        }
        let mut pos = 0usize;
        let tot = n as usize;
        while pos + 19 <= tot {
            let rl = u16::from_ne_bytes([dbuf[pos + 16], dbuf[pos + 17]]) as usize;
            if rl < 19 || pos + rl > tot {
                break;
            }
            let nm = cstr_bytes(&dbuf[pos + 19..pos + rl]);
            pos += rl;
            if bat_len == 0 && nm.starts_with(b"BAT") {
                bat_len = copiar_cstr(&mut bat_name, &[nm]);
            } else if ac_len == 0 && (nm.starts_with(b"AC") || nm.starts_with(b"ADP")) {
                ac_len = copiar_cstr(&mut ac_name, &[nm]);
            }
        }
    }
    // SAFETY: cierra `dfd`.
    unsafe { close(dfd) };
    if bat_len == 0 {
        return (BateriaLinux::default(), false);
    }
    let mut p = [0u8; 256];
    let mut cap_b = [0u8; 32];
    let mut st_b = [0u8; 32];
    let mut cyc_b = [0u8; 32];
    let mut ac_b = [0u8; 16];

    copiar_cstr(&mut p, &[b"/sys/class/power_supply/", &bat_name[..bat_len], b"/capacity"]);
    // SAFETY: `p` termina en NUL.
    let cap_n = unsafe { rd_sys(CStr::from_ptr(p.as_ptr().cast()), &mut cap_b) };
    copiar_cstr(&mut p, &[b"/sys/class/power_supply/", &bat_name[..bat_len], b"/status"]);
    // SAFETY: `p` termina en NUL.
    let st_n = unsafe { rd_sys(CStr::from_ptr(p.as_ptr().cast()), &mut st_b) };
    copiar_cstr(&mut p, &[b"/sys/class/power_supply/", &bat_name[..bat_len], b"/cycle_count"]);
    // SAFETY: `p` termina en NUL.
    let cyc_n = unsafe { rd_sys(CStr::from_ptr(p.as_ptr().cast()), &mut cyc_b) };
    let ac_n = if ac_len > 0 {
        copiar_cstr(&mut p, &[b"/sys/class/power_supply/", &ac_name[..ac_len], b"/online"]);
        // SAFETY: `p` termina en NUL.
        unsafe { rd_sys(CStr::from_ptr(p.as_ptr().cast()), &mut ac_b) }
    } else {
        None
    };

    if let (Some(cn), Some(sn)) = (cap_n, st_n) {
        if let Some(b) = parsear_bateria_sysfs(
            &cap_b[..cn],
            &st_b[..sn],
            cyc_n.map(|k| &cyc_b[..k]),
            ac_n.map(|k| &ac_b[..k]),
        ) {
            return (b, true);
        }
    }
    (BateriaLinux::default(), false)
}

fn statfs_root(path: *const c_char) -> Option<(u64, u64)> {
    let mut buf = [0u8; 120];
    // SAFETY: `SYS_statfs` escribe `struct statfs` de 120 bytes en `buf`.
    let rc = unsafe { syscall(SYS_STATFS, path, buf.as_mut_ptr()) };
    if rc != 0 {
        return None;
    }
    let bsize = i64::from_ne_bytes(buf[8..16].try_into().unwrap()) as u64;
    let blocks = u64::from_ne_bytes(buf[16..24].try_into().unwrap());
    let bfree = u64::from_ne_bytes(buf[24..32].try_into().unwrap());
    Some((blocks.saturating_mul(bsize), blocks.saturating_sub(bfree).saturating_mul(bsize)))
}

fn fstat_size(fd: c_int) -> Option<u64> {
    let mut buf = [0u8; 144];
    // SAFETY: `SYS_fstat` escribe `struct stat` de 144 bytes en `buf`.
    let rc = unsafe { syscall(SYS_FSTAT, fd as c_long, buf.as_mut_ptr()) };
    if rc != 0 {
        return None;
    }
    let sz = i64::from_ne_bytes(buf[48..56].try_into().unwrap());
    if sz < 0 { None } else { Some(sz as u64) }
}

// ------------------------------------------------------------------ respuestas MIG base

pub(crate) fn reply_begin(r: &mut [u8], req: &MachHdr, retcode: i32) -> usize {
    let rep = mach_mig::error(req.id, retcode);
    let n = rep.len as usize;
    r[..n].copy_from_slice(&rep.bytes[..n]);
    n
}

pub(crate) fn reply_port(r: &mut [u8], req: &MachHdr, name: u32, disposition: u8) -> usize {
    let rep = mach_mig::puerto(req.id, name, disposition);
    let n = rep.len as usize;
    r[..n].copy_from_slice(&rep.bytes[..n]);
    n
}

fn rp_str(r: &mut [u8], off: usize, s: &[u8]) -> usize {
    let cnt = (s.len() + 1) as u32;
    let padded = (cnt as usize + 3) & !3;
    r[off..off + 4].copy_from_slice(&0u32.to_le_bytes());
    r[off + 4..off + 8].copy_from_slice(&cnt.to_le_bytes());
    r[off + 8..off + 8 + padded].fill(0);
    r[off + 8..off + 8 + s.len()].copy_from_slice(s);
    off + 8 + padded
}

fn rp_u32(r: &mut [u8], h: &MachHdr, v: u32) -> usize {
    let n = reply_begin(r, h, KERN_SUCCESS);
    r[n..n + 4].copy_from_slice(&v.to_le_bytes());
    n + 4
}

fn rp_u64(r: &mut [u8], h: &MachHdr, v: u64) -> usize {
    let n = reply_begin(r, h, KERN_SUCCESS);
    r[n..n + 8].copy_from_slice(&v.to_le_bytes());
    n + 8
}

fn rp_err(r: &mut [u8], h: &MachHdr, kr: i32) -> usize {
    reply_begin(r, h, kr)
}

fn rp_port_res(r: &mut [u8], h: &MachHdr, port: u32, res: i32) -> usize {
    let n = reply_port(r, h, port, 17);
    r[n..n + 8].copy_from_slice(&NDR_LE);
    r[n + 8..n + 12].copy_from_slice(&res.to_le_bytes());
    n + 12
}

fn rp_ool(r: &mut [u8], h: &MachHdr, data: &[u8], res_present: bool, res: i32) -> usize {
    let mut nh = MachHdr {
        bits: 0x8000_0000,
        size: 0,
        remote: 0,
        local: 0,
        voucher: 0,
        id: h.id.wrapping_add(100),
    };
    let _ = &mut nh;
    // SAFETY: `MachHdr` es `#[repr(C)]` de 24 bytes sin padding.
    let hb = unsafe { slice::from_raw_parts((&nh as *const MachHdr).cast::<u8>(), 24) };
    r[..24].copy_from_slice(hb);
    r[24..28].copy_from_slice(&1u32.to_le_bytes());
    let mut addr = 0u64;
    let mut len = data.len();
    if len > 0 {
        let map_len = (len + 4095) & !4095;
        // SAFETY: mapeo anónimo privado entregado al cliente como descriptor OOL con `dealloc=1`.
        let m = unsafe {
            mmap(ptr::null_mut(), map_len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0)
        };
        if m != MAP_FAILED {
            // SAFETY: `m` tiene al menos `len` bytes escribibles.
            unsafe { ptr::copy_nonoverlapping(data.as_ptr(), m, len) };
            addr = m as usize as u64;
        } else {
            len = 0;
        }
    }
    let mut d = [0u8; 16];
    d[0..8].copy_from_slice(&addr.to_le_bytes());
    d[8] = 1; // dealloc
    d[9] = 1; // virtual copy
    d[11] = 1; // MACH_MSG_OOL_DESCRIPTOR
    let l32 = len as u32;
    d[12..16].copy_from_slice(&l32.to_le_bytes());
    r[28..44].copy_from_slice(&d);
    r[44..52].copy_from_slice(&NDR_LE);
    let mut n = 52;
    if res_present {
        r[n..n + 4].copy_from_slice(&res.to_le_bytes());
        n += 4;
    }
    r[n..n + 4].copy_from_slice(&l32.to_le_bytes());
    n + 4
}

// ------------------------------------------------------------------ valores plist en memoria

const V_DICT: i32 = 1;
const V_ARRAY: i32 = 2;
const V_STR: i32 = 3;
const V_NUM: i32 = 4;
const V_BOOL: i32 = 5;
const V_DATA: i32 = 6;
const V_SYM: i32 = 7;

#[repr(C)]
struct Val {
    t: i32,
    s: *mut u8,
    slen: usize,
    n: u64,
    bits: i32,
    cnt: usize,
    cap: usize,
    kid: *mut *mut Val,
    key: *mut *mut u8,
}

fn v_new(t: i32) -> *mut Val {
    // SAFETY: `calloc` devuelve una estructura `Val` a cero.
    let v = unsafe { calloc(1, mem::size_of::<Val>()).cast::<Val>() };
    if !v.is_null() {
        // SAFETY: `v` recién asignado y no nulo.
        unsafe { (*v).t = t };
    }
    v
}

fn v_str(s: &[u8]) -> *mut Val {
    let v = v_new(V_STR);
    if !v.is_null() {
        // SAFETY: `v` no nulo; asignamos copia NUL-terminada.
        unsafe {
            (*v).s = dup_bytes_nul(s);
            (*v).slen = s.len();
        }
    }
    v
}

fn v_num(n: u64, bits: i32) -> *mut Val {
    let v = v_new(V_NUM);
    if !v.is_null() {
        // SAFETY: `v` no nulo.
        unsafe {
            (*v).n = n;
            (*v).bits = bits;
        }
    }
    v
}

fn v_bool(b: bool) -> *mut Val {
    let v = v_new(V_BOOL);
    if !v.is_null() {
        // SAFETY: `v` no nulo.
        unsafe { (*v).n = u64::from(b) };
    }
    v
}

fn v_data(d: &[u8]) -> *mut Val {
    let v = v_new(V_DATA);
    if !v.is_null() {
        // SAFETY: `v` no nulo.
        unsafe {
            (*v).s = dup_bytes_raw(d);
            (*v).slen = d.len();
        }
    }
    v
}

unsafe fn v_str_slice<'a>(v: *const Val) -> &'a [u8] {
    // SAFETY: el llamante garantiza que `v` es un `Val` válido.
    let vr = unsafe { &*v };
    if vr.s.is_null() || vr.slen == 0 {
        &[]
    } else {
        // SAFETY: `vr.s` tiene `vr.slen` bytes asignados por `v_str`/`v_data`.
        unsafe { slice::from_raw_parts(vr.s, vr.slen) }
    }
}

unsafe fn v_key_slice<'a>(d: *const Val, i: usize) -> &'a [u8] {
    // SAFETY: el llamante garantiza `i < (*d).cnt` y que `d` es un diccionario válido.
    let kp = unsafe { *(*d).key.add(i) };
    if kp.is_null() {
        &[]
    } else {
        // SAFETY: cada clave de diccionario se duplica NUL-terminada con `dup_bytes_nul`.
        unsafe { CStr::from_ptr(kp.cast()) }.to_bytes()
    }
}

unsafe fn v_add(c: *mut Val, key: Option<&[u8]>, kid: *mut Val) {
    if c.is_null() || kid.is_null() {
        return;
    }
    // SAFETY: `c` es un `Val` válido y exclusivo bajo `IO_LOCK` o recién creado.
    unsafe {
        if (*c).cnt == (*c).cap {
            let ncap = if (*c).cap == 0 { 8 } else { (*c).cap * 2 };
            let nkid = realloc((*c).kid.cast(), ncap * mem::size_of::<*mut Val>()).cast::<*mut Val>();
            let nkey = realloc((*c).key.cast(), ncap * mem::size_of::<*mut u8>()).cast::<*mut u8>();
            if nkid.is_null() || nkey.is_null() {
                return;
            }
            (*c).kid = nkid;
            (*c).key = nkey;
            (*c).cap = ncap;
        }
        let idx = (*c).cnt;
        *(*c).kid.add(idx) = kid;
        *(*c).key.add(idx) = match key {
            Some(k) => dup_bytes_nul(k),
            None => ptr::null_mut(),
        };
        (*c).cnt = idx + 1;
    }
}

unsafe fn v_get(d: *const Val, key: &[u8]) -> *mut Val {
    if d.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: `d` no nulo y válido.
    unsafe {
        if (*d).t != V_DICT {
            return ptr::null_mut();
        }
        for i in 0..(*d).cnt {
            if v_key_slice(d, i) == key {
                return *(*d).kid.add(i);
            }
        }
    }
    ptr::null_mut()
}

unsafe fn v_set(d: *mut Val, key: &[u8], kid: *mut Val) {
    if d.is_null() || kid.is_null() {
        return;
    }
    // SAFETY: `d` válido.
    unsafe {
        for i in 0..(*d).cnt {
            if v_key_slice(d, i) == key {
                *(*d).kid.add(i) = kid;
                return;
            }
        }
        v_add(d, Some(key), kid);
    }
}

unsafe fn v_equal(a: *const Val, b: *const Val) -> bool {
    if a.is_null() || b.is_null() {
        return false;
    }
    // SAFETY: ambos punteros son válidos.
    unsafe {
        let ta = if (*a).t == V_SYM { V_STR } else { (*a).t };
        let tb = if (*b).t == V_SYM { V_STR } else { (*b).t };
        if ta != tb {
            return false;
        }
        match ta {
            V_STR | V_DATA => v_str_slice(a) == v_str_slice(b),
            V_NUM | V_BOOL => (*a).n == (*b).n,
            V_ARRAY => {
                if (*a).cnt != (*b).cnt {
                    return false;
                }
                for i in 0..(*a).cnt {
                    if !v_equal(*(*a).kid.add(i), *(*b).kid.add(i)) {
                        return false;
                    }
                }
                true
            }
            V_DICT => {
                for i in 0..(*b).cnt {
                    let k = v_key_slice(b, i);
                    if !v_equal(v_get(a, k), *(*b).kid.add(i)) {
                        return false;
                    }
                }
                true
            }
            _ => false,
        }
    }
}

// ------------------------------------------------------------------ búfer dinámico de serialización

struct SBuf {
    p: *mut u8,
    n: usize,
    cap: usize,
}

impl SBuf {
    fn new() -> Self {
        Self { p: ptr::null_mut(), n: 0, cap: 0 }
    }

    fn put(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        if self.n + data.len() > self.cap {
            let ncap = (self.n + data.len()) * 2 + 256;
            // SAFETY: redimensiona búfer propio con `realloc`.
            let np = unsafe { realloc(self.p.cast(), ncap).cast::<u8>() };
            if np.is_null() {
                return;
            }
            self.p = np;
            self.cap = ncap;
        }
        // SAFETY: `self.p` tiene capacidad `>= self.n + data.len()`.
        unsafe { ptr::copy_nonoverlapping(data.as_ptr(), self.p.add(self.n), data.len()) };
        self.n += data.len();
    }

    fn u32_le(&mut self, v: u32) {
        self.put(&v.to_le_bytes());
    }

    fn pad4(&mut self, len: usize) {
        let rem = len & 3;
        if rem != 0 {
            let z = [0u8; 4];
            self.put(&z[..4 - rem]);
        }
    }

    fn as_slice(&self) -> &[u8] {
        if self.p.is_null() || self.n == 0 {
            &[]
        } else {
            // SAFETY: `self.p` contiene `self.n` bytes inicializados.
            unsafe { slice::from_raw_parts(self.p, self.n) }
        }
    }
}

impl Drop for SBuf {
    fn drop(&mut self) {
        if !self.p.is_null() {
            // SAFETY: asignado con `realloc`.
            unsafe { free(self.p.cast()) };
            self.p = ptr::null_mut();
        }
    }
}

const OSS_DICT: u32 = 0x0100_0000;
const OSS_ARRAY: u32 = 0x0200_0000;
const OSS_NUMBER: u32 = 0x0400_0000;
const OSS_SYMBOL: u32 = 0x0800_0000;
const OSS_STRING: u32 = 0x0900_0000;
const OSS_DATA: u32 = 0x0a00_0000;
const OSS_BOOL: u32 = 0x0b00_0000;
const OSS_END: u32 = 0x8000_0000;

unsafe fn bin_ser(b: &mut SBuf, v: *const Val, last: bool) {
    if v.is_null() {
        return;
    }
    let e = if last { OSS_END } else { 0 };
    // SAFETY: `v` es un `Val` válido.
    unsafe {
        match (*v).t {
            V_DICT => {
                b.u32_le(OSS_DICT | ((*v).cnt as u32) | e);
                for i in 0..(*v).cnt {
                    let ks = v_key_slice(v, i);
                    let kl = (ks.len() + 1) as u32;
                    b.u32_le(OSS_SYMBOL | kl);
                    b.put(ks);
                    b.put(&[0]);
                    b.pad4(kl as usize);
                    bin_ser(b, *(*v).kid.add(i), i + 1 == (*v).cnt);
                }
            }
            V_ARRAY => {
                b.u32_le(OSS_ARRAY | ((*v).cnt as u32) | e);
                for i in 0..(*v).cnt {
                    bin_ser(b, *(*v).kid.add(i), i + 1 == (*v).cnt);
                }
            }
            V_NUM => {
                b.u32_le(OSS_NUMBER | ((*v).bits as u32) | e);
                b.put(&(*v).n.to_le_bytes());
            }
            V_BOOL => {
                b.u32_le(OSS_BOOL | ((*v).n as u32) | e);
            }
            V_STR | V_SYM => {
                let s = v_str_slice(v);
                b.u32_le(OSS_STRING | (s.len() as u32) | e);
                b.put(s);
                b.pad4(s.len());
            }
            V_DATA => {
                let s = v_str_slice(v);
                b.u32_le(OSS_DATA | (s.len() as u32) | e);
                b.put(s);
                b.pad4(s.len());
            }
            _ => {}
        }
    }
}

unsafe fn bin_ser_top(b: &mut SBuf, v: *const Val) {
    b.put(&[0xd3, 0, 0, 0]);
    // SAFETY: delega con `v` válido.
    unsafe { bin_ser(b, v, true) };
}

fn sb_esc(b: &mut SBuf, s: &[u8]) {
    for &ch in s {
        match ch {
            b'<' => b.put(b"&lt;"),
            b'>' => b.put(b"&gt;"),
            b'&' => b.put(b"&amp;"),
            _ => b.put(&[ch]),
        }
    }
}

unsafe fn xml_ser(b: &mut SBuf, v: *const Val) {
    if v.is_null() {
        return;
    }
    // SAFETY: `v` es un `Val` válido.
    unsafe {
        match (*v).t {
            V_DICT => {
                b.put(b"<dict>");
                for i in 0..(*v).cnt {
                    b.put(b"<key>");
                    sb_esc(b, v_key_slice(v, i));
                    b.put(b"</key>");
                    xml_ser(b, *(*v).kid.add(i));
                }
                b.put(b"</dict>");
            }
            V_ARRAY => {
                b.put(b"<array>");
                for i in 0..(*v).cnt {
                    xml_ser(b, *(*v).kid.add(i));
                }
                b.put(b"</array>");
            }
            V_NUM => {
                let mut d1 = [0u8; 24];
                let mut d2 = [0u8; 20];
                b.put(b"<integer size=\"");
                b.put(fmt_u64_dec((*v).bits as u64, &mut d1));
                b.put(b"\">0x");
                b.put(fmt_u64_hex((*v).n, &mut d2));
                b.put(b"</integer>");
            }
            V_BOOL => {
                b.put(if (*v).n != 0 { b"<true/>" } else { b"<false/>" });
            }
            V_STR | V_SYM => {
                b.put(b"<string>");
                sb_esc(b, v_str_slice(v));
                b.put(b"</string>");
            }
            V_DATA => {
                const A: &[u8; 64] =
                    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
                let s = v_str_slice(v);
                b.put(b"<data>");
                let mut i = 0;
                while i < s.len() {
                    let b0 = u32::from(s[i]) << 16;
                    let b1 = if i + 1 < s.len() { u32::from(s[i + 1]) << 8 } else { 0 };
                    let b2 = if i + 2 < s.len() { u32::from(s[i + 2]) } else { 0 };
                    let x = b0 | b1 | b2;
                    let o = [
                        A[((x >> 18) & 63) as usize],
                        A[((x >> 12) & 63) as usize],
                        if i + 1 < s.len() { A[((x >> 6) & 63) as usize] } else { b'=' },
                        if i + 2 < s.len() { A[(x & 63) as usize] } else { b'=' },
                    ];
                    b.put(&o);
                    i += 3;
                }
                b.put(b"</data>");
            }
            _ => {}
        }
    }
}

fn bin_parse(p: &[u8]) -> *mut Val {
    if p.len() < 8 || p[0] != 0xd3 {
        return ptr::null_mut();
    }
    let mut pos = 4usize;
    #[derive(Clone, Copy)]
    struct Frame {
        v: *mut Val,
        left: i32,
        isdict: bool,
        key: *mut u8,
    }
    let mut st = [Frame { v: ptr::null_mut(), left: 0, isdict: false, key: ptr::null_mut() }; 64];
    let mut sp = 0usize;
    let mut root: *mut Val = ptr::null_mut();
    loop {
        if pos + 4 > p.len() {
            return root;
        }
        let k = u32::from_le_bytes(p[pos..pos + 4].try_into().unwrap());
        pos += 4;
        let ty = k & 0x7f00_0000;
        let n = (k & 0x00ff_ffff) as usize;
        let mut coll = false;
        let o = match ty {
            OSS_DICT => {
                coll = true;
                v_new(V_DICT)
            }
            OSS_ARRAY | 0x0300_0000 => {
                coll = true;
                v_new(V_ARRAY)
            }
            OSS_NUMBER => {
                if pos + 8 > p.len() {
                    return root;
                }
                let x = u64::from_le_bytes(p[pos..pos + 8].try_into().unwrap());
                pos += 8;
                v_num(x, n as i32)
            }
            OSS_SYMBOL | OSS_STRING => {
                let padded = (n + 3) & !3;
                if pos + padded > p.len() {
                    return root;
                }
                let ln = if ty == OSS_SYMBOL && n > 0 { n - 1 } else { n };
                let obj = v_new(if ty == OSS_SYMBOL { V_SYM } else { V_STR });
                if !obj.is_null() {
                    // SAFETY: `obj` recién creado.
                    unsafe {
                        (*obj).s = dup_bytes_nul(&p[pos..pos + ln]);
                        (*obj).slen = ln;
                    }
                }
                pos += padded;
                obj
            }
            OSS_DATA => {
                let padded = (n + 3) & !3;
                if pos + padded > p.len() {
                    return root;
                }
                let obj = v_data(&p[pos..pos + n]);
                pos += padded;
                obj
            }
            OSS_BOOL => v_bool(n != 0),
            0x0c00_0000 => v_bool(false),
            _ => return root,
        };
        if o.is_null() {
            return root;
        }
        if root.is_null() {
            root = o;
        } else if sp > 0 {
            let top = &mut st[sp - 1];
            if top.isdict && top.key.is_null() {
                // SAFETY: `o` recién creado; usamos su texto como clave.
                let ks = unsafe { if (*o).s.is_null() { dup_bytes_nul(b"") } else { (*o).s } };
                top.key = ks;
                continue;
            }
            let key_opt = if top.isdict && !top.key.is_null() {
                // SAFETY: `top.key` es cadena NUL-terminada.
                Some(unsafe { CStr::from_ptr(top.key.cast()) }.to_bytes())
            } else {
                None
            };
            // SAFETY: `top.v` y `o` son válidos.
            unsafe { v_add(top.v, key_opt, o) };
            top.key = ptr::null_mut();
            top.left -= 1;
        }
        if coll && n > 0 {
            if sp == 64 {
                return root;
            }
            st[sp] = Frame { v: o, left: n as i32, isdict: ty == OSS_DICT, key: ptr::null_mut() };
            sp += 1;
        }
        while sp > 0 && st[sp - 1].left <= 0 {
            sp -= 1;
        }
        if sp == 0 {
            return root;
        }
    }
}

struct Xp<'a> {
    s: &'a [u8],
    p: usize,
}

impl<'a> Xp<'a> {
    fn ws(&mut self) {
        while self.p < self.s.len() && matches!(self.s[self.p], b' ' | b'\n' | b'\t' | b'\r') {
            self.p += 1;
        }
    }

    fn tag(&mut self, name: &mut [u8; 32]) -> Option<(usize, bool, bool, &'a [u8])> {
        self.ws();
        if self.p >= self.s.len() || self.s[self.p] != b'<' {
            return None;
        }
        self.p += 1;
        let mut closing = false;
        let mut selfclose = false;
        if self.p < self.s.len() && self.s[self.p] == b'/' {
            closing = true;
            self.p += 1;
        }
        if self.p < self.s.len() && matches!(self.s[self.p], b'?' | b'!') {
            while self.p < self.s.len() && self.s[self.p] != b'>' {
                self.p += 1;
            }
            if self.p < self.s.len() {
                self.p += 1;
            }
            name[0] = 0;
            return Some((0, closing, false, &[]));
        }
        let mut i = 0usize;
        while self.p < self.s.len()
            && !matches!(self.s[self.p], b'>' | b' ' | b'/')
        {
            if i + 1 < name.len() {
                name[i] = self.s[self.p];
                i += 1;
            }
            self.p += 1;
        }
        name[i] = 0;
        let attr_start = self.p;
        while self.p < self.s.len() && self.s[self.p] != b'>' {
            if self.s[self.p] == b'/' {
                selfclose = true;
            }
            self.p += 1;
        }
        let attrs = &self.s[attr_start..self.p];
        if self.p < self.s.len() {
            self.p += 1;
        }
        Some((i, closing, selfclose, attrs))
    }

    fn text_unesc(&mut self, out: &mut SBuf) {
        let start = self.p;
        while self.p < self.s.len() && self.s[self.p] != b'<' {
            self.p += 1;
        }
        let raw = &self.s[start..self.p];
        let mut i = 0;
        while i < raw.len() {
            if raw[i] == b'&' {
                if raw[i..].starts_with(b"&lt;") {
                    out.put(b"<");
                    i += 4;
                    continue;
                } else if raw[i..].starts_with(b"&gt;") {
                    out.put(b">");
                    i += 4;
                    continue;
                } else if raw[i..].starts_with(b"&amp;") {
                    out.put(b"&");
                    i += 5;
                    continue;
                }
            }
            out.put(&[raw[i]]);
            i += 1;
        }
    }
}

fn xml_next(x: &mut Xp<'_>, depth: usize) -> *mut Val {
    if depth > 48 {
        return ptr::null_mut();
    }
    let mut nm = [0u8; 32];
    loop {
        let Some((len, cl, sc, attrs)) = x.tag(&mut nm) else {
            return ptr::null_mut();
        };
        if len > 0 && !cl {
            return xml_value(x, &nm[..len], attrs, sc, depth + 1);
        }
        if cl {
            return ptr::null_mut();
        }
    }
}

fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

fn xml_value(x: &mut Xp<'_>, t: &[u8], attrs: &[u8], sc: bool, depth: usize) -> *mut Val {
    if depth > 48 {
        return ptr::null_mut();
    }
    if t == b"true" {
        return v_bool(true);
    }
    if t == b"false" {
        return v_bool(false);
    }
    if t == b"dict" || t == b"array" || t == b"set" {
        let isd = t == b"dict";
        let c = v_new(if isd { V_DICT } else { V_ARRAY });
        if sc || c.is_null() {
            return c;
        }
        let mut nm = [0u8; 32];
        loop {
            x.ws();
            let save = x.p;
            let Some((len, cl, sc2, at2)) = x.tag(&mut nm) else {
                return c;
            };
            if cl {
                return c;
            }
            if isd {
                if &nm[..len] != b"key" {
                    x.p = save;
                    return c;
                }
                let mut kb = SBuf::new();
                x.text_unesc(&mut kb);
                let _ = x.tag(&mut nm); // </key>
                let v = xml_next(x, depth + 1);
                if v.is_null() {
                    return c;
                }
                // SAFETY: `c` y `v` válidos.
                unsafe { v_add(c, Some(kb.as_slice()), v) };
            } else {
                let v = xml_value(x, &nm[..len], at2, sc2, depth + 1);
                if v.is_null() {
                    return c;
                }
                // SAFETY: `c` y `v` válidos.
                unsafe { v_add(c, None, v) };
            }
        }
    }
    let mut tb = SBuf::new();
    let mut nm = [0u8; 32];
    if !sc {
        x.text_unesc(&mut tb);
        let _ = x.tag(&mut nm);
    }
    let txt = tb.as_slice();
    if t == b"string" || t == b"key" {
        v_str(txt)
    } else if t == b"integer" || t == b"number" {
        let mut bits = 64i32;
        if let Some(pos) = find_subslice(attrs, b"size=\"") {
            let b = parsear_u64_auto(&attrs[pos + 6..]) as i32;
            if b > 0 {
                bits = b;
            }
        }
        v_num(parsear_u64_auto(txt), bits)
    } else if t == b"data" {
        let mut out = SBuf::new();
        let mut acc = 0u32;
        let mut nb = 0u32;
        for &ch in txt {
            let Some(d) = base64_decode_byte(ch) else { continue };
            acc = (acc << 6) | u32::from(d);
            nb += 6;
            if nb >= 8 {
                nb -= 8;
                out.put(&[(acc >> nb) as u8]);
            }
        }
        v_data(out.as_slice())
    } else {
        v_str(txt)
    }
}

fn xml_parse(s: &[u8]) -> *mut Val {
    let mut x = Xp { s, p: 0 };
    xml_next(&mut x, 0)
}

fn any_parse(p: &[u8]) -> *mut Val {
    if p.first() == Some(&0xd3) {
        bin_parse(p)
    } else {
        xml_parse(p)
    }
}

// ------------------------------------------------------------------ estructuras ABI de pantalla e IOSurface

#[repr(C)]
struct FbHdr {
    magic: [u8; 4],
    w: u32,
    h: u32,
    bpr: u32,
    fmt: u32,
    seq: u32,
}

#[repr(C)]
struct FbShmem {
    cursor_sema: i32,
    frame: i32,
    cursor_show: i8,
    cursor_obscured: i8,
    shield_flag: i8,
    shielded: i8,
    save_rect: [i16; 4],
    shield_rect: [i16; 4],
    cursor_loc: [i16; 2],
    cursor_rect: [i16; 4],
    old_cursor_rect: [i16; 4],
    screen_bounds: [i16; 4],
    version: i32,
    struct_size: i32,
    vbl_time: [u32; 2],
    vbl_delta: [u32; 2],
    vbl_count: u64,
    vbl_drift: u64,
    vbl_delta_measured: u64,
    vbl_delta_real: [u32; 2],
    reserved_c: [u32; 22],
    hardware_cursor_capable: u8,
    hardware_cursor_active: u8,
    hardware_cursor_shields: u8,
    reserved_b: [u8; 1],
    cursor_size: [[i16; 2]; 4],
    hot_spot: [[i16; 2]; 4],
}

#[repr(C)]
struct FbPixInfo {
    bytes_per_row: u32,
    bytes_per_plane: u32,
    bits_per_pixel: u32,
    pixel_type: u32,
    component_count: u32,
    bits_per_component: u32,
    component_masks: [u32; 16],
    pixel_format: [u8; 64],
    flags: u32,
    active_width: u32,
    active_height: u32,
    reserved: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FbModeInfo {
    nominal_width: u32,
    nominal_height: u32,
    refresh_rate: u32,
    max_depth_index: u32,
    flags: u32,
    image_width: u16,
    image_height: u16,
    reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FbTimingV2 {
    reserved_a: [u32; 3],
    h_scaled_inset: u32,
    v_scaled_inset: u32,
    scaler_flags: u32,
    h_scaled: u32,
    v_scaled: u32,
    signal_config: u32,
    signal_levels: u32,
    pixel_clock: u64,
    min_pixel_clock: u64,
    max_pixel_clock: u64,
    h_active: u32,
    h_blanking: u32,
    h_sync_offset: u32,
    h_sync_pulse_width: u32,
    v_active: u32,
    v_blanking: u32,
    v_sync_offset: u32,
    v_sync_pulse_width: u32,
    h_border_left: u32,
    h_border_right: u32,
    v_border_top: u32,
    v_border_bottom: u32,
    h_sync_config: u32,
    h_sync_level: u32,
    v_sync_config: u32,
    v_sync_level: u32,
    num_links: u32,
    v_blanking_extension: u32,
    pixel_encoding: u16,
    bits_per_color_component: u16,
    colorimetry: u16,
    dynamic_range: u16,
    dsc_bpp: u16,
    dsc_slice_height: u16,
    dsc_slice_width: u16,
    v_max_stretch: u16,
    v_max_shrink: u16,
    reserved_b: [u16; 3],
}

#[repr(C, packed(4))]
struct FbModeDesc {
    info: FbModeInfo,
    apple_timing_id: u32,
    timing_flags: u32,
    v2: FbTimingV2,
}

#[repr(C)]
struct SfResult {
    base: u64,
    shared: u64,
    r10: u64,
    id: u32,
    r1c: u32,
    alloc: u64,
    width: u64,
    height: u64,
    bpr: u64,
    offset: u64,
    format: u32,
    r4c: u32,
    r50: u64,
    planes: u32,
    r5c: u32,
    bpe: u16,
    ew: u8,
    eh: u8,
    r64: [u8; 0x88 - 0x64],
    plane: [[u8; 0x98]; 20],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SfEnt {
    id: u32,
    used: u32,
    alloc: u64,
    width: u64,
    height: u64,
    bpr: u64,
    format: u32,
    bpe: u16,
    ew: u8,
    eh: u8,
}

#[repr(C)]
struct SfTable {
    next_id: AtomicU32,
    pad: u32,
    e: [SfEnt; SF_MAX],
}

const _: () = {
    assert!(mem::size_of::<FbShmem>() == FB_SHMEM_SIZE);
    assert!(mem::offset_of!(FbShmem, version) == 56);
    assert!(mem::offset_of!(FbShmem, vbl_count) == 80);
    assert!(mem::offset_of!(FbShmem, hardware_cursor_capable) == 200);
    assert!(mem::offset_of!(FbShmem, hot_spot) == 220);
    assert!(mem::size_of::<FbPixInfo>() == 172);
    assert!(mem::size_of::<FbModeInfo>() == 36);
    assert!(mem::offset_of!(FbTimingV2, pixel_clock) == 40);
    assert!(mem::offset_of!(FbModeDesc, apple_timing_id) == 36);
    assert!(mem::offset_of!(FbModeDesc, v2) == 44);
    assert!(mem::size_of::<SfResult>() == 0xc68);
    assert!(mem::offset_of!(SfResult, id) == 0x18);
    assert!(mem::offset_of!(SfResult, bpr) == 0x38);
    assert!(mem::offset_of!(SfResult, format) == 0x48);
    assert!(mem::offset_of!(SfResult, planes) == 0x58);
    assert!(mem::offset_of!(SfResult, bpe) == 0x60);
};

// ------------------------------------------------------------------ estado del registro y colas HID

#[derive(Clone, Copy)]
struct HidQ {
    ent: i32,
    sender_id: u64,
    mem: *mut u8,
    port: u32,
    open: bool,
}

struct HidState {
    q: [HidQ; 2],
    started: bool,
}

// SAFETY: `HidState` está protegido exclusivamente por `HIDQ_LOCK`.
unsafe impl Send for HidState {}

static HIDQ_LOCK: Cerrojo<HidState> = Cerrojo::nuevo(HidState {
    q: [
        HidQ { ent: -1, sender_id: 0, mem: ptr::null_mut(), port: 0, open: false },
        HidQ { ent: -1, sender_id: 0, mem: ptr::null_mut(), port: 0, open: false },
    ],
    started: false,
});

#[derive(Clone, Copy)]
struct IoEnt {
    name: *mut u8,
    cls: *mut u8,
    supers: *mut u8,
    loc: [u8; 24],
    parent: i32,
    planes: u32,
    uc: bool,
    pparent: i32,
    id: u64,
    props: *mut Val,
}

impl IoEnt {
    const fn empty() -> Self {
        Self {
            name: ptr::null_mut(),
            cls: ptr::null_mut(),
            supers: ptr::null_mut(),
            loc: [0; 24],
            parent: -1,
            planes: 0,
            uc: false,
            pparent: -2,
            id: 0,
            props: ptr::null_mut(),
        }
    }

    fn name_bytes(&self) -> &[u8] {
        if self.name.is_null() {
            &[]
        } else {
            // SAFETY: asignado con `dup_bytes_nul` y nunca liberado mientras vive el proceso.
            unsafe { CStr::from_ptr(self.name.cast()) }.to_bytes()
        }
    }

    fn cls_bytes(&self) -> &[u8] {
        if self.cls.is_null() {
            &[]
        } else {
            // SAFETY: asignado con `dup_bytes_nul`.
            unsafe { CStr::from_ptr(self.cls.cast()) }.to_bytes()
        }
    }

    fn supers_bytes(&self) -> &[u8] {
        if self.supers.is_null() {
            &[]
        } else {
            // SAFETY: asignado con `dup_bytes_nul`.
            unsafe { CStr::from_ptr(self.supers.cast()) }.to_bytes()
        }
    }

    fn loc_bytes(&self) -> &[u8] {
        cstr_bytes(&self.loc)
    }
}

const K_ENTRY: i32 = 1;
const K_ITER: i32 = 2;
const K_NOTIF: i32 = 3;
const K_CONNECT: i32 = 4;

#[derive(Clone, Copy)]
struct IterFrame {
    list: *mut i32,
    n: usize,
    pos: usize,
}

struct IoIter {
    list: *mut i32,
    n: usize,
    pos: usize,
    plane: u32,
    cur: i32,
    stk: [IterFrame; 8],
    depth: usize,
    valid: bool,
}

#[derive(Clone, Copy)]
struct IoObj {
    port: u32,
    kind: i32,
    ent: i32,
    it: *mut IoIter,
    match_val: *mut Val,
    notif_type: i32,
    wake: u32,
    rref: [u64; 8],
    nref: usize,
    ctype: i32,
    closed: bool,
}

impl IoObj {
    const fn empty() -> Self {
        Self {
            port: 0,
            kind: 0,
            ent: -1,
            it: ptr::null_mut(),
            match_val: ptr::null_mut(),
            notif_type: 0,
            wake: 0,
            rref: [0; 8],
            nref: 0,
            ctype: 0,
            closed: false,
        }
    }
}

#[derive(Clone, Copy)]
struct SfMapSlot {
    id: u32,
    m: *mut u8,
    size: usize,
}

struct IoState {
    e: [IoEnt; IO_MAXENT],
    ne: usize,
    inited: bool,
    next_id: u64,
    disk_size: u64,
    o: [IoObj; IO_MAXOBJ],
    no: usize,
    ent_port: [u32; IO_MAXENT],
    hid_shm: *mut u8,
    fb_vram: *mut u8,
    fb_cursor: *mut u8,
    fb_cursor_size: usize,
    es_buf: *mut u8,
    sf_tab: *mut SfTable,
    sf_maps: *mut SfMapSlot,
    seen_lifs: u64,
    seen_wd: u64,
    seen_es: u64,
    seen_apfs: u64,
    seen_iosurf: u64,
    seen_iosurf_trap: u64,
    gw_shown: bool,
    fb_attr_seen: [u32; 32],
    fb_attr_nseen: usize,
}

// SAFETY: `IoState` es accedido exclusivamente bajo `IO_LOCK`.
unsafe impl Send for IoState {}

static IO_LOCK: Cerrojo<IoState> = Cerrojo::nuevo(IoState {
    e: [IoEnt::empty(); IO_MAXENT],
    ne: 0,
    inited: false,
    next_id: 0x1_0000_0100,
    disk_size: 0,
    o: [IoObj::empty(); IO_MAXOBJ],
    no: 0,
    ent_port: [0; IO_MAXENT],
    hid_shm: ptr::null_mut(),
    fb_vram: ptr::null_mut(),
    fb_cursor: ptr::null_mut(),
    fb_cursor_size: 0,
    es_buf: ptr::null_mut(),
    sf_tab: ptr::null_mut(),
    sf_maps: ptr::null_mut(),
    seen_lifs: 0,
    seen_wd: 0,
    seen_es: 0,
    seen_apfs: 0,
    seen_iosurf: 0,
    seen_iosurf_trap: 0,
    gw_shown: false,
    fb_attr_seen: [0; 32],
    fb_attr_nseen: 0,
});

fn io_trace_on() -> bool {
    static CACHE: AtomicI8 = AtomicI8::new(-1);
    let v = CACHE.load(Ordering::Relaxed);
    if v >= 0 {
        return v != 0;
    }
    // SAFETY: literales terminados en NUL.
    let on = getenv_bytes(c"TAHOE_IOKIT").is_some()
        || unsafe { trace_file_on(c"/dev/shm/tahoe-iokit-trace".as_ptr()) != 0 };
    CACHE.store(i8::from(on), Ordering::Relaxed);
    on
}

fn fb_path(out: &mut [u8], what: &[u8]) {
    let owner = getenv_bytes(c"TAHOE_PORTS_OWNER").unwrap_or(b"x");
    copiar_cstr(out, &[b"/dev/shm/tahoe-", what, b"-", owner]);
}

fn shm_file(what: &[u8], size: usize, reset: bool) -> *mut u8 {
    let mut p = [0u8; 128];
    fb_path(&mut p, what);
    // SAFETY: `p` termina en NUL.
    let fd = unsafe { open(p.as_ptr().cast(), O_RDWR | O_CREAT | O_CLOEXEC, 0o600 as c_uint) };
    if fd < 0 {
        return ptr::null_mut();
    }
    let cur_sz = fstat_size(fd).unwrap_or(0) as usize;
    if reset || cur_sz != size {
        // SAFETY: `fd` abierto en lectura/escritura.
        let ok = unsafe { ftruncate(fd, 0) == 0 && ftruncate(fd, size as i64) == 0 };
        if !ok {
            // SAFETY: cierra `fd`.
            unsafe { close(fd) };
            return ptr::null_mut();
        }
    }
    // SAFETY: proyecta `size` bytes compartidos del descriptor `fd`.
    let m = unsafe { mmap(ptr::null_mut(), size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0) };
    // SAFETY: cierra `fd`.
    unsafe { close(fd) };
    if m == MAP_FAILED { ptr::null_mut() } else { m }
}

// ------------------------------------------------------------------ helpers sobre IoState

impl IoState {
    fn ent_add(
        &mut self,
        parent: i32,
        name: &[u8],
        cls: &[u8],
        supers: &[u8],
        loc: &[u8],
        planes: u32,
        uc: bool,
    ) -> usize {
        let i = self.ne;
        self.ne += 1;
        let e = &mut self.e[i];
        e.name = dup_bytes_nul(name);
        e.cls = dup_bytes_nul(cls);
        e.supers = dup_bytes_nul(supers);
        copiar_cstr(&mut e.loc, &[loc]);
        e.parent = parent;
        e.planes = planes;
        e.uc = uc;
        e.pparent = -2;
        e.id = self.next_id;
        self.next_id += 0x10;
        e.props = v_new(V_DICT);
        i
    }

    fn p_val(&self, i: usize, k: &[u8], val: *mut Val) {
        // SAFETY: `self.e[i].props` es un diccionario válido bajo `IO_LOCK`.
        unsafe { v_set(self.e[i].props, k, val) };
    }

    fn p_str(&self, i: usize, k: &[u8], v: &[u8]) {
        self.p_val(i, k, v_str(v));
    }

    fn p_num(&self, i: usize, k: &[u8], v: u64, bits: i32) {
        self.p_val(i, k, v_num(v, bits));
    }

    fn p_bool(&self, i: usize, k: &[u8], v: bool) {
        self.p_val(i, k, v_bool(v));
    }

    fn p_data(&self, i: usize, k: &[u8], d: &[u8]) {
        self.p_val(i, k, v_data(d));
    }

    fn p_cstr(&self, i: usize, k: &[u8], v: &[u8]) {
        let mut tmp = SBuf::new();
        tmp.put(v);
        tmp.put(&[0]);
        self.p_data(i, k, tmp.as_slice());
    }

    fn p_u32(&self, i: usize, k: &[u8], v: u32) {
        self.p_data(i, k, &v.to_le_bytes());
    }

    fn disk_media(
        &self,
        e: usize,
        bsd: &[u8],
        unit: u64,
        minor: u64,
        size: u64,
        content: &[u8],
        whole: bool,
        leaf: bool,
    ) {
        self.p_str(e, b"BSD Name", bsd);
        self.p_num(e, b"BSD Major", DISK_BSD_MAJOR, 32);
        self.p_num(e, b"BSD Minor", minor, 32);
        self.p_num(e, b"BSD Unit", unit, 32);
        self.p_num(e, b"Preferred Block Size", 4096, 64);
        self.p_num(e, b"Size", size, 64);
        self.p_str(e, b"Content", content);
        self.p_str(e, b"Content Hint", content);
        self.p_bool(e, b"Whole", whole);
        self.p_bool(e, b"Leaf", leaf);
        self.p_bool(e, b"Writable", true);
        self.p_bool(e, b"Ejectable", false);
        self.p_bool(e, b"Removable", false);
        self.p_bool(e, b"Open", true);
        let cls = dup_bytes_nul(self.e[e].cls_bytes());
        if !cls.is_null() {
            // SAFETY: `cls` termina en NUL.
            let cb = unsafe { CStr::from_ptr(cls.cast()) }.to_bytes();
            self.p_str(e, b"IOClass", cb);
            // SAFETY: libera copia temporal.
            unsafe { free(cls.cast()) };
        }
    }

    fn io_disks(&mut self, bus: usize) {
        let (mut size, used, _, _) = crate::fs_ffi::apfs_vol_space();
        if size == 0 {
            size = 64u64 << 30;
        }
        size &= !4095u64;
        self.disk_size = size;

        let dev = self.ent_add(
            bus as i32,
            b"Tahoe Virtual Disk",
            b"IOBlockStorageDevice",
            b"IORegistryEntry IOService",
            b"1f,2",
            PL_SERVICE,
            false,
        );
        let pc = v_new(V_DICT);
        // SAFETY: `pc` válido.
        unsafe {
            v_set(pc, b"Physical Interconnect", v_str(b"Virtual Interface"));
            v_set(pc, b"Physical Interconnect Location", v_str(b"Internal"));
        }
        self.p_val(dev, b"Protocol Characteristics", pc);
        let dc = v_new(V_DICT);
        // SAFETY: `dc` válido.
        unsafe {
            v_set(dc, b"Product Name", v_str(b"Tahoe Virtual Disk"));
            v_set(dc, b"Vendor Name", v_str(b"tahoe-run"));
            v_set(dc, b"Medium Type", v_str(b"Solid State"));
            v_set(dc, b"Serial Number", v_str(b"TAHOE0001"));
        }
        self.p_val(dev, b"Device Characteristics", dc);
        self.p_str(dev, b"IOClass", b"IOBlockStorageDevice");

        let drv = self.ent_add(
            dev as i32,
            b"IOBlockStorageDriver",
            b"IOBlockStorageDriver",
            b"IORegistryEntry IOService IOStorage",
            b"",
            PL_SERVICE,
            false,
        );
        let icon = v_new(V_DICT);
        // SAFETY: `icon` válido.
        unsafe {
            v_set(icon, b"CFBundleIdentifier", v_str(b"com.apple.iokit.IOStorageFamily"));
            v_set(icon, b"IOBundleResourceFile", v_str(b"Internal.icns"));
        }
        self.p_val(drv, b"IOMediaIcon", icon);
        self.p_str(drv, b"IOClass", b"IOBlockStorageDriver");

        let d0 = self.ent_add(
            drv as i32,
            b"Tahoe Virtual Disk Media",
            b"IOMedia",
            b"IORegistryEntry IOService IOStorage",
            b"",
            PL_SERVICE,
            false,
        );
        self.disk_media(d0, b"disk0", 0, 0, size, b"GUID_partition_scheme", true, false);

        let gpt = self.ent_add(
            d0 as i32,
            b"IOGUIDPartitionScheme",
            b"IOGUIDPartitionScheme",
            b"IORegistryEntry IOService IOStorage IOPartitionScheme",
            b"",
            PL_SERVICE,
            false,
        );
        self.p_str(gpt, b"IOClass", b"IOGUIDPartitionScheme");
        self.p_str(gpt, b"Content Mask", b"GUID_partition_scheme");

        let d0s1 = self.ent_add(
            gpt as i32,
            b"Container",
            b"IOMedia",
            b"IORegistryEntry IOService IOStorage",
            b"1",
            PL_SERVICE,
            false,
        );
        self.disk_media(
            d0s1,
            b"disk0s1",
            0,
            1,
            size,
            b"7C3457EF-0000-11AA-AA11-00306543ECAC",
            false,
            false,
        );
        self.p_num(d0s1, b"Partition ID", 1, 32);
        self.p_num(d0s1, b"Base", 0, 64);
        self.p_str(d0s1, b"UUID", b"B0070000-0000-4000-8000-0000000000D1");

        let csch = self.ent_add(
            d0s1 as i32,
            b"AppleAPFSContainerScheme",
            b"AppleAPFSContainerScheme",
            b"IORegistryEntry IOService IOStorage IOPartitionScheme",
            b"",
            PL_SERVICE,
            false,
        );
        self.p_str(csch, b"IOClass", b"AppleAPFSContainerScheme");

        let d1 = self.ent_add(
            csch as i32,
            b"AppleAPFSMedia",
            b"AppleAPFSMedia",
            b"IORegistryEntry IOService IOStorage IOMedia",
            b"",
            PL_SERVICE,
            false,
        );
        self.disk_media(
            d1,
            b"disk1",
            1,
            2,
            size,
            b"EF57347C-0000-11AA-AA11-00306543ECAC",
            true,
            false,
        );

        let cont = self.ent_add(
            d1 as i32,
            b"AppleAPFSContainer",
            b"AppleAPFSContainer",
            b"IORegistryEntry IOService IOStorage IOPartitionScheme",
            b"",
            PL_SERVICE,
            true,
        );
        self.p_str(cont, b"IOClass", b"AppleAPFSContainer");
        self.p_str(cont, b"UUID", b"B0070000-0000-4000-8000-0000000000C1");
        self.p_num(cont, b"Size", size, 64);
        self.p_num(cont, b"CapacityInUse", used, 64);

        // SAFETY: `sys_volume_present` consulta si Data (0) y Preboot (1) están montados.
        let full = unsafe { sys_volume_present(0) != 0 && sys_volume_present(1) != 0 };
        let sysname: &[u8] = if full { b"Macintosh HD" } else { b"macOS Base System" };
        let vol = self.ent_add(
            cont as i32,
            sysname,
            b"AppleAPFSVolume",
            b"IORegistryEntry IOService IOStorage IOMedia",
            b"1",
            PL_SERVICE,
            false,
        );
        self.disk_media(
            vol,
            b"disk1s1",
            1,
            3,
            size,
            b"41504653-0000-11AA-AA11-00306543ECAC",
            false,
            true,
        );
        self.p_str(vol, b"UUID", BOOT_VOLUME_UUID);
        self.p_str(vol, b"VolGroupUUID", BOOT_VOLUME_UUID);
        self.p_num(vol, b"Partition ID", 1, 32);
        self.p_str(vol, b"FullName", sysname);
        if full {
            let r = v_new(V_ARRAY);
            // SAFETY: `r` válido.
            unsafe { v_add(r, None, v_str(b"System")) };
            self.p_val(vol, b"Role", r);
            self.p_num(vol, b"RoleValue", 1, 16);

            let more: [(&[u8], &[u8], &[u8], &[u8], u64, u64, bool, u64); 2] = [
                (
                    b"Macintosh HD - Data",
                    b"disk1s2",
                    b"B0070000-0000-4000-8000-000000000002",
                    b"Data",
                    4,
                    2,
                    true,
                    0x40,
                ),
                (
                    b"Preboot",
                    b"disk1s3",
                    b"B0070000-0000-4000-8000-000000000003",
                    b"Preboot",
                    5,
                    3,
                    false,
                    0x10,
                ),
            ];
            for (name, bsd, uuid, role, minor, id, group, rv) in more {
                let v = self.ent_add(
                    cont as i32,
                    name,
                    b"AppleAPFSVolume",
                    b"IORegistryEntry IOService IOStorage IOMedia",
                    &bsd[6..],
                    PL_SERVICE,
                    false,
                );
                self.disk_media(
                    v,
                    bsd,
                    1,
                    minor,
                    size,
                    b"41504653-0000-11AA-AA11-00306543ECAC",
                    false,
                    true,
                );
                self.p_str(v, b"UUID", uuid);
                self.p_str(v, b"VolGroupUUID", if group { BOOT_VOLUME_UUID } else { uuid });
                self.p_num(v, b"Partition ID", id, 32);
                self.p_str(v, b"FullName", name);
                let ro = v_new(V_ARRAY);
                // SAFETY: `ro` válido.
                unsafe { v_add(ro, None, v_str(role)) };
                self.p_val(v, b"Role", ro);
                self.p_num(v, b"RoleValue", rv, 16);
            }
            self.p_str(cont, b"IOAPFSPreBootDevice", b"Preboot@3");
        }

        // Disco puente del anfitrión Linux (`disk2` -> `disk2s1` montado en `/Volumes/Linux`).
        let lmode = crate::fs_ffi::linux_root_mode();
        if lmode != LinuxRootMode::Off {
            let lsize = statfs_root(c"/".as_ptr())
                .map_or(size, |(s, _)| if s > 0 { s & !4095u64 } else { size });
            let lwritable = lmode == LinuxRootMode::Rw;
            let ldev = self.ent_add(
                bus as i32,
                b"Tahoe Linux Host Disk",
                b"IOBlockStorageDevice",
                b"IORegistryEntry IOService",
                b"1f,3",
                PL_SERVICE,
                false,
            );
            let lpc = v_new(V_DICT);
            // SAFETY: `lpc` válido.
            unsafe {
                v_set(lpc, b"Physical Interconnect", v_str(b"Virtual Interface"));
                v_set(lpc, b"Physical Interconnect Location", v_str(b"Internal"));
            }
            self.p_val(ldev, b"Protocol Characteristics", lpc);
            let ldc = v_new(V_DICT);
            // SAFETY: `ldc` válido.
            unsafe {
                v_set(ldc, b"Product Name", v_str(b"Tahoe Linux Host Bridge"));
                v_set(ldc, b"Vendor Name", v_str(b"tahoe-run"));
                v_set(ldc, b"Medium Type", v_str(b"Solid State"));
                v_set(ldc, b"Serial Number", v_str(b"TAHOELINUX01"));
            }
            self.p_val(ldev, b"Device Characteristics", ldc);
            self.p_str(ldev, b"IOClass", b"IOBlockStorageDevice");

            let ldrv = self.ent_add(
                ldev as i32,
                b"IOBlockStorageDriver",
                b"IOBlockStorageDriver",
                b"IORegistryEntry IOService IOStorage",
                b"",
                PL_SERVICE,
                false,
            );
            let licon = v_new(V_DICT);
            // SAFETY: `licon` válido.
            unsafe {
                v_set(licon, b"CFBundleIdentifier", v_str(b"com.apple.iokit.IOStorageFamily"));
                v_set(licon, b"IOBundleResourceFile", v_str(b"Internal.icns"));
            }
            self.p_val(ldrv, b"IOMediaIcon", licon);
            self.p_str(ldrv, b"IOClass", b"IOBlockStorageDriver");

            let d2 = self.ent_add(
                ldrv as i32,
                b"Tahoe Linux Host Media",
                b"IOMedia",
                b"IORegistryEntry IOService IOStorage",
                b"",
                PL_SERVICE,
                false,
            );
            self.disk_media(d2, b"disk2", 2, 6, lsize, b"GUID_partition_scheme", true, false);
            self.p_bool(d2, b"Writable", lwritable);

            let gpt2 = self.ent_add(
                d2 as i32,
                b"IOGUIDPartitionScheme",
                b"IOGUIDPartitionScheme",
                b"IORegistryEntry IOService IOStorage IOPartitionScheme",
                b"",
                PL_SERVICE,
                false,
            );
            self.p_str(gpt2, b"IOClass", b"IOGUIDPartitionScheme");
            self.p_str(gpt2, b"Content Mask", b"GUID_partition_scheme");

            let d2s1 = self.ent_add(
                gpt2 as i32,
                b"Linux",
                b"IOMedia",
                b"IORegistryEntry IOService IOStorage",
                b"1",
                PL_SERVICE,
                false,
            );
            self.disk_media(
                d2s1,
                b"disk2s1",
                2,
                7,
                lsize,
                b"0FC63DAF-8483-4772-8E79-3D69D8477DE4",
                false,
                true,
            );
            self.p_bool(d2s1, b"Writable", lwritable);
            self.p_num(d2s1, b"Partition ID", 1, 32);
            self.p_num(d2s1, b"Base", 0, 64);
            self.p_str(d2s1, b"UUID", b"11400000-0000-4000-8000-000000000021");
        }
    }

    fn io_linux_bridge(&mut self, plat: usize, ncpu: u64, mem_fallback: u64) {
        let br = self.ent_add(
            plat as i32,
            b"TahoeLinuxHostBridge",
            b"TahoeLinuxHostBridge",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE,
            false,
        );
        self.p_str(br, b"IOClass", b"TahoeLinuxHostBridge");
        self.p_str(br, b"TahoeBridgeVersion", b"1.0");

        let mut krel = [0u8; 128];
        if let Some(n) = rd_sys(c"/proc/sys/kernel/osrelease", &mut krel) {
            self.p_str(br, b"LinuxKernelRelease", &krel[..n]);
        }
        let mut hname = [0u8; 128];
        if let Some(n) = rd_sys(c"/proc/sys/kernel/hostname", &mut hname) {
            self.p_str(br, b"LinuxHostname", &hname[..n]);
        }
        let mut osrel = [0u8; 2048];
        if let Some(n) = rd_file_all(c"/etc/os-release", &mut osrel) {
            if let Some(dname) = parsear_os_release_nombre(&osrel[..n]) {
                self.p_str(br, b"LinuxDistro", dname);
            }
        }
        self.p_num(br, b"LinuxCPUCount", ncpu, 32);

        let mut mem_tot = mem_fallback;
        let mut mem_avail = 0u64;
        let mut minfo = [0u8; 4096];
        if let Some(n) = rd_file_all(c"/proc/meminfo", &mut minfo) {
            if let Some(t) = parsear_meminfo_bytes(&minfo[..n], b"MemTotal:") {
                mem_tot = t;
            }
            if let Some(a) = parsear_meminfo_bytes(&minfo[..n], b"MemAvailable:") {
                mem_avail = a;
            }
        }
        self.p_num(br, b"LinuxMemTotalBytes", mem_tot, 64);
        self.p_num(br, b"LinuxMemAvailableBytes", mem_avail, 64);

        let lmode = crate::fs_ffi::linux_root_mode();
        let mode_s: &[u8] = match lmode {
            LinuxRootMode::Off => b"off",
            LinuxRootMode::Ro => b"ro",
            LinuxRootMode::Rw => b"rw",
        };
        self.p_str(br, b"LinuxRootMode", mode_s);
        if lmode != LinuxRootMode::Off {
            self.p_str(br, b"LinuxRootMount", LINUX_MOUNT_GUEST);
            self.p_str(br, b"LinuxRootBSDName", b"disk2s1");
        } else {
            self.p_str(br, b"LinuxRootMount", b"disabled");
        }
        if let Some((rtot, rused)) = statfs_root(c"/".as_ptr()) {
            self.p_num(br, b"LinuxRootTotalBytes", rtot, 64);
            self.p_num(br, b"LinuxRootUsedBytes", rused, 64);
        }

        // Dispositivos de bloque reales visibles en `/sys/block`.
        let bdevs = v_new(V_ARRAY);
        // SAFETY: literal C estático NUL-terminado.
        let bfd = unsafe { open(c"/sys/block".as_ptr(), O_RDONLY | O_DIRECTORY | O_CLOEXEC) };
        if bfd >= 0 {
            let mut dbuf = [0u8; 2048];
            let mut cnt = 0usize;
            loop {
                // SAFETY: `bfd` abierto y `dbuf` escribible.
                let n = unsafe { syscall(SYS_GETDENTS64, bfd as c_long, dbuf.as_mut_ptr(), dbuf.len()) };
                if n <= 0 {
                    break;
                }
                let mut pos = 0usize;
                let tot = n as usize;
                while pos + 19 <= tot && cnt < 32 {
                    let rl = u16::from_ne_bytes([dbuf[pos + 16], dbuf[pos + 17]]) as usize;
                    if rl < 19 || pos + rl > tot {
                        break;
                    }
                    let nm = cstr_bytes(&dbuf[pos + 19..pos + rl]);
                    pos += rl;
                    if es_bloque_linux_visible(nm) {
                        // SAFETY: `bdevs` recién creado y válido.
                        unsafe { v_add(bdevs, None, v_str(nm)) };
                        cnt += 1;
                    }
                }
            }
            // SAFETY: cierra `bfd`.
            unsafe { close(bfd) };
        }
        self.p_val(br, b"LinuxBlockDevices", bdevs);
    }

    fn io_nvram_boot(&self, opt: usize) {
        let file = b"\\System\\Library\\CoreServices\\boot.efi\0";
        let mut dp = [0u8; 256];
        let mut n = 0usize;
        dp[n..n + 4].copy_from_slice(&[4, 1, 42, 0]);
        n += 4;
        let part = 1u32;
        let start = 0u64;
        let len = self.disk_size / 512;
        dp[n..n + 4].copy_from_slice(&part.to_le_bytes());
        n += 4;
        dp[n..n + 8].copy_from_slice(&start.to_le_bytes());
        n += 8;
        dp[n..n + 8].copy_from_slice(&len.to_le_bytes());
        n += 8;
        let guid = efi_guid(b"B0070000-0000-4000-8000-0000000000D1").unwrap_or([0; 16]);
        dp[n..n + 16].copy_from_slice(&guid);
        n += 16;
        dp[n] = 2;
        dp[n + 1] = 2;
        n += 2;
        let fl = 4 + file.len() * 2;
        dp[n..n + 4].copy_from_slice(&[4, 4, (fl & 0xff) as u8, (fl >> 8) as u8]);
        n += 4;
        for &b in file {
            dp[n] = b;
            dp[n + 1] = 0;
            n += 2;
        }
        dp[n..n + 4].copy_from_slice(&[0x7f, 0xff, 4, 0]);
        n += 4;

        let mut lo = [0u8; 512];
        let mut m = 0usize;
        lo[m..m + 4].copy_from_slice(&1u32.to_le_bytes());
        m += 4;
        lo[m..m + 2].copy_from_slice(&(n as u16).to_le_bytes());
        m += 2;
        for &b in b"Mac OS X\0" {
            lo[m] = b;
            lo[m + 1] = 0;
            m += 2;
        }
        lo[m..m + n].copy_from_slice(&dp[..n]);
        m += n;

        let mut k1 = [0u8; 64];
        let k1l = copiar_cstr(&mut k1, &[EFI_GLOBAL_GUID, b":BootOrder"]);
        self.p_data(opt, &k1[..k1l], &[0x80, 0x00]);
        let mut k2 = [0u8; 64];
        let k2l = copiar_cstr(&mut k2, &[EFI_GLOBAL_GUID, b":Boot0080"]);
        self.p_data(opt, &k2[..k2l], &lo[..m]);
        self.p_data(opt, b"efi-boot-device-data", &dp[..n]);

        let mut xml = [0u8; 1024];
        let xl = copiar_cstr(
            &mut xml,
            &[
                b"<array><dict><key>IOMatch</key><dict><key>IOProviderClass</key><string>IOMedia</string><key>IOPropertyMatch</key><dict><key>UUID</key><string>",
                BOOT_VOLUME_UUID,
                b"</string></dict></dict><key>BLLastBSDName</key><string>disk1s1</string></dict><dict><key>IOEFIDevicePathType</key><string>MediaFilePath</string><key>Path</key><string>",
                &file[..file.len() - 1],
                b"</string></dict></array>",
            ],
        );
        self.p_str(opt, b"efi-boot-device", &xml[..xl]);
    }

    fn fb_props(&self, fb: usize) {
        self.p_num(fb, b"IOFBMemorySize", u64::from(FB_VRAM), 32);
        self.p_num(fb, b"IOFBCurrentPixelCount", u64::from(FB_W + 160) * u64::from(FB_H + 23), 64);
        self.p_num(fb, b"IOFBCurrentPixelClock", 71_000_000, 64);
        self.p_num(fb, b"IOFramebufferOpenGLIndex", 0, 32);
        self.p_num(fb, b"IOFBGammaWidth", 8, 32);
        self.p_num(fb, b"IOFBGammaCount", 256, 32);
        self.p_num(fb, b"IOFBGammaHeaderSize", 0, 32);
        self.p_bool(fb, b"IOFBNeedsRefresh", false);
        self.p_num(fb, b"IOFBWaitCursorFrames", 0, 32);
        self.p_num(fb, b"IOFBWaitCursorPeriod", 33_333_333, 32);
    }

    fn display_props(&self, d: usize) {
        let e = edid_make();
        self.p_data(d, b"IODisplayEDID", &e);
        self.p_num(d, b"DisplayVendorID", 0x5028, 32);
        self.p_num(d, b"DisplayProductID", 0x1280, 32);
        self.p_num(d, b"DisplaySerialNumber", 0, 32);
        self.p_str(
            d,
            b"IODisplayPrefsKey",
            b"IOService:/AppleACPIPlatformExpert/PCI0/IGPU@20000/IONDRVFramebuffer@0/display0/AppleDisplay-5028-1280",
        );
        self.p_num(d, b"IODisplayConnectFlags", 0, 32);
    }

    fn io_init(&mut self) {
        if self.inited {
            return;
        }
        self.inited = true;

        let mut gv = [0u8; 32];
        let mut gd = [0u8; 32];
        copiar_cstr(&mut gv, &[b"0x8086"]);
        copiar_cstr(&mut gd, &[b"0x0a16"]);
        let _ = rd_sys(c"/sys/class/drm/card0/device/vendor", &mut gv);
        let _ = rd_sys(c"/sys/class/drm/card0/device/device", &mut gd);
        let (vendor, device) = getenv_bytes(c"TAHOE_GPU")
            .and_then(parsear_gpu_env)
            .unwrap_or_else(|| {
                (parsear_u64_auto(cstr_bytes(&gv)) as u32, parsear_u64_auto(cstr_bytes(&gd)) as u32)
            });

        // SAFETY: `sysconf` sobre constantes válidas Linux.
        let ncpu = unsafe { sysconf(SC_NPROCESSORS_ONLN) }.max(1) as u64;
        // SAFETY: `sysconf` sobre constantes válidas Linux.
        let mem = (unsafe { sysconf(SC_PHYS_PAGES) }.max(0) as u64)
            .saturating_mul(unsafe { sysconf(SC_PAGESIZE) }.max(4096) as u64);

        let root = self.ent_add(
            -1,
            b"Root",
            b"IORegistryEntry",
            b"",
            b"",
            PL_SERVICE | PL_DT | PL_POWER,
            false,
        );
        self.p_str(root, b"IORegistryPlanes", b"IOService");
        self.p_num(root, b"OSKernelCPUType", 0x0100_0007, 32);
        self.p_num(root, b"OSKernelCPUSubtype", 3, 32);
        self.p_str(
            root,
            b"IOKitBuildVersion",
            b"Darwin Kernel Version 25.6.0: tahoe-run; root:xnu-12377.121.6~1/RELEASE_X86_64",
        );
        let mut os_build = [0u8; 40];
        let os_build_len = crate::sysctl_ffi::os_build_version_en(&mut os_build);
        self.p_str(root, b"OS Build Version", &os_build[..os_build_len]);

        // SAFETY: `smbios` y `smbios_target` devuelven cadenas C estáticas o válidas.
        let modelo = unsafe { CStr::from_ptr(smbios(c"modelo".as_ptr(), c"MacBookPro16,1".as_ptr())) }.to_bytes();
        // SAFETY: idem.
        let serie = unsafe { CStr::from_ptr(smbios(c"serie".as_ptr(), c"C02TAHOE0001".as_ptr())) }.to_bytes();
        // SAFETY: idem.
        let uuidp = unsafe {
            CStr::from_ptr(smbios(c"uuid".as_ptr(), c"00000000-0000-1000-8000-000000000001".as_ptr()))
        }
        .to_bytes();
        // SAFETY: idem.
        let placa = unsafe { CStr::from_ptr(smbios(c"placa".as_ptr(), c"Mac-E1008331FDC96864".as_ptr())) }.to_bytes();
        // SAFETY: idem.
        let target0 = unsafe { CStr::from_ptr(smbios_target(0)) }.to_bytes();

        let plat = self.ent_add(
            root as i32,
            modelo,
            b"IOPlatformExpertDevice",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE | PL_DT,
            true,
        );
        self.p_cstr(plat, b"name", b"/");
        self.p_cstr(plat, b"model", modelo);
        let mut cp = SBuf::new();
        cp.put(modelo);
        cp.put(&[0]);
        cp.put(target0);
        cp.put(&[0]);
        cp.put(b"AppleACPI\0");
        self.p_data(plat, b"compatible", cp.as_slice());
        self.p_cstr(plat, b"manufacturer", b"Apple Inc.");
        self.p_cstr(plat, b"board-id", placa);
        self.p_cstr(plat, b"product-name", modelo);
        self.p_cstr(plat, b"target-type", target0);
        self.p_cstr(plat, b"device_type", b"bridge");
        self.p_str(plat, b"IOPlatformUUID", uuidp);
        self.p_str(plat, b"IOPlatformSerialNumber", serie);
        self.p_str(plat, b"serial-number-string", serie);
        self.p_str(plat, b"IOPlatformSystemSleepPolicy", b"none");
        self.p_str(plat, b"IOBusyInterest", b"IOCommand is not serializable");
        self.p_bool(plat, b"IOKitDiagnostics", false);
        self.p_u32(plat, b"clock-frequency", 0);
        self.p_u32(plat, b"#address-cells", 2);
        self.p_u32(plat, b"#size-cells", 2);
        self.p_str(plat, b"IOPolledInterface", b"none");

        let acpi = self.ent_add(
            plat as i32,
            b"AppleACPIPlatformExpert",
            b"AppleACPIPlatformExpert",
            b"IORegistryEntry IOService IOPlatformExpert",
            b"",
            PL_SERVICE,
            true,
        );
        self.p_str(acpi, b"IOClass", b"AppleACPIPlatformExpert");
        let pm = self.ent_add(
            acpi as i32,
            b"IOPMrootDomain",
            b"IOPMrootDomain",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE | PL_POWER,
            true,
        );
        let pconn = self.ent_add(
            root as i32,
            b"IOPowerConnection",
            b"IOPowerConnection",
            b"IORegistryEntry IOService",
            b"",
            PL_POWER,
            false,
        );
        self.e[pm].pparent = pconn as i32;
        self.p_str(pm, b"IOClass", b"IOPMrootDomain");

        let res = self.ent_add(
            root as i32,
            b"IOResources",
            b"IOResources",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE,
            false,
        );
        self.p_str(res, b"IOClass", b"IOResources");

        let lifs = self.ent_add(
            res as i32,
            b"com_apple_filesystems_lifs",
            b"com_apple_filesystems_lifs",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE,
            true,
        );
        self.p_str(lifs, b"IOClass", b"com_apple_filesystems_lifs");
        self.p_str(lifs, b"CFBundleIdentifier", b"com.apple.filesystems.lifs");
        self.p_str(lifs, b"IOMatchCategory", b"com_apple_filesystems_lifs");
        self.p_str(lifs, b"IOProviderClass", b"IOResources");
        self.p_str(lifs, b"IOUserClientClass", b"AppleLIFSUserClient");

        let hdix = self.ent_add(
            res as i32,
            b"IOHDIXController",
            b"IOHDIXController",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE,
            true,
        );
        self.p_str(hdix, b"IOClass", b"IOHDIXController");
        self.p_str(hdix, b"CFBundleIdentifier", b"com.apple.driver.DiskImages");
        self.p_str(hdix, b"IOMatchCategory", b"IOHDIXController");
        self.p_str(hdix, b"IOProviderClass", b"IOResources");
        self.p_str(hdix, b"IOResourceMatch", b"IOKit");
        self.p_str(hdix, b"revision", b"683.160.3");

        let di2 = self.ent_add(
            res as i32,
            b"AppleDiskImagesController",
            b"AppleDiskImagesController",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE,
            true,
        );
        self.p_str(di2, b"IOClass", b"AppleDiskImagesController");
        self.p_str(di2, b"CFBundleIdentifier", b"com.apple.driver.AppleDiskImages2");
        self.p_str(di2, b"IOMatchCategory", b"AppleDiskImageDevice");
        self.p_str(di2, b"IOProviderClass", b"IOResources");
        self.p_str(di2, b"IOResourceMatch", b"IOKit");
        self.p_str(di2, b"IOUserClientClass", b"DIDeviceCreatorUserClient");

        let gw = self.ent_add(
            res as i32,
            b"AppleGPUWrangler",
            b"AppleGPUWrangler",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE,
            true,
        );
        self.p_str(gw, b"IOClass", b"AppleGPUWrangler");
        self.p_str(gw, b"CFBundleIdentifier", b"com.apple.AppleGPUWrangler");
        self.p_str(gw, b"IOMatchCategory", b"AppleGPUWrangler");
        self.p_str(gw, b"IOProviderClass", b"IOResources");
        self.p_str(gw, b"IOUserClientClass", b"AppleGPUWranglerUserClient");

        let wd = self.ent_add(
            res as i32,
            b"IOWatchdog",
            b"IOWatchdog",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE,
            true,
        );
        self.p_str(wd, b"IOClass", b"IOWatchdog");
        self.p_str(wd, b"CFBundleIdentifier", b"com.apple.driver.watchdog");
        self.p_str(wd, b"IOMatchCategory", b"IOWatchdog");
        self.p_str(wd, b"IOProviderClass", b"IOResources");
        self.p_str(wd, b"IOUserClientClass", b"IOWatchdogUserClient");

        let esd = self.ent_add(
            res as i32,
            b"EndpointSecurityDriver",
            b"EndpointSecurityDriver",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE,
            true,
        );
        self.p_str(esd, b"IOClass", b"EndpointSecurityDriver");
        self.p_str(esd, b"CFBundleIdentifier", b"com.apple.iokit.EndpointSecurity");
        self.p_str(esd, b"IOMatchCategory", b"EndpointSecurityDriver");
        self.p_str(esd, b"IOProviderClass", b"IOResources");
        self.p_str(esd, b"IOUserClientClass", b"EndpointSecurityDriverClient");

        let sroot = self.ent_add(
            res as i32,
            b"IOSurfaceRoot",
            b"IOSurfaceRoot",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE,
            true,
        );
        self.p_str(sroot, b"IOClass", b"IOSurfaceRoot");
        self.p_str(sroot, b"CFBundleIdentifier", b"com.apple.iokit.IOSurface");
        self.p_str(sroot, b"IOMatchCategory", b"IOSurfaceRoot");
        self.p_str(sroot, b"IOProviderClass", b"IOResources");
        self.p_str(sroot, b"IOUserClientClass", b"IOSurfaceRootUserClient");

        let opt = self.ent_add(
            plat as i32,
            b"options",
            b"IODTNVRAM",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE | PL_DT,
            true,
        );
        self.p_cstr(opt, b"name", b"options");
        self.p_str(opt, b"boot-args", getenv_bytes(c"TAHOE_BOOTARGS").unwrap_or(b""));
        // SAFETY: `smbios` con valor por defecto nulo devuelve nulo o cadena C válida.
        let mlb_p = unsafe { smbios(c"mlb".as_ptr(), ptr::null()) };
        if !mlb_p.is_null() {
            // SAFETY: cadena C válida.
            let mb = unsafe { CStr::from_ptr(mlb_p) }.to_bytes();
            self.p_data(opt, b"4D1EDE05-38C7-4A6A-9CC6-4BCCA8B38C14:MLB", mb);
        }
        // SAFETY: idem.
        let rom_p = unsafe { smbios(c"rom".as_ptr(), ptr::null()) };
        if !rom_p.is_null() {
            // SAFETY: cadena C válida.
            let rb = unsafe { CStr::from_ptr(rom_p) }.to_bytes();
            if rb.len() == 12 {
                let mut r = [0u8; 6];
                for i in 0..6 {
                    r[i] = parsear_hex_par(rb[2 * i], rb[2 * i + 1]).unwrap_or(0);
                }
                self.p_data(opt, b"4D1EDE05-38C7-4A6A-9CC6-4BCCA8B38C14:ROM", &r);
            }
        }
        if getenv_bytes(c"TAHOE_DEBUG_NOREBOOT").is_some() {
            self.p_data(opt, b"ROS_SLEEP_ON_FAILURE", b"1");
        }

        let efi = self.ent_add(plat as i32, b"efi", b"IOService", b"IORegistryEntry", b"", PL_DT, false);
        self.p_cstr(efi, b"name", b"efi");
        self.p_data(efi, b"firmware-vendor", b"A\0p\0p\0l\0e\0\0\0");
        self.p_cstr(efi, b"firmware-abi", b"EFI64");
        self.p_u32(efi, b"firmware-revision", 0x0001_000a);

        let pf = self.ent_add(efi as i32, b"platform", b"IOService", b"IORegistryEntry", b"", PL_DT, false);
        self.p_cstr(pf, b"name", b"platform");
        let mut u16b = [0u8; 128];
        let mk = modelo.len().min(63);
        for k in 0..mk {
            u16b[k * 2] = modelo[k];
            u16b[k * 2 + 1] = 0;
        }
        u16b[mk * 2] = 0;
        u16b[mk * 2 + 1] = 0;
        self.p_data(pf, b"Model", &u16b[..(mk + 1) * 2]);
        let sk = serie.len().min(63);
        for k in 0..sk {
            u16b[k * 2] = serie[k];
            u16b[k * 2 + 1] = 0;
        }
        u16b[sk * 2] = 0;
        u16b[sk * 2 + 1] = 0;
        self.p_data(pf, b"SystemSerialNumber", &u16b[..(sk + 1) * 2]);
        let sid = efi_guid(uuidp).unwrap_or([0; 16]);
        self.p_data(pf, b"system-id", &sid);
        self.p_data(pf, b"FSBFrequency", &100_000_000u64.to_le_bytes());
        self.p_data(pf, b"ARTFrequency", &24_000_000u64.to_le_bytes());

        let chosen = self.ent_add(
            plat as i32,
            b"chosen",
            b"IOService",
            b"IORegistryEntry",
            b"",
            PL_SERVICE | PL_DT,
            false,
        );
        self.p_cstr(chosen, b"name", b"chosen");
        self.p_data(chosen, b"boot-uuid", b"00000000-0000-1000-8000-000000000002\0");

        let cpus = self.ent_add(plat as i32, b"cpus", b"IOService", b"IORegistryEntry", b"", PL_DT, false);
        self.p_cstr(cpus, b"name", b"cpus");
        for c in 0..ncpu.min(16) {
            let mut db = [0u8; 24];
            let mut hb = [0u8; 20];
            let mut nm = [0u8; 16];
            let nml = copiar_cstr(&mut nm, &[b"CPU", fmt_u64_dec(c, &mut db)]);
            let loc = fmt_u64_hex(c, &mut hb);
            let ci = self.ent_add(
                cpus as i32,
                &nm[..nml],
                b"IOCPU",
                b"IORegistryEntry IOService",
                loc,
                PL_DT,
                false,
            );
            self.p_cstr(ci, b"device_type", b"cpu");
            self.p_u32(ci, b"clock-frequency", 2_400_000_000);
        }

        let memory = self.ent_add(plat as i32, b"memory", b"IOService", b"IORegistryEntry", b"", PL_DT, false);
        self.p_cstr(memory, b"device_type", b"memory");
        self.p_data(memory, b"size", &mem.to_le_bytes());

        let pci = self.ent_add(
            acpi as i32,
            b"PCI0",
            b"IOPCIBridge",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE | PL_DT,
            false,
        );
        self.p_cstr(pci, b"device_type", b"pci");

        let gpu = self.ent_add(
            pci as i32,
            b"IGPU",
            b"IOPCIDevice",
            b"IORegistryEntry IOService",
            b"20000",
            PL_SERVICE | PL_DT,
            true,
        );
        self.p_u32(gpu, b"vendor-id", vendor);
        self.p_u32(gpu, b"device-id", device);
        self.p_u32(gpu, b"class-code", 0x030000);
        self.p_cstr(gpu, b"IOName", b"display");
        self.p_cstr(gpu, b"name", b"display");
        self.p_cstr(gpu, b"device_type", b"display");
        self.p_cstr(gpu, b"model", if vendor == 0x8086 { b"Intel Graphics" } else { b"GPU" });
        let mut h1 = [0u8; 20];
        let mut h2 = [0u8; 20];
        let mut compat = [0u8; 64];
        let cl = copiar_cstr(
            &mut compat,
            &[b"pci", fmt_u64_hex(u64::from(vendor), &mut h1), b",", fmt_u64_hex(u64::from(device), &mut h2)],
        );
        self.p_cstr(gpu, b"compatible", &compat[..cl]);
        self.p_str(gpu, b"IOPCIClassMatch", b"0x03000000&0xff000000");
        self.p_str(gpu, b"IOPCIMatch", &compat[..cl]);
        self.p_bool(gpu, b"IOPCIExpressLinkStatus", true);
        self.p_str(gpu, b"IOProviderClass", b"IOPCIDevice");
        self.p_u32(gpu, b"revision-id", 0x09);
        self.p_u32(gpu, b"subsystem-vendor-id", vendor);
        self.p_u32(gpu, b"subsystem-id", device);
        let mut reg = [0u8; 20];
        reg[0..4].copy_from_slice(&0x0000_1000u32.to_le_bytes());
        self.p_data(gpu, b"reg", &reg);
        self.p_str(gpu, b"pcidebug", b"0:2:0");
        self.p_cstr(gpu, b"AAPL,slot-name", b"Internal@0,2,0");
        self.p_u32(gpu, b"AAPL,ig-platform-id", 0x0a26_0006);
        self.p_num(gpu, b"IOPCIExpressCapabilities", 2, 32);
        self.p_bool(gpu, b"built-in", true);

        let accel = self.ent_add(
            gpu as i32,
            FB_CLASS,
            FB_CLASS,
            b"IORegistryEntry IOService IOFramebuffer",
            b"0",
            PL_SERVICE,
            true,
        );
        self.p_str(accel, b"IOClass", FB_CLASS);
        self.p_str(accel, b"IOProviderClass", b"IOPCIDevice");
        self.fb_props(accel);

        if getenv_bytes(c"TAHOE_METAL").is_some() {
            let ta = self.ent_add(
                gpu as i32,
                b"TahoeAccelerator",
                b"TahoeAccelerator",
                b"IORegistryEntry IOService IOAccelerator TahoeAccelerator",
                b"",
                PL_SERVICE,
                true,
            );
            self.p_str(ta, b"IOClass", b"TahoeAccelerator");
            self.p_str(ta, b"IOProviderClass", b"IOPCIDevice");
            self.p_str(ta, b"IOMatchCategory", b"IOAccelerator");
            self.p_str(ta, b"MetalPluginName", b"TahoeMetal");
            self.p_str(ta, b"MetalPluginClassName", b"TahoeMTLDevice");
            self.p_str(ta, b"model", b"Tahoe GPU (Vulkan)");
            self.p_num(ta, b"IOAccelIndex", 0, 32);
            self.p_num(ta, b"IOAccelRevision", 2, 32);
            let sock = getenv_bytes(c"TAHOE_GPU_SOCK").unwrap_or(b"/dev/shm/tahoe-gpu.sock");
            self.p_str(ta, b"TahoeGPUSocket", sock);
            let owner = getenv_bytes(c"TAHOE_PORTS_OWNER").unwrap_or(b"x");
            let mut sp = [0u8; 200];
            let spl = copiar_cstr(&mut sp, &[b"/dev/shm/tahoe-surf-%u-", owner]);
            self.p_str(ta, b"TahoeSurfacePath", &sp[..spl]);
        }

        let dcon = self.ent_add(
            accel as i32,
            b"display0",
            b"IODisplayConnect",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE,
            false,
        );
        self.p_str(dcon, b"IOClass", b"IODisplayConnect");
        let disp = self.ent_add(
            dcon as i32,
            b"AppleDisplay",
            b"IODisplay",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE,
            true,
        );
        self.p_str(disp, b"IOClass", b"AppleDisplay");
        self.display_props(disp);

        let wr = self.ent_add(
            res as i32,
            b"IODisplayWrangler",
            b"IODisplayWrangler",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE,
            true,
        );
        self.p_str(wr, b"IOClass", b"IODisplayWrangler");
        self.p_str(wr, b"IOProviderClass", b"IOResources");
        let pmd = v_new(V_DICT);
        // SAFETY: `pmd` válido.
        unsafe {
            v_set(pmd, b"CurrentPowerState", v_num(4, 32));
            v_set(pmd, b"MaxPowerState", v_num(4, 32));
            v_set(pmd, b"DevicePowerState", v_num(4, 32));
            v_set(pmd, b"DesiredPowerState", v_num(4, 32));
        }
        self.p_val(wr, b"IOPowerManagement", pmd);

        let hid = self.ent_add(
            res as i32,
            b"IOHIDSystem",
            b"IOHIDSystem",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE,
            true,
        );
        self.p_str(hid, b"IOClass", b"IOHIDSystem");
        let hp = v_new(V_DICT);
        let hpv: [(&[u8], u64, i32); 17] = [
            (b"HIDClickTime", 500_000_000, 64),
            (b"HIDKeyRepeat", 83_333_333, 64),
            (b"HIDInitialKeyRepeat", 500_000_000, 64),
            (b"HIDPointerAcceleration", 45056, 32),
            (b"HIDMouseAcceleration", 45056, 32),
            (b"HIDTrackpadAcceleration", 45056, 32),
            (b"HIDScrollAcceleration", 20480, 32),
            (b"HIDF12EjectDelay", 250_000_000, 64),
            (b"HIDSlowKeysDelay", 0, 32),
            (b"HIDStickyKeysDisabled", 0, 32),
            (b"HIDStickyKeysOn", 0, 32),
            (b"HIDStickyKeysShiftToggles", 0, 32),
            (b"HIDMouseKeysOptionToggles", 0, 32),
            (b"HIDWaitCursorFrameInterval", 16_666_667, 32),
            (b"HIDPointerButtonMode", 2, 32),
            (b"HIDScrollZoomModifierMask", 0, 32),
            (b"HIDDefaultParameters", 1, 32),
        ];
        // SAFETY: `hp` y `cs` son diccionarios recién creados.
        unsafe {
            for (k, v, bits) in hpv {
                v_add(hp, Some(k), v_num(v, bits));
            }
            let cs = v_new(V_DICT);
            v_add(cs, Some(b"x"), v_num(4, 32));
            v_add(cs, Some(b"y"), v_num(4, 32));
            v_add(hp, Some(b"HIDClickSpace"), cs);
            v_add(hp, Some(b"HIDKeyboardModifierMappingPairs"), v_new(V_ARRAY));
        }
        self.p_val(hid, b"HIDParameters", hp);

        let kbd = self.ent_add(
            acpi as i32,
            b"AppleACPIPS2Keyboard",
            b"IOHIDDevice",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE,
            false,
        );
        self.p_num(kbd, b"PrimaryUsagePage", 1, 32);
        self.p_num(kbd, b"PrimaryUsage", 6, 32);
        self.p_num(kbd, b"DeviceUsagePage", 1, 32);
        self.p_num(kbd, b"DeviceUsage", 6, 32);
        self.p_str(kbd, b"Product", b"Apple Internal Keyboard / Trackpad");
        self.p_num(kbd, b"VendorID", 0x5ac, 32);
        self.p_num(kbd, b"ProductID", 0x27e, 32);
        self.p_str(kbd, b"Transport", b"USB");

        let mouse = self.ent_add(
            acpi as i32,
            b"AppleACPIPS2Mouse",
            b"IOHIDDevice",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE,
            false,
        );
        self.p_num(mouse, b"PrimaryUsagePage", 1, 32);
        self.p_num(mouse, b"PrimaryUsage", 2, 32);
        self.p_num(mouse, b"DeviceUsagePage", 1, 32);
        self.p_num(mouse, b"DeviceUsage", 2, 32);
        self.p_str(mouse, b"Product", b"Apple Internal Keyboard / Trackpad");
        self.p_num(mouse, b"VendorID", 0x5ac, 32);
        self.p_num(mouse, b"ProductID", 0x27e, 32);
        self.p_str(mouse, b"Transport", b"USB");

        for k in 0..2usize {
            let dev = if k != 0 { mouse } else { kbd };
            let u = if k != 0 { 2u64 } else { 6u64 };
            let ev = self.ent_add(
                dev as i32,
                b"IOHIDEventDriver",
                b"IOHIDEventDriver",
                b"IORegistryEntry IOService IOHIDEventService IOHIDEventDriver",
                b"",
                PL_SERVICE,
                true,
            );
            self.p_str(ev, b"IOClass", b"IOHIDEventDriver");
            self.p_str(ev, b"IOProviderClass", b"IOHIDInterface");
            self.p_str(ev, b"IOUserClientClass", b"IOHIDEventServiceUserClient");
            self.p_bool(ev, b"HIDServiceSupport", true);
            self.p_num(ev, b"PrimaryUsagePage", 1, 32);
            self.p_num(ev, b"PrimaryUsage", u, 32);
            let pairs = v_new(V_ARRAY);
            let pr = v_new(V_DICT);
            // SAFETY: `pr` y `pairs` válidos.
            unsafe {
                v_add(pr, Some(b"DeviceUsagePage"), v_num(1, 32));
                v_add(pr, Some(b"DeviceUsage"), v_num(u, 32));
                v_add(pairs, None, pr);
            }
            self.p_val(ev, b"DeviceUsagePairs", pairs);
            self.p_str(ev, b"Product", if k != 0 { b"tahoe-view Mouse" } else { b"tahoe-view Keyboard" });
            self.p_str(ev, b"Manufacturer", b"tahoe-run");
            self.p_num(ev, b"VendorID", 0x5ac, 32);
            self.p_num(ev, b"ProductID", 0x27e, 32);
            self.p_str(ev, b"Transport", b"USB");
            self.p_num(ev, b"LocationID", 0x1410_0000 + k as u64, 32);
            self.p_num(ev, b"CountryCode", 0, 32);
            let mut hq = HIDQ_LOCK.bloquear();
            hq.q[k].ent = ev as i32;
            hq.q[k].sender_id = self.e[ev].id;
        }

        let (bat_info, bat_real) = leer_bateria_linux();
        let batt = self.ent_add(
            acpi as i32,
            b"AppleSmartBattery",
            b"AppleSmartBattery",
            b"IORegistryEntry IOService IOPMPowerSource",
            b"",
            PL_SERVICE,
            true,
        );
        self.p_bool(batt, b"ExternalConnected", bat_info.externa);
        self.p_bool(batt, b"IsCharging", bat_info.cargando);
        self.p_bool(batt, b"FullyCharged", bat_info.llena);
        self.p_bool(batt, b"BatteryInstalled", true);
        self.p_num(batt, b"CurrentCapacity", u64::from(bat_info.capacidad), 32);
        self.p_num(batt, b"MaxCapacity", 100, 32);
        self.p_num(batt, b"CycleCount", u64::from(bat_info.ciclos), 32);
        self.p_str(
            batt,
            b"TahoePowerSource",
            if bat_real { b"linux-sysfs" } else { b"virtual-ac" },
        );

        let keys = self.ent_add(
            res as i32,
            b"AppleKeyStore",
            b"AppleKeyStore",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE,
            true,
        );
        self.p_str(keys, b"IOClass", b"AppleKeyStore");

        let smc = self.ent_add(
            acpi as i32,
            b"AppleSMC",
            b"AppleSMC",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE,
            true,
        );
        self.p_str(smc, b"IOClass", b"AppleSMC");

        self.io_disks(pci);
        self.io_network(res, pci);
        self.io_linux_bridge(plat, ncpu, mem);
        self.io_nvram_boot(opt);

        let cred = self.ent_add(
            res as i32,
            b"AppleCredentialManager",
            b"AppleCredentialManager",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE,
            true,
        );
        self.p_str(cred, b"IOClass", b"AppleCredentialManager");

        let usbc = self.ent_add(
            pci as i32,
            b"XHC1",
            b"IOPCIDevice",
            b"IORegistryEntry IOService",
            b"140000",
            PL_SERVICE | PL_DT,
            false,
        );
        self.p_cstr(usbc, b"name", b"XHC1");
        self.p_u32(usbc, b"class-code", 0x0c0330);
    }

    fn io_network(&mut self, res: usize, pci: usize) {
        let mut mac = [0x02u8, 0x00, 0x00, 0x00, 0x00, 0x01];
        let (_idx, en0_mac, has_mac) = crate::sysctl_ffi::en0_info();
        if has_mac {
            mac = en0_mac;
        } else {
            for cand in [
                c"/sys/class/net/eth0/address",
                c"/sys/class/net/enp0s3/address",
                c"/sys/class/net/enp0s25/address",
                c"/sys/class/net/wlan0/address",
            ] {
                let mut b = [0u8; 64];
                if let Some(n) = rd_file_all(cand, &mut b) {
                    if let Some(m) = crate::iokit_linux::parsear_mac_linux(&b[..n]) {
                        mac = m;
                        break;
                    }
                }
            }
        }
        let nstack = self.ent_add(
            res as i32,
            b"IONetworkStack",
            b"IONetworkStack",
            b"IORegistryEntry IOService",
            b"",
            PL_SERVICE,
            true,
        );
        self.p_str(nstack, b"IOClass", b"IONetworkStack");

        let nic_pci = self.ent_add(
            pci as i32,
            b"GIGE",
            b"IOPCIDevice",
            b"IORegistryEntry IOService",
            b"190000",
            PL_SERVICE | PL_DT,
            false,
        );
        self.p_cstr(nic_pci, b"name", b"ethernet");
        self.p_u32(nic_pci, b"class-code", 0x020000);
        self.p_data(nic_pci, b"built-in", &[1u8]);

        let ctrl = self.ent_add(
            nic_pci as i32,
            b"TahoeEthernetController",
            b"IOEthernetController",
            b"IORegistryEntry IOService IONetworkController",
            b"",
            PL_SERVICE,
            true,
        );
        self.p_str(ctrl, b"IOClass", b"IOEthernetController");
        self.p_data(ctrl, b"IOMACAddress", &mac);
        self.p_bool(ctrl, b"IOBuiltin", true);
        self.p_bool(ctrl, b"IOLinkStatus", true);

        let iface = self.ent_add(
            ctrl as i32,
            b"en0",
            b"IOEthernetInterface",
            b"IORegistryEntry IOService IONetworkInterface",
            b"",
            PL_SERVICE,
            true,
        );
        self.p_str(iface, b"IOClass", b"IOEthernetInterface");
        self.p_str(iface, b"BSD Name", b"en0");
        self.p_str(iface, b"IOInterfaceNamePrefix", b"en");
        self.p_num(iface, b"IOInterfaceUnit", 0, 32);
        self.p_num(iface, b"IOInterfaceType", 6, 32);
        self.p_num(iface, b"IOMediaAddressLength", 6, 32);
        self.p_num(iface, b"IOMaxTransferUnit", 1500, 32);
        self.p_bool(iface, b"IOPrimaryInterface", true);
        self.p_bool(iface, b"IOBuiltin", true);
        self.p_data(iface, b"IOMACAddress", &mac);
    }

    fn ent_in(&self, i: usize, plane: u32) -> bool {
        (self.e[i].planes & plane) != 0
    }

    fn ent_parent(&self, i: usize, plane: u32) -> i32 {
        if plane == PL_POWER && self.e[i].pparent != -2 {
            return self.e[i].pparent;
        }
        let mut p = self.e[i].parent;
        while p >= 0 && !self.ent_in(p as usize, plane) {
            p = self.e[p as usize].parent;
        }
        p
    }

    fn ent_conforms(&self, i: usize, cls: &[u8]) -> bool {
        ent_conforms_str(self.e[i].cls_bytes(), self.e[i].supers_bytes(), cls)
    }

    fn ent_name_in_plane(&self, i: usize, plane: u32) -> &[u8] {
        if plane == PL_DT && self.e[i].parent == -1 {
            return b"Root";
        }
        if plane == PL_DT {
            // SAFETY: `props` es válido bajo `IO_LOCK`.
            let n = unsafe { v_get(self.e[i].props, b"name") };
            if !n.is_null() {
                // SAFETY: `n` no nulo.
                unsafe {
                    if (*n).t == V_DATA && !(*n).s.is_null() {
                        return cstr_bytes(v_str_slice(n));
                    }
                }
            }
        }
        self.e[i].name_bytes()
    }

    fn ent_path(&self, i: usize, plane: u32, out: &mut [u8]) -> usize {
        let top = if plane == PL_DT { 1i32 } else { 0i32 };
        let mut pos = copiar_cstr(out, &[if plane == PL_DT { b"IODeviceTree:" } else { b"IOService:" }]);
        let mut chain = [0usize; 32];
        let mut k = 0usize;
        let mut c = i as i32;
        while c >= 0 && c != top && k < 32 {
            chain[k] = c as usize;
            k += 1;
            c = self.ent_parent(c as usize, plane);
        }
        if k == 0 {
            pos += copiar_cstr(&mut out[pos..], &[b"/"]);
            return pos;
        }
        for j in (0..k).rev() {
            let idx = chain[j];
            let nm = self.ent_name_in_plane(idx, plane);
            let loc = self.e[idx].loc_bytes();
            if loc.is_empty() {
                pos += copiar_cstr(&mut out[pos..], &[b"/", nm]);
            } else {
                pos += copiar_cstr(&mut out[pos..], &[b"/", nm, b"@", loc]);
            }
        }
        pos
    }

    fn ent_child_match(&self, parent: i32, plane: u32, comp: &[u8]) -> i32 {
        for i in 0..self.ne {
            if !self.ent_in(i, plane) || self.ent_parent(i, plane) != parent {
                continue;
            }
            let nm = self.ent_name_in_plane(i, plane);
            let loc = self.e[i].loc_bytes();
            let mut full = [0u8; 96];
            let fl = if loc.is_empty() {
                copiar_cstr(&mut full, &[nm])
            } else {
                copiar_cstr(&mut full, &[nm, b"@", loc])
            };
            if &full[..fl] == comp || nm == comp {
                return i as i32;
            }
        }
        -1
    }

    fn ent_from_path(&mut self, path: &[u8]) -> i32 {
        self.io_init();
        let (plane, rest) = if let Some(colon) = path.iter().position(|&b| b == b':') {
            let pl = plane_of_bytes(&path[..colon]);
            if pl == 0 {
                return -1;
            }
            (pl, &path[colon + 1..])
        } else {
            (PL_SERVICE, path)
        };
        let mut cur = if plane == PL_DT { 1i32 } else { 0i32 };
        for comp in rest.split(|&b| b == b'/') {
            if comp.is_empty() {
                continue;
            }
            let nx = self.ent_child_match(cur, plane, comp);
            if nx < 0 {
                return -1;
            }
            cur = nx;
        }
        cur
    }

    fn ent_by_name_cls(&self, name: &[u8], cls: &[u8]) -> i32 {
        for i in 0..self.ne {
            if self.e[i].name_bytes() == name && self.e[i].cls_bytes() == cls {
                return i as i32;
            }
        }
        -1
    }

    fn obj_idx_by_port(&self, p: u32) -> Option<usize> {
        (0..self.no).find(|&i| self.o[i].port == p)
    }

    fn obj_new(&mut self, kind: i32) -> Option<usize> {
        if self.no == IO_MAXOBJ {
            return None;
        }
        let idx = self.no;
        self.no += 1;
        let mut o = IoObj::empty();
        // SAFETY: `alloc_port` devuelve un nombre de puerto único.
        o.port = unsafe { alloc_port() };
        o.kind = kind;
        self.o[idx] = o;
        Some(idx)
    }

    fn ent_handle(&mut self, i: usize) -> u32 {
        if self.ent_port[i] == 0 {
            let Some(idx) = self.obj_new(K_ENTRY) else {
                return 0;
            };
            self.o[idx].ent = i as i32;
            self.ent_port[i] = self.o[idx].port;
        }
        self.ent_port[i]
    }

    fn obj_ent(&self, port: u32) -> i32 {
        let Some(idx) = self.obj_idx_by_port(port) else {
            return -1;
        };
        let o = &self.o[idx];
        if (o.kind == K_ENTRY || o.kind == K_CONNECT) && o.ent >= 0 {
            o.ent
        } else {
            -1
        }
    }

    fn name_matches(&self, i: usize, want: &[u8]) -> bool {
        if self.e[i].name_bytes() == want {
            return true;
        }
        // SAFETY: `props` es válido bajo `IO_LOCK`.
        unsafe {
            let n = v_get(self.e[i].props, b"IOName");
            if !n.is_null() && (*n).t == V_STR && v_str_slice(n) == want {
                return true;
            }
            let n = v_get(self.e[i].props, b"name");
            if !n.is_null() && (*n).t == V_DATA && cstr_bytes(v_str_slice(n)) == want {
                return true;
            }
            let n = v_get(self.e[i].props, b"compatible");
            if !n.is_null() && (*n).t == V_DATA {
                let bytes = v_str_slice(n);
                let mut o = 0usize;
                while o < bytes.len() {
                    let s = cstr_bytes(&bytes[o..]);
                    if s == want {
                        return true;
                    }
                    o += s.len() + 1;
                }
            }
        }
        false
    }

    fn match_one(&mut self, i: usize, key: &[u8], v: *const Val) -> bool {
        if v.is_null() {
            return false;
        }
        // SAFETY: `v` válido.
        unsafe {
            if key == b"IOProviderClass" {
                return (*v).t == V_STR && self.ent_conforms(i, v_str_slice(v));
            }
            if key == b"IORegistryEntryID" {
                return (*v).t == V_NUM && self.e[i].id == (*v).n;
            }
            if key == b"IONameMatch" {
                if (*v).t == V_STR {
                    return self.name_matches(i, v_str_slice(v));
                }
                if (*v).t == V_ARRAY {
                    for k in 0..(*v).cnt {
                        let kid = *(*v).kid.add(k);
                        if !kid.is_null() && (*kid).t == V_STR && self.name_matches(i, v_str_slice(kid)) {
                            return true;
                        }
                    }
                    return false;
                }
                return false;
            }
            if key == b"IOPropertyMatch" {
                if (*v).t != V_DICT {
                    return true;
                }
                for k in 0..(*v).cnt {
                    let pk = v_key_slice(v, k);
                    if !v_equal(v_get(self.e[i].props, pk), *(*v).kid.add(k)) {
                        return false;
                    }
                }
                return true;
            }
            if key == b"IOResourceMatch" {
                return self.e[i].cls_bytes() == b"IOResources";
            }
            if key == b"IOPathMatch" {
                return (*v).t == V_STR && self.ent_from_path(v_str_slice(v)) == i as i32;
            }
            if key == b"IOParentMatch" {
                let p = self.e[i].parent;
                return p >= 0 && ((*v).t != V_DICT || self.match_entry(p as usize, v));
            }
            if es_clave_match_ignorada(key) {
                return true;
            }
            v_equal(v_get(self.e[i].props, key), v)
        }
    }

    fn match_entry(&mut self, i: usize, m: *const Val) -> bool {
        if m.is_null() {
            return false;
        }
        // SAFETY: `m` válido.
        unsafe {
            if (*m).t != V_DICT {
                return false;
            }
            for k in 0..(*m).cnt {
                let key = v_key_slice(m, k);
                if !self.match_one(i, key, *(*m).kid.add(k)) {
                    return false;
                }
            }
            true
        }
    }

    fn match_all(&mut self, m: *const Val, out: &mut [i32; IO_MAXENT]) -> usize {
        let mut n = 0usize;
        for i in 0..self.ne {
            if self.ent_in(i, PL_SERVICE) && self.match_entry(i, m) {
                out[n] = i as i32;
                n += 1;
            }
        }
        n
    }

    fn iter_collect(&self, ent: usize, plane: u32, options: i32) -> (*mut i32, usize) {
        let mut cap = 16usize;
        // SAFETY: reserva arreglo inicial de índices con `malloc`.
        let mut out = unsafe { malloc(cap * mem::size_of::<i32>()).cast::<i32>() };
        let mut n = 0usize;
        if out.is_null() {
            return (ptr::null_mut(), 0);
        }
        let mut push = |x: i32| {
            if n == cap {
                cap *= 2;
                // SAFETY: amplía el arreglo `out`.
                let np = unsafe { realloc(out.cast(), cap * mem::size_of::<i32>()).cast::<i32>() };
                if np.is_null() {
                    return;
                }
                out = np;
            }
            // SAFETY: `n < cap`.
            unsafe { *out.add(n) = x };
            n += 1;
        };
        if (options & 2) != 0 {
            let mut p = self.ent_parent(ent, plane);
            while p >= 0 {
                push(p);
                if (options & 1) == 0 {
                    break;
                }
                p = self.ent_parent(p as usize, plane);
            }
            return (out, n);
        }
        let depthmax = if (options & 1) != 0 { 64usize } else { 1usize };
        let mut st = [(0usize, 0usize); 256];
        let mut top = 0usize;
        for i in (0..self.ne).rev() {
            if self.ent_in(i, plane) && self.ent_parent(i, plane) == ent as i32 && top < 256 {
                st[top] = (i, 1);
                top += 1;
            }
        }
        while top > 0 {
            top -= 1;
            let (e, d) = st[top];
            push(e as i32);
            if d < depthmax {
                for i in (0..self.ne).rev() {
                    if self.ent_in(i, plane) && self.ent_parent(i, plane) == e as i32 && top < 256 {
                        st[top] = (i, d + 1);
                        top += 1;
                    }
                }
            }
        }
        (out, n)
    }

    fn iter_new(&mut self, list: *mut i32, n: usize, plane: u32) -> Option<usize> {
        let idx = self.obj_new(K_ITER)?;
        // SAFETY: asigna `IoIter` en memoria cero.
        let it = unsafe { calloc(1, mem::size_of::<IoIter>()).cast::<IoIter>() };
        if it.is_null() {
            return None;
        }
        // SAFETY: `it` recién asignado.
        unsafe {
            (*it).list = list;
            (*it).n = n;
            (*it).plane = plane;
            (*it).valid = true;
            (*it).cur = -1;
        }
        self.o[idx].it = it;
        Some(idx)
    }

    fn prop_search(&self, ent: usize, plane: u32, key: &[u8], options: i32) -> *mut Val {
        // SAFETY: `props` es válido bajo `IO_LOCK`.
        let mut v = unsafe { v_get(self.e[ent].props, key) };
        if !v.is_null() {
            return v;
        }
        if (options & 2) != 0 {
            let mut p = self.ent_parent(ent, plane);
            while p >= 0 {
                // SAFETY: `props` válido.
                v = unsafe { v_get(self.e[p as usize].props, key) };
                if !v.is_null() {
                    return v;
                }
                p = self.ent_parent(p as usize, plane);
            }
        }
        if (options & 1) != 0 {
            let (l, n) = self.iter_collect(ent, plane, 1);
            for i in 0..n {
                // SAFETY: `i < n` dentro de `l`.
                let e = unsafe { *l.add(i) } as usize;
                // SAFETY: `props` válido.
                v = unsafe { v_get(self.e[e].props, key) };
                if !v.is_null() {
                    break;
                }
            }
            if !l.is_null() {
                // SAFETY: `l` asignado con `malloc` en `iter_collect`.
                unsafe { free(l.cast()) };
            }
        }
        v
    }

    fn props_with_extras(&self, ent: usize) -> *mut Val {
        let d = v_new(V_DICT);
        // SAFETY: `self.e[ent].props` y `d` válidos.
        unsafe {
            let src = self.e[ent].props;
            if !src.is_null() {
                for i in 0..(*src).cnt {
                    v_add(d, Some(v_key_slice(src, i)), *(*src).kid.add(i));
                }
            }
            if v_get(d, b"IOClass").is_null() {
                v_set(d, b"IOClass", v_str(self.e[ent].cls_bytes()));
            }
        }
        d
    }

    fn hid_map(&mut self) -> *mut u8 {
        if !self.hid_shm.is_null() {
            return self.hid_shm;
        }
        let mut p = [0u8; 128];
        fb_path(&mut p, b"hid");
        // SAFETY: `p` termina en NUL.
        let fd = unsafe { open(p.as_ptr().cast(), O_RDWR | O_CREAT | O_CLOEXEC, 0o600 as c_uint) };
        if fd < 0 {
            return ptr::null_mut();
        }
        let fresh = fstat_size(fd).unwrap_or(0) == 0;
        if fresh {
            // SAFETY: fija tamaño de `HID_SHM_SIZE`.
            if unsafe { ftruncate(fd, HID_SHM_SIZE as i64) } != 0 {
                // SAFETY: cierra `fd`.
                unsafe { close(fd) };
                return ptr::null_mut();
            }
        }
        // SAFETY: proyección compartida de `HID_SHM_SIZE`.
        let m = unsafe { mmap(ptr::null_mut(), HID_SHM_SIZE, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0) };
        // SAFETY: cierra `fd`.
        unsafe { close(fd) };
        if m == MAP_FAILED {
            return ptr::null_mut();
        }
        if fresh {
            // SAFETY: `m` recién inicializado de `HID_SHM_SIZE` bytes; todos los offsets están dentro de `8 + EVG_SIZE`.
            unsafe {
                let off: [i32; 2] = [8, 8 + EVG_SIZE];
                ptr::copy_nonoverlapping(off.as_ptr().cast::<u8>(), m, 8);
                let g = m.add(8);
                g.add(G_VERSION).cast::<i32>().write_unaligned(4);
                g.add(G_STRUCTSIZE).cast::<i32>().write_unaligned(EVG_SIZE);
                g.add(G_ENUM).cast::<i32>().write_unaligned(1);
                for i in 0..LLEQSIZE {
                    let nx = if i + 1 == LLEQSIZE { 0i32 } else { (i + 1) as i32 };
                    g.add(G_LLEQ + i * EQELEM_SIZE).cast::<i32>().write_unaligned(nx);
                }
                g.add(G_LLEHEAD).cast::<i32>().write_unaligned(1);
                g.add(G_LLETAIL).cast::<i32>().write_unaligned(1);
                g.add(G_LLELAST).cast::<i32>().write_unaligned(0);
                let wb: [i16; 4] = [0, FB_W as i16, 0, FB_H as i16];
                ptr::copy_nonoverlapping(wb.as_ptr().cast::<u8>(), g.add(G_WORKBOUNDS), 8);
            }
        }
        self.hid_shm = m;
        m
    }

    fn fb_map(&mut self) -> *mut u8 {
        if !self.fb_vram.is_null() {
            return self.fb_vram;
        }
        let m = shm_file(b"fb", (FB_VRAM as usize) + 4096, false);
        if m.is_null() {
            return ptr::null_mut();
        }
        let h = FbHdr { magic: *b"TFB1", w: FB_W, h: FB_H, bpr: FB_BPR, fmt: 0, seq: 0 };
        // SAFETY: `m` tiene `FB_VRAM + 4096` bytes escribibles.
        unsafe {
            ptr::copy_nonoverlapping(
                (&h as *const FbHdr).cast::<u8>(),
                m.add(FB_VRAM as usize),
                mem::size_of::<FbHdr>(),
            );
        }
        self.fb_vram = m;
        m
    }

    fn sf_table(&mut self) -> *mut SfTable {
        if self.sf_tab.is_null() {
            let p = shm_file(b"surfaces", mem::size_of::<SfTable>(), false).cast::<SfTable>();
            if !p.is_null() {
                // SAFETY: `next_id` en tabla compartida `SfTable`; si es 0 inicializamos a 1.
                unsafe {
                    let _ = (*p).next_id.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst);
                }
                self.sf_tab = p;
            }
        }
        self.sf_tab
    }

    fn sf_map(&mut self, e: &SfEnt) -> *mut u8 {
        if self.sf_maps.is_null() {
            // SAFETY: reserva tabla local de mapeos `SF_MAX` con `calloc`.
            self.sf_maps = unsafe { calloc(SF_MAX, mem::size_of::<SfMapSlot>()).cast() };
            if self.sf_maps.is_null() {
                return ptr::null_mut();
            }
        }
        let k = (e.id as usize) % SF_MAX;
        // SAFETY: `k < SF_MAX` y `self.sf_maps` asignado.
        let slot = unsafe { &mut *self.sf_maps.add(k) };
        if slot.id == e.id && !slot.m.is_null() {
            return slot.m;
        }
        let mut db = [0u8; 24];
        let mut what = [0u8; 32];
        let wl = copiar_cstr(&mut what, &[b"surf-", fmt_u64_dec(u64::from(e.id), &mut db)]);
        let mut p = [0u8; 128];
        fb_path(&mut p, &what[..wl]);
        // SAFETY: `p` termina en NUL.
        let fd = unsafe { open(p.as_ptr().cast(), O_RDWR | O_CREAT | O_CLOEXEC, 0o600 as c_uint) };
        if fd < 0 {
            return ptr::null_mut();
        }
        let size = (e.alloc as usize) + 4096;
        if (fstat_size(fd).unwrap_or(0) as usize) < size {
            // SAFETY: amplía el archivo compartido al tamaño requerido.
            if unsafe { ftruncate(fd, size as i64) } != 0 {
                // SAFETY: cierra `fd`.
                unsafe { close(fd) };
                return ptr::null_mut();
            }
        }
        // SAFETY: mapeo compartido de la superficie + página compartida de metadatos.
        let m = unsafe { mmap(ptr::null_mut(), size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0) };
        // SAFETY: cierra `fd`.
        unsafe { close(fd) };
        if m == MAP_FAILED {
            return ptr::null_mut();
        }
        if !slot.m.is_null() {
            // SAFETY: libera proyección anterior que ocupaba la ranura.
            unsafe { munmap(slot.m.cast(), slot.size) };
        }
        slot.id = e.id;
        slot.m = m;
        slot.size = size;
        m
    }
}

// ------------------------------------------------------------------ colas de entrada HID (tahoe-view)

fn hidq_of(ent: i32) -> i32 {
    let hq = HIDQ_LOCK.bloquear();
    for k in 0..2 {
        if hq.q[k].ent == ent {
            return k as i32;
        }
    }
    -1
}

fn hidq_put(k: usize, ev: &[u8]) {
    let wake_port = {
        let hq = HIDQ_LOCK.bloquear();
        let q = &hq.q[k];
        if q.mem.is_null() || !q.open {
            return;
        }
        let ts = candado::reloj(CLOCK_MONOTONIC);
        let t = (ts.tv_sec as u64)
            .wrapping_mul(1_000_000_000)
            .wrapping_add(ts.tv_nsec as u64);
        let mut el = [0u8; 28 + 64];
        el[0..8].copy_from_slice(&t.to_le_bytes());
        el[8..16].copy_from_slice(&q.sender_id.to_le_bytes());
        el[24..28].copy_from_slice(&1u32.to_le_bytes());
        let evlen = ev.len().min(64);
        el[28..28 + evlen].copy_from_slice(&ev[..evlen]);
        let len = 28 + evlen;
        let dsize = ((len + 3) & !3) as u32;
        let esize = dsize + 4;
        // SAFETY: `q.mem` apunta a `HIDQ_SIZE + 4096` bytes de `IODataQueue` (`queueSize`, `head`, `tail`, `data`).
        unsafe {
            let hdr = q.mem.cast::<AtomicU32>();
            let data = q.mem.add(12);
            let qs = (*hdr).load(Ordering::Relaxed);
            let tail = (*hdr.add(2)).load(Ordering::Relaxed);
            let mut head = (*hdr.add(1)).load(Ordering::Acquire);
            let nt = if tail >= head {
                if qs.saturating_sub(tail) >= esize {
                    ptr::copy_nonoverlapping(dsize.to_le_bytes().as_ptr(), data.add(tail as usize), 4);
                    ptr::copy_nonoverlapping(el.as_ptr(), data.add(tail as usize + 4), len);
                    tail + esize
                } else if head > esize {
                    ptr::copy_nonoverlapping(dsize.to_le_bytes().as_ptr(), data, 4);
                    if qs.saturating_sub(tail) >= 4 {
                        ptr::copy_nonoverlapping(dsize.to_le_bytes().as_ptr(), data.add(tail as usize), 4);
                    }
                    ptr::copy_nonoverlapping(el.as_ptr(), data.add(4), len);
                    esize
                } else {
                    return;
                }
            } else if head.saturating_sub(tail) > esize {
                ptr::copy_nonoverlapping(dsize.to_le_bytes().as_ptr(), data.add(tail as usize), 4);
                ptr::copy_nonoverlapping(el.as_ptr(), data.add(tail as usize + 4), len);
                tail + esize
            } else {
                return;
            };
            (*hdr.add(2)).store(nt, Ordering::Release);
            if tail != head {
                core::sync::atomic::fence(Ordering::SeqCst);
                head = (*hdr.add(1)).load(Ordering::Relaxed);
            }
            if tail == head && q.port != 0 { Some(q.port) } else { None }
        }
    };
    if let Some(port) = wake_port {
        let h = MachHdr { bits: 0x13, size: 24, remote: port, local: 0, voucher: 0, id: 0 };
        // SAFETY: `h` es una cabecera válida de 24 bytes.
        unsafe { port_send(port, (&h as *const MachHdr).cast::<u8>(), 24) };
    }
}

unsafe extern "C" fn hid_input_thread(_p: *mut c_void) -> *mut c_void {
    // SAFETY: crea socket datagrama UNIX con `SOCK_CLOEXEC`.
    let fd = unsafe { syscall(SYS_SOCKET, AF_UNIX as c_long, (SOCK_DGRAM | SOCK_CLOEXEC) as c_long, 0) as c_int };
    let mut a = SockaddrUn { sun_family: AF_UNIX, sun_path: [0; 108] };
    fb_path(&mut a.sun_path, b"input");
    // SAFETY: borra posible socket residual en `sun_path` NUL-terminado.
    unsafe { unlink(a.sun_path.as_ptr().cast()) };
    // SAFETY: enlaza el socket datagrama en `a`.
    let brc = if fd >= 0 {
        unsafe { syscall(SYS_BIND, fd as c_long, &a as *const SockaddrUn, mem::size_of::<SockaddrUn>() as c_long) }
    } else {
        -1
    };
    if fd < 0 || brc != 0 {
        // SAFETY: formato literal con `sun_path` NUL-terminado y `strerror`.
        unsafe {
            logf_(
                c"    iokit: entrada %s: %s\n".as_ptr(),
                a.sun_path.as_ptr(),
                strerror(errno_linux()),
            );
        }
        return ptr::null_mut();
    }
    // SAFETY: `sun_path` termina en NUL.
    unsafe {
        chmod(a.sun_path.as_ptr().cast(), 0o600);
        logf_(c"    iokit: <%d> teclado y ratón en %s\n".as_ptr(), pid_actual(), a.sun_path.as_ptr());
    }
    let mut m = [0i32; 4];
    loop {
        // SAFETY: recibe 16 bytes del socket `fd`.
        let n = unsafe {
            syscall(SYS_RECVFROM, fd as c_long, m.as_mut_ptr(), 16usize, 0 as c_long, 0 as c_long, 0 as c_long)
        };
        if n < 0 && errno_linux() == EINTR {
            continue;
        }
        if n < 0 {
            break;
        }
        if n != 16 {
            continue;
        }
        let mut ev = [0u8; 48];
        if m[0] == 1 {
            let sz = 0x20u32;
            let ty = 3u32;
            let opt = 0u32;
            let up = m[1] as u16;
            let u = m[2] as u16;
            let down = u32::from(m[3] != 0);
            ev[0..4].copy_from_slice(&sz.to_le_bytes());
            ev[4..8].copy_from_slice(&ty.to_le_bytes());
            ev[8..12].copy_from_slice(&opt.to_le_bytes());
            ev[0x10..0x12].copy_from_slice(&up.to_le_bytes());
            ev[0x12..0x14].copy_from_slice(&u.to_le_bytes());
            ev[0x14..0x18].copy_from_slice(&down.to_le_bytes());
            ev[0x1c] = 1;
            hidq_put(0, &ev[..sz as usize]);
        } else if m[0] == 2 {
            let sz = 0x30u32;
            let ty = 17u32;
            let opt = 1u32;
            let x = (f64::from(m[1]) / f64::from(FB_W - 1)).clamp(0.0, 1.0);
            let y = (f64::from(m[2]) / f64::from(FB_H - 1)).clamp(0.0, 1.0);
            let z = 0.0f64;
            let btn = m[3] as u32;
            ev[0..4].copy_from_slice(&sz.to_le_bytes());
            ev[4..8].copy_from_slice(&ty.to_le_bytes());
            ev[8..12].copy_from_slice(&opt.to_le_bytes());
            ev[0x10..0x18].copy_from_slice(&x.to_le_bytes());
            ev[0x18..0x20].copy_from_slice(&y.to_le_bytes());
            ev[0x20..0x28].copy_from_slice(&z.to_le_bytes());
            ev[0x28..0x2c].copy_from_slice(&btn.to_le_bytes());
            hidq_put(1, &ev[..sz as usize]);
        } else if m[0] == 3 {
            let sz = 0x1cu32;
            let ty = 6u32;
            let opt = 0u32;
            let fx = m[1].wrapping_mul(65536);
            let fy = m[2].wrapping_mul(65536);
            let fz = 0i32;
            ev[0..4].copy_from_slice(&sz.to_le_bytes());
            ev[4..8].copy_from_slice(&ty.to_le_bytes());
            ev[8..12].copy_from_slice(&opt.to_le_bytes());
            ev[0x10..0x14].copy_from_slice(&fx.to_le_bytes());
            ev[0x14..0x18].copy_from_slice(&fy.to_le_bytes());
            ev[0x18..0x1c].copy_from_slice(&fz.to_le_bytes());
            hidq_put(1, &ev[..sz as usize]);
        }
        if io_trace_on() {
            // SAFETY: formato literal.
            unsafe { logf_(c"    iokit: entrada %d %d %d %d\n".as_ptr(), m[0], m[1], m[2], m[3]) };
        }
    }
    ptr::null_mut()
}

fn hidq_map(ent: i32) -> *mut u8 {
    let (m, start) = {
        let mut hq = HIDQ_LOCK.bloquear();
        let mut k = None;
        for i in 0..2 {
            if hq.q[i].ent == ent {
                k = Some(i);
            }
        }
        let Some(ki) = k else {
            return ptr::null_mut();
        };
        if hq.q[ki].mem.is_null() {
            // SAFETY: mapeo anónimo privado para la cola `IODataQueue`.
            let p = unsafe {
                mmap(
                    ptr::null_mut(),
                    HIDQ_SIZE + 4096,
                    PROT_READ | PROT_WRITE,
                    MAP_PRIVATE | MAP_ANONYMOUS,
                    -1,
                    0,
                )
            };
            if p != MAP_FAILED {
                // SAFETY: `p` tiene `HIDQ_SIZE + 4096` bytes escribibles.
                unsafe { p.cast::<u32>().write(HIDQ_SIZE as u32) };
                hq.q[ki].mem = p;
            }
        }
        let m = hq.q[ki].mem;
        let start = !m.is_null() && !hq.started;
        if start {
            hq.started = true;
        }
        (m, start)
    };
    if start {
        let mut at = PthreadAttr { datos: [0; 7] };
        let mut th = 0usize;
        // SAFETY: arranca el hilo receptor de entrada en modo detached.
        unsafe {
            pthread_attr_init(&mut at);
            pthread_attr_setdetachstate(&mut at, PTHREAD_CREATE_DETACHED);
            let _ = pthread_create(&mut th, &at, hid_input_thread, ptr::null_mut());
            pthread_attr_destroy(&mut at);
        }
    }
    m
}

// ------------------------------------------------------------------ lectura de peticiones MIG

struct Rq<'a> {
    b: &'a [u8],
    p: usize,
    port: [u32; 4],
    nport: usize,
    ool_addr: [u64; 2],
    ool_size: [u32; 2],
    nool: usize,
}

impl<'a> Rq<'a> {
    fn new(h: &MachHdr, req: &'a [u8]) -> Self {
        let len = (h.size as usize).min(req.len());
        let b = &req[..len];
        let mut r = Self {
            b,
            p: 24,
            port: [0; 4],
            nport: 0,
            ool_addr: [0; 2],
            ool_size: [0; 2],
            nool: 0,
        };
        if (h.bits & 0x8000_0000) != 0 && len >= 28 {
            let cnt = u32::from_le_bytes(b[24..28].try_into().unwrap());
            r.p = 28;
            for _ in 0..cnt {
                if r.p + 12 > len {
                    break;
                }
                let ty = b[r.p + 11];
                if ty == 0 {
                    if r.nport < 4 {
                        r.port[r.nport] = u32::from_le_bytes(b[r.p..r.p + 4].try_into().unwrap());
                        r.nport += 1;
                    }
                    r.p += 12;
                } else {
                    if r.p + 16 > len {
                        break;
                    }
                    if r.nool < 2 {
                        r.ool_addr[r.nool] = u64::from_le_bytes(b[r.p..r.p + 8].try_into().unwrap());
                        r.ool_size[r.nool] = u32::from_le_bytes(b[r.p + 12..r.p + 16].try_into().unwrap());
                        r.nool += 1;
                    }
                    r.p += 16;
                }
            }
        }
        r
    }

    fn ndr(&mut self) {
        self.p = self.p.saturating_add(8);
    }

    fn u32(&mut self) -> u32 {
        let v = if self.p + 4 <= self.b.len() {
            u32::from_le_bytes(self.b[self.p..self.p + 4].try_into().unwrap())
        } else {
            0
        };
        self.p = self.p.saturating_add(4);
        v
    }

    fn u64(&mut self) -> u64 {
        let v = if self.p + 8 <= self.b.len() {
            u64::from_le_bytes(self.b[self.p..self.p + 8].try_into().unwrap())
        } else {
            0
        };
        self.p = self.p.saturating_add(8);
        v
    }

    fn str_into<'o>(&mut self, out: &'o mut [u8]) -> &'o [u8] {
        let _off = self.u32();
        let n = self.u32() as usize;
        if n > 4096 || self.p + n > self.b.len() {
            self.p = self.b.len();
            if !out.is_empty() {
                out[0] = 0;
            }
            return &[];
        }
        let slice = &self.b[self.p..self.p + n];
        let trimmed = cstr_bytes(slice);
        let len = copiar_cstr(out, &[trimmed]);
        self.p += (n + 3) & !3;
        &out[..len]
    }

    fn bytes(&mut self) -> &'a [u8] {
        let n = self.u32() as usize;
        if n > 4096 || self.p + n > self.b.len() {
            return &[];
        }
        let res = &self.b[self.p..self.p + n];
        self.p += (n + 3) & !3;
        res
    }

    fn match_ool(&self) -> *mut Val {
        if self.nool == 0 || self.ool_size[0] == 0 {
            return ptr::null_mut();
        }
        let sz = (self.ool_size[0] as usize).min(1024 * 1024);
        let mut sb = SBuf::new();
        // SAFETY: reservamos búfer propio para leer de forma segura desde el invitado sin dereferenciar `ool_addr`.
        let p = unsafe { malloc(sz).cast::<u8>() };
        if p.is_null() {
            return ptr::null_mut();
        }
        sb.p = p;
        sb.cap = sz;
        // SAFETY: `p` tiene `sz` bytes escribibles.
        let dst = unsafe { slice::from_raw_parts_mut(p, sz) };
        if leer_invitado(self.ool_addr[0], dst).is_err() {
            return ptr::null_mut();
        }
        sb.n = sz;
        any_parse(sb.as_slice())
    }
}

// ------------------------------------------------------------------ user clients

struct UcCall<'a> {
    ent: usize,
    selector: u32,
    sin: &'a [u64],
    inband: &'a [u8],
    sout: &'a mut [u64; 16],
    nsout: usize,
    outband: &'a mut [u8; 4096],
    noutband: usize,
    ool_out: u64,
    ool_out_size: u64,
    ool_out_len: u64,
    ool_out_varbuf: Option<&'a mut [u8]>,
}

impl UcCall<'_> {
    fn write_ool_out(&mut self, data: &[u8]) -> Result<(), i32> {
        if (data.len() as u64) > self.ool_out_size {
            return Err(K_IO_RETURN_NO_MEMORY);
        }
        if let Some(vb) = self.ool_out_varbuf.as_mut() {
            if data.len() > vb.len() {
                return Err(K_IO_RETURN_NO_MEMORY);
            }
            vb[..data.len()].copy_from_slice(data);
        } else if self.ool_out != 0 {
            if escribir_invitado(self.ool_out, data).is_err() {
                return Err(K_IO_RETURN_BAD_ARGUMENT);
            }
        } else {
            return Err(K_IO_RETURN_BAD_ARGUMENT);
        }
        self.ool_out_len = data.len() as u64;
        Ok(())
    }
}

fn uc_smc(c: &mut UcCall<'_>) -> i32 {
    if c.selector != 2 || c.inband.len() < 80 || c.noutband < 80 {
        return K_IO_RETURN_BAD_ARGUMENT;
    }
    c.outband[..80].copy_from_slice(&c.inband[..80]);
    c.outband[40] = 0x84;
    c.noutband = 80;
    c.nsout = 0;
    0
}

fn uc_hid(st: &mut IoState, c: &mut UcCall<'_>) -> i32 {
    c.noutband = 0;
    c.nsout = 0;
    match c.selector {
        0 => {
            if c.sin.is_empty() || c.sin[0] < 3 || c.sin[0] > 4 {
                return K_IO_RETURN_BAD_ARGUMENT;
            }
            if st.hid_map().is_null() { K_IO_RETURN_NO_MEMORY } else { 0 }
        }
        1..=3 => 0,
        4 => {
            let m = st.hid_map();
            if m.is_null() || c.sin.len() < 2 {
                return K_IO_RETURN_BAD_ARGUMENT;
            }
            let xy: [i16; 2] = [c.sin[0] as i16, c.sin[1] as i16];
            // SAFETY: `m` tiene `HID_SHM_SIZE` bytes; `8 + G_CURSORLOC + 4` está dentro.
            unsafe { ptr::copy_nonoverlapping(xy.as_ptr().cast::<u8>(), m.add(8 + G_CURSORLOC), 4) };
            0
        }
        5 => {
            let m = st.hid_map();
            if m.is_null() {
                return K_IO_RETURN_NO_MEMORY;
            }
            // SAFETY: `8 + G_ENUM + 4` dentro de `HID_SHM_SIZE`.
            let v = unsafe { m.add(8 + G_ENUM).cast::<i32>().read_unaligned() };
            c.sout[0] = v as i64 as u64;
            c.nsout = 1;
            0
        }
        _ => {
            // SAFETY: formato literal.
            unsafe {
                logf_(
                    c"    iokit: IOHIDSystem selector %u sin implementar (%u escalares)\n".as_ptr(),
                    c.selector,
                    c.sin.len() as u32,
                );
            }
            K_IO_RETURN_UNSUPPORTED
        }
    }
}

fn uc_hidev(c: &mut UcCall<'_>) -> i32 {
    c.noutband = 0;
    c.nsout = 0;
    let k = hidq_of(c.ent as i32);
    match c.selector {
        0 | 1 => {
            if k >= 0 {
                let mut hq = HIDQ_LOCK.bloquear();
                hq.q[k as usize].open = c.selector == 0;
            }
            0
        }
        3 => 0,
        _ => K_IO_RETURN_UNSUPPORTED,
    }
}

fn uc_lifs(st: &mut IoState, c: &mut UcCall<'_>) -> i32 {
    if c.selector < 64 && (st.seen_lifs & (1u64 << c.selector)) == 0 {
        st.seen_lifs |= 1u64 << c.selector;
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    iokit: <%d> lifs selector %u (%u escalares, %u bytes): aceptado sin efecto\n".as_ptr(),
                pid_actual(),
                c.selector,
                c.sin.len() as u32,
                c.inband.len() as u32,
            );
        }
    }
    c.nsout = 0;
    c.noutband = 0;
    0
}

fn uc_watchdog(st: &mut IoState, c: &mut UcCall<'_>) -> i32 {
    if c.selector < 64 && (st.seen_wd & (1u64 << c.selector)) == 0 {
        st.seen_wd |= 1u64 << c.selector;
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    iokit: <%d> watchdog selector %u (%u escalares, %u bytes): aceptado sin efecto\n".as_ptr(),
                pid_actual(),
                c.selector,
                c.sin.len() as u32,
                c.inband.len() as u32,
            );
        }
    }
    c.nsout = 0;
    c.noutband = 0;
    0
}

fn uc_es(st: &mut IoState, c: &mut UcCall<'_>) -> i32 {
    if c.selector < 64 && (st.seen_es & (1u64 << c.selector)) == 0 {
        st.seen_es |= 1u64 << c.selector;
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    iokit: <%d> endpointsecurity selector %u (%u escalares, %u bytes): aceptado sin efecto\n".as_ptr(),
                pid_actual(),
                c.selector,
                c.sin.len() as u32,
                c.inband.len() as u32,
            );
        }
    }
    c.outband[..c.noutband].fill(0);
    c.sout[..c.nsout].fill(0);
    if c.selector == 0xa && c.nsout >= 1 {
        if st.es_buf.is_null() {
            // SAFETY: mapeo anónimo de 1 MiB para el buzón `DataPark` de EndpointSecurity.
            let m = unsafe {
                mmap(ptr::null_mut(), 1 << 20, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0)
            };
            if m == MAP_FAILED {
                return K_IO_RETURN_NO_MEMORY;
            }
            // SAFETY: `m` tiene 1 MiB escribible.
            unsafe {
                *m = 0x42;
                let span = (1u32 << 20) - 8;
                m.add(4).cast::<u32>().write_unaligned(span);
                m.add(8).cast::<u32>().write_unaligned(0x4d42_4f58);
                m.add(12).cast::<u32>().write_unaligned(1);
            }
            st.es_buf = m;
        }
        // SAFETY: `st.es_buf` no nulo y válido.
        c.sout[0] = unsafe { st.es_buf.add(8) } as usize as u64;
        c.nsout = 1;
    }
    0
}

fn uc_apfs_container(st: &mut IoState, c: &mut UcCall<'_>) -> i32 {
    if c.selector < 64 && (st.seen_apfs & (1u64 << c.selector)) == 0 {
        st.seen_apfs |= 1u64 << c.selector;
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    iokit: <%d> AppleAPFSContainer selector %u (%u escalares, %u bytes, salida %u)\n".as_ptr(),
                pid_actual(),
                c.selector,
                c.sin.len() as u32,
                c.inband.len() as u32,
                c.noutband as u32,
            );
        }
    }
    c.outband[..c.noutband].fill(0);
    c.sout[..c.nsout].fill(0);
    if c.selector == 8 {
        if (c.ool_out == 0 && c.ool_out_varbuf.is_none()) || c.ool_out_size == 0 {
            return K_IO_RETURN_BAD_ARGUMENT;
        }
        let (size_live, used, vused, quotas) = crate::fs_ffi::apfs_vol_space();
        let size = if size_live > 0 { size_live } else { st.disk_size };
        // SAFETY: consulta volúmenes Data/Preboot.
        let nvol = if unsafe { sys_volume_present(0) != 0 && sys_volume_present(1) != 0 } { 3 } else { 1 };
        let mut sb = SBuf::new();
        let mut b1 = [0u8; 24];
        let mut b2 = [0u8; 24];
        sb.put(b"<dict><key>disk1</key><dict><key>size</key><integer size=\"64\">");
        sb.put(fmt_u64_dec(size, &mut b1));
        sb.put(b"</integer><key>used</key><integer size=\"64\">");
        sb.put(fmt_u64_dec(used, &mut b2));
        sb.put(b"</integer><key>reserve</key><integer size=\"64\">0</integer><key>Max volume count</key><integer size=\"32\">100</integer></dict>");
        for v in 1..=nvol {
            let mut bv = [0u8; 24];
            let mut bu = [0u8; 24];
            let mut bq = [0u8; 24];
            sb.put(b"<key>disk1s");
            sb.put(fmt_u64_dec(v as u64, &mut bv));
            sb.put(b"</key><dict><key>fs_used</key><integer size=\"64\">");
            sb.put(fmt_u64_dec(vused[v - 1], &mut bu));
            sb.put(b"</integer><key>fs_reserve</key><integer size=\"64\">0</integer><key>fs_quota</key><integer size=\"64\">");
            sb.put(fmt_u64_dec(quotas[v - 1], &mut bq));
            sb.put(b"</integer></dict>");
        }
        sb.put(b"</dict>\0");
        if let Err(e) = c.write_ool_out(sb.as_slice()) {
            return e;
        }
        c.noutband = 0;
        c.nsout = 0;
        return 0;
    }
    if c.selector == 9 {
        const ROLES: [u16; 3] = [1, 0x40, 0x10];
        let idx = if c.inband.len() >= 4 {
            u32::from_le_bytes(c.inband[..4].try_into().unwrap()) as usize
        } else {
            0
        };
        // SAFETY: consulta volúmenes.
        let full = unsafe { sys_volume_present(0) != 0 && sys_volume_present(1) != 0 };
        let lim = if full { 3 } else { 1 };
        if idx >= lim || c.noutband < 2 {
            return K_IO_RETURN_BAD_ARGUMENT;
        }
        c.outband[..2].copy_from_slice(&ROLES[idx].to_le_bytes());
        c.noutband = 2;
    }
    0
}

fn uc_gpuwrangler(st: &mut IoState, c: &mut UcCall<'_>) -> i32 {
    // SAFETY: lectura de `trace_all`.
    if unsafe { trace_all != 0 } || io_trace_on() {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    iokit: <%d> GPUWrangler selector 0x%x entrada=%uB salida=%uB (+%luB fuera)\n".as_ptr(),
                pid_actual(),
                c.selector,
                c.inband.len() as u32,
                c.noutband as u32,
                c.ool_out_size,
            );
        }
    }
    c.nsout = 0;
    match c.selector {
        0xa000_0001 => {
            if c.noutband < 4 {
                return K_IO_RETURN_BAD_ARGUMENT;
            }
            c.outband[..4].copy_from_slice(&0x4757_0002u32.to_le_bytes());
            c.noutband = 4;
            0
        }
        0xa000_0002 => {
            let mut sb = SBuf::new();
            let list_sz = 0x23bcusize;
            // SAFETY: reserva búfer temporal de 0x23bc bytes en cero.
            let p = unsafe { calloc(1, list_sz).cast::<u8>() };
            if p.is_null() {
                return K_IO_RETURN_NO_MEMORY;
            }
            sb.p = p;
            sb.n = list_sz;
            sb.cap = list_sz;
            // SAFETY: `p` tiene `list_sz` bytes propios.
            let list = unsafe { slice::from_raw_parts_mut(p, list_sz) };
            let gpu = st.ent_by_name_cls(b"IGPU", b"IOPCIDevice");
            let fb = st.ent_by_name_cls(FB_CLASS, FB_CLASS);
            let acc = st.ent_by_name_cls(b"IOAccelerator", b"IOAccelerator");
            if gpu >= 0 {
                list[0..4].copy_from_slice(&1u32.to_le_bytes());
                let e = &mut list[0x3c..];
                e[0..2].copy_from_slice(&1u16.to_le_bytes());
                e[4..8].copy_from_slice(&0x10u32.to_le_bytes());
                let rg = st.e[gpu as usize].id;
                let ra = if acc >= 0 { st.e[acc as usize].id } else { 0 };
                let nfb = u64::from(fb >= 0);
                let rfb = if fb >= 0 { st.e[fb as usize].id } else { 0 };
                e[0x10..0x18].copy_from_slice(&rg.to_le_bytes());
                e[0x08..0x10].copy_from_slice(&ra.to_le_bytes());
                e[0x18..0x20].copy_from_slice(&nfb.to_le_bytes());
                e[0x20..0x28].copy_from_slice(&rfb.to_le_bytes());
            }
            if (c.ool_out != 0 || c.ool_out_varbuf.is_some()) && c.ool_out_size >= list_sz as u64 {
                if c.write_ool_out(sb.as_slice()).is_err() {
                    return K_IO_RETURN_BAD_ARGUMENT;
                }
                c.noutband = 0;
                return 0;
            }
            K_IO_RETURN_BAD_ARGUMENT
        }
        0xa000_0003 => {
            let n = c.noutband.min(0xa9);
            c.outband[..n].fill(0);
            c.noutband = n;
            0
        }
        0xa000_0004 => {
            c.noutband = 0;
            0
        }
        0xc000_0001 => {
            let n = c.inband.len().min(c.noutband);
            c.outband[..n].copy_from_slice(&c.inband[..n]);
            c.noutband = n;
            if !st.gw_shown {
                st.gw_shown = true;
                // SAFETY: formato literal.
                unsafe { logf_(c"    iokit: <%d> GPUWrangler 0xc0000001 (%uB)\n".as_ptr(), pid_actual(), c.inband.len() as u32) };
            }
            0
        }
        _ => {
            // SAFETY: formato literal.
            unsafe { logf_(c"    iokit: <%d> GPUWrangler selector 0x%x sin implementar\n".as_ptr(), pid_actual(), c.selector) };
            c.noutband = 0;
            K_IO_RETURN_UNSUPPORTED
        }
    }
}

fn uc_fb(st: &mut IoState, c: &mut UcCall<'_>) -> i32 {
    let want = c.noutband;
    c.noutband = 0;
    c.nsout = 0;
    match c.selector {
        0 => {
            if c.sin.len() < 3 {
                return K_IO_RETURN_BAD_ARGUMENT;
            }
            let ver = c.sin[0] as u32;
            let mw = c.sin[1] as u32;
            let mww = c.sin[2] as u32;
            let (size, frames) = match fb_cursor_shmem_size(ver, mw, mww) {
                Ok(v) => v,
                Err(e) => return e,
            };
            if !st.fb_cursor.is_null() {
                // SAFETY: libera proyección anterior de cursor.
                unsafe { munmap(st.fb_cursor.cast(), st.fb_cursor_size) };
            }
            st.fb_cursor = shm_file(b"fbcursor", size, true);
            st.fb_cursor_size = size;
            if st.fb_cursor.is_null() {
                return K_IO_RETURN_NO_MEMORY;
            }
            // SAFETY: `st.fb_cursor` tiene `size >= sizeof(FbShmem)` bytes mapeados y alineados a página.
            unsafe {
                let sh = &mut *st.fb_cursor.cast::<FbShmem>();
                sh.version = (ver & 0xff) as i32;
                sh.struct_size = size as i32;
                sh.cursor_show = 1;
                sh.screen_bounds = [0, FB_W as i16, 0, FB_H as i16];
                sh.cursor_loc = [(FB_W / 2) as i16, (FB_H / 2) as i16];
            }
            st.p_num(c.ent, b"IOFBWaitCursorFrames", u64::from(frames - 1), 32);
            0
        }
        1 => {
            if c.sin.len() < 3
                || (c.sin[0] != u64::from(FB_MODE) && c.sin[0] != 0)
                || c.sin[1] != 0
                || c.sin[2] != 0
            {
                return K_IO_RETURN_BAD_ARGUMENT;
            }
            let mut pf = [0u8; 64];
            let fmt = b"--------RRRRRRRRGGGGGGGGBBBBBBBB";
            pf[..fmt.len()].copy_from_slice(fmt);
            let mut masks = [0u32; 16];
            masks[0] = 0xff0000;
            masks[1] = 0x00ff00;
            masks[2] = 0x0000ff;
            let pi = FbPixInfo {
                bytes_per_row: FB_BPR,
                bytes_per_plane: 0,
                bits_per_pixel: 32,
                pixel_type: 2,
                component_count: 3,
                bits_per_component: 8,
                component_masks: masks,
                pixel_format: pf,
                flags: 0,
                active_width: FB_W,
                active_height: FB_H,
                reserved: [0; 2],
            };
            let n = want.min(mem::size_of::<FbPixInfo>());
            // SAFETY: `FbPixInfo` es `#[repr(C)]` POD sin bytes sin inicializar.
            let bytes = unsafe { slice::from_raw_parts((&pi as *const FbPixInfo).cast::<u8>(), n) };
            c.outband[..n].copy_from_slice(bytes);
            c.noutband = n;
            0
        }
        2 => {
            c.sout[0] = u64::from(FB_MODE);
            c.sout[1] = 0;
            c.nsout = 2;
            0
        }
        5 => {
            if c.sin.is_empty()
                || (c.sin[0] != u64::from(FB_MODE) && c.sin[0] != 0)
                || want < mem::size_of::<FbModeInfo>()
            {
                return K_IO_RETURN_BAD_ARGUMENT;
            }
            // SAFETY: inicialización completa a cero de estructura POD `FbModeDesc`.
            let mut d: FbModeDesc = unsafe { mem::zeroed() };
            d.info = FbModeInfo {
                nominal_width: FB_W,
                nominal_height: FB_H,
                refresh_rate: 60u32 << 16,
                max_depth_index: 0,
                flags: 0x7 | 0x400,
                image_width: 286,
                image_height: 179,
                reserved: [0; 3],
            };
            d.timing_flags = if want >= mem::size_of::<FbModeDesc>() { 0x8000_0000 } else { 0 };
            d.v2.pixel_clock = 71_000_000;
            d.v2.min_pixel_clock = 71_000_000;
            d.v2.max_pixel_clock = 71_000_000;
            d.v2.h_active = FB_W;
            d.v2.h_blanking = 160;
            d.v2.h_sync_offset = 48;
            d.v2.h_sync_pulse_width = 32;
            d.v2.v_active = FB_H;
            d.v2.v_blanking = 23;
            d.v2.v_sync_offset = 3;
            d.v2.v_sync_pulse_width = 6;
            d.v2.h_scaled = FB_W;
            d.v2.v_scaled = FB_H;
            d.v2.num_links = 1;
            d.v2.bits_per_color_component = 8;
            let n = want.min(mem::size_of::<FbModeDesc>());
            // SAFETY: `d` está completamente inicializado.
            let bytes = unsafe { slice::from_raw_parts((&d as *const FbModeDesc).cast::<u8>(), n) };
            c.outband[..n].copy_from_slice(bytes);
            c.noutband = n;
            0
        }
        6 => {
            c.sout[0] = 1;
            c.nsout = 1;
            0
        }
        7 => {
            if want < 4 {
                return K_IO_RETURN_BAD_ARGUMENT;
            }
            c.outband[..4].copy_from_slice(&FB_MODE.to_le_bytes());
            c.noutband = 4;
            0
        }
        8 => {
            c.sout[0] = 0;
            c.nsout = 1;
            0
        }
        13 => {
            if !st.fb_cursor.is_null() && c.sin.len() >= 3 {
                // SAFETY: `st.fb_cursor` válido y alineado.
                unsafe {
                    let sh = &mut *st.fb_cursor.cast::<FbShmem>();
                    sh.cursor_loc = [c.sin[1] as i16, c.sin[2] as i16];
                }
            }
            0
        }
        3 | 4 | 9 | 10 | 11 | 12 | 14 | 15 | 16 | 19 | 20 => 0,
        21 => {
            // SAFETY: formato literal.
            unsafe {
                logf_(
                    c"    iokit: <%d> framebuffer selector 21: %u escalares, entrada %uB, salida %uB\n".as_ptr(),
                    pid_actual(),
                    c.sin.len() as u32,
                    c.inband.len() as u32,
                    want as u32,
                );
            }
            0
        }
        18 => {
            let a = c.sin.first().copied().unwrap_or(0) as u32;
            c.sout[0] = 0;
            c.nsout = 1;
            match a {
                0x7773_7570 | 0x7773_6368 | 0x7773_6564 | 0x6d72_6466 | 0x636c_616d | 0x7773_7276 => {
                    return 0;
                }
                0x706f_7772 => {
                    c.sout[0] = 2;
                    return 0;
                }
                _ => {}
            }
            if !st.fb_attr_seen[..st.fb_attr_nseen].contains(&a) && st.fb_attr_nseen < 32 {
                st.fb_attr_seen[st.fb_attr_nseen] = a;
                st.fb_attr_nseen += 1;
                // SAFETY: formato literal.
                unsafe {
                    logf_(
                        c"    iokit: <%d> framebuffer getAttribute '%c%c%c%c' sin implementar\n".as_ptr(),
                        pid_actual(),
                        ((a >> 24) & 0xff) as c_int,
                        ((a >> 16) & 0xff) as c_int,
                        ((a >> 8) & 0xff) as c_int,
                        (a & 0xff) as c_int,
                    );
                }
            }
            c.nsout = 0;
            K_IO_RETURN_UNSUPPORTED
        }
        _ => {
            // SAFETY: formato literal.
            unsafe { logf_(c"    iokit: <%d> framebuffer selector %u sin implementar\n".as_ptr(), pid_actual(), c.selector) };
            K_IO_RETURN_UNSUPPORTED
        }
    }
}

unsafe fn sf_num(d: *const Val, k: &[u8], def: u64) -> u64 {
    if d.is_null() {
        return def;
    }
    // SAFETY: `d` válido.
    let v = unsafe { v_get(d, k) };
    if !v.is_null() {
        // SAFETY: `v` válido.
        unsafe {
            if (*v).t == V_NUM {
                return (*v).n;
            }
        }
    }
    def
}

fn sf_fill(st: &mut IoState, e: &SfEnt, out: &mut [u8; 4096], want: usize) -> Result<usize, i32> {
    let m = st.sf_map(e);
    if m.is_null() {
        return Err(K_IO_RETURN_NO_MEMORY);
    }
    // SAFETY: inicialización completa a cero de `SfResult` POD.
    let mut r: SfResult = unsafe { mem::zeroed() };
    r.base = m as usize as u64;
    r.shared = (m as usize as u64).wrapping_add(e.alloc);
    r.id = e.id;
    r.alloc = e.alloc;
    r.width = e.width;
    r.height = e.height;
    r.bpr = e.bpr;
    r.format = e.format;
    r.bpe = e.bpe;
    r.ew = e.ew;
    r.eh = e.eh;
    let n = want.min(mem::size_of::<SfResult>());
    // SAFETY: `r` está completamente inicializado.
    let bytes = unsafe { slice::from_raw_parts((&r as *const SfResult).cast::<u8>(), n) };
    out[..n].copy_from_slice(bytes);
    Ok(n)
}

fn uc_iosurface(st: &mut IoState, c: &mut UcCall<'_>) -> i32 {
    let want = c.noutband;
    let want_s = c.nsout;
    c.noutband = 0;
    c.nsout = 0;
    match c.selector {
        0 => {
            let t = st.sf_table();
            if t.is_null() {
                return K_IO_RETURN_NO_MEMORY;
            }
            let d = if c.inband.is_empty() { ptr::null_mut() } else { any_parse(c.inband) };
            // SAFETY: `d` nulo o `Val` recién construido.
            let (w, h, bpe, ew, eh, fmt, bpr, mut alloc) = unsafe {
                let w = sf_num(d, b"IOSurfaceWidth", 0);
                let h = sf_num(d, b"IOSurfaceHeight", 0);
                let bpe = sf_num(d, b"IOSurfaceBytesPerElement", 4) as u16;
                let ew = sf_num(d, b"IOSurfaceElementWidth", 1) as u8;
                let eh = sf_num(d, b"IOSurfaceElementHeight", 1) as u8;
                let fmt = sf_num(d, b"IOSurfacePixelFormat", 0) as u32;
                let def_bpr = (w.saturating_mul(u64::from(bpe)) + 63) & !63u64;
                let bpr = sf_num(d, b"IOSurfaceBytesPerRow", def_bpr);
                let alloc = sf_num(d, b"IOSurfaceAllocSize", bpr.saturating_mul(h));
                (w, h, bpe, ew, eh, fmt, bpr, alloc)
            };
            if alloc == 0 {
                alloc = 4096;
            }
            alloc = (alloc + 4095) & !4095u64;
            if alloc > (1u64 << 30) {
                return K_IO_RETURN_NO_MEMORY;
            }
            // SAFETY: `t` apunta a `SfTable` compartida; asignamos ID atómicamente y escribimos ranura por puntero crudo.
            let e = unsafe {
                let id = (*t).next_id.fetch_add(1, Ordering::SeqCst);
                let ent = SfEnt { id, used: 1, alloc, width: w, height: h, bpr, format: fmt, bpe, ew, eh };
                ptr::addr_of_mut!((*t).e[(id as usize) % SF_MAX]).write(ent);
                ent
            };
            // SAFETY: lectura de `trace_all`.
            if unsafe { trace_all != 0 } || io_trace_on() {
                // SAFETY: formato literal.
                unsafe {
                    logf_(
                        c"    iokit: <%d> IOSurface %u creada: %lux%lu bpe=%u bpr=%lu tamaño=%lu formato=0x%x\n".as_ptr(),
                        pid_actual(),
                        e.id,
                        e.width,
                        e.height,
                        u32::from(e.bpe),
                        e.bpr,
                        e.alloc,
                        e.format,
                    );
                }
            }
            match sf_fill(st, &e, c.outband, want) {
                Ok(n) => {
                    c.noutband = n;
                    0
                }
                Err(err) => err,
            }
        }
        4 => {
            let t = st.sf_table();
            if t.is_null() || c.sin.is_empty() {
                return K_IO_RETURN_BAD_ARGUMENT;
            }
            let id = c.sin[0] as u32;
            // SAFETY: lectura por valor de la ranura en `SfTable` compartida sin formar referencia.
            let e = unsafe { ptr::addr_of!((*t).e[(id as usize) % SF_MAX]).read() };
            if e.used == 0 || e.id != id {
                return K_IO_RETURN_NOT_FOUND;
            }
            match sf_fill(st, &e, c.outband, want) {
                Ok(n) => {
                    c.noutband = n;
                    0
                }
                Err(err) => err,
            }
        }
        9 => {
            let n = want.min(4);
            c.outband[..n].fill(0);
            c.noutband = n;
            0
        }
        0x1b | 0x39 | 0x2b | 0x29 => 0,
        0x14 => {
            if want_s >= 1 {
                c.sout[0] = 0;
                c.nsout = 1;
            }
            0
        }
        0xd => {
            let mut info = [0u8; 0x28];
            info[0x22..0x24].copy_from_slice(&1u16.to_le_bytes());
            let n = want.min(info.len());
            c.outband[..n].copy_from_slice(&info[..n]);
            c.noutband = n;
            0
        }
        _ => {
            if c.selector < 64 && (st.seen_iosurf & (1u64 << c.selector)) == 0 {
                st.seen_iosurf |= 1u64 << c.selector;
                // SAFETY: formato literal.
                unsafe {
                    logf_(
                        c"    iokit: <%d> IOSurface selector 0x%x sin implementar (%u escalares, %u bytes; pide %u bytes)\n".as_ptr(),
                        pid_actual(),
                        c.selector,
                        c.sin.len() as u32,
                        c.inband.len() as u32,
                        want as u32,
                    );
                }
            }
            K_IO_RETURN_UNSUPPORTED
        }
    }
}

fn dispatch_uc(st: &mut IoState, cls: &[u8], c: &mut UcCall<'_>) -> Option<i32> {
    if cls == b"AppleGPUWrangler" {
        Some(uc_gpuwrangler(st, c))
    } else if cls == FB_CLASS {
        Some(uc_fb(st, c))
    } else if cls == b"IOSurfaceRoot" {
        Some(uc_iosurface(st, c))
    } else if cls == b"IOWatchdog" {
        Some(uc_watchdog(st, c))
    } else if cls == b"EndpointSecurityDriver" {
        Some(uc_es(st, c))
    } else if cls == b"AppleAPFSContainer" {
        Some(uc_apfs_container(st, c))
    } else if cls == b"AppleSMC" {
        Some(uc_smc(c))
    } else if cls == b"com_apple_filesystems_lifs" {
        Some(uc_lifs(st, c))
    } else if cls == b"IOHIDSystem" {
        Some(uc_hid(st, c))
    } else if cls == b"IOHIDEventDriver" {
        Some(uc_hidev(c))
    } else {
        None
    }
}

/// Trampa rápida `iokit_user_client_trap` (trampa Mach 100).
pub(crate) fn io_user_client_trap(port: u32, idx: u32, p: &[u64; 6]) -> c_long {
    let mut st = IO_LOCK.bloquear();
    let Some(oidx) = st.obj_idx_by_port(port) else {
        return K_IO_RETURN_BAD_ARGUMENT as c_long;
    };
    let o = st.o[oidx];
    if o.kind != K_CONNECT || o.closed || o.ent < 0 {
        return K_IO_RETURN_BAD_ARGUMENT as c_long;
    }
    let ent = o.ent as usize;
    if st.e[ent].cls_bytes() != b"IOSurfaceRoot" {
        // SAFETY: formato literal y `cls` NUL-terminado.
        unsafe { logf_(c"    iokit: trampa %u de %s sin gancho\n".as_ptr(), idx, st.e[ent].cls) };
        return K_IO_RETURN_UNSUPPORTED as c_long;
    }
    match idx {
        0 | 1 | 2 | 4 | 5 => 0,
        3 => {
            let t = st.sf_table();
            let id = p[0] as u32;
            if !t.is_null() {
                // SAFETY: lectura por valor de la ranura compartida.
                let e = unsafe { ptr::addr_of!((*t).e[(id as usize) % SF_MAX]).read() };
                if e.used != 0 && e.id == id {
                    let m = st.sf_map(&e);
                    if !m.is_null() {
                        // SAFETY: incremento atómico del sello (`seed`) en `m + e.alloc + 0xc` (alineado a 4).
                        unsafe {
                            let seed = &*m.add(e.alloc as usize + 0xc).cast::<AtomicU32>();
                            seed.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                }
            }
            0
        }
        _ => {
            if idx < 64 && (st.seen_iosurf_trap & (1u64 << idx)) == 0 {
                st.seen_iosurf_trap |= 1u64 << idx;
                // SAFETY: formato literal.
                unsafe {
                    logf_(
                        c"    iokit: <%d> IOSurface trampa %u (0x%lx, 0x%lx, 0x%lx) sin implementar\n".as_ptr(),
                        pid_actual(),
                        idx,
                        p[0],
                        p[1],
                        p[2],
                    );
                }
            }
            K_IO_RETURN_UNSUPPORTED as c_long
        }
    }
}

// ------------------------------------------------------------------ trazas y servidor MIG IOKit

fn notif_send_msg(wake: u32, port: u32, notif_type: i32, rref: &[u64; 8], nref: usize) {
    if wake == 0 {
        return;
    }
    let mut m = [0u8; 24 + 8 + 64];
    let h = MachHdr { bits: 0x11, size: m.len() as u32, remote: wake, local: 0, voucher: 0, id: 53 };
    // SAFETY: `MachHdr` de 24 bytes POD.
    let hb = unsafe { slice::from_raw_parts((&h as *const MachHdr).cast::<u8>(), 24) };
    m[..24].copy_from_slice(hb);
    m[24..28].copy_from_slice(&0u32.to_le_bytes());
    m[28..32].copy_from_slice(&(notif_type as u32).to_le_bytes());
    for i in 0..8 {
        let v = if i < nref { rref[i] } else { 0 };
        m[32 + i * 8..40 + i * 8].copy_from_slice(&v.to_le_bytes());
    }
    // SAFETY: `m` tiene 96 bytes válidos.
    let r = unsafe { port_send(wake, m.as_ptr(), m.len() as u32) };
    if io_trace_on() {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    IOKIT <%d> aviso tipo=%d al puerto 0x%x (notificación 0x%x) -> %d\n".as_ptr(),
                pid_actual(),
                notif_type,
                wake,
                port,
                r,
            );
        }
    }
}

fn rp_props(rep: &mut [u8], h: &MachHdr, v: *const Val, xml: bool) -> usize {
    let mut b = SBuf::new();
    // SAFETY: `v` es válido bajo `IO_LOCK`.
    unsafe {
        if xml {
            xml_ser(&mut b, v);
            b.put(&[0]);
        } else {
            bin_ser_top(&mut b, v);
        }
    }
    rp_ool(rep, h, b.as_slice(), false, 0)
}

/// Servidor MIG de IOKit (`device.defs`, ids 2800..2890).
/// Devuelve la longitud escrita en `rep` y fija `*handled = true` si el identificador fue reconocido.
pub(crate) fn mig_iokit(h: &MachHdr, req: &[u8], rep: &mut [u8], handled: &mut bool) -> usize {
    let mut pending_notif: Option<(u32, u32, i32, [u64; 8], usize)> = None;
    let n = {
        let mut st = IO_LOCK.bloquear();
        *handled = true;
        st.io_init();
        if io_trace_on() {
            // SAFETY: `io_name_of` termina en NUL.
            unsafe {
                logf_(
                    c"    IOKIT <%d> %s(%d) port=0x%x\n".as_ptr(),
                    pid_actual(),
                    io_name_of(h.id).as_ptr(),
                    h.id,
                    h.remote,
                );
            }
        }
        let mut q = Rq::new(h, req);
        let ent = st.obj_ent(h.remote);
        let self_idx = st.obj_idx_by_port(h.remote);
        let mut sbuf1 = [0u8; 4100];
        let mut sbuf2 = [0u8; 4100];

        match h.id {
            2877 => rp_u64(rep, h, 1),
            2827 => {
                let p = st.ent_handle(0);
                reply_port(rep, h, p, 17)
            }
            2809 => {
                q.ndr();
                let p = q.str_into(&mut sbuf1);
                let e = st.ent_from_path(p);
                if e < 0 {
                    rp_err(rep, h, K_IO_RETURN_NOT_FOUND)
                } else {
                    let hp = st.ent_handle(e as usize);
                    reply_port(rep, h, hp, 17)
                }
            }
            2886 => {
                q.ndr();
                let p = q.str_into(&mut sbuf1);
                let path = if p.is_empty() && q.nool > 0 && q.ool_size[0] > 0 {
                    let take = (q.ool_size[0] as usize).min(4096);
                    if leer_invitado(q.ool_addr[0], &mut sbuf2[..take]).is_ok() {
                        sbuf2[take] = 0;
                        cstr_bytes(&sbuf2[..take])
                    } else {
                        &[]
                    }
                } else {
                    p
                };
                let e = st.ent_from_path(path);
                if e < 0 {
                    rp_port_res(rep, h, 0, K_IO_RETURN_NOT_FOUND)
                } else {
                    let hp = st.ent_handle(e as usize);
                    rp_port_res(rep, h, hp, 0)
                }
            }
            2800 | 2810 | 2843 | 2854 => {
                let Some(si) = self_idx else {
                    return rp_err(rep, h, K_IO_RETURN_BAD_ARGUMENT);
                };
                let kind = st.o[si].kind;
                if (kind != K_ENTRY && kind != K_CONNECT) || ent < 0 {
                    rp_err(rep, h, K_IO_RETURN_BAD_ARGUMENT)
                } else {
                    let ei = ent as usize;
                    let res = if h.id == 2800 {
                        Some(copiar_cstr(&mut sbuf2, &[st.e[ei].cls_bytes()]))
                    } else if h.id == 2810 {
                        Some(copiar_cstr(&mut sbuf2, &[st.e[ei].name_bytes()]))
                    } else {
                        q.ndr();
                        let pl = plane_of_bytes(q.str_into(&mut sbuf1));
                        if pl == 0 || !st.ent_in(ei, pl) {
                            None
                        } else if h.id == 2843 {
                            Some(copiar_cstr(&mut sbuf2, &[st.ent_name_in_plane(ei, pl)]))
                        } else if st.e[ei].loc_bytes().is_empty() {
                            return rp_err(rep, h, K_IO_RETURN_NOT_FOUND);
                        } else {
                            Some(copiar_cstr(&mut sbuf2, &[st.e[ei].loc_bytes()]))
                        }
                    };
                    match res {
                        None => rp_err(rep, h, K_IO_RETURN_BAD_ARGUMENT),
                        Some(len) => {
                            let n0 = reply_begin(rep, h, KERN_SUCCESS);
                            rp_str(rep, n0, &sbuf2[..len])
                        }
                    }
                }
            }
            2801 => {
                if ent < 0 {
                    rp_err(rep, h, K_IO_RETURN_BAD_ARGUMENT)
                } else {
                    q.ndr();
                    let cls = q.str_into(&mut sbuf1);
                    rp_u32(rep, h, u32::from(st.ent_conforms(ent as usize, cls)))
                }
            }
            2871 => {
                if ent < 0 {
                    rp_err(rep, h, K_IO_RETURN_BAD_ARGUMENT)
                } else {
                    rp_u64(rep, h, st.e[ent as usize].id)
                }
            }
            2830 => rp_u32(rep, h, 1),
            2826 | 2885 => {
                if ent < 0 {
                    rp_err(rep, h, K_IO_RETURN_BAD_ARGUMENT)
                } else {
                    q.ndr();
                    let pl = plane_of_bytes(q.str_into(&mut sbuf1));
                    if pl == 0 || !st.ent_in(ent as usize, pl) {
                        rp_err(rep, h, K_IO_RETURN_NOT_FOUND)
                    } else {
                        let plen = st.ent_path(ent as usize, pl, &mut sbuf2[..512]);
                        if h.id == 2826 {
                            let n0 = reply_begin(rep, h, KERN_SUCCESS);
                            rp_str(rep, n0, &sbuf2[..plen])
                        } else {
                            let nh = MachHdr { bits: 0x8000_0000, size: 0, remote: 0, local: 0, voucher: 0, id: h.id.wrapping_add(100) };
                            // SAFETY: `MachHdr` 24 bytes POD.
                            let hb = unsafe { slice::from_raw_parts((&nh as *const MachHdr).cast::<u8>(), 24) };
                            rep[..24].copy_from_slice(hb);
                            rep[24..28].copy_from_slice(&1u32.to_le_bytes());
                            let mut d = [0u8; 16];
                            d[8] = 1;
                            d[9] = 1;
                            d[11] = 1;
                            rep[28..44].copy_from_slice(&d);
                            rep[44..52].copy_from_slice(&NDR_LE);
                            let o = rp_str(rep, 52, &sbuf2[..plen]);
                            rep[o..o + 4].copy_from_slice(&0u32.to_le_bytes());
                            o + 4
                        }
                    }
                }
            }
            2829 => {
                if ent < 0 {
                    rp_err(rep, h, K_IO_RETURN_BAD_ARGUMENT)
                } else {
                    q.ndr();
                    let pl = plane_of_bytes(q.str_into(&mut sbuf1));
                    rp_u32(rep, h, u32::from(pl != 0 && st.ent_in(ent as usize, pl)))
                }
            }
            2887 => {
                q.ndr();
                let nm = q.str_into(&mut sbuf1);
                let ok = (0..st.ne).any(|i| st.ent_in(i, PL_DT) && st.ent_name_in_plane(i, PL_DT) == nm);
                rp_u32(rep, h, u32::from(ok))
            }
            2805 | 2811 | 2878 | 2888 | 2879 | 2889 | 2855 | 2812 => {
                if ent < 0 {
                    rp_err(rep, h, K_IO_RETURN_BAD_ARGUMENT)
                } else {
                    let ei = ent as usize;
                    q.ndr();
                    let xml = matches!(h.id, 2805 | 2811 | 2855);
                    if matches!(h.id, 2811 | 2878 | 2888) {
                        let d = st.props_with_extras(ei);
                        let (buf, bufsz) = if h.id == 2888 { (q.u64(), q.u64()) } else { (0, 0) };
                        let mut b = SBuf::new();
                        // SAFETY: `d` válido.
                        unsafe {
                            if xml {
                                xml_ser(&mut b, d);
                                b.put(&[0]);
                            } else {
                                bin_ser_top(&mut b, d);
                            }
                            if !d.is_null() {
                                free((*d).kid.cast());
                                free((*d).key.cast());
                                free(d.cast());
                            }
                        }
                        if h.id == 2888
                            && buf != 0
                            && (b.n as u64) <= bufsz
                            && escribir_invitado(buf, b.as_slice()).is_ok()
                        {
                            let mut n0 = rp_ool(rep, h, &[], false, 0);
                            rep[n0..n0 + 8].copy_from_slice(&(b.n as u64).to_le_bytes());
                            n0 += 8;
                            n0
                        } else {
                            let mut n0 = rp_ool(rep, h, b.as_slice(), false, 0);
                            if h.id == 2888 {
                                rep[n0..n0 + 8].copy_from_slice(&(b.n as u64).to_le_bytes());
                                n0 += 8;
                            }
                            n0
                        }
                    } else {
                        let (plane, key, options) = if matches!(h.id, 2879 | 2889 | 2855) {
                            let pl = plane_of_bytes(q.str_into(&mut sbuf1));
                            let k = q.str_into(&mut sbuf2);
                            let opt = q.u32() as i32;
                            (if pl == 0 { PL_SERVICE } else { pl }, k, opt)
                        } else {
                            (PL_SERVICE, q.str_into(&mut sbuf2), 0)
                        };
                        let (buf, bufsz) = if h.id == 2889 { (q.u64(), q.u64()) } else { (0, 0) };
                        let mut v = st.prop_search(ei, plane, key, options);
                        if v.is_null() && key == b"IOClass" {
                            v = v_str(st.e[ei].cls_bytes());
                        }
                        if v.is_null() {
                            rp_err(rep, h, K_IO_RETURN_NOT_FOUND)
                        } else if h.id == 2812 {
                            // SAFETY: `v` no nulo.
                            unsafe {
                                let n0 = reply_begin(rep, h, KERN_SUCCESS);
                                let raw_buf;
                                let data: &[u8] = if (*v).t == V_DATA {
                                    v_str_slice(v)
                                } else if (*v).t == V_STR {
                                    let s = v_str_slice(v);
                                    let ln = s.len() + 1;
                                    let pad = (ln + 3) & !3;
                                    rep[n0..n0 + 4].copy_from_slice(&(ln as u32).to_le_bytes());
                                    rep[n0 + 4..n0 + 4 + pad].fill(0);
                                    rep[n0 + 4..n0 + 4 + s.len()].copy_from_slice(s);
                                    return n0 + 4 + pad;
                                } else if (*v).t == V_NUM {
                                    raw_buf = (*v).n.to_le_bytes();
                                    &raw_buf[..((*v).bits as usize / 8).min(8)]
                                } else {
                                    &[]
                                };
                                let ln = data.len();
                                let pad = (ln + 3) & !3;
                                rep[n0..n0 + 4].copy_from_slice(&(ln as u32).to_le_bytes());
                                rep[n0 + 4..n0 + 4 + pad].fill(0);
                                rep[n0 + 4..n0 + 4 + ln].copy_from_slice(data);
                                n0 + 4 + pad
                            }
                        } else if h.id == 2889 {
                            let mut b = SBuf::new();
                            // SAFETY: `v` válido.
                            unsafe { bin_ser_top(&mut b, v) };
                            let mut n0 = if buf != 0
                                && (b.n as u64) <= bufsz
                                && escribir_invitado(buf, b.as_slice()).is_ok()
                            {
                                rp_ool(rep, h, &[], false, 0)
                            } else {
                                rp_ool(rep, h, b.as_slice(), false, 0)
                            };
                            rep[n0..n0 + 8].copy_from_slice(&(b.n as u64).to_le_bytes());
                            n0 += 8;
                            n0
                        } else {
                            rp_props(rep, h, v, xml)
                        }
                    }
                }
            }
            2828 | 2821 => {
                q.ndr();
                let nv = q.match_ool();
                // SAFETY: comprobamos si `nv` es diccionario válido.
                let ok = ent >= 0 && !nv.is_null() && unsafe { (*nv).t == V_DICT };
                if ok {
                    let ei = ent as usize;
                    if st.e[ei].props.is_null() {
                        st.e[ei].props = v_new(V_DICT);
                    }
                    // SAFETY: `nv` y `st.e[ei].props` válidos.
                    unsafe {
                        for i in 0..(*nv).cnt {
                            v_set(st.e[ei].props, v_key_slice(nv, i), *(*nv).kid.add(i));
                        }
                    }
                }
                let n0 = reply_begin(rep, h, KERN_SUCCESS);
                let res = if ok || h.id == 2821 { 0i32 } else { K_IO_RETURN_BAD_ARGUMENT };
                rep[n0..n0 + 4].copy_from_slice(&res.to_le_bytes());
                n0 + 4
            }
            2806 => {
                q.ndr();
                let pl = plane_of_bytes(q.str_into(&mut sbuf1));
                let opt = q.u32() as i32;
                if pl == 0 {
                    rp_err(rep, h, K_IO_RETURN_BAD_ARGUMENT)
                } else {
                    let (l, cnt) = st.iter_collect(0, pl, opt);
                    match st.iter_new(l, cnt, pl) {
                        None => rp_err(rep, h, K_IO_RETURN_NO_MEMORY),
                        Some(ii) => {
                            st.o[ii].ent = 0;
                            reply_port(rep, h, st.o[ii].port, 17)
                        }
                    }
                }
            }
            2833 | 2813 | 2814 => {
                if ent < 0 {
                    rp_err(rep, h, K_IO_RETURN_BAD_ARGUMENT)
                } else {
                    q.ndr();
                    let pl = plane_of_bytes(q.str_into(&mut sbuf1));
                    let opt = if h.id == 2833 { q.u32() as i32 } else if h.id == 2814 { 2 } else { 0 };
                    if pl == 0 || !st.ent_in(ent as usize, pl) {
                        rp_err(rep, h, K_IO_RETURN_BAD_ARGUMENT)
                    } else {
                        let (l, cnt) = st.iter_collect(ent as usize, pl, opt);
                        match st.iter_new(l, cnt, pl) {
                            None => rp_err(rep, h, K_IO_RETURN_NO_MEMORY),
                            Some(ii) => {
                                st.o[ii].ent = ent;
                                reply_port(rep, h, st.o[ii].port, 17)
                            }
                        }
                    }
                }
            }
            2802 => {
                let it = self_idx.map(|i| st.o[i].it).unwrap_or(ptr::null_mut());
                if it.is_null() {
                    rp_err(rep, h, K_IO_RETURN_BAD_ARGUMENT)
                } else {
                    // SAFETY: `it` asignado con `calloc` bajo `IO_LOCK`.
                    let next_e = unsafe {
                        if (*it).pos >= (*it).n {
                            None
                        } else {
                            let e = *(*it).list.add((*it).pos);
                            (*it).pos += 1;
                            (*it).cur = e;
                            Some(e)
                        }
                    };
                    match next_e {
                        None => reply_port(rep, h, 0, 17),
                        Some(e) => {
                            let hp = st.ent_handle(e as usize);
                            reply_port(rep, h, hp, 17)
                        }
                    }
                }
            }
            2803 => {
                if let Some(si) = self_idx {
                    let it = st.o[si].it;
                    if !it.is_null() {
                        // SAFETY: `it` válido bajo `IO_LOCK`.
                        unsafe {
                            (*it).pos = 0;
                            (*it).valid = true;
                        }
                    }
                }
                rp_err(rep, h, KERN_SUCCESS)
            }
            2834 => {
                let valid = self_idx
                    .map(|i| {
                        let it = st.o[i].it;
                        // SAFETY: `it` válido si no nulo.
                        !it.is_null() && unsafe { (*it).valid }
                    })
                    .unwrap_or(false);
                rp_u32(rep, h, u32::from(valid))
            }
            2807 => {
                let it = self_idx.map(|i| st.o[i].it).unwrap_or(ptr::null_mut());
                // SAFETY: `it` válido si no nulo.
                let cur_ok = if !it.is_null() {
                    unsafe {
                        if (*it).cur >= 0 && (*it).depth < 8 {
                            Some(((*it).cur as usize, (*it).plane))
                        } else {
                            None
                        }
                    }
                } else {
                    None
                };
                match cur_ok {
                    None => rp_err(rep, h, K_IO_RETURN_BAD_ARGUMENT),
                    Some((cur, plane)) => {
                        let (l, cnt) = st.iter_collect(cur, plane, 0);
                        // SAFETY: `it` no nulo y `depth < 8`.
                        unsafe {
                            let d = (*it).depth;
                            (*it).stk[d] = IterFrame { list: (*it).list, n: (*it).n, pos: (*it).pos };
                            (*it).depth = d + 1;
                            (*it).list = l;
                            (*it).n = cnt;
                            (*it).pos = 0;
                        }
                        rp_err(rep, h, KERN_SUCCESS)
                    }
                }
            }
            2808 => {
                let it = self_idx.map(|i| st.o[i].it).unwrap_or(ptr::null_mut());
                // SAFETY: `it` válido si no nulo.
                let ok = if !it.is_null() {
                    unsafe {
                        if (*it).depth > 0 {
                            (*it).depth -= 1;
                            if !(*it).list.is_null() {
                                free((*it).list.cast());
                            }
                            let f = (*it).stk[(*it).depth];
                            (*it).list = f.list;
                            (*it).n = f.n;
                            (*it).pos = f.pos;
                            true
                        } else {
                            false
                        }
                    }
                } else {
                    false
                };
                rp_err(rep, h, if ok { KERN_SUCCESS } else { K_IO_RETURN_BAD_ARGUMENT })
            }
            2804 | 2873 | 2857 | 2874 | 2881 | 2880 => {
                let many = matches!(h.id, 2804 | 2857 | 2881);
                let res_exp = matches!(h.id, 2857 | 2874);
                q.ndr();
                let m = if matches!(h.id, 2804 | 2873) {
                    xml_parse(q.str_into(&mut sbuf1))
                } else if res_exp {
                    q.match_ool()
                } else {
                    any_parse(q.bytes())
                };
                if m.is_null() {
                    if res_exp { rp_port_res(rep, h, 0, K_IO_RETURN_BAD_ARGUMENT) } else { rp_err(rep, h, K_IO_RETURN_BAD_ARGUMENT) }
                } else {
                    let mut list = [0i32; IO_MAXENT];
                    let cnt = st.match_all(m, &mut list);
                    if many {
                        let alloc = if cnt > 0 { cnt } else { 1 };
                        // SAFETY: copia la lista de índices encontrados.
                        let l = unsafe { malloc(alloc * mem::size_of::<i32>()).cast::<i32>() };
                        if !l.is_null() && cnt > 0 {
                            // SAFETY: `l` tiene `cnt` elementos.
                            unsafe { ptr::copy_nonoverlapping(list.as_ptr(), l, cnt) };
                        }
                        match st.iter_new(l, cnt, PL_SERVICE) {
                            None => rp_err(rep, h, K_IO_RETURN_NO_MEMORY),
                            Some(ii) => {
                                let p = st.o[ii].port;
                                if res_exp { rp_port_res(rep, h, p, 0) } else { reply_port(rep, h, p, 17) }
                            }
                        }
                    } else if cnt == 0 {
                        if res_exp { rp_port_res(rep, h, 0, K_IO_RETURN_NOT_FOUND) } else { rp_err(rep, h, K_IO_RETURN_NOT_FOUND) }
                    } else {
                        let hp = st.ent_handle(list[0] as usize);
                        if res_exp { rp_port_res(rep, h, hp, 0) } else { reply_port(rep, h, hp, 17) }
                    }
                }
            }
            2844 | 2858 | 2882 => {
                q.ndr();
                let m = if h.id == 2844 {
                    xml_parse(q.str_into(&mut sbuf1))
                } else if h.id == 2858 {
                    q.match_ool()
                } else {
                    any_parse(q.bytes())
                };
                if ent < 0 || m.is_null() {
                    rp_err(rep, h, K_IO_RETURN_BAD_ARGUMENT)
                } else {
                    let ok = u32::from(st.match_entry(ent as usize, m));
                    if h.id == 2858 {
                        let n0 = reply_begin(rep, h, KERN_SUCCESS);
                        rep[n0..n0 + 4].copy_from_slice(&0i32.to_le_bytes());
                        rep[n0 + 4..n0 + 8].copy_from_slice(&ok.to_le_bytes());
                        n0 + 8
                    } else {
                        rp_u32(rep, h, ok)
                    }
                }
            }
            2868 | 2870 | 2884 => {
                q.ndr();
                let ty = q.str_into(&mut sbuf1);
                let m = if h.id == 2868 {
                    xml_parse(q.str_into(&mut sbuf2))
                } else if h.id == 2870 {
                    q.match_ool()
                } else {
                    any_parse(q.bytes())
                };
                let res_exp = h.id == 2870;
                let nref = (q.u32() as usize).min(8);
                let oidx = if m.is_null() { None } else { st.obj_new(K_NOTIF) };
                match oidx {
                    None => {
                        if res_exp { rp_port_res(rep, h, 0, K_IO_RETURN_BAD_ARGUMENT) } else { rp_err(rep, h, K_IO_RETURN_BAD_ARGUMENT) }
                    }
                    Some(oi) => {
                        let wake = if q.nport > 0 { q.port[0] } else { 0 };
                        let ntype = if ty == b"IOServiceTerminate" {
                            102
                        } else if ty == b"IOServiceFirstMatch" || ty == b"IOServiceMatched" {
                            101
                        } else {
                            100
                        };
                        let mut rref = [0u64; 8];
                        for slot in rref.iter_mut().take(nref) {
                            *slot = q.u64();
                        }
                        let mut list = [0i32; IO_MAXENT];
                        let cnt = if ntype == 102 { 0 } else { st.match_all(m, &mut list) };
                        let alloc = if cnt > 0 { cnt } else { 1 };
                        // SAFETY: asigna lista e iterador de notificación.
                        let (l, it) = unsafe {
                            let l = malloc(alloc * mem::size_of::<i32>()).cast::<i32>();
                            if !l.is_null() && cnt > 0 {
                                ptr::copy_nonoverlapping(list.as_ptr(), l, cnt);
                            }
                            let it = calloc(1, mem::size_of::<IoIter>()).cast::<IoIter>();
                            if !it.is_null() {
                                (*it).list = l;
                                (*it).n = cnt;
                                (*it).plane = PL_SERVICE;
                                (*it).valid = true;
                                (*it).cur = -1;
                            }
                            (l, it)
                        };
                        let _ = l;
                        st.o[oi].match_val = m;
                        st.o[oi].wake = wake;
                        st.o[oi].notif_type = ntype;
                        st.o[oi].rref = rref;
                        st.o[oi].nref = nref;
                        st.o[oi].it = it;
                        let oport = st.o[oi].port;
                        if cnt > 0 && wake != 0 {
                            pending_notif = Some((wake, oport, ntype, rref, nref));
                        }
                        if res_exp { rp_port_res(rep, h, oport, 0) } else { reply_port(rep, h, oport, 17) }
                    }
                }
            }
            2869 => {
                q.ndr();
                let _ = q.str_into(&mut sbuf1);
                let nref = (q.u32() as usize).min(8);
                match st.obj_new(K_NOTIF) {
                    None => rp_err(rep, h, K_IO_RETURN_NO_MEMORY),
                    Some(oi) => {
                        st.o[oi].wake = if q.nport > 0 { q.port[0] } else { 0 };
                        st.o[oi].notif_type = 160;
                        st.o[oi].ent = ent;
                        st.o[oi].nref = nref;
                        for i in 0..nref {
                            st.o[oi].rref[i] = q.u64();
                        }
                        reply_port(rep, h, st.o[oi].port, 17)
                    }
                }
            }
            2861 | 2860 => {
                q.ndr();
                let cn = q.str_into(&mut sbuf1);
                if cn == b"OSObject" {
                    rp_err(rep, h, K_IO_RETURN_NOT_FOUND)
                } else {
                    let mut found: Option<usize> = None;
                    for i in 0..st.ne {
                        let mut chain: [&[u8]; 16] = [b""; 16];
                        let mut k = 0usize;
                        chain[k] = st.e[i].cls_bytes();
                        k += 1;
                        let mut toks: [&[u8]; 16] = [b""; 16];
                        let mut nt = 0usize;
                        for tok in st.e[i].supers_bytes().split(|&b| b == b' ') {
                            if !tok.is_empty() && nt < 16 {
                                toks[nt] = tok;
                                nt += 1;
                            }
                        }
                        for t in (0..nt).rev() {
                            if k < 16 {
                                chain[k] = toks[t];
                                k += 1;
                            }
                        }
                        if k < 16 {
                            chain[k] = b"OSObject";
                            k += 1;
                        }
                        if let Some(pos) = chain[..k].iter().position(|&c| c == cn) {
                            let ans = if h.id == 2861 {
                                b"com.apple.iokit.IOKit" as &[u8]
                            } else if pos + 1 < k {
                                chain[pos + 1]
                            } else {
                                b"OSObject"
                            };
                            found = Some(copiar_cstr(&mut sbuf2, &[ans]));
                            break;
                        }
                    }
                    match found {
                        None => rp_err(rep, h, K_IO_RETURN_NOT_FOUND),
                        Some(len) => {
                            let n0 = reply_begin(rep, h, KERN_SUCCESS);
                            rp_str(rep, n0, &sbuf2[..len])
                        }
                    }
                }
            }
            2831 => rp_u32(rep, h, 0),
            2832 | 2890 | 2842 => rp_err(rep, h, KERN_SUCCESS),
            2856 => {
                let n0 = reply_begin(rep, h, KERN_SUCCESS);
                rep[n0..n0 + 8].copy_from_slice(&0x1eu64.to_le_bytes());
                rep[n0 + 8..n0 + 12].copy_from_slice(&0u32.to_le_bytes());
                rep[n0 + 12..n0 + 20].copy_from_slice(&0u64.to_le_bytes());
                n0 + 20
            }
            2875 => rp_u64(rep, h, 0),
            2876 => rp_err(rep, h, KERN_SUCCESS),
            2836 | 2837 | 2840 | 2841 => {
                let mut n0 = reply_begin(rep, h, KERN_SUCCESS);
                if h.id == 2836 {
                    rep[n0..n0 + 4].copy_from_slice(&0i32.to_le_bytes());
                    n0 += 4;
                }
                n0
            }
            2838 => rp_ool(rep, h, &[], false, 0),
            2839 => rp_u32(rep, h, 1),
            2862 => {
                if ent < 0 {
                    rp_port_res(rep, h, 0, K_IO_RETURN_BAD_ARGUMENT)
                } else {
                    q.ndr();
                    let ctype = q.u32() as i32;
                    if !st.e[ent as usize].uc {
                        rp_port_res(rep, h, 0, K_IO_RETURN_UNSUPPORTED)
                    } else {
                        match st.obj_new(K_CONNECT) {
                            None => rp_port_res(rep, h, 0, K_IO_RETURN_NO_MEMORY),
                            Some(ci) => {
                                st.o[ci].ent = ent;
                                st.o[ci].ctype = ctype;
                                rp_port_res(rep, h, st.o[ci].port, 0)
                            }
                        }
                    }
                }
            }
            2816 => {
                if let Some(si) = self_idx {
                    if st.o[si].kind == K_CONNECT {
                        st.o[si].closed = true;
                    }
                }
                rp_err(rep, h, KERN_SUCCESS)
            }
            2817 => {
                if let Some(si) = self_idx {
                    if st.o[si].kind == K_CONNECT && st.o[si].ent >= 0 {
                        let e = st.o[si].ent as usize;
                        let hp = st.ent_handle(e);
                        reply_port(rep, h, hp, 17)
                    } else {
                        rp_err(rep, h, K_IO_RETURN_BAD_ARGUMENT)
                    }
                } else {
                    rp_err(rep, h, K_IO_RETURN_BAD_ARGUMENT)
                }
            }
            2867 => {
                if let Some(si) = self_idx {
                    if st.o[si].kind == K_CONNECT && q.nport > 0 {
                        let k = hidq_of(st.o[si].ent);
                        if k >= 0 {
                            HIDQ_LOCK.bloquear().q[k as usize].port = q.port[0];
                        }
                    }
                }
                rp_err(rep, h, KERN_SUCCESS)
            }
            2820 | 2864 => rp_err(rep, h, KERN_SUCCESS),
            2863 => {
                let Some(si) = self_idx else {
                    return rp_err(rep, h, K_IO_RETURN_NO_DEVICE);
                };
                let obj = st.o[si];
                if obj.kind != K_CONNECT || obj.closed || obj.ent < 0 {
                    rp_err(rep, h, K_IO_RETURN_NO_DEVICE)
                } else {
                    q.ndr();
                    let mtype = q.u32();
                    let _addr = q.u64();
                    let _size = q.u64();
                    let _flags = q.u32();
                    let cls_len = copiar_cstr(&mut sbuf1, &[st.e[obj.ent as usize].cls_bytes()]);
                    let cls = &sbuf1[..cls_len];
                    if cls == b"IOHIDSystem" && mtype == 0 {
                        let m = st.hid_map();
                        if m.is_null() {
                            rp_err(rep, h, K_IO_RETURN_NO_MEMORY)
                        } else {
                            let n0 = reply_begin(rep, h, KERN_SUCCESS);
                            rep[n0..n0 + 8].copy_from_slice(&(m as usize as u64).to_le_bytes());
                            rep[n0 + 8..n0 + 16].copy_from_slice(&(HID_SHM_SIZE as u64).to_le_bytes());
                            n0 + 16
                        }
                    } else if cls == b"IOHIDEventDriver" && mtype == 0 {
                        let m = hidq_map(obj.ent);
                        if m.is_null() {
                            rp_err(rep, h, K_IO_RETURN_NO_MEMORY)
                        } else {
                            let n0 = reply_begin(rep, h, KERN_SUCCESS);
                            rep[n0..n0 + 8].copy_from_slice(&(m as usize as u64).to_le_bytes());
                            rep[n0 + 8..n0 + 16].copy_from_slice(&((HIDQ_SIZE + 12 + 28) as u64).to_le_bytes());
                            n0 + 16
                        }
                    } else if cls == FB_CLASS && matches!(mtype, 0 | 100 | 110) {
                        let m = if mtype == 100 { st.fb_cursor } else { st.fb_map() };
                        if m.is_null() {
                            rp_err(rep, h, if mtype == 100 { K_IO_RETURN_BAD_ARGUMENT } else { K_IO_RETURN_NO_MEMORY })
                        } else {
                            let n0 = reply_begin(rep, h, KERN_SUCCESS);
                            let sz = if mtype == 100 { st.fb_cursor_size as u64 } else { u64::from(FB_VRAM) };
                            rep[n0..n0 + 8].copy_from_slice(&(m as usize as u64).to_le_bytes());
                            rep[n0 + 8..n0 + 16].copy_from_slice(&sz.to_le_bytes());
                            n0 + 16
                        }
                    } else {
                        // SAFETY: formato literal y `sbuf1` NUL-terminado.
                        unsafe { logf_(c"    iokit: map_memory tipo=%u de %s sin implementar\n".as_ptr(), mtype, sbuf1.as_ptr()) };
                        rp_err(rep, h, K_IO_RETURN_UNSUPPORTED)
                    }
                }
            }
            2852 | 2815 | 2866 | 2872 | 2865 => {
                let Some(si) = self_idx else {
                    return rp_err(rep, h, K_IO_RETURN_NO_DEVICE);
                };
                let obj = st.o[si];
                if obj.kind != K_CONNECT || obj.closed || obj.ent < 0 {
                    rp_err(rep, h, K_IO_RETURN_NO_DEVICE)
                } else {
                    let var = h.id == 2872;
                    let cls_len = copiar_cstr(&mut sbuf1, &[st.e[obj.ent as usize].cls_bytes()]);
                    if h.id != 2865 && !var {
                        // SAFETY: formato literal y `sbuf1` NUL-terminado.
                        unsafe { logf_(c"    iokit: user client selector sin gancho (id=%d clase=%s)\n".as_ptr(), h.id, sbuf1.as_ptr()) };
                        return rp_err(rep, h, K_IO_RETURN_UNSUPPORTED);
                    }
                    q.ndr();
                    let selector = q.u32();
                    let nsin = (q.u32() as usize).min(16);
                    let mut sin = [0u64; 16];
                    for slot in sin.iter_mut().take(nsin) {
                        *slot = q.u64();
                    }
                    let inband = q.bytes();
                    let _ool_in = q.u64();
                    let _ool_in_size = q.u64();
                    let mut want_out = q.u32() as usize;
                    let mut want_sout = q.u32() as usize;
                    let mut var_sbuf = SBuf::new();
                    let (mut ool_out, mut ool_out_size) = if var {
                        // SAFETY: búfer temporal de 64 KiB para salida variable 2872.
                        let vp = unsafe { malloc(65536).cast::<u8>() };
                        if !vp.is_null() {
                            var_sbuf.p = vp;
                            var_sbuf.cap = 65536;
                            var_sbuf.n = 65536;
                            (0u64, 65536u64)
                        } else {
                            (0u64, 0u64)
                        }
                    } else {
                        (q.u64(), q.u64())
                    };
                    if q.p > q.b.len() {
                        want_out = 4096;
                        want_sout = 16;
                        if !var {
                            ool_out = 0;
                            ool_out_size = 0;
                        }
                    }
                    let cap_out = want_out.min(4096);
                    let cap_sout = want_sout.min(16);
                    let mut sout = [0u64; 16];
                    let mut outband = [0u8; 4096];
                    let var_slice = if var && !var_sbuf.p.is_null() {
                        // SAFETY: `var_sbuf.p` tiene 65536 bytes exclusivos.
                        Some(unsafe { slice::from_raw_parts_mut(var_sbuf.p, 65536) })
                    } else {
                        None
                    };
                    let mut uc = UcCall {
                        ent: obj.ent as usize,
                        selector,
                        sin: &sin[..nsin],
                        inband,
                        sout: &mut sout,
                        nsout: cap_sout,
                        outband: &mut outband,
                        noutband: cap_out,
                        ool_out,
                        ool_out_size,
                        ool_out_len: 0,
                        ool_out_varbuf: var_slice,
                    };
                    let Some(r) = dispatch_uc(&mut st, &sbuf1[..cls_len], &mut uc) else {
                        // SAFETY: formato literal y `sbuf1` NUL-terminado.
                        unsafe { logf_(c"    iokit: user client selector sin gancho (id=%d clase=%s)\n".as_ptr(), h.id, sbuf1.as_ptr()) };
                        return rp_err(rep, h, K_IO_RETURN_UNSUPPORTED);
                    };
                    // SAFETY: lectura de `trace_all`.
                    if unsafe { trace_all != 0 } || r != 0 {
                        // SAFETY: formato literal y `sbuf1` NUL-terminado.
                        unsafe { logf_(c"    iokit: <%d> %s selector %u -> 0x%x\n".as_ptr(), pid_actual(), sbuf1.as_ptr(), selector, r as u32) };
                    }
                    if r != 0 {
                        rp_err(rep, h, r)
                    } else {
                        let nout = uc.noutband.min(cap_out);
                        let nsout = uc.nsout.min(cap_sout);
                        let ool_len = uc.ool_out_len.min(uc.ool_out_size);
                        let _ = uc;
                        if var {
                            let vdata = if !var_sbuf.p.is_null() {
                                // SAFETY: `ool_len <= 65536`.
                                unsafe { slice::from_raw_parts(var_sbuf.p, ool_len as usize) }
                            } else {
                                &[]
                            };
                            let mut n0 = rp_ool(rep, h, vdata, false, 0) - 4;
                            let pad = (nout + 3) & !3;
                            rep[n0..n0 + 4].copy_from_slice(&(nout as u32).to_le_bytes());
                            rep[n0 + 4..n0 + 4 + pad].fill(0);
                            rep[n0 + 4..n0 + 4 + nout].copy_from_slice(&outband[..nout]);
                            n0 += 4 + pad;
                            rep[n0..n0 + 4].copy_from_slice(&(nsout as u32).to_le_bytes());
                            for (i, &val) in sout.iter().enumerate().take(nsout) {
                                rep[n0 + 4 + i * 8..n0 + 12 + i * 8].copy_from_slice(&val.to_le_bytes());
                            }
                            n0 += 4 + nsout * 8;
                            rep[n0..n0 + 4].copy_from_slice(&(ool_len as u32).to_le_bytes());
                            n0 + 4
                        } else {
                            let mut n0 = reply_begin(rep, h, KERN_SUCCESS);
                            let pad = (nout + 3) & !3;
                            rep[n0..n0 + 4].copy_from_slice(&(nout as u32).to_le_bytes());
                            rep[n0 + 4..n0 + 4 + pad].fill(0);
                            rep[n0 + 4..n0 + 4 + nout].copy_from_slice(&outband[..nout]);
                            n0 += 4 + pad;
                            rep[n0..n0 + 4].copy_from_slice(&(nsout as u32).to_le_bytes());
                            for (i, &val) in sout.iter().enumerate().take(nsout) {
                                rep[n0 + 4 + i * 8..n0 + 12 + i * 8].copy_from_slice(&val.to_le_bytes());
                            }
                            n0 += 4 + nsout * 8;
                            rep[n0..n0 + 8].copy_from_slice(&ool_len.to_le_bytes());
                            n0 + 8
                        }
                    }
                }
            }
            _ => {
                // SAFETY: formato literal.
                unsafe { logf_(c"    iokit: id=%d sin implementar\n".as_ptr(), h.id) };
                *handled = false;
                0
            }
        }
    };
    if let Some((wake, oport, ntype, rref, nref)) = pending_notif {
        notif_send_msg(wake, oport, ntype, &rref, nref);
    }
    n
}
