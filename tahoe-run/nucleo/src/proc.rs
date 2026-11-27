//! Lógica pura del subsistema de procesos, hilos, señales y colas de trabajo (reemplazo de
//! `emu_proc.c`, sin `unsafe`).
//!
//! Complementa los módulos puros existentes ([`super::senales`], [`super::marco_senal`],
//! [`super::entrega_senal`], [`super::marcos_activos`] y [`super::spawn`]) con el resto de
//! cálculos sin efectos laterales de `emu_proc.c`:
//! - traducción de recursos y límites `getrlimit`/`setrlimit` (protegiendo `FD_INTERNAL_LIMIT`);
//! - codecs de `struct itimerval` (32 bytes Darwin ↔ Linux) y opciones de `wait4`;
//! - análisis de `/proc/meminfo` para `memorystatus_get_level`;
//! - saneado de nombres POSIX para `shm_open`/`shm_unlink`;
//! - análisis de líneas `#!` (*shebang*), validación de arquitectura `x86_64` en binarios Mach-O
//!   simples y universales (`EBADARCH`), y coincidencia con `TAHOE_STUB_EXEC`;
//! - cálculo de prioridades QoS (`prio_from_pp`/`prio_from_kev`) y banderas de hilos `workqueue`;
//! - coincidencia de filtros de diagnóstico (`names_match`), detección de llamadas plausibles y
//!   política de `ptrace`/`setpriority`.
//!
//! Las llamadas al sistema Linux, memoria invitada, contexto CPU (`ucontext_t`), hilos Linux y
//! `sigsetjmp`/`siglongjmp` viven en [`super::proc_ffi`].
#![forbid(unsafe_code)]

use super::runtime_ffi::{FD_INTERNAL_BASE, FD_INTERNAL_LIMIT};

pub const D_RLIM_INFINITY: u64 = 0x7fff_ffff_ffff_ffff;

// Recursos Linux x86_64 (verificados con `_Static_assert` en Colab)
pub const LINUX_RLIMIT_CPU: i32 = 0;
pub const LINUX_RLIMIT_FSIZE: i32 = 1;
pub const LINUX_RLIMIT_DATA: i32 = 2;
pub const LINUX_RLIMIT_STACK: i32 = 3;
pub const LINUX_RLIMIT_CORE: i32 = 4;
pub const LINUX_RLIMIT_NPROC: i32 = 6;
pub const LINUX_RLIMIT_NOFILE: i32 = 7;
pub const LINUX_RLIMIT_MEMLOCK: i32 = 8;
pub const LINUX_RLIMIT_AS: i32 = 9;

// Banderas workqueue (XNU)
pub const WQ_PRIO_QOS: u32 = 0x0000_4000;
pub const WQ_OVERCOMMIT: u32 = 0x0001_0000;
pub const WQ_REUSE: u32 = 0x0002_0000;
pub const WQ_NEWSPI: u32 = 0x0004_0000;
pub const WQ_KEVENT: u32 = 0x0008_0000;
pub const WQ_EVENT_MANAGER: u32 = 0x0010_0000;
pub const WQ_TSD_SET: u32 = 0x0020_0000;
pub const WQ_WORKLOOP: u32 = 0x0040_0000;
pub const WQ_COOPERATIVE: u32 = 0x0100_0000;
pub const PP_EVENT_MANAGER: u32 = 0x0200_0000;

/// Traduce el identificador de recurso de `getrlimit`/`setrlimit` de Darwin a Linux x86_64.
pub const fn linux_rlimit(darwin: i32) -> Option<i32> {
    match darwin & 0xfff {
        0 => Some(LINUX_RLIMIT_CPU),
        1 => Some(LINUX_RLIMIT_FSIZE),
        2 => Some(LINUX_RLIMIT_DATA),
        3 => Some(LINUX_RLIMIT_STACK),
        4 => Some(LINUX_RLIMIT_CORE),
        5 => Some(LINUX_RLIMIT_AS),
        6 => Some(LINUX_RLIMIT_MEMLOCK),
        7 => Some(LINUX_RLIMIT_NPROC),
        8 => Some(LINUX_RLIMIT_NOFILE),
        _ => None,
    }
}

