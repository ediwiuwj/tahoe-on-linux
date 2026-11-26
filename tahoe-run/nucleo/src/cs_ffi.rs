//! Frontera FFI de firma de código y utilidades `/proc` (reemplazo completo de `emu_cs.c`).
//!
//! Exporta `proc_dir`, `exe_host_path`, `cs_file_platform`, `exe_uuid` y `emu_cs_init`,
//! y registra `csops` (169) y `csops_audittoken` (170).
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::{c_char, c_int, c_long, c_void};
use core::{ptr, slice};

use super::cs::{
    CS_WHOLE, buscar_lc_code_signature, buscar_lc_uuid, cd_hash20, cs_cadena_cd, cs_cd_rank,
    cs_status_flags, es_plataforma_apple, estado_proc_stat, extraer_arg3_cmdline,
    extraer_blob_superblob, fat_x86_64_offset, macho64_cabecera,
};
use super::runtime_ffi::{
    Ctx, D_EFAULT, D_EINVAL, D_ENOENT, D_ENOMEM, D_ERANGE, D_ESRCH, escribir_invitado,
    escribir_u32, escribir_u64, getpid, logf_, reg_bsd,
};

const O_RDONLY_CLOEXEC: c_int = 0x80000;
const O_RDONLY_DIR_CLOEXEC: c_int = 0x90000; // O_RDONLY | O_DIRECTORY (0200000 = 0x10000) | O_CLOEXEC (0x80000)
const SYS_GETDENTS64: c_long = 217;

