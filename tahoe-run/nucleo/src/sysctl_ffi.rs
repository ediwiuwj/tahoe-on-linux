//! Frontera FFI de `sysctl` (reemplazo completo de `emu_sysctl.c`).
//!
//! Exporta `emu_sysctl_init`, `bsd_sysctl`, `smbios`, `smbios_target` y `net_name_to_linux`,
//! y registra la syscall BSD 202 (`sysctl`).
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::{CStr, c_char, c_int, c_long, c_uint, c_void};
use core::sync::atomic::{AtomicI64, Ordering};
use core::{mem, ptr, slice};

use super::candado::reloj;
use super::cs_ffi::proc_dir;
use super::net::{AF_INET6_LINUX, AF_INET_LINUX};
use super::runtime_ffi::{
    Cerrojo, Ctx, D_EFAULT, D_EINVAL, D_ENOENT, D_ENOMEM, D_EPERM, D_ESRCH, access, escribir_invitado,
    escribir_u64, getpid, leer_invitado, leer_u64, logf_, mach_trace, reg_bsd, trace_all,
};
use super::sysctl::{
    CTL_HW, CTL_KERN, IFF_BROADCAST, IFF_LOOPBACK, IFF_POINTOPOINT, KPROC_MAX, KPROC_SIZE, Kind,
    buscar_por_mib, buscar_por_nombre, codificar_formato_meta, codificar_kinfo_proc, dflags,
    extraer_euid_environ, extraer_guest_argv, inicializar_boot_session, mezclar_boot_session,
    parsear_loadavg, parsear_meminfo_swap, parsear_proc_stat, parsear_ruta_proc, sa_rlen,
    siguiente_mib, smbios_buscar, smbios_target_por_modelo, valor_entero_resuelto,
    vfsconf_por_tipo,
};

const O_RDONLY_CLOEXEC: c_int = 0x80000;
const O_RDONLY_DIR_CLOEXEC: c_int = 0x90000;
const CLOCK_REALTIME: c_int = 0;
const CLOCK_BOOTTIME: c_int = 7;
const SC_CLK_TCK: c_int = 2;
const SC_PAGESIZE: c_int = 30;
const SC_NPROCESSORS_ONLN: c_int = 84;
const SC_PHYS_PAGES: c_int = 85;
const AF_PACKET_LINUX: u16 = 17;
const SYS_GETDENTS64: c_long = 217;
const D_ENOTSUP: c_long = 45;

#[repr(C)]
struct Ifaddrs {
    ifa_next: *mut Ifaddrs,
    ifa_name: *mut c_char,
    ifa_flags: c_uint,
    _pad: c_uint,
    ifa_addr: *mut u8,
    ifa_netmask: *mut u8,
    ifa_ifu: *mut u8,
    ifa_data: *mut c_void,
}

const _: () = {
    assert!(mem::size_of::<Ifaddrs>() == 56);
    assert!(mem::offset_of!(Ifaddrs, ifa_flags) == 16);
    assert!(mem::offset_of!(Ifaddrs, ifa_addr) == 24);
    assert!(mem::offset_of!(Ifaddrs, ifa_netmask) == 32);
    assert!(mem::offset_of!(Ifaddrs, ifa_ifu) == 40);
};

extern "C" {
    static tahoe_root: *const c_char;
    fn darwin_dev(ma: c_uint, mi: c_uint) -> u32;
    fn vfs_fsids(out: *mut u32, max: c_int) -> c_int;
    fn osvariant_status_get() -> u64;
    fn osvariant_status_set(v: u64) -> c_int;

    fn getenv(name: *const c_char) -> *const c_char;
    fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
    fn read(fd: c_int, buf: *mut u8, n: usize) -> isize;
    fn close(fd: c_int) -> c_int;
    fn readlink(path: *const c_char, buf: *mut c_char, bufsiz: usize) -> isize;
    fn sysconf(name: c_int) -> c_long;
    fn getsid(pid: c_int) -> c_int;
    fn getpgid(pid: c_int) -> c_int;
    fn getifaddrs(ifap: *mut *mut Ifaddrs) -> c_int;
    fn freeifaddrs(ifa: *mut Ifaddrs);
    fn if_nametoindex(ifname: *const c_char) -> c_uint;
    fn calloc(nmemb: usize, size: usize) -> *mut c_void;
    fn realloc(p: *mut c_void, size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    fn syscall(n: c_long, ...) -> c_long;
}

static NCPU: AtomicI64 = AtomicI64::new(1);
static MEMSIZE: AtomicI64 = AtomicI64::new(0);

struct EstadoSmbios {
    cargado: bool,
    buf: [u8; 2048],
    len: usize,
    val: [[u8; 128]; 8],
    k: usize,
}

static SMBIOS: Cerrojo<EstadoSmbios> = Cerrojo::nuevo(EstadoSmbios {
    cargado: false,
    buf: [0; 2048],
    len: 0,
    val: [[0; 128]; 8],
    k: 0,
});

struct EstadoBoot {
    boot_session: [u8; 40],
    sb_sentinel: [u8; 16],
    mixed: bool,
}

static BOOT: Cerrojo<EstadoBoot> = Cerrojo::nuevo(EstadoBoot {
    boot_session: *b"B0070000-0000-4000-8000-000000000003\0\0\0\0",
    sb_sentinel: *b".sb-00000000\0\0\0\0",
    mixed: false,
});

struct SelfExe {
    cargado: bool,
    buf: [u8; 512],
    len: usize,
}

static SELF_EXE: Cerrojo<SelfExe> = Cerrojo::nuevo(SelfExe {
    cargado: false,
    buf: [0; 512],
    len: 0,
});

struct OsBuildCache {
    cargado: bool,
    buf: [u8; 40],
    len: usize,
    prod: [u8; 40],
    prod_len: usize,
}

static OS_BUILD: Cerrojo<OsBuildCache> = Cerrojo::nuevo(OsBuildCache {
    cargado: false,
    buf: [0; 40],
    len: 0,
    prod: [0; 40],
    prod_len: 0,
});

fn cargar_os_version(st: &mut OsBuildCache) {
    if st.cargado {
        return;
    }
    st.cargado = true;
    let mut def_build = b"25G83".as_slice();
    let mut def_prod = b"26.6.2".as_slice();
    let mut enc_build = [0u8; 40];
    let mut enc_blen = 0usize;
    let mut enc_prod = [0u8; 40];
    let mut enc_plen = 0usize;
    // SAFETY: `tahoe_root` es fijo desde el arranque.
    let rp = unsafe { tahoe_root };
    if !rp.is_null() {
        // SAFETY: `rp` es una cadena C válida.
        let rb = unsafe { CStr::from_ptr(rp) }.to_bytes();
        let mut ruta = [0u8; 4200];
        let mut pos = 0usize;
        for parte in [rb, b"/System/Library/CoreServices/SystemVersion.plist".as_slice()] {
            let k = parte.len().min(ruta.len() - 1 - pos);
            ruta[pos..pos + k].copy_from_slice(&parte[..k]);
            pos += k;
        }
        ruta[pos] = 0;
        let mut xml = [0u8; 4096];
        if let Some(n) = leer_archivo(ruta.as_ptr().cast(), &mut xml) {
            if let Some(bv) = crate::iokit_linux::extraer_build_version_plist(&xml[..n]) {
                let k = bv.len().min(enc_build.len() - 1);
                enc_build[..k].copy_from_slice(&bv[..k]);
                enc_blen = k;
            }
            if let Some(pv) = crate::iokit_linux::extraer_product_version_plist(&xml[..n]) {
                let k = pv.len().min(enc_prod.len() - 1);
                enc_prod[..k].copy_from_slice(&pv[..k]);
                enc_plen = k;
            }
        }
    }
    if enc_blen > 0 {
        def_build = &enc_build[..enc_blen];
    }
    if enc_plen > 0 {
        def_prod = &enc_prod[..enc_plen];
    }
    let kb = def_build.len().min(st.buf.len() - 1);
    st.buf[..kb].copy_from_slice(&def_build[..kb]);
    st.buf[kb] = 0;
    st.len = kb;
    let kp = def_prod.len().min(st.prod.len() - 1);
    st.prod[..kp].copy_from_slice(&def_prod[..kp]);
    st.prod[kp] = 0;
    st.prod_len = kp;
}

/// Lee `ProductBuildVersion` desde `$TAHOE_ROOT/System/Library/CoreServices/SystemVersion.plist`
/// (p. ej. `25G342` en macOS 26.7.3 completo o `25G83` en Recovery) y lo guarda en `out`.
pub(crate) fn os_build_version_en(out: &mut [u8; 40]) -> usize {
    let mut st = OS_BUILD.bloquear();
    cargar_os_version(&mut st);
    let k = st.len.min(out.len() - 1);
    out[..k].copy_from_slice(&st.buf[..k]);
    out[k] = 0;
    k
}

/// Lee `ProductVersion` desde `$TAHOE_ROOT/System/Library/CoreServices/SystemVersion.plist`
/// (p. ej. `26.7.3` en macOS completo o `26.6.2` en Recovery) y lo guarda en `out`.
fn os_product_version_en(out: &mut [u8; 40]) -> usize {
    let mut st = OS_BUILD.bloquear();
    cargar_os_version(&mut st);
    let k = st.prod_len.min(out.len() - 1);
    out[..k].copy_from_slice(&st.prod[..k]);
    out[k] = 0;
    k
}

/// Búfer dinámico creciente sobre `calloc`/`realloc`/`free` con tope de seguridad.
struct BufDin {
    ptr: *mut u8,
    cap: usize,
}

impl BufDin {
    fn nuevo(cap: usize) -> Option<Self> {
        // SAFETY: `calloc(1, cap)` asigna `cap` bytes inicializados a cero y devuelve NULL si falla.
        let p = unsafe { calloc(1, cap) }.cast::<u8>();
        if p.is_null() { None } else { Some(Self { ptr: p, cap }) }
    }

    fn reservar(&mut self, need: usize, tope: usize) -> bool {
        if need <= self.cap {
            return true;
        }
        if need > tope {
            return false;
        }
        let mut nc = if self.cap == 0 { 4096 } else { self.cap };
        while nc < need {
            if nc >= tope {
                return false;
            }
            nc = (nc * 2).min(tope);
        }
        // SAFETY: `self.ptr` proviene de `calloc`/`realloc` y `nc > 0`.
        let t = unsafe { realloc(self.ptr.cast(), nc) }.cast::<u8>();
        if t.is_null() {
            return false;
        }
        // SAFETY: `t` tiene al menos `nc` bytes y `nc >= self.cap`; ponemos a cero la cola nueva.
        unsafe { ptr::write_bytes(t.add(self.cap), 0, nc - self.cap) };
        self.ptr = t;
        self.cap = nc;
        true
    }

    fn slice(&self, len: usize) -> &[u8] {
        debug_assert!(len <= self.cap);
        // SAFETY: `self.ptr` apunta a `self.cap` bytes válidos e inicializados y `len <= self.cap`.
        unsafe { slice::from_raw_parts(self.ptr, len) }
    }

    fn slice_mut(&mut self, len: usize) -> &mut [u8] {
        debug_assert!(len <= self.cap);
        // SAFETY: `self` tiene acceso exclusivo a `self.ptr` con `self.cap >= len` bytes inicializados.
        unsafe { slice::from_raw_parts_mut(self.ptr, len) }
    }
}

impl Drop for BufDin {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: `self.ptr` fue asignado por `calloc`/`realloc` y se libera exactamente una vez.
            unsafe { free(self.ptr.cast()) };
        }
    }
}

