//! Frontera FFI de credenciales y auditoría (reemplazo completo de `emu_cred.c`).
//!
//! Exporta los símbolos declarados en `tahoe.h` (`cred_auid`, `cred_asid`, `cred_euid`,
//! `cred_egid`, `cred_spawn_session`, `cred_env`, `emu_cred_init`), registra las 21 syscalls
//! BSD de credenciales/auditoría y gestiona el archivo compartido `/dev/shm/tahoe.<owner>.sesiones`.
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::{CStr, c_char, c_int, c_long, c_uint, c_void};
use core::slice;

use super::cred::{
    AUDITINFO_LEN, AccionIdentitySvc, EstadoCred, NGROUPS_MAX, SES_N,
};
use super::runtime_ffi::{
    Cerrojo, Ctx, D_EFAULT, D_EINTR, D_EINVAL, D_ENOMEM, D_EPERM, KO_AUDIT_SESSION,
    escribir_invitado, escribir_u32, escribir_u64, getpid, kobj_lookup, kobj_make, leer_i32,
    leer_invitado, leer_u32, leer_u64, reg_bsd,
};

const O_RDWR_CREAT_CLOEXEC: c_int = 0x80042; // O_RDWR (2) | O_CREAT (0100) | O_CLOEXEC (02000000)

extern "C" {
    fn getenv(name: *const c_char) -> *const c_char;
    fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn ftruncate(fd: c_int, length: i64) -> c_int;
    fn pread(fd: c_int, buf: *mut c_void, count: usize, offset: i64) -> isize;
    fn pwrite(fd: c_int, buf: *const c_void, count: usize, offset: i64) -> isize;
    fn pause() -> c_int;
}

static CRED: Cerrojo<EstadoCred> = Cerrojo::nuevo(EstadoCred::nuevo());
static SES_FD: Cerrojo<c_int> = Cerrojo::nuevo(-2);

fn ses_fd() -> c_int {
    let mut fd = SES_FD.bloquear();
    if *fd == -2 {
        let mut ruta = [0u8; 160];
        let pref = b"/dev/shm/tahoe.";
        let suf = b".sesiones";
        // SAFETY: cadena literal terminada en NUL; `getenv` devuelve NULL o cadena válida.
        let owner_ptr = unsafe { getenv(c"TAHOE_PORTS_OWNER".as_ptr()) };
        let owner: &[u8] = if owner_ptr.is_null() {
            b"x"
        } else {
            // SAFETY: `owner_ptr` es una cadena C válida del entorno.
            unsafe { CStr::from_ptr(owner_ptr) }.to_bytes()
        };
        let max_owner = ruta.len() - 1 - pref.len() - suf.len();
        let olen = owner.len().min(max_owner);
        let mut pos = 0;
        ruta[pos..pos + pref.len()].copy_from_slice(pref);
        pos += pref.len();
        ruta[pos..pos + olen].copy_from_slice(&owner[..olen]);
        pos += olen;
        ruta[pos..pos + suf.len()].copy_from_slice(suf);
        pos += suf.len();
        ruta[pos] = 0;

        // SAFETY: `ruta` está terminada en NUL y pasamos modo `0o600` como tercer argumento variádico.
        let nuevo = unsafe { open(ruta.as_ptr().cast(), O_RDWR_CREAT_CLOEXEC, 0o600 as c_uint) };
        if nuevo >= 0 {
            // SAFETY: `nuevo` es un descriptor válido abierto en lectura/escritura.
            if unsafe { ftruncate(nuevo, (SES_N * AUDITINFO_LEN) as i64) } != 0 {
                // SAFETY: `nuevo` es un descriptor abierto válido.
                unsafe { close(nuevo) };
                *fd = -1;
            } else {
                *fd = nuevo;
            }
        } else {
            *fd = -1;
        }
    }
    *fd
}

