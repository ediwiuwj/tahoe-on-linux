//! Lógica pura del núcleo principal de `tahoe-run` (sin `unsafe`).
//!
//! Agrupa las operaciones deterministas que antes vivían en `tahoe_run.c`:
//! - reubicación `dyld_cache_slide_info2` de cadenas de punteros en la caché compartida;
//! - decodificación de instrucciones `SGDT`/`SIDT` (emulación bajo UMIP) y coincidencia de
//!   patrones `sidt [rsp-0x10]` / `sidt [rbp-0x10]` para parcheo de CPU;
//! - codificación de estructuras `proc_bsdinfo` (136 B) y `proc_bsdshortinfo` (64 B), así como
//!   el análisis de `/proc/<pid>/stat`, `/proc/<pid>/status` y `/etc/passwd`;
//! - análisis de cabeceras Mach-O (FAT + `mach_header_64`), limpieza de prefijos `/.resolve/` y
//!   `TAHOE_ROOT`, alias `*_nocancel` de `syscalls.master` y clasificación de argumentos para
//!   vigilancia de rutas (`/dev/shm/tahoe-watch-path`).
//!
//! El adaptador FFI con Linux, `global_asm!`, señales y `main` vive en `main_ffi.rs`.
#![forbid(unsafe_code)]

/// Tamaño de página de x86_64 (4 KiB).
pub const PAGE: u64 = 4096;

/// Redondeo hacia arriba a múltiplo de página.
pub const fn round_up(v: u64) -> u64 {
    (v + PAGE - 1) & !(PAGE - 1)
}

/// Cabecera de `dyld_cache_slide_info2` (formato v2 de `DyldSharedCache.cpp`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlideInfo2 {
    pub version: u32,
    pub page_size: u32,
    pub page_starts_offset: u32,
    pub page_starts_count: u32,
    pub page_extras_offset: u32,
    pub page_extras_count: u32,
    pub delta_mask: u64,
    pub value_add: u64,
}

/// Reubica una cadena de punteros codificados en una página (`rebaseChainV2`).
///
/// Cada entrada de 64 bits almacena un desplazamiento relativo (`delta_mask`) al siguiente
/// puntero de la cadena y un valor codificado (`~delta_mask`) al que se suma `value_add + slide`
/// si es distinto de cero.
pub fn rebase_chain_v2(page: &mut [u8], start: u32, slide: u64, si: &SlideInfo2) {
    let delta_mask = si.delta_mask;
    if delta_mask == 0 {
        return;
    }
    let tz = delta_mask.trailing_zeros();
    if tz < 2 {
        return;
    }
    let value_mask = !delta_mask;
    let delta_shift = tz - 2;
    let mut off = start as usize;
    let mut delta: u32 = 1;
    while delta != 0 {
        let Some(end) = off.checked_add(8) else { break };
        if end > page.len() {
            break;
        }
        let raw = u64::from_le_bytes(page[off..end].try_into().unwrap());
        delta = ((raw & delta_mask) >> delta_shift) as u32;
        let mut value = raw & value_mask;
        if value != 0 {
            value = value.wrapping_add(si.value_add).wrapping_add(slide);
        }
        page[off..end].copy_from_slice(&value.to_le_bytes());
        let Some(next) = off.checked_add(delta as usize) else {
            break;
        };
        off = next;
    }
}

/// Aplica `dyld_cache_slide_info2` sobre un bloque de páginas `data` usando los bytes crudos
/// de la tabla `si_bytes` (que contiene la cabecera `SlideInfo2` seguida de `starts` y `extras`).
pub fn apply_slide_v2_buf(data: &mut [u8], si: &SlideInfo2, si_bytes: &[u8], slide: u64) {
    let page_size = si.page_size as usize;
    if page_size == 0 {
        return;
    }
    let starts_off = si.page_starts_offset as usize;
    let extras_off = si.page_extras_offset as usize;
    for i in 0..si.page_starts_count as usize {
        let s_pos = match starts_off.checked_add(i.saturating_mul(2)) {
            Some(p) if p + 2 <= si_bytes.len() => p,
            _ => break,
        };
        let entry = u16::from_le_bytes([si_bytes[s_pos], si_bytes[s_pos + 1]]);
        if entry == 0x4000 {
            continue;
        }
        let p_start = match i.checked_mul(page_size) {
            Some(p) => p,
            None => break,
        };
        let p_end = match p_start.checked_add(page_size) {
            Some(e) if e <= data.len() => e,
            _ => break,
        };
        let page = &mut data[p_start..p_end];
        if (entry & 0x8000) != 0 {
            let mut idx = (entry & 0x3FFF) as usize;
            loop {
                let e_pos = match extras_off.checked_add(idx.saturating_mul(2)) {
                    Some(p) if p + 2 <= si_bytes.len() => p,
                    _ => break,
                };
                let info = u16::from_le_bytes([si_bytes[e_pos], si_bytes[e_pos + 1]]);
                rebase_chain_v2(page, u32::from(info & 0x3FFF) * 4, slide, si);
                if (info & 0x8000) != 0 {
                    break;
                }
                idx += 1;
            }
        } else {
            rebase_chain_v2(page, u32::from(entry) * 4, slide, si);
        }
    }
}