extern "C" {
    fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
    fn read(fd: c_int, buf: *mut u8, n: usize) -> isize;
    fn pread(fd: c_int, buf: *mut c_void, count: usize, offset: i64) -> isize;
    fn close(fd: c_int) -> c_int;
    fn malloc(size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    fn syscall(n: c_long, ...) -> c_long;
}

/// Búfer dinámico propio con liberación automática en `Drop`.
struct BufMalloc {
    ptr: *mut u8,
    len: usize,
}

impl BufMalloc {
    fn nuevo(len: usize) -> Option<Self> {
        // `malloc(0)` puede devolver NULL; reservamos al menos 1 byte igual que `emu_cs.c`.
        let alloc = if len == 0 { 1 } else { len };
        // SAFETY: `malloc` devuelve memoria propia sin inicializar o NULL.
        let p = unsafe { malloc(alloc) }.cast::<u8>();
        if p.is_null() {
            None
        } else {
            Some(Self { ptr: p, len })
        }
    }

    fn as_slice(&self) -> &[u8] {
        // SAFETY: `ptr` es válido para `len` bytes durante la vida de `self`.
        unsafe { slice::from_raw_parts(self.ptr, self.len) }
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: `ptr` es válido y exclusivo para `len` bytes.
        unsafe { slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

impl Drop for BufMalloc {
    fn drop(&mut self) {
        // SAFETY: `ptr` fue asignado con `malloc` y pertenece exclusivamente a `self`.
        unsafe { free(self.ptr.cast()) };
    }
}

fn escribir_cstr(dst: &mut [u8], partes: &[&[u8]]) -> usize {
    if dst.is_empty() {
        return 0;
    }
    let max = dst.len() - 1;
    let mut pos = 0;
    for parte in partes {
        let k = parte.len().min(max - pos);
        dst[pos..pos + k].copy_from_slice(&parte[..k]);
        pos += k;
    }
    dst[pos] = 0;
    pos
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

fn proc_state(dir: &[u8]) -> u8 {
    let mut ruta = [0u8; 160];
    let _ = escribir_cstr(&mut ruta, &[dir, b"/stat"]);
    // SAFETY: `ruta` está terminada en NUL.
    let fd = unsafe { open(ruta.as_ptr().cast(), O_RDONLY_CLOEXEC) };
    if fd < 0 {
        return 0;
    }
    let mut b = [0u8; 512];
    // SAFETY: `b` es un búfer propio de 512 bytes.
    let n = unsafe { read(fd, b.as_mut_ptr(), b.len() - 1) };
    // SAFETY: `fd` fue abierto arriba.
    unsafe { close(fd) };
    if n <= 0 {
        return 0;
    }
    estado_proc_stat(&b[..n as usize])
}

fn proc_dir_bytes(pid_in: c_int, out: &mut [u8]) -> Option<usize> {
    // SAFETY: `getpid` no tiene precondiciones.
    let pid = if pid_in <= 0 { unsafe { getpid() } } else { pid_in };
    let mut num = [0u8; 16];
    let pid_str = fmt_i32(pid, &mut num);
    let n = escribir_cstr(out, &[b"/proc/", pid_str]);
    let st = proc_state(&out[..n]);
    if st == 0 {
        return None;
    }
    if st != b'Z' && st != b'X' {
        return Some(n);
    }

    let mut tdir = [0u8; 64];
    let tdir_len = escribir_cstr(&mut tdir, &[b"/proc/", pid_str, b"/task"]);
    // SAFETY: `tdir` está terminado en NUL.
    let dfd = unsafe { open(tdir.as_ptr().cast(), O_RDONLY_DIR_CLOEXEC) };
    if dfd < 0 {
        return None;
    }
    let mut dbuf = [0u8; 4096];
    let mut encontrado: Option<usize> = None;
    loop {
        // SAFETY: `SYS_GETDENTS64` escribe registros `linux_dirent64` en `dbuf`.
        let got = unsafe { syscall(SYS_GETDENTS64, dfd, dbuf.as_mut_ptr(), dbuf.len()) };
        if got <= 0 {
            break;
        }
        let mut pos = 0usize;
        let total = got as usize;
        while pos + 19 <= total {
            let reclen = u16::from_ne_bytes([dbuf[pos + 16], dbuf[pos + 17]]) as usize;
            if reclen < 19 || pos + reclen > total {
                break;
            }
            let nombre_slice = &dbuf[pos + 19..pos + reclen];
            let nlen = nombre_slice
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(nombre_slice.len());
            let nombre = &nombre_slice[..nlen];
            pos += reclen;
            if nombre.is_empty() || nombre[0] == b'.' || nombre == pid_str {
                continue;
            }
            let mut td = [0u8; 128];
            let td_len = escribir_cstr(&mut td, &[&tdir[..tdir_len], b"/", nombre]);
            let ts = proc_state(&td[..td_len]);
            if ts != 0 && ts != b'Z' && ts != b'X' {
                encontrado = Some(escribir_cstr(out, &[&td[..td_len]]));
                break;
            }
        }
        if encontrado.is_some() {
            break;
        }
    }
    // SAFETY: `dfd` fue abierto arriba.
    unsafe { close(dfd) };
    encontrado
}

/// Directorio `/proc/<pid>` (o el de un hilo vivo si el líder es zombi). Devuelve `0` o `-1`.
///
/// # Safety
/// `out` debe ser un búfer escribible de al menos `cap` bytes.
// SAFETY: símbolo único que coincide con `int proc_dir(int, char*, size_t)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn proc_dir(pid: c_int, out: *mut c_char, cap: usize) -> c_int {
    if out.is_null() || cap == 0 {
        return -1;
    }
    // SAFETY: el llamador garantiza `cap` bytes escribibles en `out`.
    let dst = unsafe { slice::from_raw_parts_mut(out.cast::<u8>(), cap) };
    if proc_dir_bytes(pid, dst).is_some() {
        0
    } else {
        -1
    }
}

fn exe_host_path_bytes(pid: c_int, out: &mut [u8]) -> bool {
    let mut dir = [0u8; 128];
    let Some(dlen) = proc_dir_bytes(pid, &mut dir) else {
        return false;
    };
    let mut p = [0u8; 160];
    let _ = escribir_cstr(&mut p, &[&dir[..dlen], b"/cmdline"]);
    // SAFETY: `p` está terminado en NUL.
    let fd = unsafe { open(p.as_ptr().cast(), O_RDONLY_CLOEXEC) };
    if fd < 0 {
        return false;
    }
    let mut buf = [0u8; 8192];
    // SAFETY: `buf` es un búfer propio de 8192 bytes.
    let n = unsafe { read(fd, buf.as_mut_ptr(), buf.len() - 1) };
    // SAFETY: `fd` fue abierto arriba.
    unsafe { close(fd) };
    if n <= 0 {
        return false;
    }
    let Some(arg3) = extraer_arg3_cmdline(&buf[..n as usize]) else {
        return false;
    };
    let _ = escribir_cstr(out, &[arg3]);
    true
}

/// Ruta en el anfitrión del ejecutable de macOS del proceso `pid`. Devuelve `0` o `-1`.
///
/// # Safety
/// `out` debe ser un búfer escribible de al menos `cap` bytes.
// SAFETY: símbolo único que coincide con `int exe_host_path(int, char*, size_t)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exe_host_path(pid: c_int, out: *mut c_char, cap: usize) -> c_int {
    if out.is_null() || cap == 0 {
        return -1;
    }
    // SAFETY: el llamador garantiza `cap` bytes escribibles en `out`.
    let dst = unsafe { slice::from_raw_parts_mut(out.cast::<u8>(), cap) };
    if exe_host_path_bytes(pid, dst) { 0 } else { -1 }
}

fn slice_offset_fd(fd: c_int) -> Option<u64> {
    let mut h = [0u8; 4096];
    // SAFETY: `h` es un búfer propio de 4096 bytes.
    let n = unsafe { pread(fd, h.as_mut_ptr().cast(), h.len(), 0) };
    if n < 32 {
        return None;
    }
    fat_x86_64_offset(&h[..n as usize])
}

/// Lee el blob de firma de la ranura `slot` (o el SuperBlob completo con `CS_WHOLE`).
/// Devuelve `Err(D_ENOMEM)` si falla `malloc`, `Ok(None)` si no hay firma o ranura.
fn cs_blob_fd(fd: c_int, slot: u32) -> Result<Option<BufMalloc>, c_long> {
    let mut h = [0u8; 4096];
    // SAFETY: `h` es un búfer propio de 4096 bytes.
    let n0 = unsafe { pread(fd, h.as_mut_ptr().cast(), h.len(), 0) };
    if n0 < 32 {
        return Ok(None);
    }
    let Some(base) = fat_x86_64_offset(&h[..n0 as usize]) else {
        return Ok(None);
    };
    let hdr_slice = if base != 0 {
        // SAFETY: `h` es propio y `base` es el desplazamiento de la rebanada x86_64.
        let n1 = unsafe { pread(fd, h.as_mut_ptr().cast(), h.len(), base as i64) };
        if n1 < 32 {
            return Ok(None);
        }
        &h[..n1 as usize]
    } else {
        &h[..n0 as usize]
    };
    let Some((ncmds, sizeofcmds)) = macho64_cabecera(hdr_slice) else {
        return Ok(None);
    };
    let lc = BufMalloc::nuevo(sizeofcmds as usize).ok_or(D_ENOMEM)?;
    // SAFETY: `lc` tiene `sizeofcmds` bytes escribibles.
    if unsafe { pread(fd, lc.ptr.cast(), lc.len, (base + 32) as i64) } != lc.len as isize {
        return Ok(None);
    }
    let Some((doff, dsz)) = buscar_lc_code_signature(lc.as_slice(), ncmds) else {
        return Ok(None);
    };
    let Ok(dsz_u) = usize::try_from(dsz) else {
        return Err(D_ENOMEM);
    };
    let sb = BufMalloc::nuevo(dsz_u).ok_or(D_ENOMEM)?;
    if dsz_u < 12 {
        return Ok(None);
    }
    // SAFETY: `sb` tiene `dsz_u` bytes escribibles.
    if unsafe { pread(fd, sb.ptr.cast(), dsz_u, (base + doff) as i64) } != dsz_u as isize {
        return Ok(None);
    }
    let Some(blob) = extraer_blob_superblob(sb.as_slice(), slot) else {
        return Ok(None);
    };
    let mut out = BufMalloc::nuevo(blob.len()).ok_or(D_ENOMEM)?;
    out.as_mut_slice().copy_from_slice(blob);
    Ok(Some(out))
}

fn cs_blob_pid(pid: c_int, slot: u32) -> Result<Option<BufMalloc>, c_long> {
    let mut path = [0u8; 4096];
    if !exe_host_path_bytes(pid, &mut path) {
        return Ok(None);
    }
    // SAFETY: `path` está terminado en NUL.
    let fd = unsafe { open(path.as_ptr().cast(), O_RDONLY_CLOEXEC) };
    if fd < 0 {
        return Ok(None);
    }
    let res = cs_blob_fd(fd, slot);
    // SAFETY: `fd` fue abierto arriba.
    unsafe { close(fd) };
    res
}

/// Comprueba si el archivo `fd` lleva firma de plataforma de Apple: `1` sí, `0` no, `-1` sin firma.
// SAFETY: símbolo único que coincide con `int cs_file_platform(int)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn cs_file_platform(fd: c_int) -> c_int {
    let Ok(Some(cd)) = cs_blob_fd(fd, 0) else {
        return -1;
    };
    match es_plataforma_apple(cd.as_slice()) {
        Some(true) => 1,
        Some(false) => 0,
        None => -1,
    }
}

/// Extrae el `LC_UUID` de 16 bytes del ejecutable de macOS del proceso `pid`. Devuelve `0` o `-1`.
///
/// # Safety
/// `out` debe apuntar a un búfer escribible de 16 bytes.
// SAFETY: símbolo único que coincide con `int exe_uuid(int, uint8_t[16])` en `tahoe.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exe_uuid(pid: c_int, out: *mut u8) -> c_int {
    if out.is_null() {
        return -1;
    }
    let mut path = [0u8; 4096];
    if !exe_host_path_bytes(pid, &mut path) {
        return -1;
    }
    // SAFETY: `path` está terminado en NUL.
    let fd = unsafe { open(path.as_ptr().cast(), O_RDONLY_CLOEXEC) };
    if fd < 0 {
        return -1;
    }
    let mut res = -1;
    if let Some(base) = slice_offset_fd(fd) {
        let mut h = [0u8; 32];
        // SAFETY: `h` es propio de 32 bytes.
        if unsafe { pread(fd, h.as_mut_ptr().cast(), 32, base as i64) } == 32 {
            if let Some((ncmds, sizeofcmds)) = macho64_cabecera(&h) {
                if sizeofcmds < (1u32 << 20) {
                    if let Some(lc) = BufMalloc::nuevo(sizeofcmds as usize) {
                        // SAFETY: `lc` tiene `sizeofcmds` bytes escribibles.
                        if unsafe { pread(fd, lc.ptr.cast(), lc.len, (base + 32) as i64) }
                            == lc.len as isize
                        {
                            if let Some(uuid) = buscar_lc_uuid(lc.as_slice(), ncmds) {
                                // SAFETY: el llamador garantiza 16 bytes escribibles en `out`.
                                unsafe { ptr::copy_nonoverlapping(uuid.as_ptr(), out, 16) };
                                res = 0;
                            }
                        }
                    }
                }
            }
        }
    }
    // SAFETY: `fd` fue abierto arriba.
    unsafe { close(fd) };
    res
}

fn copy_token(blob: Option<&[u8]>, uaddr: u64, usize_arg: u64) -> c_long {
    if usize_arg < 8 {
        return -D_ERANGE;
    }
    let Some(b) = blob else {
        return escribir_invitado(uaddr, &[0u8; 8]).map_or_else(|e| e, |()| 0);
    };
    if usize_arg < b.len() as u64 {
        let mut hdr = [0u8; 8];
        if b.len() >= 4 {
            hdr[..4].copy_from_slice(&b[..4]);
        }
        hdr[4..8].copy_from_slice(&(b.len() as u32).to_be_bytes());
        return match escribir_invitado(uaddr, &hdr) {
            Ok(()) => -D_ERANGE,
            Err(_) => -D_EFAULT,
        };
    }
    escribir_invitado(uaddr, b).map_or_else(|e| e, |()| 0)
}

fn cs_ops(pid: c_int, op: c_int, uaddr: u64, usize_arg: u64) -> c_long {
    match op {
        0 => {
            // CS_OPS_STATUS
            if usize_arg < 4 {
                return -D_EINVAL;
            }
            let cd = match cs_blob_pid(pid, 0) {
                Ok(v) => v,
                Err(e) => return -e,
            };
            let st = if let Some(ref cdb) = cd {
                if es_plataforma_apple(cdb.as_slice()).is_some() {
                    let ent = match cs_blob_pid(pid, 5) {
                        Ok(v) => v,
                        Err(e) => return -e,
                    };
                    cs_status_flags(cdb.as_slice(), ent.is_some())
                } else {
                    0
                }
            } else {
                0
            };
            escribir_u32(uaddr, st).map_or_else(|e| e, |()| 0)
        }
        7 | 16 => {
            // ENTITLEMENTS_BLOB (5) / DER_ENTITLEMENTS_BLOB (7)
            let slot = if op == 7 { 5 } else { 7 };
            let b = match cs_blob_pid(pid, slot) {
                Ok(v) => v,
                Err(e) => return -e,
            };
            copy_token(b.as_ref().map(BufMalloc::as_slice), uaddr, usize_arg)
        }
        10 => {
            // BLOB: SuperBlob completo
            let b = match cs_blob_pid(pid, CS_WHOLE) {
                Ok(v) => v,
                Err(e) => return -e,
            };
            let Some(ref sb) = b else {
                return -D_EINVAL;
            };
            copy_token(Some(sb.as_slice()), uaddr, usize_arg)
        }
        11 | 14 => {
            // IDENTITY / TEAMID
            let cd = match cs_blob_pid(pid, 0) {
                Ok(v) => v,
                Err(e) => return -e,
            };
            let cadena = cd.as_ref().and_then(|c| cs_cadena_cd(c.as_slice(), op == 14));
            let Some(s) = cadena else {
                return if op == 14 {
                    -D_ENOENT
                } else {
                    copy_token(None, uaddr, usize_arg)
                };
            };
            let tot = s.len() + 8;
            let Some(mut tmp) = BufMalloc::nuevo(tot) else {
                return -D_ENOMEM;
            };
            let dst = tmp.as_mut_slice();
            dst[..4].fill(0);
            dst[4..8].copy_from_slice(&(tot as u32).to_be_bytes());
            dst[8..].copy_from_slice(s);
            copy_token(Some(tmp.as_slice()), uaddr, usize_arg)
        }
        5 => {
            // CDHASH: CodeDirectory de mejor hash entre ranura 0 y 0x1000..0x1005
            if usize_arg < 20 {
                return -D_EINVAL;
            }
            let mut best = match cs_blob_pid(pid, 0) {
                Ok(v) => v,
                Err(e) => return -e,
            };
            for slot in 0x1000u32..0x1005u32 {
                let alt = match cs_blob_pid(pid, slot) {
                    Ok(v) => v,
                    Err(e) => return -e,
                };
                if let Some(a) = alt {
                    let ra = cs_cd_rank(a.as_slice());
                    let rb = best.as_ref().map_or(0, |b| cs_cd_rank(b.as_slice()));
                    if ra > rb {
                        best = Some(a);
                    }
                }
            }
            let Some(ref b) = best else {
                return -D_EINVAL;
            };
            if es_plataforma_apple(b.as_slice()).is_none() {
                return -D_EINVAL;
            }
            let h = cd_hash20(b.as_slice());
            escribir_invitado(uaddr, &h).map_or_else(|e| e, |()| 0)
        }
        6 => {
            // PIDOFFSET
            if usize_arg < 8 {
                return -D_EINVAL;
            }
            let mut path = [0u8; 4096];
            if !exe_host_path_bytes(pid, &mut path) {
                return -D_ESRCH;
            }
            // SAFETY: `path` está terminado en NUL.
            let fd = unsafe { open(path.as_ptr().cast(), O_RDONLY_CLOEXEC) };
            if fd < 0 {
                return -D_ESRCH;
            }
            let off = slice_offset_fd(fd);
            // SAFETY: `fd` fue abierto arriba.
            unsafe { close(fd) };
            let Some(v) = off else {
                return -D_EINVAL;
            };
            escribir_u64(uaddr, v).map_or_else(|e| e, |()| 0)
        }
        _ => {
            // SAFETY: formato literal con un entero `op`.
            unsafe { logf_(c"    csops: operación %d sin implementar\n".as_ptr(), op) };
            -D_EINVAL
        }
    }
}

unsafe extern "C" fn bsd_csops(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador BSD.
    let (pid, op, addr, sz) = unsafe { ((*c).a[0] as c_int, (*c).a[1] as c_int, (*c).a[2], (*c).a[3]) };
    cs_ops(pid, op, addr, sz)
}

/// Registra `csops` (169) y `csops_audittoken` (170).
// SAFETY: símbolo único que coincide con `void emu_cs_init(void)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn emu_cs_init() {
    // SAFETY: registro de manejadores `EmuFn` durante la inicialización.
    unsafe {
        reg_bsd(169, bsd_csops);
        reg_bsd(170, bsd_csops);
    }
}
