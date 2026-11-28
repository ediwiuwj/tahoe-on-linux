//! Lógica pura del subsistema de puertos Mach compartidos (reemplazo de `emu_port.c`, sin `unsafe`).
//!
//! Complementa los módulos puros ya existentes ([`super::mach_puerto`], [`super::mach_cola`],
//! [`super::mach_derechos`], [`super::mach_notificacion`] y [`super::mensaje`]) con el resto de
//! cálculos sin efectos laterales de `emu_port.c`:
//! - constantes del diseño de la región compartida (`MAXPORTS`, `NBUCKET`, `MAXMSG`, `MSGSZ`, etc.);
//! - resolución de cubetas hash, clasificación de tipos de puerto (`mach_port_type_trap`),
//!   recuento de referencias (`port_get_refs`) y empaquetado de atributos (`port_get_attributes`);
//! - análisis de `/proc/<pid>/stat` (detección de procesos zombi multihilo y hora de arranque) y
//!   `/proc/<pid>/status` (`Uid:` para `task_for_pid`);
//! - filtrado imprimible de datagramas ASL de `/var/run/syslog`;
//! - análisis y formateo de variables heredadas `TAHOE_SP<n>` / `TAHOE_REG`;
//! - asignación alineada en la zona común `RMAP_BASE..RMAP_BASE+RMAP_SIZE`;
//! - recorrido de descriptores OOL conservando la compatibilidad histórica de `PuertoConGuarda`;
//! - construcción de mensajes `mk_timer_expire_msg`, `vfs_event_signal` y nombres abstractos de socket.
//!
//! La gestión de la región compartida en `/dev/shm`, el candado `shm->lk`, los hilos de recolección y
//! `syslog`, las syscalls Linux y la exportación de símbolos `extern "C"` viven en [`super::port_ffi`].
#![forbid(unsafe_code)]

use super::mach_puerto::Sport;
use super::mensaje::{self, Clase, Desc};

pub const MAXPORTS: usize = 32768;
pub const NBUCKET: usize = 32768;
pub const MAXMSG: usize = 4096;
pub const MSGSZ: usize = 64 * 1024;
pub const MSLOT_DATA: usize = MSGSZ - 40;
pub const MAXSO: usize = 4096;
pub const MAXDN: usize = 4096;
pub const MAXSP: usize = 1024;
pub const MAXPROC: usize = 1024;
pub const MAXSH: usize = 32768;
pub const MAXKOBJ: usize = 4096;
pub const MAXRMAP: usize = 512;
pub const MAXEXECW: usize = 1024;
pub const MAXMER: usize = 4096;

pub const RMAP_BASE: u64 = 0x5000_0000_0000;
pub const RMAP_SIZE: u64 = 0x0001_0000_0000;
pub const VFSWATCH_TARGET: i32 = -2;

pub const SHM_MAGIC: u32 = 0x7a11_0002;
pub const FIRST_PORT_NAME: u32 = 0x2503;
pub const PORT_NAME_STEP: u32 = 0x100;

pub const KERN_OK: i32 = 0;
pub const KERN_INVALID_ARGUMENT: i32 = 4;
pub const KERN_FAILURE: i32 = 5;
pub const KERN_RESOURCE_SHORTAGE: i32 = 6;
pub const KERN_INVALID_NAME: i32 = 15;
pub const KERN_INVALID_RIGHT: i32 = 17;
pub const KERN_INVALID_VALUE: i32 = 18;

pub const MACH_RCV_INVALID_NAME: i32 = 0x1000_4002;
pub const MACH_RCV_TIMED_OUT: i32 = 0x1000_4003;
pub const MACH_RCV_TOO_LARGE: i32 = 0x1000_4004;
pub const MACH_RCV_INVALID_DATA: i32 = 0x1000_4008;
pub const MACH_RCV_PORT_DIED: i32 = 0x1000_4009;

/// Tipos de objetos del núcleo compartidos (idénticos a `tahoe.h`).
pub const KO_TASK: i32 = 1;
pub const KO_TASK_NAME: i32 = 2;

/// Índice de cubeta en `shm->bucket` para un nombre de puerto Mach.
pub const fn bucket_of(name: u32) -> usize {
    ((name >> 8) as usize) & (NBUCKET - 1)
}

/// Comprueba si un nombre ya destruido corresponde a un nombre muerto emitido por este arranque.
pub const fn es_nombre_muerto_valido(name: u32, next_name: u32) -> bool {
    name != 0 && name < next_name && (name & 0xff) == 0x03
}