/// Convierte un par `(rlim_cur, rlim_max)` de Linux a la representación Darwin, limitando
/// `RLIMIT_NOFILE` a `FD_INTERNAL_BASE` (10240) cuando no lleva la marca POSIX `0x1000`.
pub const fn rlimit_a_darwin(cur: u64, max: u64, darwin_res: i32) -> [u64; 2] {
    let mut c = if cur == u64::MAX { D_RLIM_INFINITY } else { cur };
    let m = if max == u64::MAX { D_RLIM_INFINITY } else { max };
    if (darwin_res & 0xfff) == 8 && c > FD_INTERNAL_BASE as u64 && (darwin_res & 0x1000) == 0 {
        c = FD_INTERNAL_BASE as u64;
    }
    [c, m]
}

/// Valida y traduce un `setrlimit` Darwin a Linux.
/// Devuelve `None` si el cambio se acepta sin efecto (protege el espacio de direcciones del host
/// cuando `launchd` aplica límites de servicio).
pub const fn rlimit_desde_darwin(cur: u64, max: u64, linux_res: i32) -> Option<(u64, u64)> {
    let mut c = if cur == D_RLIM_INFINITY { u64::MAX } else { cur };
    let mut m = if max == D_RLIM_INFINITY { u64::MAX } else { max };
    if linux_res == LINUX_RLIMIT_NOFILE {
        if c != u64::MAX && c < FD_INTERNAL_LIMIT as u64 {
            c = FD_INTERNAL_LIMIT as u64;
        }
        if m != u64::MAX && m < FD_INTERNAL_LIMIT as u64 {
            m = FD_INTERNAL_LIMIT as u64;
        }
        Some((c, m))
    } else if linux_res == LINUX_RLIMIT_CORE {
        Some((c, m))
    } else {
        None
    }
}

/// Decodifica `struct itimerval` de Darwin (32 bytes: dos `{i64 tv_sec, i32 tv_usec, pad4}`).
pub fn itimerval_desde_darwin(b: &[u8; 32]) -> (i64, i64, i64, i64) {
    let s0 = i64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
    let u0 = i32::from_le_bytes([b[8], b[9], b[10], b[11]]) as i64;
    let s1 = i64::from_le_bytes([b[16], b[17], b[18], b[19], b[20], b[21], b[22], b[23]]);
    let u1 = i32::from_le_bytes([b[24], b[25], b[26], b[27]]) as i64;
    (s0, u0, s1, u1)
}

/// Codifica `struct itimerval` de Darwin (32 bytes con relleno puesto a cero).
pub fn itimerval_a_darwin(s0: i64, u0: i64, s1: i64, u1: i64) -> [u8; 32] {
    let mut b = [0u8; 32];
    b[0..8].copy_from_slice(&s0.to_le_bytes());
    b[8..12].copy_from_slice(&(u0 as i32).to_le_bytes());
    b[16..24].copy_from_slice(&s1.to_le_bytes());
    b[24..28].copy_from_slice(&(u1 as i32).to_le_bytes());
    b
}

/// Calcula `MemAvailable * 100 / MemTotal` a partir del contenido de `/proc/meminfo`.
pub fn parsear_meminfo_porcentaje(texto: &[u8]) -> i32 {
    let mut tot = 0u64;
    let mut av = 0u64;
    for linea in texto.split(|&b| b == b'\n') {
        if let Some(r) = linea.strip_prefix(b"MemTotal:") {
            tot = parsear_u64_prefijo(r);
        } else if let Some(r) = linea.strip_prefix(b"MemAvailable:") {
            av = parsear_u64_prefijo(r);
        }
    }
    if tot != 0 {
        ((av.saturating_mul(100)) / tot) as i32
    } else {
        0
    }
}

fn parsear_u64_prefijo(s: &[u8]) -> u64 {
    let mut i = 0;
    while i < s.len() && (s[i] == b' ' || s[i] == b'\t') {
        i += 1;
    }
    let mut v = 0u64;
    while i < s.len() && s[i].is_ascii_digit() {
        v = v.saturating_mul(10).saturating_add(u64::from(s[i] - b'0'));
        i += 1;
    }
    v
}

/// Traduce las opciones de `wait4` de Darwin (`WNOHANG=1, WUNTRACED=2, WCONTINUED=0x10`) a Linux
/// (`WNOHANG=1, WUNTRACED=2, WCONTINUED=8`), ignorando `WNOWAIT` como XNU.
pub const fn wait4_opciones_a_linux(opt: i32) -> i32 {
    let mut lopt = 0;
    if opt & 0x1 != 0 {
        lopt |= 1;
    }
    if opt & 0x2 != 0 {
        lopt |= 2;
    }
    if opt & 0x10 != 0 {
        lopt |= 8;
    }
    lopt
}