/// Índices de registros en el orden `gregs` de `ucontext_t` en Linux x86_64 (`sys/ucontext.h`).
pub const REG_R8: usize = 0;
pub const REG_R9: usize = 1;
pub const REG_R10: usize = 2;
pub const REG_R11: usize = 3;
pub const REG_R12: usize = 4;
pub const REG_R13: usize = 5;
pub const REG_R14: usize = 6;
pub const REG_R15: usize = 7;
pub const REG_RDI: usize = 8;
pub const REG_RSI: usize = 9;
pub const REG_RBP: usize = 10;
pub const REG_RBX: usize = 11;
pub const REG_RDX: usize = 12;
pub const REG_RAX: usize = 13;
pub const REG_RCX: usize = 14;
pub const REG_RSP: usize = 15;
pub const REG_RIP: usize = 16;
pub const REG_EFL: usize = 17;

/// Resultado de decodificar una instrucción `SGDT`/`SIDT` con operando de memoria.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SidtDecode {
    pub target_addr: u64,
    pub instr_len: usize,
}

/// Decodifica una instrucción x86_64 `SGDT` (`0f 01 /0`) o `SIDT` (`0f 01 /1`) con operando
/// de memoria a partir de `code` (hasta 15 bytes en `gregs[REG_RIP]`) y los registros `gregs`.
///
/// Devuelve `Some(SidtDecode)` con la dirección efectiva de escritura y la longitud total de la
/// instrucción, o `None` si los bytes no corresponden a un `SGDT`/`SIDT` de memoria.
pub fn emulate_sidt_decodificar(code: &[u8], gregs: &[u64; 18]) -> Option<SidtDecode> {
    const REGMAP: [usize; 16] = [
        REG_RAX, REG_RCX, REG_RDX, REG_RBX, REG_RSP, REG_RBP, REG_RSI, REG_RDI, REG_R8, REG_R9,
        REG_R10, REG_R11, REG_R12, REG_R13, REG_R14, REG_R15,
    ];
    let mut i = 0usize;
    while i < code.len()
        && matches!(code[i], 0x66 | 0x2e | 0x3e | 0x65 | 0x64)
    {
        i += 1;
    }
    let mut rex: u8 = 0;
    if i < code.len() && (code[i] & 0xf0) == 0x40 {
        rex = code[i];
        i += 1;
    }
    if i + 3 > code.len() || code[i] != 0x0f || code[i + 1] != 0x01 {
        return None;
    }
    let modrm = code[i + 2];
    let reg = (modrm >> 3) & 7;
    let mut r#mod = modrm >> 6;
    let rm = modrm & 7;
    if (reg != 0 && reg != 1) || r#mod == 3 {
        return None;
    }
    let mut len = i + 3;
    let mut addr: u64 = 0;
    if rm == 4 {
        if len >= code.len() {
            return None;
        }
        let sib = code[len];
        len += 1;
        let base = ((sib & 7) | if (rex & 1) != 0 { 8 } else { 0 }) as usize;
        let idx = (((sib >> 3) & 7) | if (rex & 2) != 0 { 8 } else { 0 }) as usize;
        let sc = sib >> 6;
        if !(r#mod == 0 && (sib & 7) == 5) {
            addr = addr.wrapping_add(gregs[REGMAP[base]]);
        }
        if idx != 4 {
            addr = addr.wrapping_add(gregs[REGMAP[idx]].wrapping_shl(u32::from(sc)));
        }
        if r#mod == 0 && (sib & 7) == 5 {
            if len + 4 > code.len() {
                return None;
            }
            let d = i32::from_le_bytes(code[len..len + 4].try_into().unwrap());
            len += 4;
            addr = addr.wrapping_add(i64::from(d) as u64);
        }
    } else if r#mod == 0 && rm == 5 {
        if len + 4 > code.len() {
            return None;
        }
        let d = i32::from_le_bytes(code[len..len + 4].try_into().unwrap());
        len += 4;
        addr = gregs[REG_RIP]
            .wrapping_add(len as u64)
            .wrapping_add(i64::from(d) as u64);
        r#mod = 3;
    } else {
        let r = (rm | if (rex & 1) != 0 { 8 } else { 0 }) as usize;
        addr = addr.wrapping_add(gregs[REGMAP[r]]);
    }
    if r#mod == 1 {
        if len >= code.len() {
            return None;
        }
        let d = code[len] as i8;
        len += 1;
        addr = addr.wrapping_add(i64::from(d) as u64);
    } else if r#mod == 2 {
        if len + 4 > code.len() {
            return None;
        }
        let d = i32::from_le_bytes(code[len..len + 4].try_into().unwrap());
        len += 4;
        addr = addr.wrapping_add(i64::from(d) as u64);
    }
    Some(SidtDecode {
        target_addr: addr,
        instr_len: len,
    })
}