fn leer_archivo(path: *const c_char, dst: &mut [u8]) -> Option<usize> {
    if dst.is_empty() {
        return None;
    }
    // SAFETY: el llamador pasa una ruta C terminada en NUL; `O_RDONLY | O_CLOEXEC`.
    let fd = unsafe { open(path, O_RDONLY_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    let mut total = 0usize;
    let max = dst.len() - 1;
    while total < max {
        // SAFETY: `total < max < dst.len()`, el destino está dentro de `dst` y `fd` está abierto.
        let n = unsafe { read(fd, dst.as_mut_ptr().add(total), max - total) };
        if n <= 0 {
            break;
        }
        total += n as usize;
    }
    // SAFETY: `fd` fue abierto por este bloque y se cierra una sola vez.
    unsafe { close(fd) };
    dst[total] = 0;
    Some(total)
}

fn escribir_cstr(dst: &mut [u8], partes: &[&[u8]]) -> usize {
    if dst.is_empty() {
        return 0;
    }
    let max = dst.len() - 1;
    let mut pos = 0;
    for p in partes {
        let k = p.len().min(max - pos);
        dst[pos..pos + k].copy_from_slice(&p[..k]);
        pos += k;
    }
    dst[pos] = 0;
    pos
}

fn proc_dir_bytes(pid: c_int, buf: &mut [u8; 128]) -> Option<&[u8]> {
    // SAFETY: `buf` es escribible con `buf.len()` bytes; `proc_dir` escribe una cadena NUL al devolver 0.
    if unsafe { proc_dir(pid, buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return None;
    }
    Some(cstr_bytes(buf))
}

fn root_bytes() -> &'static [u8] {
    // SAFETY: `tahoe_root` se inicializa antes de crear hilos y no cambia durante la ejecución.
    let p = unsafe { tahoe_root };
    if p.is_null() {
        b""
    } else {
        // SAFETY: cuando no es nulo, `tahoe_root` apunta a una cadena C de vida estática.
        unsafe { CStr::from_ptr(p) }.to_bytes()
    }
}

/// Consulta un campo de `TAHOE_SMBIOS_FILE` (JSON), devolviendo `def` si no existe.
///
/// # Safety
/// `key` debe ser una cadena C válida; `def` puede ser NULL o una cadena C válida.
// SAFETY: símbolo único que coincide con `const char* smbios(const char*, const char*)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn smbios(key: *const c_char, def: *const c_char) -> *const c_char {
    if key.is_null() {
        return def;
    }
    // SAFETY: precondición del llamador: `key` es una cadena C válida terminada en NUL.
    let key_b = unsafe { CStr::from_ptr(key) }.to_bytes();
    let mut st = SMBIOS.bloquear();
    if !st.cargado {
        st.cargado = true;
        // SAFETY: cadena literal terminada en NUL; `getenv` lee el entorno del proceso.
        let p = unsafe { getenv(c"TAHOE_SMBIOS_FILE".as_ptr()) };
        if !p.is_null() {
            let mut tmp = [0u8; 2048];
            if let Some(n) = leer_archivo(p, &mut tmp) {
                st.buf = tmp;
                st.len = n;
            }
        }
    }
    let encontrado = {
        let json = &st.buf[..st.len];
        smbios_buscar(json, key_b).map(|v| {
            let mut copia = [0u8; 128];
            let l = v.len().min(127);
            copia[..l].copy_from_slice(&v[..l]);
            copia
        })
    };
    let Some(copia) = encontrado else {
        return def;
    };
    let idx = st.k % 8;
    st.k = st.k.wrapping_add(1);
    st.val[idx] = copia;
    st.val[idx].as_ptr().cast()
}

/// Devuelve el tipo de placa (`J152F` / `J152fAP`, etc.) para el modelo de SMBIOS actual.
// SAFETY: símbolo único que coincide con `const char* smbios_target(int)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn smbios_target(ap: c_int) -> *const c_char {
    // SAFETY: ambos punteros son literales C estáticos terminados en NUL.
    let m = unsafe { smbios(c"modelo".as_ptr(), c"MacBookPro16,1".as_ptr()) };
    let mb = if m.is_null() {
        b"MacBookPro16,1".as_slice()
    } else {
        // SAFETY: `smbios` devuelve un literal estático o una ranura NUL-terminada en `SMBIOS`.
        unsafe { CStr::from_ptr(m) }.to_bytes()
    };
    let t = smbios_target_por_modelo(mb, ap != 0);
    // Todas las cadenas devueltas por `smbios_target_por_modelo` son constantes conocidas;
    // devolvemos literales C estáticos terminados en NUL.
    match t {
        b"J152F" => c"J152F".as_ptr(),
        b"J152fAP" => c"J152fAP".as_ptr(),
        b"J214K" => c"J214K".as_ptr(),
        b"J214kAP" => c"J214kAP".as_ptr(),
        b"J223" => c"J223".as_ptr(),
        b"J223AP" => c"J223AP".as_ptr(),
        b"J185" => c"J185".as_ptr(),
        b"J185AP" => c"J185AP".as_ptr(),
        b"J185F" => c"J185F".as_ptr(),
        b"J185fAP" => c"J185fAP".as_ptr(),
        b"J160" => c"J160".as_ptr(),
        b"J160AP" => c"J160AP".as_ptr(),
        _ => c"J152fAP".as_ptr(),
    }
}