/// Construye la ruta de anfitrión `/dev/shm/tahoe.<owner>.<nombre_saneado>` para `shm_open`/`shm_unlink`.
pub fn sanear_nombre_shm(owner: &[u8], guest: &[u8], out: &mut [u8; 400]) -> usize {
    let mut n = 0usize;
    let lim = out.len() - 1;
    let pref: [&[u8]; 3] = [b"/dev/shm/tahoe.", if owner.is_empty() { b"x" } else { owner }, b"."];
    for p in pref {
        let take = p.len().min(lim - n);
        out[n..n + take].copy_from_slice(&p[..take]);
        n += take;
    }
    for &b in guest {
        if b == 0 || n >= lim {
            break;
        }
        out[n] = if b == b'/' { b'_' } else { b };
        n += 1;
    }
    out[n] = 0;
    n
}

/// Extrae `(interprete, argumento_opcional)` de una cabecera de script `#!`.
pub fn parsear_shebang(head: &[u8]) -> Option<(&[u8], Option<&[u8]>)> {
    if head.len() < 2 || head[0] != b'#' || head[1] != b'!' {
        return None;
    }
    let fin = head.iter().position(|&b| b == b'\n' || b == 0).unwrap_or(head.len());
    let mut s = &head[2..fin];
    while let Some((&b, rest)) = s.split_first() {
        if b == b' ' || b == b'\t' {
            s = rest;
        } else {
            break;
        }
    }
    let sep = s.iter().position(|&b| b == b' ' || b == b'\t');
    match sep {
        None => Some((s, None)),
        Some(pos) => {
            let interp = &s[..pos];
            let mut arg = &s[pos + 1..];
            while let Some((&b, rest)) = arg.split_first() {
                if b == b' ' || b == b'\t' {
                    arg = rest;
                } else {
                    break;
                }
            }
            Some((interp, if arg.is_empty() { None } else { Some(arg) }))
        }
    }
}

/// Verifica si una cabecera Mach-O simple o universal contiene código `x86_64` (`CPU_TYPE_X86_64`).
/// Devuelve `true` para archivos que no son Mach-O o demasiado cortos (conserva conducta de `emu_proc.c`).
pub fn macho_tiene_x86_64(head: &[u8]) -> bool {
    if head.len() < 8 {
        return true;
    }
    let m = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
    if m == 0xfeed_facf {
        let cpu = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
        return cpu == 0x0100_0007;
    }
    let fat = m == 0xbeba_feca || m == 0xbfba_feca;
    if !fat {
        return true;
    }
    let n = u32::from_be_bytes([head[4], head[5], head[6], head[7]]);
    let esz: usize = if m == 0xbeba_feca { 20 } else { 32 };
    for i in 0..n as usize {
        let off = 8 + i * esz;
        if off + esz > head.len() {
            break;
        }
        let cpu = u32::from_be_bytes([head[off], head[off + 1], head[off + 2], head[off + 3]]);
        if cpu == 0x0100_0007 {
            return true;
        }
    }
    false
}

/// Comprueba si `gpath` aparece exactamente como elemento separado por comas en `TAHOE_STUB_EXEC`.
pub fn en_lista_stubs(gpath: &[u8], stubs: &[u8]) -> bool {
    if stubs.is_empty() {
        return false;
    }
    stubs.split(|&b| b == b',').any(|elem| elem == gpath)
}

/// Calcula las banderas de prioridad de un hilo `workqueue` a partir de un `pthread_priority_t`.
pub const fn prio_from_pp(pp: u32, coop: bool) -> u32 {
    if pp & PP_EVENT_MANAGER != 0 {
        return WQ_EVENT_MANAGER;
    }
    let mut qos = 4u32; // THREAD_QOS_LEGACY
    let bits = (pp & 0x3f00) >> 8;
    if (pp & (0x2000_0000 | 0x0200_0000)) == 0 && bits != 0 {
        qos = bits.trailing_zeros() + 1;
    }
    if coop {
        qos |= WQ_COOPERATIVE;
    } else if pp & 0x8000_0000 != 0 {
        qos |= WQ_OVERCOMMIT;
    }
    qos
}