/// Parches de igual longitud que sustituyen `sidt [rsp-0x10]` y `sidt [rbp-0x10]` por
/// `and dword [...], 0` (CPU 0) cuando la CPU no tiene UMIP.
pub fn patch_cpu_sidt_match(window: &[u8]) -> Option<&'static [u8]> {
    const P_RSP: [u8; 5] = [0x0f, 0x01, 0x4c, 0x24, 0xf0];
    const R_RSP: [u8; 5] = [0x83, 0x64, 0x24, 0xf0, 0x00];
    const P_RBP: [u8; 4] = [0x0f, 0x01, 0x4d, 0xf0];
    const R_RBP: [u8; 4] = [0x83, 0x65, 0xf0, 0x00];
    if window.len() >= 5 && window[..5] == P_RSP {
        Some(&R_RSP)
    } else if window.len() >= 4 && window[..4] == P_RBP {
        Some(&R_RBP)
    } else {
        None
    }
}

/// Bibliotecas de la caché compartida donde se parchea `sidt`.
pub fn es_lib_cpu_sidt(path: &[u8]) -> bool {
    const LIBS: [&[u8]; 3] = [
        b"/libdispatch.dylib",
        b"/libsystem_malloc.dylib",
        b"/libsystem_pthread.dylib",
    ];
    LIBS.iter().any(|suf| path.ends_with(suf))
}

/// Elimina el prefijo `/.resolve/<dígitos>` de macOS 15+ si está presente y devuelve el
/// desplazamiento en bytes donde empieza la ruta real.
pub fn resolve_skip(path: &[u8]) -> usize {
    if !path.starts_with(b"/.resolve/") {
        return 0;
    }
    let mut k = 10;
    while k < path.len() && path[k].is_ascii_digit() {
        k += 1;
    }
    if k > 10 && k < path.len() && path[k] == b'/' {
        k
    } else {
        0
    }
}

/// Quita el prefijo `tahoe_root` de una ruta del anfitrión si apunta dentro de la raíz invitada.
pub fn guest_strip_root<'a>(path: &'a [u8], root: Option<&[u8]>) -> &'a [u8] {
    if let Some(r) = root {
        let rl = r.len();
        if rl > 0 && path.len() > rl && &path[..rl] == r && path[rl] == b'/' {
            return &path[rl..];
        }
    }
    path
}

/// Información de un proceso recopilada desde `/proc/<pid>` para `proc_info`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcInfoSnap {
    pub pid: i32,
    pub ppid: i32,
    pub pgid: i32,
    pub status: i32,
    pub uid: i32,
    pub gid: i32,
    pub ruid: i32,
    pub rgid: i32,
    pub svuid: i32,
    pub svgid: i32,
    pub comm: [u8; 16],
    pub name: [u8; 32],
    pub nfiles: u32,
    pub tdev: u32,
    pub start_sec: u64,
    pub start_usec: u64,
}