fn sc_out(c: *mut Ctx, data: &[u8]) -> c_long {
    // SAFETY: `c` es el `struct ctx` válido pasado por `bsd_sysctl`.
    let (oldp, oldlenp) = unsafe { ((*c).a[2], (*c).a[3]) };
    let mut cap = 0u64;
    if oldlenp != 0 {
        match leer_u64(oldlenp) {
            Ok(v) => cap = v,
            Err(e) => return e,
        }
    }
    if oldp == 0 {
        if oldlenp != 0 && escribir_u64(oldlenp, data.len() as u64).is_err() {
            return -D_EFAULT;
        }
        return 0;
    }
    let n = data.len().min(cap as usize);
    if n > 0 && escribir_invitado(oldp, &data[..n]).is_err() {
        return -D_EFAULT;
    }
    if oldlenp != 0 && escribir_u64(oldlenp, data.len() as u64).is_err() {
        return -D_EFAULT;
    }
    if n < data.len() { -D_ENOMEM } else { 0 }
}

fn is_tahoe_proc(pid: c_int) -> bool {
    let (self_buf, self_len) = {
        let mut s = SELF_EXE.bloquear();
        if !s.cargado {
            s.cargado = true;
            // SAFETY: ruta literal NUL-terminada y `s.buf` escribible con `len - 1` bytes reservados para NUL.
            let n = unsafe { readlink(c"/proc/self/exe".as_ptr(), s.buf.as_mut_ptr().cast(), s.buf.len() - 1) };
            if n > 0 {
                let n = n as usize;
                s.len = n;
                s.buf[n] = 0;
            }
        }
        (s.buf, s.len)
    };
    if self_len == 0 {
        return false;
    }
    let mut d = [0u8; 128];
    let Some(d_bytes) = proc_dir_bytes(pid, &mut d) else {
        return false;
    };
    let mut p = [0u8; 160];
    escribir_cstr(&mut p, &[d_bytes, b"/exe"]);
    let mut e = [0u8; 512];
    // SAFETY: `p` termina en NUL y `e` es escribible con `e.len() - 1` bytes.
    let n = unsafe { readlink(p.as_ptr().cast(), e.as_mut_ptr().cast(), e.len() - 1) };
    if n <= 0 {
        return false;
    }
    &e[..n as usize] == &self_buf[..self_len]
}

fn guest_argv(pid: c_int, out: &mut [u8]) -> Option<(i32, usize)> {
    let mut d = [0u8; 128];
    let d_bytes = proc_dir_bytes(pid, &mut d)?;
    let mut p = [0u8; 160];
    escribir_cstr(&mut p, &[d_bytes, b"/cmdline"]);
    let mut buf = [0u8; 16384];
    let n = leer_archivo(p.as_ptr().cast(), &mut buf)?;
    if n == 0 {
        return None;
    }
    Some(extraer_guest_argv(&buf[..n], root_bytes(), out))
}

fn proc_euid(pid: c_int) -> u32 {
    let mut d = [0u8; 128];
    let Some(d_bytes) = proc_dir_bytes(pid, &mut d) else {
        return 0;
    };
    let mut p = [0u8; 160];
    escribir_cstr(&mut p, &[d_bytes, b"/environ"]);
    let Some(mut env) = BufDin::nuevo(32768) else {
        return 0;
    };
    let Some(n) = leer_archivo(p.as_ptr().cast(), env.slice_mut(32768)) else {
        return 0;
    };
    extraer_euid_environ(env.slice(n))
}

fn fill_kinfo(pid: c_int) -> Option<[u8; KPROC_SIZE]> {
    if !is_tahoe_proc(pid) {
        return None;
    }
    let mut d = [0u8; 128];
    let d_bytes = proc_dir_bytes(pid, &mut d)?;
    let mut path = [0u8; 160];
    escribir_cstr(&mut path, &[d_bytes, b"/stat"]);
    let mut buf = [0u8; 512];
    let n = leer_archivo(path.as_ptr().cast(), &mut buf)?;
    let mut info = parsear_proc_stat(&buf[..n])?;
    if crate::cs_ffi::proc_ns_mismatch() {
        info.ppid = crate::cs_ffi::proc_inner_pid(info.ppid);
        // SAFETY: `getpgid` y `getsid` operan sobre el PID del espacio de nombres actual.
        let pg = unsafe { getpgid(pid) };
        if pg >= 0 {
            info.pgrp = pg;
        }
        let ss = unsafe { getsid(pid) };
        if ss >= 0 {
            info.sess = ss;
        }
    }

    let mut comm = info.comm_stat;
    let mut av = [0u8; 4096];
    if let Some((argc, _)) = guest_argv(pid, &mut av) {
        if argc > 0 {
            let av0 = cstr_bytes(&av);
            let base = av0.iter().rposition(|&b| b == b'/').map_or(av0, |i| &av0[i + 1..]);
            comm = [0; 16];
            let k = base.len().min(16);
            comm[..k].copy_from_slice(&base[..k]);
        }
    }

    let uid = proc_euid(pid);
    let tdev = if info.tty != 0 {
        let t = info.tty as u32;
        let ma = (t >> 8) & 0xfff;
        let mi = (t & 0xff) | ((t >> 12) & 0xfff00);
        // SAFETY: `darwin_dev` es una función pura sobre enteros sin punteros.
        unsafe { darwin_dev(ma, mi) as i32 }
    } else {
        -1
    };

    let hz = {
        // SAFETY: `sysconf(_SC_CLK_TCK)` consulta una constante del núcleo Linux.
        let h = unsafe { sysconf(SC_CLK_TCK) };
        if h <= 0 { 100.0 } else { h as f64 }
    };
    let now = reloj(CLOCK_REALTIME);
    let up = reloj(CLOCK_BOOTTIME);
    let s = (now.tv_sec as f64 + now.tv_nsec as f64 / 1e9)
        - (up.tv_sec as f64 + up.tv_nsec as f64 / 1e9)
        + (info.start_ticks as f64 / hz);
    let sec = s as i64;
    let usec = ((s - sec as f64) * 1e6) as i32;

    Some(codificar_kinfo_proc(pid, &info, &comm, uid, tdev, sec, usec))
}