/// Calcula los bits `MACH_PORT_TYPE_*` para `mach_port_type_trap` a partir de la tabla de puertos.
/// Devuelve `0` si el nombre no es un puerto ni un objeto bajo reservado (`name >> 8 < 0x25`).
pub const fn port_type_bits(p: Option<Sport>, name: u32) -> u32 {
    match p {
        Some(sp) => {
            if sp.is_set != 0 {
                1u32 << 19
            } else {
                (1u32 << 17) | (1u32 << 16)
            }
        }
        None => {
            if (name >> 8) < 0x25 {
                1u32 << 16
            } else {
                0
            }
        }
    }
}

/// Calcula los bits `MACH_PORT_TYPE_*` para un objeto del núcleo (`kobj_lookup`).
pub const fn kobj_type_bits(ktype: i32, dead: bool) -> u32 {
    if (ktype == KO_TASK || ktype == KO_TASK_NAME) && dead {
        1u32 << 20
    } else {
        1u32 << 16
    }
}

/// Calcula el resultado `(kern_return_t, refs)` de `mach_port_get_refs` para un proceso `me`.
pub const fn port_get_refs_calc(
    p: Option<Sport>,
    name: u32,
    right: u32,
    me: i32,
    next_name: u32,
    so_count: u32,
) -> (i32, u32) {
    match p {
        None => {
            if es_nombre_muerto_valido(name, next_name) {
                (KERN_OK, if right == 4 { 1 } else { 0 })
            } else {
                (KERN_INVALID_NAME, 0)
            }
        }
        Some(sp) => match right {
            0 => (KERN_OK, if sp.is_set != 0 { 0 } else { 1 }),
            1 => (KERN_OK, if sp.is_set == 0 && sp.owner == me { 1 } else { 0 }),
            2 => (KERN_OK, so_count),
            3 => (KERN_OK, if sp.is_set != 0 && sp.owner == me { 1 } else { 0 }),
            4 => (KERN_OK, 0),
            _ => (KERN_INVALID_ARGUMENT, 0),
        },
    }
}

/// Número de palabras `u32` requeridas por cada sabor de `mach_port_get_attributes`.
pub const fn port_attributes_need(flavor: i32) -> Option<u32> {
    match flavor {
        1 => Some(1),  // MACH_PORT_LIMITS_INFO
        2 => Some(10), // MACH_PORT_RECEIVE_STATUS
        3 => Some(1),  // MACH_PORT_DNREQUESTS_SIZE
        7 => Some(17), // MACH_PORT_INFO_EXT
        8 => Some(2),  // MACH_PORT_GUARD_INFO
        _ => None,
    }
}

/// Empaqueta los atributos de `p` en `out` para `port_get_attributes`.
/// Devuelve `Ok(palabras_escritas)` o `Err(kern_return_t)`.
pub fn port_pack_attributes(
    p: Sport,
    flavor: i32,
    cap: u32,
    so_count: u32,
    out: &mut [u32; 17],
) -> Result<u32, i32> {
    let Some(need) = port_attributes_need(flavor) else {
        return Err(KERN_INVALID_ARGUMENT);
    };
    if cap < need {
        return Err(KERN_FAILURE);
    }
    for slot in out.iter_mut().take(need as usize) {
        *slot = 0;
    }
    let ql = if p.qlimit != 0 { p.qlimit } else { 5 };
    match flavor {
        1 => out[0] = ql,
        3 => out[0] = 0,
        8 => {
            let b = p.ctx.to_ne_bytes();
            out[0] = u32::from_ne_bytes([b[0], b[1], b[2], b[3]]);
            out[1] = u32::from_ne_bytes([b[4], b[5], b[6], b[7]]);
        }
        2 | 7 => {
            out[0] = p.sets[0];
            out[1] = 0;
            out[2] = 0;
            out[3] = ql;
            out[4] = p.count;
            out[5] = so_count;
            out[6] = 1;
            out[7] = u32::from(p.pdreq != 0);
            out[8] = 0;
            out[9] = (if p.guarded != 0 { 0x02 } else { 0 })
                | (if p.strict_guard != 0 { 0x04 } else { 0 });
        }
        _ => return Err(KERN_INVALID_ARGUMENT),
    }
    Ok(need)
}