impl Default for ProcInfoSnap {
    fn default() -> Self {
        Self {
            pid: 0,
            ppid: 0,
            pgid: 0,
            status: 0,
            uid: 0,
            gid: 0,
            ruid: 0,
            rgid: 0,
            svuid: 0,
            svgid: 0,
            comm: [0; 16],
            name: [0; 32],
            nfiles: 0,
            tdev: u32::MAX,
            start_sec: 0,
            start_usec: 0,
        }
    }
}

/// Analiza los campos tras `)` de `/proc/<pid>/stat`: `(estado_darwin, ppid, pgid, starttime_ticks)`.
pub fn parsear_proc_stat(stat_bytes: &[u8]) -> Option<(i32, i32, i32, u64)> {
    let rparen = stat_bytes.iter().rposition(|&b| b == b')')?;
    let rest = stat_bytes.get(rparen + 2..)?;
    let s = core::str::from_utf8(rest).ok()?;
    let mut it = s.split_ascii_whitespace();
    let st = it.next()?.as_bytes().first().copied()?;
    let ppid: i32 = it.next()?.parse().ok()?;
    let pgid: i32 = it.next()?.parse().ok()?;
    // Saltamos 16 campos (sesión..num_threads y itrealvalue) para llegar al campo 22 (starttime).
    for _ in 0..16 {
        it.next()?;
    }
    let start: u64 = it.next()?.parse().ok()?;
    let status = match st {
        b'Z' => 5, // SZOMB
        b'T' => 4, // SSTOP
        b'R' => 2, // SRUN
        _ => 3,    // SSLEEP
    };
    Some((status, ppid, pgid, start))
}

/// Extrae `Uid:` y `Gid:` (`real, efectivo, guardado`) de `/proc/<pid>/status`.
pub fn parsear_proc_status(status_bytes: &[u8], snap: &mut ProcInfoSnap) {
    let Ok(s) = core::str::from_utf8(status_bytes) else {
        return;
    };
    for line in s.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            let mut it = rest.split_ascii_whitespace();
            if let (Some(r), Some(e), Some(sv)) = (it.next(), it.next(), it.next()) {
                if let (Ok(rv), Ok(ev), Ok(svv)) = (r.parse(), e.parse(), sv.parse()) {
                    snap.ruid = rv;
                    snap.uid = ev;
                    snap.svuid = svv;
                }
            }
        } else if let Some(rest) = line.strip_prefix("Gid:") {
            let mut it = rest.split_ascii_whitespace();
            if let (Some(r), Some(e), Some(sv)) = (it.next(), it.next(), it.next()) {
                if let (Ok(rv), Ok(ev), Ok(svv)) = (r.parse(), e.parse(), sv.parse()) {
                    snap.rgid = rv;
                    snap.gid = ev;
                    snap.svgid = svv;
                }
            }
        }
    }
}

/// Serializa `struct proc_bsdinfo` (136 bytes) según la ABI de XNU.
pub fn put_bsdinfo(out: &mut [u8; 136], pi: &ProcInfoSnap, is_session_leader: bool) {
    out.fill(0);
    let flags: u32 = 0x10 | if is_session_leader { 0x20 } else { 0 };
    out[0..4].copy_from_slice(&flags.to_le_bytes());
    out[4..8].copy_from_slice(&(pi.status as u32).to_le_bytes());
    out[12..16].copy_from_slice(&(pi.pid as u32).to_le_bytes());
    out[16..20].copy_from_slice(&(pi.ppid as u32).to_le_bytes());
    out[20..24].copy_from_slice(&(pi.uid as u32).to_le_bytes());
    out[24..28].copy_from_slice(&(pi.gid as u32).to_le_bytes());
    out[28..32].copy_from_slice(&(pi.ruid as u32).to_le_bytes());
    out[32..36].copy_from_slice(&(pi.rgid as u32).to_le_bytes());
    out[36..40].copy_from_slice(&(pi.svuid as u32).to_le_bytes());
    out[40..44].copy_from_slice(&(pi.svgid as u32).to_le_bytes());
    out[48..64].copy_from_slice(&pi.comm);
    out[64..96].copy_from_slice(&pi.name);
    out[96..100].copy_from_slice(&pi.nfiles.to_le_bytes());
    out[100..104].copy_from_slice(&(pi.pgid as u32).to_le_bytes());
    out[108..112].copy_from_slice(&pi.tdev.to_le_bytes());
    out[112..116].copy_from_slice(&(pi.pgid as u32).to_le_bytes());
    out[120..128].copy_from_slice(&pi.start_sec.to_le_bytes());
    out[128..136].copy_from_slice(&pi.start_usec.to_le_bytes());
}