// ---- Interfaces de red (`getifaddrs`) ----

#[derive(Clone, Copy)]
struct Nif {
    lname: [u8; 16],
    dname: [u8; 16],
    idx: u32,
    flags: u32,
    mac: [u8; 6],
    has_mac: bool,
}

const NIF0: Nif = Nif {
    lname: [0; 16],
    dname: [0; 16],
    idx: 0,
    flags: 0,
    mac: [0; 6],
    has_mac: false,
};

fn cstr_bytes(buf: &[u8]) -> &[u8] {
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    &buf[..n]
}

fn nif_list(v: &mut [Nif; 32]) -> usize {
    let mut ifa: *mut Ifaddrs = ptr::null_mut();
    // SAFETY: `getifaddrs` recibe un puntero válido de salida y construye una lista enlazada válida.
    if unsafe { getifaddrs(&mut ifa) } != 0 {
        return 0;
    }
    let mut n = 0usize;
    let mut a = ifa;
    while !a.is_null() {
        // SAFETY: cada nodo no nulo de `getifaddrs` es válido hasta `freeifaddrs`.
        let (name_ptr, flags, sa, next) = unsafe { ((*a).ifa_name, (*a).ifa_flags, (*a).ifa_addr, (*a).ifa_next) };
        if !name_ptr.is_null() {
            // SAFETY: `ifa_name` no nulo es una cadena C válida terminada en NUL.
            let name = unsafe { CStr::from_ptr(name_ptr) }.to_bytes();
            let mut k = 0;
            while k < n && cstr_bytes(&v[k].lname) != name {
                k += 1;
            }
            if k == n && n < v.len() {
                v[n] = NIF0;
                escribir_cstr(&mut v[n].lname, &[name]);
                // SAFETY: `name_ptr` es una cadena C válida.
                v[n].idx = unsafe { if_nametoindex(name_ptr) };
                v[n].flags = flags;
                n += 1;
            }
            if k < n && !sa.is_null() {
                // SAFETY: `ifa_addr` no nulo apunta al menos a `sa_family` (2 bytes); si es `AF_PACKET`,
                // glibc entrega un `struct sockaddr_ll` (`sll_halen` en +11, `sll_addr` en +12..+18).
                unsafe {
                    let fam = u16::from_ne_bytes([*sa, *sa.add(1)]);
                    if fam == AF_PACKET_LINUX && *sa.add(11) == 6 {
                        ptr::copy_nonoverlapping(sa.add(12), v[k].mac.as_mut_ptr(), 6);
                        v[k].has_mac = true;
                    }
                }
            }
        }
        a = next;
    }
    // SAFETY: `ifa` fue asignado por `getifaddrs` y no vuelve a usarse después.
    unsafe { freeifaddrs(ifa) };

    for i in 0..n {
        for j in (i + 1)..n {
            if v[j].idx < v[i].idx {
                v.swap(i, j);
            }
        }
    }
    let mut en = 0usize;
    for item in &mut v[..n] {
        if item.flags & IFF_LOOPBACK != 0 {
            escribir_cstr(&mut item.dname, &[b"lo0"]);
        } else {
            let mut num = [0u8; 16];
            let s = fmt_usize(en, &mut num);
            escribir_cstr(&mut item.dname, &[b"en", s]);
            en += 1;
        }
    }
    n
}

fn fmt_usize(mut v: usize, buf: &mut [u8; 16]) -> &[u8] {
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

/// Devuelve `(ifindex, mac, has_mac)` de la interfaz `en0` real en Linux.
pub(crate) fn en0_info() -> (u32, [u8; 6], bool) {
    let mut v = [NIF0; 32];
    let n = nif_list(&mut v);
    for item in &v[..n] {
        if cstr_bytes(&item.dname) == b"en0" {
            return (item.idx, item.mac, item.has_mac);
        }
    }
    (0, [0; 6], false)
}

/// Traduce un nombre de interfaz estilo macOS (`lo0`, `en0`...) al nombre de Linux.
///
/// # Safety
/// `d` debe ser una cadena C válida y `out` un búfer escribible de `cap` bytes.
// SAFETY: símbolo único compatible con `int net_name_to_linux(const char*, char*, size_t)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn net_name_to_linux(d: *const c_char, out: *mut c_char, cap: usize) -> c_int {
    if d.is_null() || out.is_null() || cap == 0 {
        return -1;
    }
    // SAFETY: precondición del llamador: `d` es una cadena C válida.
    let target = unsafe { CStr::from_ptr(d) }.to_bytes();
    let mut v = [NIF0; 32];
    let n = nif_list(&mut v);
    // SAFETY: precondición del llamador: `out` es escribible con `cap` bytes.
    let dst = unsafe { slice::from_raw_parts_mut(out.cast::<u8>(), cap) };
    for item in &v[..n] {
        if cstr_bytes(&item.dname) == target {
            escribir_cstr(dst, &[cstr_bytes(&item.lname)]);
            return 0;
        }
    }
    -1
}

/// Convierte un `struct sockaddr` de Linux (`AF_INET`/`AF_INET6`) a `sockaddr` de Darwin.
///
/// # Safety
/// `sa` debe ser nulo o apuntar a un `sockaddr` válido devuelto por `getifaddrs` (`>= 16` bytes para
/// `AF_INET`, `>= 28` bytes para `AF_INET6`). `o` debe tener al menos 28 bytes disponibles.
unsafe fn put_sa_ptr(o: &mut [u8], sa: *const u8) -> usize {
    if sa.is_null() {
        return 0;
    }
    // SAFETY: precondición de `put_sa_ptr`: `sa` apunta a un `sockaddr` válido de Linux.
    let fam = unsafe { u16::from_ne_bytes([*sa, *sa.add(1)]) };
    if fam == AF_INET_LINUX {
        o[..16].fill(0);
        o[0] = 16;
        o[1] = 2;
        // SAFETY: `AF_INET` (`sockaddr_in`) tiene puerto en +2..+4 y dirección IPv4 en +4..+8.
        unsafe {
            ptr::copy_nonoverlapping(sa.add(2), o.as_mut_ptr().add(2), 2);
            ptr::copy_nonoverlapping(sa.add(4), o.as_mut_ptr().add(4), 4);
        }
        return 16;
    }
    if fam == AF_INET6_LINUX {
        o[..28].fill(0);
        o[0] = 28;
        o[1] = 30;
        // SAFETY: `AF_INET6` (`sockaddr_in6`) mide 28 bytes con campos en +2, +4, +8 y +24.
        unsafe {
            ptr::copy_nonoverlapping(sa.add(2), o.as_mut_ptr().add(2), 2);
            ptr::copy_nonoverlapping(sa.add(4), o.as_mut_ptr().add(4), 4);
            ptr::copy_nonoverlapping(sa.add(8), o.as_mut_ptr().add(8), 16);
            ptr::copy_nonoverlapping(sa.add(24), o.as_mut_ptr().add(24), 4);
        }
        return 28;
    }
    0
}