fn ses_put(a: &[u8; AUDITINFO_LEN]) {
    let fd = ses_fd();
    if fd < 0 {
        return;
    }
    let asid = u32::from_ne_bytes([a[36], a[37], a[38], a[39]]);
    for k in 0..SES_N as u32 {
        let slot = ((asid.wrapping_add(k)) as usize) % SES_N;
        let off = (slot * AUDITINFO_LEN) as i64;
        let mut e = [0u8; AUDITINFO_LEN];
        // SAFETY: `e` es un búfer propio escribible de `AUDITINFO_LEN` bytes.
        let cur = if unsafe { pread(fd, e.as_mut_ptr().cast(), AUDITINFO_LEN, off) }
            == AUDITINFO_LEN as isize
        {
            u32::from_ne_bytes([e[36], e[37], e[38], e[39]])
        } else {
            0
        };
        if cur == 0 || cur == asid {
            // SAFETY: `a` es un búfer propio legible de `AUDITINFO_LEN` bytes.
            let _ = unsafe { pwrite(fd, a.as_ptr().cast(), AUDITINFO_LEN, off) };
            return;
        }
    }
}

fn ses_get(asid: u32) -> Option<[u8; AUDITINFO_LEN]> {
    let fd = ses_fd();
    if fd < 0 || asid == 0 {
        return None;
    }
    let mut out = [0u8; AUDITINFO_LEN];
    for k in 0..SES_N as u32 {
        let slot = ((asid.wrapping_add(k)) as usize) % SES_N;
        let off = (slot * AUDITINFO_LEN) as i64;
        // SAFETY: `out` es un búfer propio escribible de `AUDITINFO_LEN` bytes.
        if unsafe { pread(fd, out.as_mut_ptr().cast(), AUDITINFO_LEN, off) }
            != AUDITINFO_LEN as isize
        {
            return None;
        }
        let cur = u32::from_ne_bytes([out[36], out[37], out[38], out[39]]);
        if cur == asid {
            return Some(out);
        }
        if cur == 0 {
            return None;
        }
    }
    None
}

// ---- Símbolos públicos enlazados desde otros módulos C (`tahoe.h`) ----

// SAFETY: símbolo único que coincide con `uint32_t cred_auid(void)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn cred_auid() -> u32 {
    CRED.bloquear().au_auid
}

// SAFETY: símbolo único que coincide con `uint32_t cred_asid(void)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn cred_asid() -> u32 {
    CRED.bloquear().au_asid
}

// SAFETY: símbolo único que coincide con `uint32_t cred_euid(void)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn cred_euid() -> u32 {
    CRED.bloquear().euid
}

// SAFETY: símbolo único que coincide con `uint32_t cred_egid(void)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn cred_egid() -> u32 {
    CRED.bloquear().egid
}

// SAFETY: símbolo único que coincide con `void cred_spawn_session(uint32_t)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn cred_spawn_session(asid: u32) {
    CRED.bloquear().spawn_asid = asid;
}

/// Formatea `TAHOE_CRED=...` en `out` (hasta `cap` bytes, terminado en NUL).
///
/// # Safety
/// `out` debe ser un búfer escribible de al menos `cap` bytes (o nulo cuando `cap == 0`).
// SAFETY: símbolo único que coincide con `void cred_env(char*, size_t)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cred_env(out: *mut c_char, cap: usize) {
    if out.is_null() || cap == 0 {
        return;
    }
    let snapshot = CRED.bloquear().clone();
    let ses = if snapshot.spawn_asid != 0 && snapshot.spawn_asid != snapshot.au_asid {
        ses_get(snapshot.spawn_asid)
    } else {
        None
    };
    // SAFETY: el llamador garantiza `cap` bytes escribibles en `out`.
    let dst = unsafe { slice::from_raw_parts_mut(out.cast::<u8>(), cap) };
    let _ = snapshot.formatear_env(ses.as_ref(), dst);
}

// ---- Manejadores de syscalls BSD ----

unsafe extern "C" fn b_getuid(_c: *mut Ctx) -> c_long {
    c_long::from(CRED.bloquear().ruid)
}

unsafe extern "C" fn b_geteuid(_c: *mut Ctx) -> c_long {
    c_long::from(CRED.bloquear().euid)
}

unsafe extern "C" fn b_getgid(_c: *mut Ctx) -> c_long {
    c_long::from(CRED.bloquear().rgid)
}