/// Serializa `struct proc_bsdshortinfo` (64 bytes) según la ABI de XNU.
pub fn put_bsdshortinfo(out: &mut [u8; 64], pi: &ProcInfoSnap) {
    out.fill(0);
    out[0..4].copy_from_slice(&(pi.pid as u32).to_le_bytes());
    out[4..8].copy_from_slice(&(pi.ppid as u32).to_le_bytes());
    out[8..12].copy_from_slice(&(pi.pgid as u32).to_le_bytes());
    out[12..16].copy_from_slice(&(pi.status as u32).to_le_bytes());
    out[16..32].copy_from_slice(&pi.comm);
    out[36..40].copy_from_slice(&(pi.uid as u32).to_le_bytes());
    out[40..44].copy_from_slice(&(pi.gid as u32).to_le_bytes());
    out[44..48].copy_from_slice(&(pi.ruid as u32).to_le_bytes());
    out[48..52].copy_from_slice(&(pi.rgid as u32).to_le_bytes());
    out[52..56].copy_from_slice(&(pi.svuid as u32).to_le_bytes());
    out[56..60].copy_from_slice(&(pi.svgid as u32).to_le_bytes());
}

/// Busca el directorio personal de `uid` en el contenido de `/etc/passwd` (sin invocar NSS/getpwuid).
pub fn buscar_home_passwd(passwd: &[u8], uid: u32) -> Option<&[u8]> {
    for line in passwd.split(|&b| b == b'\n') {
        if line.is_empty() || line[0] == b'#' {
            continue;
        }
        let mut fields = line.split(|&b| b == b':');
        let _user = fields.next()?;
        let _pw = fields.next()?;
        let uid_s = core::str::from_utf8(fields.next()?).ok()?;
        let parsed: u32 = uid_s.parse().ok()?;
        if parsed == uid {
            let _gid = fields.next()?;
            let _gecos = fields.next()?;
            let home = fields.next()?;
            if !home.is_empty() {
                return Some(home);
            }
        }
    }
    None
}

/// Comprueba si un nombre de archivo en el directorio de la caché corresponde a una subcaché
/// `<base>.<dígito>...` (equivalente a `glob("<main_path>.[0-9]*")`).
pub fn es_subcache_nombre(base: &[u8], entry: &[u8]) -> bool {
    entry.len() > base.len() + 1
        && entry.starts_with(base)
        && entry[base.len()] == b'.'
        && entry[base.len() + 1].is_ascii_digit()
}

/// Índices de argumentos de ruta vigilados por `/dev/shm/tahoe-watch-path`: `(arg1, opt_arg2)`.
pub fn watch_path_args(num: u32, a: &[u64; 6]) -> Option<(usize, Option<usize>)> {
    match num {
        5 | 398 => {
            if (a[1] & 0x603) == 0 {
                None
            } else {
                Some((0, None))
            }
        }
        463 => {
            if (a[2] & 0x603) == 0 {
                None
            } else {
                Some((1, None))
            }
        }
        10 => Some((0, None)),
        472 => Some((1, None)),
        128 => Some((0, Some(1))),
        465 | 488 => Some((1, Some(3))),
        _ => None,
    }
}

/// Pares `(nocancel, normal)` de las 32 syscalls `*_nocancel` de `syscalls.master`.
pub const NOCANCEL_ALIASES: [(u32, u32); 32] = [
    (395, 394),
    (396, 3),
    (397, 4),
    (398, 5),
    (399, 6),
    (400, 7),
    (401, 27),
    (402, 28),
    (403, 29),
    (404, 30),
    (405, 65),
    (406, 92),
    (407, 93),
    (408, 95),
    (409, 98),
    (410, 111),
    (411, 120),
    (412, 121),
    (413, 133),
    (414, 153),
    (415, 154),
    (416, 173),
    (417, 230),
    (418, 260),
    (419, 261),
    (420, 271),
    (421, 315),
    (422, 330),
    (423, 334),
    (464, 463),
    (542, 540),
    (543, 541),
];

/// Cabecera `mach_header_64` analizada.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MachoHdr {
    pub filetype: u32,
    pub ncmds: u32,
    pub sizeofcmds: u32,
}

