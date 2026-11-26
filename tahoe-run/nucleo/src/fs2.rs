//! Lógica pura para operaciones de sistema de archivos y E/S de `emu_fs2` (`setattrlist`,
//! `gethostuuid`, `flock`, `utimes`, `select`/`pselect`, y recorte de prefijos `/.resolve/`).
//!
//! Este módulo no utiliza `unsafe`; el acceso a memoria invitada, resolución de rutas bajo
//! `TAHOE_ROOT` y llamadas al sistema Linux viven en `fs2_ffi.rs`.
#![forbid(unsafe_code)]

use super::archivos::pselect_microsegundos;

/// `UTIME_OMIT` de Linux (`(1 << 30) - 2`) para `utimensat`.
pub const LINUX_UTIME_OMIT: i64 = 0x3fff_fffe;

/// Comprueba si `p` empieza por `/.resolve/<dígitos>/` (XNU macOS 15+) y devuelve el número
/// de bytes del prefijo a eliminar (`0` si no aplica).
pub fn tahoe_resolve_skip(p: &[u8]) -> usize {
    if !p.starts_with(b"/.resolve/") {
        return 0;
    }
    let mut k = 10usize;
    while k < p.len() && p[k].is_ascii_digit() {
        k += 1;
    }
    if k > 10 && k < p.len() && p[k] == b'/' {
        k
    } else {
        0
    }
}

/// Convierte el contenido hexadecimal de `/etc/machine-id` en un UUID v4 de 16 bytes
/// (idéntico al bucle `strtoul` de `bsd_gethostuuid` en `emu_fs2.c`).
pub fn uuid_desde_machine_id(texto: &[u8]) -> [u8; 16] {
    let mut u = [0u8; 16];
    let mut limpio = [0u8; 32];
    for (i, slot) in limpio.iter_mut().enumerate() {
        let Some(&b) = texto.get(i) else {
            break;
        };
        if b == 0 {
            break;
        }
        *slot = b;
    }
    for i in 0..16 {
        u[i] = parsear_hex_par(limpio[i * 2], limpio[i * 2 + 1]);
    }
    u[6] = (u[6] & 0x0f) | 0x40;
    u[8] = (u[8] & 0x3f) | 0x80;
    u
}

fn digito_hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Equivalente a `strtoul({a, b, 0}, NULL, 16)`: si el primer byte no es hex devuelve 0;
/// si el segundo no es hex devuelve el valor del primer dígito.
fn parsear_hex_par(a: u8, b: u8) -> u8 {
    let Some(hi) = digito_hex(a) else {
        return 0;
    };
    match digito_hex(b) {
        Some(lo) => (hi << 4) | lo,
        None => hi,
    }
}

/// Convierte las banderas de `flock` de Darwin (`LOCK_SH=1, LOCK_EX=2, LOCK_NB=4, LOCK_UN=8`)
/// a Linux x86_64 (mismos bits, descartando bits desconocidos).
pub fn flock_a_linux(op: i32) -> i32 {
    let mut l = 0;
    if op & 1 != 0 {
        l |= 1; // LOCK_SH
    }
    if op & 2 != 0 {
        l |= 2; // LOCK_EX
    }
    if op & 4 != 0 {
        l |= 4; // LOCK_NB
    }
    if op & 8 != 0 {
        l |= 8; // LOCK_UN
    }
    l
}

/// Decodifica dos `struct timeval` de Darwin (`{i64 sec, i32 usec, pad}`) en dos pares
/// `(tv_sec, tv_nsec)` para `utimensat`.
pub fn decodificar_utimes(tv: &[u8; 32]) -> [(i64, i64); 2] {
    let mut res = [(0i64, 0i64); 2];
    for i in 0..2 {
        let base = i * 16;
        let s = i64::from_ne_bytes([
            tv[base],
            tv[base + 1],
            tv[base + 2],
            tv[base + 3],
            tv[base + 4],
            tv[base + 5],
            tv[base + 6],
            tv[base + 7],
        ]);
        let us = i32::from_ne_bytes([tv[base + 8], tv[base + 9], tv[base + 10], tv[base + 11]]);
        res[i] = (s, i64::from(us) * 1000);
    }
    res
}

/// Decodifica el plazo de 16 bytes de `select` (`timeval`) o `pselect` (`timespec`)
/// en `(tv_sec, tv_usec)` para `select(2)` de Linux.
pub fn decodificar_select_plazo(t: &[u8; 16], es_pselect: bool) -> (i64, i64) {
    let s = i64::from_ne_bytes([t[0], t[1], t[2], t[3], t[4], t[5], t[6], t[7]]);
    let us = i32::from_ne_bytes([t[8], t[9], t[10], t[11]]);
    let ns = i64::from_ne_bytes([t[8], t[9], t[10], t[11], t[12], t[13], t[14], t[15]]);
    let tv_usec = if es_pselect {
        pselect_microsegundos(ns)
    } else {
        i64::from(us)
    };
    (s, tv_usec)
}