unsafe extern "C" fn b_getegid(_c: *mut Ctx) -> c_long {
    c_long::from(CRED.bloquear().egid)
}

unsafe extern "C" fn b_setuid(c: *mut Ctx) -> c_long {
    // SAFETY: el despachador de syscalls siempre pasa un `Ctx` válido.
    let u = unsafe { (*c).a[0] } as u32;
    CRED.bloquear().setuid(u).map_or_else(|e| -c_long::from(e), |()| 0)
}

unsafe extern "C" fn b_seteuid(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador de syscalls.
    let u = unsafe { (*c).a[0] } as u32;
    CRED.bloquear().seteuid(u).map_or_else(|e| -c_long::from(e), |()| 0)
}

unsafe extern "C" fn b_setgid(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador de syscalls.
    let g = unsafe { (*c).a[0] } as u32;
    CRED.bloquear().setgid(g).map_or_else(|e| -c_long::from(e), |()| 0)
}

unsafe extern "C" fn b_setegid(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador de syscalls.
    let g = unsafe { (*c).a[0] } as u32;
    CRED.bloquear().setegid(g).map_or_else(|e| -c_long::from(e), |()| 0)
}

unsafe extern "C" fn b_setreuid(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador de syscalls.
    let (r, e) = unsafe { ((*c).a[0] as u32, (*c).a[1] as u32) };
    CRED.bloquear().setreuid(r, e).map_or_else(|err| -c_long::from(err), |()| 0)
}

unsafe extern "C" fn b_setregid(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador de syscalls.
    let (r, e) = unsafe { ((*c).a[0] as u32, (*c).a[1] as u32) };
    CRED.bloquear().setregid(r, e).map_or_else(|err| -c_long::from(err), |()| 0)
}

unsafe extern "C" fn b_getgroups(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador de syscalls.
    let (n, addr) = unsafe { ((*c).a[0] as u32, (*c).a[1]) };
    let (ngroups, groups) = {
        let g = CRED.bloquear();
        (g.ngroups, g.groups)
    };
    if n == 0 {
        return ngroups as c_long;
    }
    if (n as usize) < ngroups {
        return -D_EINVAL;
    }
    let mut bytes = [0u8; NGROUPS_MAX * 4];
    for (i, &gid) in groups[..ngroups].iter().enumerate() {
        bytes[i * 4..i * 4 + 4].copy_from_slice(&gid.to_ne_bytes());
    }
    match escribir_invitado(addr, &bytes[..ngroups * 4]) {
        Ok(()) => ngroups as c_long,
        Err(e) => e,
    }
}

unsafe extern "C" fn b_setgroups(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador de syscalls.
    let (n, addr) = unsafe { ((*c).a[0] as u32, (*c).a[1]) };
    if CRED.bloquear().euid != 0 {
        return -D_EPERM;
    }
    if (n as usize) > NGROUPS_MAX {
        return -D_EINVAL;
    }
    let mut lista = [0u32; NGROUPS_MAX];
    if n > 0 {
        let mut bytes = [0u8; NGROUPS_MAX * 4];
        let len = (n as usize) * 4;
        if let Err(e) = leer_invitado(addr, &mut bytes[..len]) {
            return e;
        }
        for i in 0..n as usize {
            lista[i] = u32::from_ne_bytes([
                bytes[i * 4],
                bytes[i * 4 + 1],
                bytes[i * 4 + 2],
                bytes[i * 4 + 3],
            ]);
        }
    }
    CRED.bloquear()
        .setgroups(&lista[..n as usize])
        .map_or_else(|e| -c_long::from(e), |()| 0)
}

unsafe extern "C" fn b_audit(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador de syscalls.
    let (record, length) = unsafe { ((*c).a[0], (*c).a[1] as c_int) };
    if CRED.bloquear().euid != 0 {
        return -D_EPERM;
    }
    if record == 0 || length <= 0 || length > 32768 {
        return -D_EINVAL;
    }
    0
}