/// Valida los 32 bytes de una cabecera `mach_header_64` para x86_64 (`0xfeedfacf`, `0x01000007`).
pub fn parsear_macho_hdr64(bytes: &[u8; 32]) -> Option<MachoHdr> {
    let magic = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
    let cputype = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    if magic != 0xfeed_facf || cputype != 0x0100_0007 {
        return None;
    }
    Some(MachoHdr {
        filetype: u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
        ncmds: u32::from_le_bytes(bytes[16..20].try_into().unwrap()),
        sizeofcmds: u32::from_le_bytes(bytes[20..24].try_into().unwrap()),
    })
}

/// Busca el desplazamiento de la rebanada `x86_64` dentro de una cabecera FAT Mach-O (`0xcafebabe`).
pub fn buscar_rebanada_fat_x86_64(cabecera_fat: &[u8]) -> Option<u64> {
    if cabecera_fat.len() < 8 || cabecera_fat[0..4] != [0xca, 0xfe, 0xba, 0xbe] {
        return None;
    }
    let n = u32::from_be_bytes(cabecera_fat[4..8].try_into().unwrap()) as usize;
    for i in 0..n {
        let off = 8 + i * 20;
        if off + 20 > cabecera_fat.len() {
            break;
        }
        let cputype = u32::from_be_bytes(cabecera_fat[off..off + 4].try_into().unwrap());
        let slice_off = u32::from_be_bytes(cabecera_fat[off + 8..off + 12].try_into().unwrap());
        if cputype == 0x0100_0007 {
            return Some(u64::from(slice_off));
        }
    }
    None
}