/// Plan validado de atributos a aplicar por `setattrlist` / `fsetattrlist` / `setattrlistat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanSetattr {
    pub actualizar_tiempos: bool,
    pub ts_acceso: (i64, i64),
    pub ts_mod: (i64, i64),
    pub finder_info: Option<[u8; 32]>,
    pub actualizar_chown: bool,
    pub uid: u32,
    pub gid: u32,
    pub mode: Option<u32>,
    pub flags: Option<u32>,
}

/// Error de validación de `setattrlist`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorSetattr {
    /// Hay bits de atributos no modificables o desconocidos (se registra aviso y devuelve `EINVAL`).
    AtributosNoModificables,
    /// El búfer de entrada no alcanza para los atributos declarados (`EINVAL`).
    BuferCorto,
}

const SETATTR_KNOWN_COMMON: u32 = 0x100
    | 0x200
    | 0x400
    | 0x800
    | 0x1000
    | 0x2000
    | 0x4000
    | 0x8000
    | 0x1_0000
    | 0x2_0000
    | 0x4_0000
    | 0x40_0000
    | 0x80_0000
    | 0x100_0000
    | 0x1000_0000
    | 0x4000_0000;

/// Analiza `struct attrlist` (`al`) y el búfer de valores `b` siguiendo el orden exacto de bits
/// definido por Darwin (`setattrlist(2)`).
pub fn parsear_setattrlist(al: [u32; 6], b: &[u8]) -> Result<PlanSetattr, ErrorSetattr> {
    let common = al[1];
    if al[2] != 0 || al[3] != 0 || al[4] != 0 || al[5] != 0 || (common & !SETATTR_KNOWN_COMMON) != 0
    {
        return Err(ErrorSetattr::AtributosNoModificables);
    }

    let mut plan = PlanSetattr {
        actualizar_tiempos: (common & (0x400 | 0x1000)) != 0,
        ts_acceso: (0, LINUX_UTIME_OMIT),
        ts_mod: (0, LINUX_UTIME_OMIT),
        finder_info: None,
        actualizar_chown: (common & (0x8000 | 0x1_0000)) != 0,
        uid: u32::MAX,
        gid: u32::MAX,
        mode: None,
        flags: None,
    };

    let mut o = 0usize;
    let consumir = |o: &mut usize, k: usize| -> Result<&[u8], ErrorSetattr> {
        let fin = o.checked_add(k).ok_or(ErrorSetattr::BuferCorto)?;
        let sl = b.get(*o..fin).ok_or(ErrorSetattr::BuferCorto)?;
        *o = fin;
        Ok(sl)
    };
    let leer_ts = |sl: &[u8]| -> (i64, i64) {
        let s = i64::from_ne_bytes([sl[0], sl[1], sl[2], sl[3], sl[4], sl[5], sl[6], sl[7]]);
        let ns = i64::from_ne_bytes([sl[8], sl[9], sl[10], sl[11], sl[12], sl[13], sl[14], sl[15]]);
        (s, ns)
    };
    let leer_u32 = |sl: &[u8]| -> u32 { u32::from_ne_bytes([sl[0], sl[1], sl[2], sl[3]]) };

    if common & 0x100 != 0 {
        let _ = consumir(&mut o, 4)?; // SCRIPT
    }
    if common & 0x200 != 0 {
        let _ = consumir(&mut o, 16)?; // CRTIME
    }
    if common & 0x400 != 0 {
        plan.ts_mod = leer_ts(consumir(&mut o, 16)?); // MODTIME
    }
    if common & 0x800 != 0 {
        let _ = consumir(&mut o, 16)?; // CHGTIME
    }
    if common & 0x1000 != 0 {
        plan.ts_acceso = leer_ts(consumir(&mut o, 16)?); // ACCTIME
    }
    if common & 0x2000 != 0 {
        let _ = consumir(&mut o, 16)?; // BKUPTIME
    }
    if common & 0x4000 != 0 {
        let sl = consumir(&mut o, 32)?; // FNDRINFO
        let mut fi = [0u8; 32];
        fi.copy_from_slice(sl);
        plan.finder_info = Some(fi);
    }
    if common & 0x8000 != 0 {
        plan.uid = leer_u32(consumir(&mut o, 4)?); // OWNERID
    }
    if common & 0x1_0000 != 0 {
        plan.gid = leer_u32(consumir(&mut o, 4)?); // GRPID
    }
    if common & 0x2_0000 != 0 {
        plan.mode = Some(leer_u32(consumir(&mut o, 4)?) & 0o7777); // ACCESSMASK
    }
    if common & 0x4_0000 != 0 {
        plan.flags = Some(leer_u32(consumir(&mut o, 4)?)); // FLAGS
    }
    if common & 0x40_0000 != 0 {
        let _ = consumir(&mut o, 8)?; // EXTENDED_SECURITY
    }
    if common & 0x80_0000 != 0 {
        let _ = consumir(&mut o, 16)?; // UUID
    }
    if common & 0x100_0000 != 0 {
        let _ = consumir(&mut o, 16)?; // GRPUUID
    }
    if common & 0x1000_0000 != 0 {
        let _ = consumir(&mut o, 16)?; // ADDEDTIME
    }
    if common & 0x4000_0000 != 0 {
        let _ = consumir(&mut o, 4)?; // DATA_PROTECT_FLAGS
    }

    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_skip_casos() {
        assert_eq!(tahoe_resolve_skip(b"/.resolve/1234/private/var"), 14);
        assert_eq!(tahoe_resolve_skip(b"/.resolve//private"), 0);
        assert_eq!(tahoe_resolve_skip(b"/.resolve/12a/x"), 0);
        assert_eq!(tahoe_resolve_skip(b"/private/var"), 0);
    }

    #[test]
    fn uuid_y_flock_y_tiempos() {
        let u = uuid_desde_machine_id(b"0123456789abcdef0123456789abcdef\n");
        assert_eq!(u[0], 0x01);
        assert_eq!(u[6] & 0xf0, 0x40);
        assert_eq!(u[8] & 0xc0, 0x80);
        assert_eq!(u[15], 0xef);

        assert_eq!(flock_a_linux(0x1ff), 1 | 2 | 4 | 8);

        let mut tv = [0u8; 32];
        tv[0..8].copy_from_slice(&100i64.to_ne_bytes());
        tv[8..12].copy_from_slice(&250i32.to_ne_bytes());
        tv[16..24].copy_from_slice(&200i64.to_ne_bytes());
        tv[24..28].copy_from_slice(&500i32.to_ne_bytes());
        assert_eq!(decodificar_utimes(&tv), [(100, 250_000), (200, 500_000)]);

        let mut sp = [0u8; 16];
        sp[0..8].copy_from_slice(&3i64.to_ne_bytes());
        sp[8..16].copy_from_slice(&1001i64.to_ne_bytes());
        assert_eq!(decodificar_select_plazo(&sp, true), (3, 2));
        assert_eq!(decodificar_select_plazo(&sp, false), (3, 1001));
    }

    #[test]
    fn setattrlist_completo_y_errores() {
        // MODTIME + ACCTIME + FNDRINFO + OWNERID + ACCESSMASK + FLAGS
        let al = [5, 0x400 | 0x1000 | 0x4000 | 0x8000 | 0x2_0000 | 0x4_0000, 0, 0, 0, 0];
        let mut buf = [0u8; 16 + 16 + 32 + 4 + 4 + 4];
        buf[0..8].copy_from_slice(&1000i64.to_ne_bytes());
        buf[8..16].copy_from_slice(&11i64.to_ne_bytes());
        buf[16..24].copy_from_slice(&2000i64.to_ne_bytes());
        buf[24..32].copy_from_slice(&22i64.to_ne_bytes());
        buf[32..64].fill(0x55);
        buf[64..68].copy_from_slice(&501u32.to_ne_bytes());
        buf[68..72].copy_from_slice(&0o100644u32.to_ne_bytes());
        buf[72..76].copy_from_slice(&0x10u32.to_ne_bytes());

        let plan = parsear_setattrlist(al, &buf).unwrap();
        assert!(plan.actualizar_tiempos);
        assert_eq!(plan.ts_mod, (1000, 11));
        assert_eq!(plan.ts_acceso, (2000, 22));
        assert_eq!(plan.finder_info, Some([0x55; 32]));
        assert!(plan.actualizar_chown);
        assert_eq!((plan.uid, plan.gid), (501, u32::MAX));
        assert_eq!(plan.mode, Some(0o644));
        assert_eq!(plan.flags, Some(0x10));

        // Búfer truncado falla con BuferCorto.
        assert_eq!(parsear_setattrlist(al, &buf[..75]), Err(ErrorSetattr::BuferCorto));
        // Bit desconocido o atributo de volumen/directorio falla con AtributosNoModificables.
        assert_eq!(parsear_setattrlist([5, 1, 0, 0, 0, 0], &[]), Err(ErrorSetattr::AtributosNoModificables));
        assert_eq!(parsear_setattrlist([5, 0, 1, 0, 0, 0], &[]), Err(ErrorSetattr::AtributosNoModificables));
    }
}