/// Extrae `pthread_priority_t` (desplazamiento +12) de un `kevent_qos_s` de 72 bytes.
pub fn prio_from_kev(kev72: &[u8; 72]) -> u32 {
    let pp = u32::from_le_bytes([kev72[12], kev72[13], kev72[14], kev72[15]]);
    prio_from_pp(pp, false)
}

/// Calcula las banderas de entrada de `wqthread` para un trabajo.
pub const fn wq_flags_inicio(
    prio: u32,
    tsd_set: bool,
    first: bool,
    workloop: bool,
    kqid: u64,
) -> u64 {
    let mut flags = if prio & WQ_EVENT_MANAGER != 0 {
        (WQ_NEWSPI | WQ_EVENT_MANAGER) as u64
    } else {
        let p = if prio != 0 { prio } else { 4 };
        (WQ_NEWSPI | WQ_PRIO_QOS | p) as u64
    };
    if tsd_set {
        flags |= WQ_TSD_SET as u64;
    }
    if !first {
        flags |= WQ_REUSE as u64;
    }
    if workloop {
        if kqid != u64::MAX {
            flags |= WQ_WORKLOOP as u64;
        }
        flags |= WQ_KEVENT as u64;
    }
    flags
}

/// Índice de ranura estable para señales externas soportadas (`USR1=0`, `USR2=1`, `INT=2`).
pub const fn signal_slot(darwin: i32) -> usize {
    if darwin == 2 {
        2
    } else if darwin == 31 {
        1
    } else {
        0
    }
}

/// Comprueba si alguno de los nombres separados por espacios/tabuladores en la primera línea de
/// `names` aparece como subcadena de `cmdline` (donde los NUL ya se sustituyeron o se tratan como espacio).
pub fn names_match_bytes(names: &[u8], cmdline: &[u8]) -> bool {
    let primera = match names.iter().position(|&b| b == b'\n') {
        Some(i) => &names[..i],
        None => names,
    };
    let mut cmd = [0u8; 1024];
    let n = cmdline.len().min(cmd.len());
    for i in 0..n {
        cmd[i] = if cmdline[i] == 0 { b' ' } else { cmdline[i] };
    }
    let hay = &cmd[..n];
    for tok in primera.split(|&b| b == b' ' || b == b'\t').filter(|t| !t.is_empty()) {
        if hay.windows(tok.len()).any(|w| w == tok) {
            return true;
        }
    }
    false
}

/// Comprueba si una dirección de retorno pertenece a la caché compartida o al ejecutable principal
/// y los 6 bytes previos corresponden a una instrucción `call` x86_64.
pub const fn es_llamada_plausible(addr: u64, pre: &[u8; 6]) -> bool {
    let en_rango = (addr >= 0x7ff8_0000_0000 && addr < 0x7fff_fe60_0000)
        || (addr >= 0x1_0000_0000 && addr < 0x1_0100_0000);
    en_rango && (pre[1] == 0xe8 || pre[3] == 0xff || pre[4] == 0xff || pre[2] == 0xff)
}

/// Política de `ptrace`: solo se aceptan `PT_TRACE_ME` (0) y `PT_DENY_ATTACH` (31).
pub const fn ptrace_permitido(req: i32) -> bool {
    req == 0 || req == 31
}