unsafe extern "C" fn b_getaudit_addr(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador de syscalls.
    let (addr, req_len) = unsafe { ((*c).a[0], (*c).a[1]) };
    let a = CRED.bloquear().codificar_auditinfo(true);
    let n = (req_len as usize).min(AUDITINFO_LEN);
    // El C original aceptaba cualquier retorno >= 0 de `safe_write`; con `n == 0` devuelve 0.
    escribir_invitado(addr, &a[..n]).map_or_else(|e| e, |()| 0)
}

unsafe extern "C" fn b_setaudit_addr(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador de syscalls.
    let (addr, req_len) = unsafe { ((*c).a[0], (*c).a[1]) };
    let mut a = [0u8; AUDITINFO_LEN];
    if (req_len as usize) < AUDITINFO_LEN || leer_invitado(addr, &mut a).is_err() {
        return -D_EINVAL;
    }
    // SAFETY: `getpid` no tiene precondiciones.
    let pid = unsafe { getpid() } as u32;
    if let Err(e) = CRED.bloquear().aplicar_setaudit_addr(&mut a, pid) {
        return -c_long::from(e);
    }
    ses_put(&a);
    let _ = escribir_invitado(addr, &a);
    0
}

unsafe extern "C" fn b_audit_session_self(_c: *mut Ctx) -> c_long {
    let asid = CRED.bloquear().au_asid;
    // SAFETY: `kobj_make` es el constructor de objetos del núcleo de `emu_port.c`.
    c_long::from(unsafe { kobj_make(KO_AUDIT_SESSION, asid as i32) })
}

unsafe extern "C" fn b_audit_session_join(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador de syscalls.
    let port = unsafe { (*c).a[0] } as u32;
    let mut kind: c_int = 0;
    let mut asid: i32 = 0;
    // SAFETY: `kind` y `asid` son punteros locales válidos para `kobj_lookup`.
    if unsafe { kobj_lookup(port, &mut kind, &mut asid) } == 0 || kind != KO_AUDIT_SESSION {
        return -D_EINVAL;
    }
    CRED.bloquear().au_asid = asid as u32;
    c_long::from(asid)
}

unsafe extern "C" fn b_audit_session_port(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador de syscalls.
    let (asid, dst) = unsafe { ((*c).a[0] as u32, (*c).a[1]) };
    // SAFETY: `kobj_make` devuelve 0 si no pudo asignar el objeto.
    let name = unsafe { kobj_make(KO_AUDIT_SESSION, asid as i32) };
    if name == 0 {
        return -D_ENOMEM;
    }
    escribir_u32(dst, name).map_or_else(|e| e, |()| 0)
}

unsafe extern "C" fn b_auditon(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador de syscalls.
    let (cmd, data, len) = unsafe { ((*c).a[0] as c_int, (*c).a[1], (*c).a[2] as u32) };
    match cmd {
        32 => {
            if (len as usize) < AUDITINFO_LEN {
                return -D_EINVAL;
            }
            let Ok(asid) = leer_u32(data.wrapping_add(36)) else {
                return -D_EINVAL;
            };
            let (propio, mine) = {
                let g = CRED.bloquear();
                (g.au_asid, g.codificar_auditinfo(true))
            };
            let a = if asid == propio || asid == u32::MAX || asid == 0 {
                mine
            } else if let Some(s) = ses_get(asid) {
                s
            } else {
                return -D_EINVAL;
            };
            escribir_invitado(data, &a).map_or_else(|e| e, |()| 0)
        }
        28 => {
            if (len as usize) < 0x34 {
                return -D_EINVAL;
            }
            let Ok(pid) = leer_i32(data) else {
                return -D_EINVAL;
            };
            // SAFETY: `getpid` no tiene precondiciones.
            if pid != unsafe { getpid() } {
                return -D_EINVAL;
            }
            let a = CRED.bloquear().codificar_auditinfo(true);
            escribir_invitado(data.wrapping_add(4), &a).map_or_else(|e| e, |()| 0)
        }
        39 => {
            let fl = CRED.bloquear().au_flags;
            if len >= 8 && escribir_u64(data, fl).is_ok() {
                0
            } else {
                -D_EINVAL
            }
        }
        40 => {
            if len < 8 {
                return -D_EINVAL;
            }
            let Ok(f) = leer_u64(data) else {
                return -D_EINVAL;
            };
            let a = {
                let mut g = CRED.bloquear();
                g.au_flags = f;
                g.codificar_auditinfo(true)
            };
            ses_put(&a);
            0
        }
        _ => 0,
    }
}