fn net_iflist(c: *mut Ctx, af: i32, v2: bool, only: i32) -> c_long {
    let mut v = [NIF0; 32];
    let n = nif_list(&mut v);
    let mut ifa: *mut Ifaddrs = ptr::null_mut();
    // SAFETY: `getifaddrs` inicializa `ifa` cuando devuelve 0.
    if unsafe { getifaddrs(&mut ifa) } != 0 {
        return -D_ENOENT;
    }
    let Some(mut b) = BufDin::nuevo(65536) else {
        // SAFETY: `ifa` proviene de `getifaddrs` y se libera en la ruta de error.
        unsafe { freeifaddrs(ifa) };
        return -D_ENOMEM;
    };
    let mut k = 0usize;
    let tope = 1usize << 28;

    for item in &v[..n] {
        if only != 0 && item.idx as i32 != only {
            continue;
        }
        let h = if v2 { 160 } else { 112 };
        let start = k;
        if !b.reservar(k + h + 64, tope) {
            // SAFETY: `ifa` proviene de `getifaddrs` y se libera antes de salir.
            unsafe { freeifaddrs(ifa) };
            return -D_ENOMEM;
        }
        let fl = dflags(item.flags) as i32;
        let idx = item.idx as u16;
        let nl = cstr_bytes(&item.dname).len();
        let al = if item.has_mac { 6 } else { 0 };
        let dlen = (8 + nl + al).max(20);
        let tipo_if: u8 = if item.flags & IFF_LOOPBACK != 0 { 24 } else { 6 };
        let mtu: u32 = if item.flags & IFF_LOOPBACK != 0 { 16384 } else { 1500 };

        {
            let m = &mut b.slice_mut(k + h + 64)[k..];
            m[..h].fill(0);
            m[2] = 5;
            m[3] = if v2 { 0x12 } else { 0xe };
            m[4..8].copy_from_slice(&0x10i32.to_ne_bytes());
            m[8..12].copy_from_slice(&fl.to_ne_bytes());
            m[12..14].copy_from_slice(&idx.to_ne_bytes());
            let doff = if v2 { 32 } else { 16 };
            m[doff] = tipo_if;
            m[doff + 3] = al as u8;
            m[doff + 8..doff + 12].copy_from_slice(&mtu.to_ne_bytes());

            let dl = &mut m[h..];
            dl[..sa_rlen(dlen)].fill(0);
            dl[0] = dlen as u8;
            dl[1] = 18;
            dl[2..4].copy_from_slice(&idx.to_ne_bytes());
            dl[4] = tipo_if;
            dl[5] = nl as u8;
            dl[6] = al as u8;
            dl[8..8 + nl].copy_from_slice(&item.dname[..nl]);
            if al != 0 {
                dl[8 + nl..8 + nl + 6].copy_from_slice(&item.mac);
            }
            let ml = (h + sa_rlen(dlen)) as u16;
            m[0..2].copy_from_slice(&ml.to_ne_bytes());
        }
        k = start + h + sa_rlen(dlen);

        let mut a = ifa;
        while !a.is_null() {
            // SAFETY: nodo `a` de la lista devuelta por `getifaddrs`, válido hasta `freeifaddrs`.
            let (name_ptr, sa_ptr, nm_ptr, aflags, ifu, next) = unsafe {
                ((*a).ifa_name, (*a).ifa_addr, (*a).ifa_netmask, (*a).ifa_flags, (*a).ifa_ifu, (*a).ifa_next)
            };
            if !name_ptr.is_null() && !sa_ptr.is_null() {
                // SAFETY: `ifa_name` no nulo es una cadena C válida.
                let name = unsafe { CStr::from_ptr(name_ptr) }.to_bytes();
                if name == cstr_bytes(&item.lname) {
                    // SAFETY: `sa_ptr` no nulo apunta al menos a `sa_family` (2 bytes).
                    let fam = unsafe { u16::from_ne_bytes([*sa_ptr, *sa_ptr.add(1)]) };
                    let fam_ok = (fam == AF_INET_LINUX || fam == AF_INET6_LINUX)
                        && (af == 0
                            || (af == 2 && fam == AF_INET_LINUX)
                            || (af == 30 && fam == AF_INET6_LINUX));
                    if fam_ok {
                        if !b.reservar(k + 128, tope) {
                            // SAFETY: libera `ifa` en ruta de error por falta de memoria.
                            unsafe { freeifaddrs(ifa) };
                            return -D_ENOMEM;
                        }
                        let as_pos = k;
                        let mut aa: i32 = 0;
                        let mut cur = k + 20;
                        let sl = b.slice_mut(k + 128);
                        sl[as_pos..as_pos + 20].fill(0);
                        sl[as_pos + 2] = 5;
                        sl[as_pos + 3] = 0xc;

                        if !nm_ptr.is_null() {
                            // SAFETY: `nm_ptr` es un `sockaddr` válido de `getifaddrs` y `sl[cur..]` tiene >= 108 bytes.
                            let l = unsafe { put_sa_ptr(&mut sl[cur..], nm_ptr) };
                            if l != 0 {
                                // SAFETY: `nm_ptr` tiene al menos 2 bytes de familia.
                                let nm_fam = unsafe { u16::from_ne_bytes([*nm_ptr, *nm_ptr.add(1)]) };
                                sl[cur + 1] = if nm_fam == AF_INET_LINUX { 2 } else { 30 };
                                cur += sa_rlen(l);
                                aa |= 0x4;
                            }
                        }
                        // SAFETY: `sa_ptr` es un `sockaddr` válido de `getifaddrs` y queda espacio >= 80 bytes.
                        let l_addr = unsafe { put_sa_ptr(&mut sl[cur..], sa_ptr) };
                        if l_addr != 0 {
                            cur += sa_rlen(l_addr);
                            aa |= 0x20;
                        }
                        if fam == AF_INET_LINUX {
                            let bd = if (aflags & (IFF_BROADCAST | IFF_POINTOPOINT)) != 0 && !ifu.is_null() {
                                ifu
                            } else {
                                sa_ptr
                            };
                            // SAFETY: `bd` es un `sockaddr` válido (`ifu` o `sa_ptr`) y queda espacio >= 48 bytes.
                            let l_bd = unsafe { put_sa_ptr(&mut sl[cur..], bd) };
                            if l_bd != 0 {
                                cur += sa_rlen(l_bd);
                                aa |= 0x80;
                            }
                        }
                        sl[as_pos + 4..as_pos + 8].copy_from_slice(&aa.to_ne_bytes());
                        sl[as_pos + 8..as_pos + 12].copy_from_slice(&fl.to_ne_bytes());
                        sl[as_pos + 12..as_pos + 14].copy_from_slice(&idx.to_ne_bytes());
                        let al2 = (cur - as_pos) as u16;
                        sl[as_pos..as_pos + 2].copy_from_slice(&al2.to_ne_bytes());
                        k = cur;
                    }
                }
            }
            a = next;
        }
    }
    // SAFETY: `ifa` proviene de `getifaddrs` y no vuelve a referenciarse.
    unsafe { freeifaddrs(ifa) };
    sc_out(c, b.slice(k))
}

fn sin_put(o: &mut [u8], addr: u32) -> usize {
    o[..16].fill(0);
    o[0] = 16;
    o[1] = 2;
    o[4..8].copy_from_slice(&addr.to_ne_bytes());
    16
}