/// Analiza `/proc/<pid>/stat` y devuelve la hora de arranque (campo 22), o `0` si el proceso ya
/// murió (incluye líder zombi `'Z'`/`'X'` con menos de 2 hilos vivos).
pub fn parsear_proc_stat_inicio(texto: &[u8]) -> u64 {
    let Some(pos_paren) = texto.iter().rposition(|&b| b == b')') else {
        return 0;
    };
    if pos_paren + 2 >= texto.len() {
        return 0;
    }
    let st = texto[pos_paren + 2];
    let resto = &texto[pos_paren + 2..];
    if st == b'Z' || st == b'X' {
        let mut nth: i64 = 0;
        let mut f2 = 3;
        for (i, &b) in resto.iter().enumerate() {
            if b == b' ' {
                f2 += 1;
                if f2 == 20 {
                    nth = parsear_i64_prefijo(&resto[i + 1..]);
                    break;
                }
            }
        }
        if nth < 2 {
            return 0;
        }
    }
    let mut v: u64 = 0;
    let mut f = 3;
    for (i, &b) in resto.iter().enumerate() {
        if b == b' ' {
            f += 1;
            if f == 22 {
                v = parsear_u64_prefijo(&resto[i + 1..]);
                break;
            }
        }
    }
    if v != 0 { v } else { 1 }
}

fn parsear_u64_prefijo(s: &[u8]) -> u64 {
    let mut i = 0;
    while i < s.len() && (s[i] == b' ' || s[i] == b'\t') {
        i += 1;
    }
    let mut v: u64 = 0;
    while i < s.len() && s[i].is_ascii_digit() {
        v = v.saturating_mul(10).saturating_add(u64::from(s[i] - b'0'));
        i += 1;
    }
    v
}

fn parsear_i64_prefijo(s: &[u8]) -> i64 {
    let mut i = 0;
    while i < s.len() && (s[i] == b' ' || s[i] == b'\t') {
        i += 1;
    }
    let neg = if i < s.len() && s[i] == b'-' {
        i += 1;
        true
    } else {
        false
    };
    let v = parsear_u64_prefijo(&s[i..]) as i64;
    if neg { -v } else { v }
}

/// Extrae el UID efectivo (segundo campo de la línea `Uid:`) de `/proc/<pid>/status`.
pub fn parsear_proc_status_euid(texto: &[u8]) -> Option<u32> {
    for linea in texto.split(|&b| b == b'\n') {
        if let Some(resto) = linea.strip_prefix(b"Uid:") {
            let mut it = resto
                .split(|&b| b == b' ' || b == b'\t')
                .filter(|p| !p.is_empty());
            let _ru = it.next()?;
            let eu_tok = it.next()?;
            return parsear_u32_exacto(eu_tok);
        }
    }
    None
}

fn parsear_u32_exacto(s: &[u8]) -> Option<u32> {
    if s.is_empty() || !s.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut v: u64 = 0;
    for &b in s {
        v = v * 10 + u64::from(b - b'0');
        if v > u64::from(u32::MAX) {
            return None;
        }
    }
    Some(v as u32)
}

/// Comprueba si un nombre de entrada dentro de `/dev/shm` pertenece a la sesión identificada por
/// `tag` (`tahoe-ports-<tag>`, `tahoe.<tag>.*`, `tahoe-me-<tag>-*`, `tahoe-fb-<tag>`,
/// `tahoe-fbcursor-<tag>`, `tahoe-surfaces-<tag>`, `tahoe-hid-<tag>`, `tahoe-input-<tag>` o
/// `tahoe-surf-*-<tag>`).
pub fn archivo_shm_del_arranque(nombre: &[u8], tag: &[u8]) -> bool {
    if tag.is_empty() || nombre.is_empty() {
        return false;
    }
    if let Some(rest) = nombre.strip_prefix(b"tahoe.") {
        return rest.starts_with(tag) && rest.get(tag.len()) == Some(&b'.');
    }
    if let Some(rest) = nombre.strip_prefix(b"tahoe-me-") {
        return rest.starts_with(tag) && rest.get(tag.len()) == Some(&b'-');
    }
    for pref in [
        b"tahoe-ports-".as_slice(),
        b"tahoe-fb-".as_slice(),
        b"tahoe-fbcursor-".as_slice(),
        b"tahoe-surfaces-".as_slice(),
        b"tahoe-hid-".as_slice(),
        b"tahoe-input-".as_slice(),
    ] {
        if let Some(rest) = nombre.strip_prefix(pref) {
            if rest == tag {
                return true;
            }
        }
    }
    if let Some(rest) = nombre.strip_prefix(b"tahoe-surf-") {
        if let Some(antes) = rest.strip_suffix(tag) {
            return antes.ends_with(b"-");
        }
    }
    false
}