/// Acota la prioridad `nice` de `setpriority` al rango POSIX `[-20, 20]`.
pub const fn normalizar_prioridad(prio: i32) -> i32 {
    if prio < -20 {
        -20
    } else if prio > 20 {
        20
    } else {
        prio
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rlimit_itimer_wait4_y_meminfo() {
        assert_eq!(linux_rlimit(8), Some(LINUX_RLIMIT_NOFILE));
        assert_eq!(linux_rlimit(8 | 0x1000), Some(LINUX_RLIMIT_NOFILE));
        assert_eq!(linux_rlimit(99), None);

        // Sin marca POSIX 0x1000: NOFILE se acota a 10240; con ella conserva el valor
        assert_eq!(rlimit_a_darwin(65536, u64::MAX, 8), [10240, D_RLIM_INFINITY]);
        assert_eq!(rlimit_a_darwin(65536, u64::MAX, 8 | 0x1000), [65536, D_RLIM_INFINITY]);

        // setrlimit protege FD_INTERNAL_LIMIT y descarta otros límites excepto CORE
        assert_eq!(rlimit_desde_darwin(256, 512, LINUX_RLIMIT_NOFILE), Some((16384, 16384)));
        assert_eq!(rlimit_desde_darwin(D_RLIM_INFINITY, D_RLIM_INFINITY, LINUX_RLIMIT_CORE), Some((u64::MAX, u64::MAX)));
        assert_eq!(rlimit_desde_darwin(1024, 1024, LINUX_RLIMIT_AS), None);

        let raw = itimerval_a_darwin(1, 250_000, 5, 500_000);
        assert_eq!(itimerval_desde_darwin(&raw), (1, 250_000, 5, 500_000));
        assert_eq!(wait4_opciones_a_linux(0x1 | 0x2 | 0x10 | 0x20), 1 | 2 | 8);

        let mi = b"MemTotal:       16000000 kB\nMemFree:         2000000 kB\nMemAvailable:    4000000 kB\n";
        assert_eq!(parsear_meminfo_porcentaje(mi), 25);
    }

    #[test]
    fn shebang_macho_stubs_y_shm() {
        assert_eq!(parsear_shebang(b"#!/bin/sh -e\necho hi"), Some((&b"/bin/sh"[..], Some(&b"-e"[..]))));
        assert_eq!(parsear_shebang(b"#!  /usr/bin/env\n"), Some((&b"/usr/bin/env"[..], None)));
        assert_eq!(parsear_shebang(b"\xcf\xfa\xed\xfe"), None);

        // Mach-O 64 x86_64 vs arm64
        let mut x86 = [0u8; 8];
        x86[0..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
        x86[4..8].copy_from_slice(&0x0100_0007u32.to_le_bytes());
        assert!(macho_tiene_x86_64(&x86));
        let mut arm64 = x86;
        arm64[4..8].copy_from_slice(&0x0100_000cu32.to_le_bytes());
        assert!(!macho_tiene_x86_64(&arm64));

        // Universal con solo arm64 -> false; con arm64 + x86_64 -> true
        let mut fat = [0u8; 48];
        fat[0..4].copy_from_slice(&0xbeba_fecau32.to_le_bytes());
        fat[4..8].copy_from_slice(&2u32.to_be_bytes());
        fat[8..12].copy_from_slice(&0x0100_000cu32.to_be_bytes());
        fat[28..32].copy_from_slice(&0x0100_000cu32.to_be_bytes());
        assert!(!macho_tiene_x86_64(&fat));
        fat[28..32].copy_from_slice(&0x0100_0007u32.to_be_bytes());
        assert!(macho_tiene_x86_64(&fat));

        assert!(en_lista_stubs(b"/sbin/mount", b"/usr/bin/foo,/sbin/mount,/bin/bar"));
        assert!(!en_lista_stubs(b"/sbin/mount2", b"/sbin/mount"));

        let mut out = [0u8; 400];
        let n = sanear_nombre_shm(b"abc", b"/apple.shm.notification_center", &mut out);
        assert_eq!(&out[..n], b"/dev/shm/tahoe.abc._apple.shm.notification_center");
    }

    #[test]
    fn workqueue_prioridades_y_diagnostico() {
        assert_eq!(prio_from_pp(PP_EVENT_MANAGER, false), WQ_EVENT_MANAGER);
        assert_eq!(prio_from_pp(0, false), 4);
        assert_eq!(prio_from_pp((1 << 10) | 0x8000_0000, false), 3 | WQ_OVERCOMMIT);
        assert_eq!(prio_from_pp(1 << 9, true), 2 | WQ_COOPERATIVE);

        let f = wq_flags_inicio(WQ_EVENT_MANAGER, true, false, true, u64::MAX);
        assert_eq!(
            f,
            (WQ_NEWSPI | WQ_EVENT_MANAGER | WQ_TSD_SET | WQ_REUSE | WQ_KEVENT) as u64
        );

        assert!(names_match_bytes(b"launchd bash\n", b"/bin/bash\0-c\0echo"));
        assert!(!names_match_bytes(b"WindowServer\n", b"/bin/bash\0-c\0echo"));
        assert!(es_llamada_plausible(0x7ff8_0001_2345, &[0, 0xe8, 0, 0, 0, 0]));
        assert!(!es_llamada_plausible(0x40_0000, &[0, 0xe8, 0, 0, 0, 0]));
        assert!(ptrace_permitido(31) && ptrace_permitido(0) && !ptrace_permitido(10));
        assert_eq!(normalizar_prioridad(-99), -20);
        assert_eq!(normalizar_prioridad(99), 20);
    }
}