fn net_rtdump(c: *mut Ctx, af: i32) -> c_long {
    if af != 0 && af != 2 {
        return sc_out(c, b"");
    }
    let Some(mut contenido) = BufDin::nuevo(65536) else {
        return -D_ENOMEM;
    };
    let Some(nbytes) = leer_archivo(c"/proc/net/route".as_ptr(), contenido.slice_mut(65536)) else {
        return -D_ENOENT;
    };
    let mut v = [NIF0; 32];
    let nn = nif_list(&mut v);
    let Some(mut b) = BufDin::nuevo(65536) else {
        return -D_ENOMEM;
    };
    let mut k = 0usize;
    let mut lineas = contenido.slice(nbytes).split(|&ch| ch == b'\n');
    let _ = lineas.next(); // saltar cabecera
    for linea in lineas {
        if k + 256 >= 65536 {
            break;
        }
        let Some(rt) = parsear_ruta_proc(linea) else {
            continue;
        };
        let mut ifn_c = [0u8; 32];
        escribir_cstr(&mut ifn_c, &[rt.iface]);
        // SAFETY: `ifn_c` está terminado en NUL por `escribir_cstr`.
        let idx = unsafe { if_nametoindex(ifn_c.as_ptr().cast()) } as u16;
        let mut dn = rt.iface;
        for item in &v[..nn] {
            if cstr_bytes(&item.lname) == rt.iface {
                dn = cstr_bytes(&item.dname);
                break;
            }
        }
        let st = k;
        let sl = b.slice_mut(65536);
        sl[st..st + 92].fill(0);
        sl[st + 2] = 5;
        sl[st + 3] = 4;
        sl[st + 4..st + 6].copy_from_slice(&idx.to_ne_bytes());
        let mut rf: i32 = (rt.flags & 0x7) as i32 | 0x800;
        if rt.mask == 0xffff_ffff {
            rf |= 0x4;
        }
        let addrs: i32 = 0x1 | 0x2 | 0x4;
        sl[st + 8..st + 12].copy_from_slice(&rf.to_ne_bytes());
        sl[st + 12..st + 16].copy_from_slice(&addrs.to_ne_bytes());
        k += 92;
        k += sin_put(&mut sl[k..], rt.dst);
        if rt.flags & 2 != 0 {
            k += sin_put(&mut sl[k..], rt.gw);
        } else {
            let nl = dn.len().min(12);
            sl[k..k + 20].fill(0);
            sl[k] = 20;
            sl[k + 1] = 18;
            sl[k + 2..k + 4].copy_from_slice(&idx.to_ne_bytes());
            sl[k + 5] = dn.len() as u8;
            sl[k + 8..k + 8 + nl].copy_from_slice(&dn[..nl]);
            k += 20;
        }
        k += sin_put(&mut sl[k..], rt.mask);
        let ml = (k - st) as u16;
        sl[st..st + 2].copy_from_slice(&ml.to_ne_bytes());
    }
    sc_out(c, b.slice(k))
}

fn sysctl_meta(c: *mut Ctx, op: i32, oid: &[i32]) -> c_long {
    if op == 2 {
        let Some(sig) = siguiente_mib(oid) else {
            return -D_ENOENT;
        };
        let mut bytes = [0u8; 8];
        bytes[0..4].copy_from_slice(&sig[0].to_ne_bytes());
        bytes[4..8].copy_from_slice(&sig[1].to_ne_bytes());
        return sc_out(c, &bytes);
    }
    if oid.len() != 2 {
        return -D_ENOENT;
    }
    let Some(e) = buscar_por_mib(oid[0], oid[1]) else {
        return -D_ENOENT;
    };
    if op == 1 {
        let mut nm = [0u8; 128];
        let l = escribir_cstr(&mut nm, &[e.name]);
        return sc_out(c, &nm[..=l]);
    }
    let (b, len) = codificar_formato_meta(e.kind);
    sc_out(c, &b[..len])
}

fn boot_session_mix() {
    let mut st = BOOT.bloquear();
    if st.mixed {
        return;
    }
    // SAFETY: cadena literal terminada en NUL.
    let t = unsafe { getenv(c"TAHOE_PORTS_OWNER".as_ptr()) };
    if t.is_null() {
        return;
    }
    st.mixed = true;
    // SAFETY: `t` no es nulo y apunta al valor NUL-terminado del entorno.
    let owner = unsafe { CStr::from_ptr(t) }.to_bytes();
    mezclar_boot_session(&mut st.boot_session, owner);
}

fn parsear_pid_decimal(s: &[u8]) -> Option<c_int> {
    if s.is_empty() {
        return None;
    }
    let mut v = 0i32;
    for &b in s {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add(i32::from(b - b'0'))?;
    }
    if v > 0 { Some(v) } else { None }
}