/// Extrae secuencias de texto ASCII imprimible (>= 3 caracteres) separadas por `'|'` de un datagrama
/// ASL recibido en `/var/run/syslog`. Devuelve el número de bytes escritos (sin contar el NUL final).
pub fn extraer_syslog_imprimible(datos: &[u8], out: &mut [u8]) -> usize {
    if out.len() < 2 {
        if !out.is_empty() {
            out[0] = 0;
        }
        return 0;
    }
    let lim = out.len() - 2;
    let mut o = 0usize;
    let mut run = 0usize;
    for &ch in datos {
        if o >= lim {
            break;
        }
        if (32..127).contains(&ch) {
            out[o] = ch;
            o += 1;
            run += 1;
        } else {
            if run >= 3 && o < lim {
                out[o] = b'|';
                o += 1;
            } else {
                o -= run;
            }
            run = 0;
        }
    }
    out[o] = 0;
    o
}

/// Analiza `TAHOE_REG=<a,b,c>` devolviendo los tres puertos registrados si la cadena es válida.
pub fn parsear_tahoe_reg(s: &[u8]) -> Option<[u32; 3]> {
    let mut it = s.split(|&b| b == b',');
    let a = parsear_u32_prefijo(it.next()?)?;
    let b = parsear_u32_prefijo(it.next()?)?;
    let c = parsear_u32_prefijo(it.next()?)?;
    Some([a, b, c])
}

fn parsear_u32_prefijo(s: &[u8]) -> Option<u32> {
    let mut i = 0;
    while i < s.len() && (s[i] == b' ' || s[i] == b'\t') {
        i += 1;
    }
    let start = i;
    let mut v: u64 = 0;
    while i < s.len() && s[i].is_ascii_digit() {
        v = v.wrapping_mul(10).wrapping_add(u64::from(s[i] - b'0'));
        i += 1;
    }
    if i == start {
        None
    } else {
        Some(v as u32)
    }
}

/// Formatea las variables de entorno `TAHOE_SP<n>=<val>` y `TAHOE_REG=<a,b,c>` heredadas por hijos
/// en `exec`/`posix_spawn`. Devuelve cuántas entradas se escribieron.
pub fn formatear_herencia_puertos(
    special: &[u32; 8],
    reg_known: bool,
    reg_local: &[u32; 3],
    out: &mut [[u8; 40]],
) -> usize {
    let mut k = 0usize;
    for (i, &val) in special.iter().enumerate() {
        if val != 0 && k < out.len() {
            let slot = &mut out[k];
            slot.fill(0);
            let mut n = 0;
            n = copiar_slice(slot, n, b"TAHOE_SP");
            n = copiar_u32(slot, n, i as u32);
            n = copiar_slice(slot, n, b"=");
            let _ = copiar_u32(slot, n, val);
            k += 1;
        }
    }
    if reg_known && (reg_local[0] != 0 || reg_local[1] != 0 || reg_local[2] != 0) && k < out.len()
    {
        let slot = &mut out[k];
        slot.fill(0);
        let mut n = 0;
        n = copiar_slice(slot, n, b"TAHOE_REG=");
        n = copiar_u32(slot, n, reg_local[0]);
        n = copiar_slice(slot, n, b",");
        n = copiar_u32(slot, n, reg_local[1]);
        n = copiar_slice(slot, n, b",");
        let _ = copiar_u32(slot, n, reg_local[2]);
        k += 1;
    }
    k
}

fn copiar_slice(dst: &mut [u8], pos: usize, src: &[u8]) -> usize {
    let avail = dst.len().saturating_sub(1).saturating_sub(pos);
    let n = src.len().min(avail);
    dst[pos..pos + n].copy_from_slice(&src[..n]);
    pos + n
}