unsafe extern "C" fn b_getauid(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador de syscalls.
    let dst = unsafe { (*c).a[0] };
    let auid = CRED.bloquear().au_auid;
    escribir_u32(dst, auid).map_or_else(|e| e, |()| 0)
}

unsafe extern "C" fn b_setauid(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador de syscalls.
    let src = unsafe { (*c).a[0] };
    let v = match leer_u32(src) {
        Ok(v) => v,
        Err(e) => return e,
    };
    CRED.bloquear().setauid(v).map_or_else(|e| -c_long::from(e), |()| 0)
}

unsafe extern "C" fn b_identitysvc(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador de syscalls.
    let (op, dst) = unsafe { ((*c).a[0] as u32, (*c).a[1]) };
    // Soltar `CRED` antes del `match`: `AccionIdentitySvc::DormirTrabajador` llama a `pause()`
    // indefinidamente y retener el guardia aquí bloquearía `cred_euid()` en todo el proceso.
    let accion = CRED.bloquear().identitysvc(op);
    match accion {
        AccionIdentitySvc::Devolver(r) => c_long::from(r),
        AccionIdentitySvc::EscribirTamanosCache(sz) => {
            let mut b = [0u8; 8];
            b[0..4].copy_from_slice(&sz[0].to_ne_bytes());
            b[4..8].copy_from_slice(&sz[1].to_ne_bytes());
            escribir_invitado(dst, &b).map_or_else(|_| -D_EFAULT, |()| 0)
        }
        AccionIdentitySvc::DormirTrabajador => {
            // SAFETY: `pause` duerme el hilo actual hasta recibir una señal.
            unsafe { pause() };
            -D_EINTR
        }
    }
}

/// Inicializa las credenciales desde `TAHOE_CRED`, asegura la sesión en `/dev/shm` y registra
/// las 21 syscalls BSD del módulo.
// SAFETY: símbolo único que coincide con `void emu_cred_init(void)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn emu_cred_init() {
    // SAFETY: `getenv` devuelve NULL o una cadena C válida del entorno.
    let env_ptr = unsafe { getenv(c"TAHOE_CRED".as_ptr()) };
    if !env_ptr.is_null() {
        // SAFETY: `env_ptr` es una cadena terminada en NUL del entorno.
        let bytes = unsafe { CStr::from_ptr(env_ptr) }.to_bytes();
        CRED.bloquear().cargar_env(bytes);
    }

    let (asid, mine) = {
        let g = CRED.bloquear();
        (g.au_asid, g.codificar_auditinfo(true))
    };
    if ses_get(asid).is_none() {
        ses_put(&mine);
    }

    // SAFETY: `reg_bsd` registra manejadores con la firma `EmuFn` durante la inicialización.
    unsafe {
        reg_bsd(24, b_getuid);
        reg_bsd(25, b_geteuid);
        reg_bsd(47, b_getgid);
        reg_bsd(43, b_getegid);
        reg_bsd(23, b_setuid);
        reg_bsd(183, b_seteuid);
        reg_bsd(181, b_setgid);
        reg_bsd(182, b_setegid);
        reg_bsd(126, b_setreuid);
        reg_bsd(127, b_setregid);
        reg_bsd(79, b_getgroups);
        reg_bsd(80, b_setgroups);
        reg_bsd(243, b_setgroups); // initgroups: mismo efecto que setgroups
        reg_bsd(293, b_identitysvc);
        reg_bsd(350, b_audit);
        reg_bsd(357, b_getaudit_addr);
        reg_bsd(358, b_setaudit_addr);
        reg_bsd(353, b_getauid);
        reg_bsd(354, b_setauid);
        reg_bsd(351, b_auditon);
        reg_bsd(428, b_audit_session_self);
        reg_bsd(429, b_audit_session_join);
        reg_bsd(432, b_audit_session_port);
    }
}