/// Manejador de la syscall BSD 202 (`sysctl`).
///
/// # Safety
/// `c` debe ser un puntero válido a `struct ctx` entregado por el despachador de syscalls.
// SAFETY: símbolo único que coincide con `long bsd_sysctl(struct ctx*)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bsd_sysctl(c: *mut Ctx) -> c_long {
    boot_session_mix();
    // SAFETY: precondición del despachador: `c` es un puntero válido a `struct ctx`.
    let (a0, a1, a2, a3, a4, a5) = unsafe {
        ((*c).a[0], (*c).a[1], (*c).a[2], (*c).a[3], (*c).a[4], (*c).a[5])
    };
    let n = a1 as u32;
    if n == 0 || n > 16 {
        return -D_EINVAL;
    }
    let mut mib_bytes = [0u8; 64];
    if leer_invitado(a0, &mut mib_bytes[..(n as usize) * 4]).is_err() {
        return -D_EINVAL;
    }
    let mut mib = [0i32; 16];
    for i in 0..n as usize {
        mib[i] = i32::from_ne_bytes([
            mib_bytes[i * 4],
            mib_bytes[i * 4 + 1],
            mib_bytes[i * 4 + 2],
            mib_bytes[i * 4 + 3],
        ]);
    }

    // vfs.generic (VFS_MAXTYPENUM / VFS_CONF)
    if n >= 3 && mib[0] == 3 && mib[1] == 0 && (mib[2] == 1 || (mib[2] == 2 && n == 4)) {
        if mib[2] == 1 {
            return sc_out(c, &0x1ei32.to_ne_bytes());
        }
        if let Some(vc) = vfsconf_por_tipo(mib[3]) {
            return sc_out(c, &vc);
        }
        return -D_ENOTSUP;
    }

    // kern.proc.*
    if n >= 3 && mib[0] == 1 && mib[1] == 14 {
        if n == 4 && mib[2] == 1 {
            return match fill_kinfo(mib[3]) {
                Some(one) => sc_out(c, &one),
                None => {
                    let _ = escribir_u64(a3, 0);
                    -D_ESRCH
                }
            };
        }
        if (0..=6).contains(&mib[2]) && mib[2] != 1 {
            // SAFETY: `trace_all` es una bandera global de solo lectura tras el arranque.
            if unsafe { trace_all != 0 } || mach_trace() {
                // SAFETY: cadena de formato literal y argumentos `i32` coincidentes con `%d`.
                unsafe {
                    logf_(
                        c"    sysctl kern.proc sub=%d arg=%d\n".as_ptr(),
                        mib[2],
                        if n >= 4 { mib[3] } else { -1 },
                    );
                }
            }
            let Some(mut all) = BufDin::nuevo(64 * KPROC_SIZE) else {
                return -D_ENOMEM;
            };
            let mut used = 0usize;
            // SAFETY: ruta literal NUL-terminada abierta en solo lectura de directorio.
            let dfd = unsafe { open(c"/proc".as_ptr(), O_RDONLY_DIR_CLOEXEC) };
            if dfd >= 0 {
                let mut dbuf = [0u8; 4096];
                loop {
                    // SAFETY: `dfd` es un directorio válido y `dbuf` es escribible con `dbuf.len()` bytes.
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
                        let nsl = &dbuf[pos + 19..pos + reclen];
                        let nlen = nsl.iter().position(|&b| b == 0).unwrap_or(nsl.len());
                        let nombre = &nsl[..nlen];
                        pos += reclen;
                        let Some(raw_pid) = parsear_pid_decimal(nombre) else {
                            continue;
                        };
                        let pid = crate::cs_ffi::proc_inner_pid(raw_pid);
                        if pid <= 0 {
                            continue;
                        }
                        if !all.reservar(used + KPROC_SIZE, KPROC_MAX) {
                            // SAFETY: cierra el descriptor de `/proc` antes de salir por falta de memoria.
                            unsafe { close(dfd) };
                            return -D_ENOMEM;
                        }
                        let Some(k) = fill_kinfo(pid) else {
                            continue;
                        };
                        let pg = i32::from_ne_bytes([k[564], k[565], k[566], k[567]]);
                        let ui = i32::from_ne_bytes([k[420], k[421], k[422], k[423]]);
                        let arg = if n >= 4 { mib[3] } else { 0 };
                        let keep = match mib[2] {
                            2 => pg == arg,
                            // SAFETY: `getsid` acepta cualquier PID entero y no dereferencia punteros.
                            3 => (unsafe { getsid(pid) }) == arg,
                            5 | 6 => ui == arg,
                            _ => true,
                        };
                        if keep {
                            all.slice_mut(used + KPROC_SIZE)[used..used + KPROC_SIZE].copy_from_slice(&k);
                            used += KPROC_SIZE;
                        }
                    }
                }
                // SAFETY: `dfd` es el descriptor abierto arriba y no se reutiliza.
                unsafe { close(dfd) };
            }
            return sc_out(c, all.slice(used));
        }
    }

    if n == 6 && mib[0] == 4 && mib[1] == 17 && (mib[4] == 1 || mib[4] == 7) {
        return net_rtdump(c, mib[3]);
    }
    if n == 6 && mib[0] == 4 && mib[1] == 17 && (mib[4] == 3 || mib[4] == 6) {
        return net_iflist(c, mib[3], mib[4] == 6, mib[5]);
    }

    // KERN_PROCARGS2
    if n == 3 && mib[0] == 1 && mib[1] == 49 {
        let pid = mib[2];
        if !is_tahoe_proc(pid) {
            return -D_EINVAL;
        }
        let mut av = [0u8; 16384];
        let Some((argc, al)) = guest_argv(pid, &mut av) else {
            return -D_EINVAL;
        };
        if argc <= 0 {
            return -D_EINVAL;
        }
        let cap = 4 + al + 8 + al + 8192;
        let Some(mut b) = BufDin::nuevo(cap) else {
            return -D_ENOMEM;
        };
        let sl = b.slice_mut(cap);
        sl[0..4].copy_from_slice(&argc.to_ne_bytes());
        let pl = av.iter().position(|&ch| ch == 0).unwrap_or(al) + 1;
        let mut k = 4usize;
        sl[k..k + pl].copy_from_slice(&av[..pl]);
        k += pl;
        k = (k + 7) & !7;
        sl[k..k + al].copy_from_slice(&av[..al]);
        k += al;

        let mut ed = [0u8; 128];
        if proc_dir_bytes(pid, &mut ed).is_none() {
            let hp = crate::cs_ffi::proc_host_pid(pid);
            if hp > 0 {
                let mut nb = [0u8; 16];
                escribir_cstr(&mut ed, &[b"/proc/", fmt_usize(hp as usize, &mut nb)]);
            }
        }
        let ed_b = cstr_bytes(&ed);
        let mut ep = [0u8; 160];
        escribir_cstr(&mut ep, &[ed_b, b"/environ"]);
        let mut env = [0u8; 8192];
        if let Some(en) = leer_archivo(ep.as_ptr().cast(), &mut env) {
            for entry in env[..en].split(|&ch| ch == 0) {
                if entry.starts_with(b"TAHOE_") || k + entry.len() + 1 > cap {
                    continue;
                }
                sl[k..k + entry.len()].copy_from_slice(entry);
                sl[k + entry.len()] = 0;
                k += entry.len() + 1;
            }
        }
        return sc_out(c, b.slice(k));
    }

    if n >= 2 && mib[0] == 0 && matches!(mib[1], 1 | 2 | 4) {
        return sysctl_meta(c, mib[1], &mib[2..n as usize]);
    }
    if n == 2 && mib[0] == 0 && mib[1] == 3 {
        let mut name = [0u8; 256];
        let len = (a5 as usize).min(name.len() - 1);
        if a4 == 0 || leer_invitado(a4, &mut name[..len]).is_err() {
            return -D_EFAULT;
        }
        name[len] = 0;
        let nb = cstr_bytes(&name[..len]);
        if let Some(e) = buscar_por_nombre(nb) {
            let mut out = [0u8; 8];
            out[0..4].copy_from_slice(&e.mib[0].to_ne_bytes());
            out[4..8].copy_from_slice(&e.mib[1].to_ne_bytes());
            return sc_out(c, &out);
        }
        // SAFETY: `name` está terminado en NUL y coincide con `%s`.
        unsafe { logf_(c"    sysctl: nombre desconocido \"%s\"\n".as_ptr(), name.as_ptr().cast::<c_char>()) };
        return -D_ENOENT;
    }

    if n == 3 && mib[0] == 0 && mib[1] == 0x7300 {
        if mib[2] < 0 {
            return -D_ESRCH;
        }
        let hp = crate::cs_ffi::proc_host_pid(mib[2]);
        if hp <= 0 {
            return -D_ESRCH;
        }
        let mut pp = [0u8; 32];
        let mut nb = [0u8; 16];
        escribir_cstr(&mut pp, &[b"/proc/", fmt_usize(hp as usize, &mut nb)]);
        // SAFETY: `pp` es una ruta NUL-terminada válida; `F_OK == 0`.
        if unsafe { access(pp.as_ptr().cast(), 0) } != 0 {
            return -D_ESRCH;
        }
        return sc_out(c, &0x0100_0007i32.to_ne_bytes());
    }

    if n == 2 && mib[0] == CTL_KERN && mib[1] == 62 {
        if a4 != 0 && a2 == 0 {
            return 0;
        }
        let mut av = [0u8; 1024];
        let mut b = [0u8; 17];
        let mut len = 0usize;
        // SAFETY: `getpid` no recibe punteros y siempre devuelve un PID válido.
        if let Some((argc, _)) = guest_argv(unsafe { getpid() }, &mut av) {
            if argc > 0 {
                let av0 = cstr_bytes(&av);
                let nm = av0.iter().rposition(|&ch| ch == b'/').map_or(av0, |i| &av0[i + 1..]);
                len = nm.len().min(16);
                b[..len].copy_from_slice(&nm[..len]);
            }
        }
        return sc_out(c, &b[..=len]);
    }

    if n == 2 && mib[0] == 3 && mib[1] == 0x7100 {
        let mut ids = [0u32; 64];
        // SAFETY: `ids` tiene capacidad para 32 pares `u32` (64 elementos).
        let k = unsafe { vfs_fsids(ids.as_mut_ptr(), 32) }.max(0) as usize;
        // SAFETY: `k <= 32`, por lo que `k * 8 <= 256 == size_of_val(&ids)`.
        let bytes = unsafe { slice::from_raw_parts(ids.as_ptr().cast::<u8>(), k * 8) };
        return sc_out(c, bytes);
    }

    if n == 2 && mib[0] == CTL_KERN && mib[1] == 0x7005 {
        if a4 != 0 {
            if a5 != 8 {
                return -D_EINVAL;
            }
            let Ok(v) = leer_u64(a4) else {
                return -D_EINVAL;
            };
            // SAFETY: `osvariant_status_set` sincroniza internamente el valor compartido.
            if unsafe { osvariant_status_set(v) } != 0 {
                return -D_EPERM;
            }
            // SAFETY: `trace_all` es una bandera global de solo lectura tras el arranque.
            if unsafe { trace_all != 0 } || mach_trace() {
                // SAFETY: formato literal `%lx` con `c_ulong`.
                unsafe {
                    logf_(
                        c"    sysctl kern.osvariant_status <- 0x%lx\n".as_ptr(),
                        v as core::ffi::c_ulong,
                    );
                }
            }
            if a2 == 0 {
                return 0;
            }
        }
        // SAFETY: `osvariant_status_get` lee el estado compartido sin punteros externos.
        let v = unsafe { osvariant_status_get() };
        return sc_out(c, &v.to_ne_bytes());
    }

    if n == 2 {
        if let Some(e) = buscar_por_mib(mib[0], mib[1]) {
            // SAFETY: `trace_all` es una bandera global de solo lectura tras el arranque.
            if unsafe { trace_all != 0 } {
                let mut nm = [0u8; 64];
                escribir_cstr(&mut nm, &[e.name]);
                // SAFETY: `nm` está terminado en NUL y coincide con `%s`.
                unsafe { logf_(c"    sysctl %s\n".as_ptr(), nm.as_ptr().cast::<c_char>()) };
            }
            let ncpu = NCPU.load(Ordering::Relaxed);
            let mem = MEMSIZE.load(Ordering::Relaxed);
            match e.kind {
                Kind::Int => {
                    let v = valor_entero_resuelto(e, ncpu, mem) as i32;
                    return sc_out(c, &v.to_ne_bytes());
                }
                Kind::Quad => {
                    let v = if matches!(
                        e.mib,
                        [201, 0x7230] | [CTL_HW, 15] | [CTL_HW, 18] | [CTL_HW, 0x710d] | [CTL_HW, 0x710e]
                    ) {
                        // SAFETY: `tsc_hz` se inicializa una vez al construir el commpage.
                        let hz = unsafe { crate::main_ffi::tsc_hz };
                        if hz != 0 { hz as i64 } else { 2_000_000_000i64 }
                    } else {
                        valor_entero_resuelto(e, ncpu, mem)
                    };
                    return sc_out(c, &v.to_ne_bytes());
                }
                Kind::Str => {
                    let mut tmp = [0u8; 256];
                    if e.mib == [201, 0x7215] {
                        let st = BOOT.bloquear();
                        let l = cstr_bytes(&st.boot_session).len();
                        return sc_out(c, &st.boot_session[..=l]);
                    }
                    if e.mib == [201, 0x721e] {
                        let st = BOOT.bloquear();
                        let l = cstr_bytes(&st.sb_sentinel).len();
                        return sc_out(c, &st.sb_sentinel[..=l]);
                    }
                    if e.mib == [CTL_KERN, 65] {
                        let mut bv = [0u8; 40];
                        let l = os_build_version_en(&mut bv);
                        return sc_out(c, &bv[..=l]);
                    }
                    if e.mib == [CTL_KERN, 0x7001] || e.mib == [201, 0x7207] {
                        let mut pv = [0u8; 40];
                        let l = os_product_version_en(&mut pv);
                        return sc_out(c, &pv[..=l]);
                    }
                    if e.mib == [201, 0x7206] {
                        let mut pv = [0u8; 40];
                        let l = os_product_version_en(&mut pv);
                        let mm = crate::iokit_linux::version_mayor_menor(&pv[..l]);
                        let mut ios = [0u8; 40];
                        let k = mm.len().min(ios.len() - 1);
                        ios[..k].copy_from_slice(&mm[..k]);
                        ios[k] = 0;
                        return sc_out(c, &ios[..=k]);
                    }
                    let slice_str: &[u8] = if e.mib == [CTL_HW, 2] || e.name == b"hw.product" {
                        // SAFETY: literales C estáticos NUL-terminados.
                        let p = unsafe { smbios(c"modelo".as_ptr(), c"MacBookPro16,1".as_ptr()) };
                        if p.is_null() {
                            e.sval
                        } else {
                            // SAFETY: `smbios` devuelve una cadena C válida NUL-terminada.
                            unsafe { CStr::from_ptr(p) }.to_bytes()
                        }
                    } else if e.name == b"hw.target" {
                        let p = smbios_target(1);
                        // SAFETY: `smbios_target` siempre devuelve un literal C estático NUL-terminado.
                        unsafe { CStr::from_ptr(p) }.to_bytes()
                    } else if e.name == b"kern.bootargs" {
                        // SAFETY: literal C estático NUL-terminado.
                        let p = unsafe { getenv(c"TAHOE_BOOTARGS".as_ptr()) };
                        if p.is_null() {
                            e.sval
                        } else {
                            // SAFETY: `getenv` devuelve una cadena C válida cuando no es NULL.
                            unsafe { CStr::from_ptr(p) }.to_bytes()
                        }
                    } else {
                        e.sval
                    };
                    let l = escribir_cstr(&mut tmp, &[slice_str]);
                    return sc_out(c, &tmp[..=l]);
                }
                Kind::Loadavg => {
                    let mut buf = [0u8; 128];
                    let nrd = leer_archivo(c"/proc/loadavg".as_ptr(), &mut buf).unwrap_or(0);
                    let la = parsear_loadavg(&buf[..nrd]);
                    return sc_out(c, &la);
                }
                Kind::Swap => {
                    let mut buf = [0u8; 4096];
                    let nrd = leer_archivo(c"/proc/meminfo".as_ptr(), &mut buf).unwrap_or(0);
                    let sw = parsear_meminfo_swap(&buf[..nrd]);
                    return sc_out(c, &sw);
                }
                Kind::Fsids => {}
                Kind::Boot => {
                    let up = reloj(CLOCK_BOOTTIME);
                    let now = reloj(CLOCK_REALTIME);
                    let mut sec = now.tv_sec - up.tv_sec;
                    let mut usec = (now.tv_nsec - up.tv_nsec) / 1000;
                    if usec < 0 {
                        usec += 1_000_000;
                        sec -= 1;
                    }
                    let mut tv = [0u8; 16];
                    tv[0..8].copy_from_slice(&sec.to_ne_bytes());
                    tv[8..16].copy_from_slice(&usec.to_ne_bytes());
                    return sc_out(c, &tv);
                }
            }
        }
    }

    // SAFETY: cadenas de formato literales con argumentos compatibles (`%s%d`).
    unsafe {
        logf_(c"    sysctl: identificador desconocido [".as_ptr());
        for i in 0..n as usize {
            logf_(
                c"%s%d".as_ptr(),
                if i != 0 { c".".as_ptr() } else { c"".as_ptr() },
                mib[i],
            );
        }
        logf_(c"]\n".as_ptr());
    }
    -D_ENOENT
}