/// Busca la sección `__all_image_info` en los comandos `LC_SEGMENT_64` de un binario Mach-O
/// (típicamente `dyld`, en `__DATA_DIRTY,__all_image_info` o `__DATA,__all_image_info`) y devuelve
/// `(direccion_deslizada, tamano)`.
pub fn buscar_seccion_all_image_info(cmds: &[u8], ncmds: u32, slide: u64) -> Option<(u64, u64)> {
    const LC_SEGMENT_64: u32 = 0x19;
    const SEG64_SIZE: usize = 72;
    const SECT64_SIZE: usize = 80;
    let mut pos = 0usize;
    for _ in 0..ncmds {
        if pos + 8 > cmds.len() {
            break;
        }
        let cmd = u32::from_le_bytes(cmds[pos..pos + 4].try_into().unwrap());
        let cmdsize = u32::from_le_bytes(cmds[pos + 4..pos + 8].try_into().unwrap()) as usize;
        if cmdsize < 8 || pos + cmdsize > cmds.len() {
            break;
        }
        if cmd == LC_SEGMENT_64 && cmdsize >= SEG64_SIZE {
            let nsects = u32::from_le_bytes(cmds[pos + 64..pos + 68].try_into().unwrap()) as usize;
            let seg_end = pos + cmdsize;
            for i in 0..nsects {
                let so = pos + SEG64_SIZE + i * SECT64_SIZE;
                if so + SECT64_SIZE > seg_end {
                    break;
                }
                let raw_name = &cmds[so..so + 16];
                let name_len = raw_name.iter().position(|&b| b == 0).unwrap_or(16);
                if &raw_name[..name_len] == b"__all_image_info" {
                    let addr = u64::from_le_bytes(cmds[so + 32..so + 40].try_into().unwrap());
                    let size = u64::from_le_bytes(cmds[so + 40..so + 48].try_into().unwrap());
                    return Some((addr.wrapping_add(slide), size));
                }
            }
        }
        pos += cmdsize;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebase_chain_v2_reubica_cadena_y_respeta_cero() {
        // delta_mask en bits 51..62 (como en dyld_shared_cache x86_64): delta_shift = 51 - 2 = 49.
        let si = SlideInfo2 {
            version: 2,
            page_size: 4096,
            page_starts_offset: 40,
            page_starts_count: 1,
            page_extras_offset: 42,
            page_extras_count: 0,
            delta_mask: 0x00ff_f000_0000_0000,
            value_add: 0x7ff8_0000_0000,
        };
        let mut page = [0u8; 64];
        // Primer puntero en offset 8: delta=16 (>>4 -> 4 en el campo desplazado: 16/4=4, <<49 => 16<<49 -> wait: (raw & mask) >> (44-2)).
        // Para delta_mask = 0x00ff_f000_0000_0000: trailing_zeros = 44, delta_shift = 42.
        // Queremos delta = 16 -> encoded = 16 << 42 = 4 << 44.
        let raw0: u64 = (4u64 << 44) | 0x1234;
        // Segundo puntero en offset 24: valor 0 (no debe sumarse value_add), delta = 8 (2 << 44).
        let raw1: u64 = 2u64 << 44;
        // Tercer puntero en offset 32: delta = 0 (fin), valor = 0x5678.
        let raw2: u64 = 0x5678;
        page[8..16].copy_from_slice(&raw0.to_le_bytes());
        page[24..32].copy_from_slice(&raw1.to_le_bytes());
        page[32..40].copy_from_slice(&raw2.to_le_bytes());

        rebase_chain_v2(&mut page, 8, 0x1000, &si);

        assert_eq!(
            u64::from_le_bytes(page[8..16].try_into().unwrap()),
            0x7ff8_0000_2234
        );
        assert_eq!(u64::from_le_bytes(page[24..32].try_into().unwrap()), 0);
        assert_eq!(
            u64::from_le_bytes(page[32..40].try_into().unwrap()),
            0x7ff8_0000_6678
        );
    }

    #[test]
    fn emulate_sidt_decodifica_rsp_rbp_y_rip_rel() {
        let mut g = [0u64; 18];
        g[REG_RSP] = 0x7ff7_0000_1000;
        g[REG_RBP] = 0x7ff7_0000_2000;
        g[REG_RIP] = 0x7ff8_0000_3000;

        // sidt [rsp - 0x10]: 0f 01 4c 24 f0
        let d1 = emulate_sidt_decodificar(&[0x0f, 0x01, 0x4c, 0x24, 0xf0], &g).unwrap();
        assert_eq!(d1.target_addr, 0x7ff7_0000_0ff0);
        assert_eq!(d1.instr_len, 5);

        // sidt [rbp - 0x10]: 0f 01 4d f0
        let d2 = emulate_sidt_decodificar(&[0x0f, 0x01, 0x4d, 0xf0], &g).unwrap();
        assert_eq!(d2.target_addr, 0x7ff7_0000_1ff0);
        assert_eq!(d2.instr_len, 4);

        // sgdt [rip + 0x20]: 0f 01 05 20 00 00 00 (longitud 7)
        let d3 =
            emulate_sidt_decodificar(&[0x0f, 0x01, 0x05, 0x20, 0x00, 0x00, 0x00], &g).unwrap();
        assert_eq!(d3.target_addr, 0x7ff8_0000_3027);
        assert_eq!(d3.instr_len, 7);

        // Instrucción distinta (ud2) debe devolver None.
        assert!(emulate_sidt_decodificar(&[0x0f, 0x0b, 0x00], &g).is_none());
    }

    #[test]
    fn patch_cpu_sidt_y_resolve_skip() {
        assert_eq!(
            patch_cpu_sidt_match(&[0x0f, 0x01, 0x4c, 0x24, 0xf0]),
            Some(&[0x83, 0x64, 0x24, 0xf0, 0x00][..])
        );
        assert_eq!(
            patch_cpu_sidt_match(&[0x0f, 0x01, 0x4d, 0xf0, 0x90]),
            Some(&[0x83, 0x65, 0xf0, 0x00][..])
        );
        assert!(patch_cpu_sidt_match(&[0x0f, 0x01, 0x05, 0x00, 0x00]).is_none());

        assert_eq!(resolve_skip(b"/.resolve/123/private/var/db"), 13);
        assert_eq!(resolve_skip(b"/.resolve//private"), 0);
        assert_eq!(resolve_skip(b"/usr/bin/true"), 0);
        assert_eq!(
            guest_strip_root(b"/mnt/root/bin/ls", Some(b"/mnt/root")),
            b"/bin/ls"
        );
        assert_eq!(
            guest_strip_root(b"/mnt/root2/bin/ls", Some(b"/mnt/root")),
            b"/mnt/root2/bin/ls"
        );
    }

    #[test]
    fn bsdinfo_y_proc_stat_coinciden_con_xnu() {
        let stat = b"42 (bash) S 1 42 42 0 -1 4194304 10 0 0 0 1 2 0 0 20 0 1 0 123456 0 0";
        assert_eq!(parsear_proc_stat(stat), Some((3, 1, 42, 123456)));

        let mut snap = ProcInfoSnap {
            pid: 42,
            ppid: 1,
            pgid: 42,
            status: 3,
            start_sec: 1_700_000_000,
            start_usec: 500_000,
            ..Default::default()
        };
        parsear_proc_status(b"Name:\tbash\nUid:\t1000\t0\t0\t0\nGid:\t1000\t20\t20\t20\n", &mut snap);
        assert_eq!((snap.ruid, snap.uid, snap.svuid), (1000, 0, 0));
        assert_eq!((snap.rgid, snap.gid, snap.svgid), (1000, 20, 20));
        snap.comm[..4].copy_from_slice(b"bash");
        snap.name[..4].copy_from_slice(b"bash");

        let mut full = [0u8; 136];
        put_bsdinfo(&mut full, &snap, true);
        assert_eq!(u32::from_le_bytes(full[0..4].try_into().unwrap()), 0x30);
        assert_eq!(u32::from_le_bytes(full[12..16].try_into().unwrap()), 42);
        assert_eq!(&full[48..52], b"bash");
        assert_eq!(
            u64::from_le_bytes(full[120..128].try_into().unwrap()),
            1_700_000_000
        );

        let mut short = [0u8; 64];
        put_bsdshortinfo(&mut short, &snap);
        assert_eq!(u32::from_le_bytes(short[0..4].try_into().unwrap()), 42);
        assert_eq!(u32::from_le_bytes(short[36..40].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(short[44..48].try_into().unwrap()), 1000);
    }

    #[test]
    fn fat_macho_subcache_y_passwd() {
        let mut fat = [0u8; 48];
        fat[0..4].copy_from_slice(&[0xca, 0xfe, 0xba, 0xbe]);
        fat[4..8].copy_from_slice(&2u32.to_be_bytes());
        fat[8..12].copy_from_slice(&0x0100_000cu32.to_be_bytes()); // arm64
        fat[16..20].copy_from_slice(&0x4000u32.to_be_bytes());
        fat[28..32].copy_from_slice(&0x0100_0007u32.to_be_bytes()); // x86_64
        fat[36..40].copy_from_slice(&0x8000u32.to_be_bytes());
        assert_eq!(buscar_rebanada_fat_x86_64(&fat), Some(0x8000));

        assert!(es_subcache_nombre(
            b"dyld_shared_cache_x86_64",
            b"dyld_shared_cache_x86_64.01"
        ));
        assert!(!es_subcache_nombre(
            b"dyld_shared_cache_x86_64",
            b"dyld_shared_cache_x86_64.map"
        ));

        let pw = b"root:x:0:0:root:/root:/bin/bash\nuser:x:1000:1000::/home/user:/bin/sh\n";
        assert_eq!(buscar_home_passwd(pw, 1000), Some(&b"/home/user"[..]));
        assert_eq!(buscar_home_passwd(pw, 999), None);
    }

    #[test]
    fn busca_seccion_all_image_info_en_macho() {
        // Construye un comando LC_SEGMENT_64 (72 bytes) con 2 secciones (2 * 80 bytes).
        let cmdsize = 72 + 2 * 80;
        let mut cmds = vec![0u8; cmdsize];
        cmds[0..4].copy_from_slice(&0x19u32.to_le_bytes()); // LC_SEGMENT_64
        cmds[4..8].copy_from_slice(&(cmdsize as u32).to_le_bytes());
        cmds[8..20].copy_from_slice(b"__DATA_DIRTY");
        cmds[64..68].copy_from_slice(&2u32.to_le_bytes()); // nsects = 2
        // Sección 0: __data
        let s0 = 72;
        cmds[s0..s0 + 6].copy_from_slice(b"__data");
        // Sección 1: __all_image_info en 0xd7000, tamaño 0x170
        let s1 = 72 + 80;
        cmds[s1..s1 + 16].copy_from_slice(b"__all_image_info");
        cmds[s1 + 32..s1 + 40].copy_from_slice(&0xd_7000u64.to_le_bytes());
        cmds[s1 + 40..s1 + 48].copy_from_slice(&0x170u64.to_le_bytes());

        assert_eq!(
            buscar_seccion_all_image_info(&cmds, 1, 0x7ff0_0000_0000),
            Some((0x7ff0_000d_7000, 0x170))
        );
        // Sin sección coincidente -> None
        cmds[s1..s1 + 16].copy_from_slice(b"__otra_seccion\0\0");
        assert_eq!(buscar_seccion_all_image_info(&cmds, 1, 0), None);
    }
}