fn copiar_u32(dst: &mut [u8], pos: usize, mut v: u32) -> usize {
    let mut dig = [0u8; 10];
    let mut k = dig.len();
    loop {
        k -= 1;
        dig[k] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    copiar_slice(dst, pos, &dig[k..])
}

fn copiar_i32(dst: &mut [u8], mut pos: usize, v: i32) -> usize {
    if v < 0 {
        pos = copiar_slice(dst, pos, b"-");
        copiar_u32(dst, pos, v.unsigned_abs())
    } else {
        copiar_u32(dst, pos, v as u32)
    }
}

/// Reserva un rango `[addr, addr + len)` alineado en `RMAP_BASE..RMAP_BASE+RMAP_SIZE`.
/// Devuelve `Some((addr, nuevo_rmap_next))` si cabe, o `None` si no hay espacio o hay desbordamiento.
pub fn rmap_reservar(rmap_next: u64, len: u64, align: u64) -> Option<(u64, u64)> {
    let al = if align < 4096 { 4096 } else { align };
    let base = RMAP_BASE.checked_add(rmap_next)?;
    let a = base.checked_add(al - 1)? & !(al - 1);
    let fin = a.checked_add(len)?;
    if fin <= RMAP_BASE + RMAP_SIZE {
        Some((a, fin - RMAP_BASE))
    } else {
        None
    }
}

/// Recorre los descriptores de un mensaje Mach extrayendo sus offsets y longitudes fuera de línea.
///
/// Conserva deliberadamente la compatibilidad histórica de `emu_port.c`: además de `Memoria`,
/// `Puertos` y `MemoriaVolatil`, `PuertoConGuarda` (clase 4) se registra con `off` y `nombre` como
/// longitud porque `storagekitd`/`diskutil` dependían de ello (ver comentario en `emu_port.c`).
pub fn ool_scan_desc(
    msg: &[u8],
    out_off: &mut [u32; 32],
    out_len: &mut [u32; 32],
) -> Result<usize, mensaje::Error> {
    let mut descs = [Desc::default(); 64];
    let mut nd = 0usize;
    let total = mensaje::descriptores(msg, |d| {
        if nd < descs.len() {
            descs[nd] = d;
            nd += 1;
        }
    })?;
    let _ = total;
    let mut n = 0usize;
    for d in &descs[..nd] {
        if n >= 32 {
            break;
        }
        let clase = d.clase;
        if clase == Clase::Memoria as u8
            || clase == Clase::Puertos as u8
            || clase == Clase::MemoriaVolatil as u8
        {
            out_off[n] = d.off;
            out_len[n] = d.bytes;
            n += 1;
        } else if clase == Clase::PuertoConGuarda as u8 {
            out_off[n] = d.off;
            out_len[n] = d.nombre;
            n += 1;
        }
    }
    Ok(n)
}

/// Construye el mensaje `mk_timer_expire_msg` (48 bytes) enviado al vencer un `mk_timer`.
pub fn mk_timer_msg(name: u32) -> [u8; 48] {
    let mut msg = [0u8; 48];
    msg[0..4].copy_from_slice(&0x11u32.to_le_bytes());
    msg[4..8].copy_from_slice(&48u32.to_le_bytes());
    msg[8..12].copy_from_slice(&name.to_le_bytes());
    msg
}

/// Construye el mensaje de 24 bytes enviado a vigilantes `NOTE_EXEC` (`vq = 0`) o `EVFILT_FS` (`vq = VQ_*`).
pub fn vfs_event_msg(port: u32, vq: u32) -> [u8; 24] {
    let mut msg = [0u8; 24];
    msg[0..4].copy_from_slice(&0x13u32.to_le_bytes()); // MACH_MSG_TYPE_COPY_SEND
    msg[4..8].copy_from_slice(&24u32.to_le_bytes());
    msg[8..12].copy_from_slice(&port.to_le_bytes());
    msg[20..24].copy_from_slice(&vq.to_le_bytes());
    msg
}

/// Formatea la ruta abstracta `sun_path` (`\0tahoe.<tag>.<name>.<rpid>`) del socket de despertar.
/// Devuelve la longitud útil a pasar tras `offsetof(sockaddr_un, sun_path)` (incluyendo el `\0` inicial).
pub fn formatear_nombre_socket_aviso(tag: &[u8], name: u32, rpid: i32, out: &mut [u8; 108]) -> usize {
    out.fill(0);
    // Byte 0 = 0 (namespace abstracto de Linux)
    let mut pos = 1usize;
    pos = copiar_slice(out, pos, b"tahoe.");
    pos = copiar_slice(out, pos, if tag.is_empty() { b"x" } else { tag });
    pos = copiar_slice(out, pos, b".");
    pos = copiar_u32(out, pos, name);
    pos = copiar_slice(out, pos, b".");
    pos = copiar_i32(out, pos, rpid);
    pos
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_y_nombres_muertos() {
        assert_eq!(bucket_of(0x2503), 0x25);
        assert_eq!(bucket_of(0x2503 + (NBUCKET as u32) * 0x100), 0x25);
        assert!(es_nombre_muerto_valido(0x2503, 0x2603));
        assert!(!es_nombre_muerto_valido(0x2603, 0x2603));
        assert!(!es_nombre_muerto_valido(0x2504, 0x2603));
        assert!(!es_nombre_muerto_valido(0, 0x2603));
    }

    #[test]
    fn tipos_y_referencias_de_puerto() {
        let mut sp = Sport::default();
        sp.used = 1;
        sp.owner = 100;
        assert_eq!(port_type_bits(Some(sp), 0x2503), (1 << 17) | (1 << 16));
        assert_eq!(port_get_refs_calc(Some(sp), 0x2503, 0, 100, 0x3003, 2), (0, 1));
        assert_eq!(port_get_refs_calc(Some(sp), 0x2503, 1, 100, 0x3003, 2), (0, 1));
        assert_eq!(port_get_refs_calc(Some(sp), 0x2503, 1, 200, 0x3003, 2), (0, 0));
        assert_eq!(port_get_refs_calc(Some(sp), 0x2503, 2, 100, 0x3003, 3), (0, 3));
        assert_eq!(port_get_refs_calc(Some(sp), 0x2503, 99, 100, 0x3003, 0), (4, 0));

        // Puerto muerto vs nunca existente
        assert_eq!(port_get_refs_calc(None, 0x2503, 4, 100, 0x2603, 0), (0, 1));
        assert_eq!(port_get_refs_calc(None, 0x2503, 0, 100, 0x2603, 0), (0, 0));
        assert_eq!(port_get_refs_calc(None, 0x2603, 4, 100, 0x2603, 0), (KERN_INVALID_NAME, 0));

        // Objetos del núcleo bajos y kobj muertos
        assert_eq!(port_type_bits(None, 0x103), 1 << 16);
        assert_eq!(port_type_bits(None, 0x2503), 0);
        assert_eq!(kobj_type_bits(KO_TASK, true), 1 << 20);
        assert_eq!(kobj_type_bits(KO_TASK, false), 1 << 16);
        assert_eq!(kobj_type_bits(4, true), 1 << 16);
    }

    #[test]
    fn atributos_de_puerto() {
        let mut sp = Sport::default();
        sp.used = 1;
        sp.sets[0] = 0x2703;
        sp.count = 3;
        sp.pdreq = 0x2803;
        sp.guarded = 1;
        sp.strict_guard = 1;
        sp.ctx = 0x1122_3344_5566_7788;
        let mut out = [0u32; 17];
        assert_eq!(port_pack_attributes(sp, 1, 1, 0, &mut out), Ok(1));
        assert_eq!(out[0], 5); // qlimit por omisión
        assert_eq!(port_pack_attributes(sp, 2, 10, 4, &mut out), Ok(10));
        assert_eq!(out[0], 0x2703);
        assert_eq!(out[3], 5);
        assert_eq!(out[4], 3);
        assert_eq!(out[5], 4);
        assert_eq!(out[7], 1);
        assert_eq!(out[9], 0x06);
        assert_eq!(port_pack_attributes(sp, 8, 2, 0, &mut out), Ok(2));
        assert_eq!(
            u64::from(out[0]) | (u64::from(out[1]) << 32),
            0x1122_3344_5566_7788
        );
        // Errores: sabor inválido y capacidad insuficiente
        assert_eq!(port_pack_attributes(sp, 9, 17, 0, &mut out), Err(KERN_INVALID_ARGUMENT));
        assert_eq!(port_pack_attributes(sp, 2, 9, 0, &mut out), Err(KERN_FAILURE));
    }

    #[test]
    fn proc_stat_y_status() {
        // Proceso normal (campo 20 = 1 hilo, campo 22 = 98765)
        let normal = b"42 (my (app)) S 1 42 42 0 -1 4194304 10 0 0 0 0 0 0 0 20 0 1 0 98765 1000\n";
        assert_eq!(parsear_proc_stat_inicio(normal), 98765);
        // Zombi con 1 hilo -> muerto (0)
        let zombi_1 = b"42 (app) Z 1 42 42 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 98765 0\n";
        assert_eq!(parsear_proc_stat_inicio(zombi_1), 0);
        // Líder zombi con 3 hilos (dispatch_main) -> sigue vivo
        let zombi_3 = b"42 (app) Z 1 42 42 0 -1 0 0 0 0 0 0 0 0 0 20 0 3 0 98765 0\n";
        assert_eq!(parsear_proc_stat_inicio(zombi_3), 98765);

        let status = b"Name:\tbash\nPid:\t42\nUid:\t1000\t501\t501\t501\nGid:\t20\n";
        assert_eq!(parsear_proc_status_euid(status), Some(501));
        assert_eq!(parsear_proc_status_euid(b"Name:\tbash\n"), None);
    }

    #[test]
    fn syslog_entorno_rmap_y_sockets() {
        let mut out = [0u8; 64];
        let n = extraer_syslog_imprimible(b"\x00\x01ab\x00hola\x00\x02mundo!\x00", &mut out);
        assert_eq!(&out[..n], b"hola|mundo!|");

        assert_eq!(parsear_tahoe_reg(b"100,200,300"), Some([100, 200, 300]));
        assert_eq!(parsear_tahoe_reg(b"100,200"), None);

        let mut env = [[0u8; 40]; 10];
        let mut sp = [0u32; 8];
        sp[4] = 9475;
        let k = formatear_herencia_puertos(&sp, true, &[9475, 0, 0], &mut env);
        assert_eq!(k, 2);
        assert!(env[0].starts_with(b"TAHOE_SP4=9475\0"));
        assert!(env[1].starts_with(b"TAHOE_REG=9475,0,0\0"));

        assert_eq!(rmap_reservar(0, 8192, 0), Some((RMAP_BASE, 8192)));
        assert_eq!(rmap_reservar(1, 4096, 65536), Some((RMAP_BASE + 65536, 65536 + 4096)));
        assert_eq!(rmap_reservar(RMAP_SIZE, 4096, 4096), None);

        let mut sun = [0u8; 108];
        let len = formatear_nombre_socket_aviso(b"abc", 9475, 42, &mut sun);
        assert_eq!(sun[0], 0);
        assert_eq!(&sun[1..len], b"tahoe.abc.9475.42");

        let m = mk_timer_msg(0x2503);
        assert_eq!(u32::from_le_bytes([m[0], m[1], m[2], m[3]]), 0x11);
        assert_eq!(u32::from_le_bytes([m[4], m[5], m[6], m[7]]), 48);
        assert_eq!(u32::from_le_bytes([m[8], m[9], m[10], m[11]]), 0x2503);
    }

    #[test]
    fn archivo_shm_del_arranque_coincide_todos() {
        let tag = b"6b0a41b81a24bb68";
        assert!(archivo_shm_del_arranque(b"tahoe-ports-6b0a41b81a24bb68", tag));
        assert!(archivo_shm_del_arranque(b"tahoe.6b0a41b81a24bb68.fid", tag));
        assert!(archivo_shm_del_arranque(b"tahoe.6b0a41b81a24bb68.instlogd", tag));
        assert!(archivo_shm_del_arranque(b"tahoe-me-6b0a41b81a24bb68-4099", tag));
        assert!(archivo_shm_del_arranque(b"tahoe-fb-6b0a41b81a24bb68", tag));
        assert!(archivo_shm_del_arranque(b"tahoe-fbcursor-6b0a41b81a24bb68", tag));
        assert!(archivo_shm_del_arranque(b"tahoe-surfaces-6b0a41b81a24bb68", tag));
        assert!(archivo_shm_del_arranque(b"tahoe-surf-42-6b0a41b81a24bb68", tag));
        assert!(archivo_shm_del_arranque(b"tahoe-hid-6b0a41b81a24bb68", tag));
        assert!(archivo_shm_del_arranque(b"tahoe-input-6b0a41b81a24bb68", tag));
        // No coincide con otra sesión ni con banderas globales.
        assert!(!archivo_shm_del_arranque(b"tahoe-ports-otro", tag));
        assert!(!archivo_shm_del_arranque(b"tahoe-me-otro-4099", tag));
        assert!(!archivo_shm_del_arranque(b"tahoe-tsc-hz", tag));
        assert!(!archivo_shm_del_arranque(b"tahoe-mach-trace", tag));
        assert!(!archivo_shm_del_arranque(b"tahoe.6b0a41b81a24bb68.fid", b""));
    }
}