/// Inicializa `boot_session`, `ncpu`, `memsize` y registra la syscall BSD 202 (`sysctl`).
// SAFETY: símbolo único que coincide con `void emu_sysctl_init(void)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn emu_sysctl_init() {
    let mut b = [0u8; 64];
    if let Some(n) = leer_archivo(c"/proc/sys/kernel/random/boot_id".as_ptr(), &mut b) {
        let mut st = BOOT.bloquear();
        let mut bs = st.boot_session;
        let mut sb = st.sb_sentinel;
        inicializar_boot_session(&b[..n], &mut bs, &mut sb);
        st.boot_session = bs;
        st.sb_sentinel = sb;
    }
    // SAFETY: `sysconf` consulta parámetros escalares de solo lectura del sistema anfitrión.
    let (ncpu, mem) = unsafe {
        let ncpu = sysconf(SC_NPROCESSORS_ONLN) as i64;
        let mem = (sysconf(SC_PHYS_PAGES) as i64).saturating_mul(sysconf(SC_PAGESIZE) as i64);
        (ncpu, mem)
    };
    NCPU.store(ncpu, Ordering::Relaxed);
    MEMSIZE.store(mem, Ordering::Relaxed);
    // SAFETY: registro de `bsd_sysctl` en la syscall BSD 202.
    unsafe { reg_bsd(202, bsd_sysctl) };
}
