//! Lógica pura de `kqueue`/`kevent` de macOS/Darwin (sin `unsafe`).
//!
//! Resuelve el empaquetado binario de las tres variantes ABI de `struct kevent`
//! (`kevent` 32 B, `kevent64_s` 48 B, `kevent_qos_s` 72 B), la conversión de temporizadores
//! `EVFILT_TIMER`, la decodificación y validación de plazos `timespec`, las tablas de señales
//! para `EVFILT_SIGNAL`/`EVFILT_PROC`, la actualización de `fflags` de `EVFILT_USER`, el rebote
//! de `EVFILT_WORKLOOP` y la validación de `kqueue_workloop_ctl`.
//!
//! La integración con `epoll`, `timerfd`, `eventfd`, `pidfd`, puertos Mach y el manejador de
//! señales del anfitrión vive en [`super::kqueue_ffi`].
#![forbid(unsafe_code)]

// Filtros Darwin (`sys/event.h`)
pub const EVFILT_READ: i16 = -1;
pub const EVFILT_WRITE: i16 = -2;
pub const EVFILT_PROC: i16 = -5;
pub const EVFILT_SIGNAL: i16 = -6;
pub const EVFILT_TIMER: i16 = -7;
pub const EVFILT_MACHPORT: i16 = -8;
pub const EVFILT_FS: i16 = -9;
pub const EVFILT_USER: i16 = -10;
pub const EVFILT_WORKLOOP: i16 = -17;

// Banderas `ev_flags` de Darwin
pub const EV_ADD: u16 = 0x0001;
pub const EV_DELETE: u16 = 0x0002;
pub const EV_ENABLE: u16 = 0x0004;
pub const EV_DISABLE: u16 = 0x0008;
pub const EV_ONESHOT: u16 = 0x0010;
pub const EV_CLEAR: u16 = 0x0020;
pub const EV_RECEIPT: u16 = 0x0040;
pub const EV_DISPATCH: u16 = 0x0080;
pub const EV_UDATA_SPECIFIC: u16 = 0x0100;
pub const EV_DISPATCH2: u16 = EV_DISPATCH | EV_UDATA_SPECIFIC;
pub const EV_VANISHED: u16 = 0x0200;
pub const EV_ERROR: u16 = 0x4000;
pub const EV_EOF: u16 = 0x8000;

// Notas `EVFILT_USER`
pub const NOTE_TRIGGER: u32 = 0x0100_0000;
pub const NOTE_FFCTRLMASK: u32 = 0xc000_0000;
pub const NOTE_FFAND: u32 = 0x4000_0000;
pub const NOTE_FFOR: u32 = 0x8000_0000;
pub const NOTE_FFCOPY: u32 = 0xc000_0000;
pub const NOTE_FFLAGSMASK: u32 = 0x00ff_ffff;

// Notas `EVFILT_TIMER`
pub const NOTE_SECONDS: u32 = 0x1;
pub const NOTE_USECONDS: u32 = 0x2;
pub const NOTE_NSECONDS: u32 = 0x4;
pub const NOTE_ABSOLUTE: u32 = 0x8;
pub const NOTE_MACHTIME: u32 = 0x100;

// Notas `EVFILT_PROC`
pub const NOTE_EXIT: u32 = 0x8000_0000;
pub const NOTE_EXEC: u32 = 0x2000_0000;
pub const NOTE_EXITSTATUS: u32 = 0x0400_0000;

// Notas `EVFILT_WORKLOOP`
pub const NOTE_WL_THREAD_REQUEST: u32 = 0x1;
pub const NOTE_WL_SYNC_WAIT: u32 = 0x4;
pub const NOTE_WL_SYNC_WAKE: u32 = 0x8;
pub const NOTE_WL_COMMANDS_MASK: u32 = 0x8000_000f;
pub const NOTE_WL_UPDATES_MASK: u32 = 0x0000_01f0;
pub const NOTE_WL_IGNORE_ESTALE: u32 = 0x100;

/// Identificador interno del kqueue compartido de la cola de trabajo (`kevent_qos` con `kq = -1`).
pub const WQ_KQID_WORKQ: u64 = u64::MAX;

/// Representación interna unificada de los tres formatos `kevent` de Darwin.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Kev {
    pub ident: u64,
    pub filter: i16,
    pub flags: u16,
    pub fflags: u32,
    pub data: i64,
    pub udata: u64,
    pub ext: [u64; 4],
    pub qos: u32,
}

/// Tamaño ABI de cada diseño de `struct kevent`: 0 = `kevent` (32), 1 = `kevent64_s` (48), 2 = `kevent_qos_s` (72).
pub const fn kev_size(layout: usize) -> usize {
    match layout {
        0 => 32,
        1 => 48,
        _ => 72,
    }
}

fn r_u16(b: &[u8], off: usize) -> u16 {
    u16::from_ne_bytes([b[off], b[off + 1]])
}
fn r_i16(b: &[u8], off: usize) -> i16 {
    i16::from_ne_bytes([b[off], b[off + 1]])
}
fn r_u32(b: &[u8], off: usize) -> u32 {
    u32::from_ne_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
fn r_u64(b: &[u8], off: usize) -> u64 {
    u64::from_ne_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}
fn r_i64(b: &[u8], off: usize) -> i64 {
    r_u64(b, off) as i64
}

/// Decodifica una entrada `kevent` (`layout` 0/1/2) desde bytes crudos copiados del invitado.
pub fn kev_in(layout: usize, b: &[u8]) -> Kev {
    let mut k = Kev {
        ident: r_u64(b, 0),
        filter: r_i16(b, 8),
        flags: r_u16(b, 10),
        ..Kev::default()
    };
    match layout {
        0 => {
            k.fflags = r_u32(b, 12);
            k.data = r_i64(b, 16);
            k.udata = r_u64(b, 24);
        }
        1 => {
            k.fflags = r_u32(b, 12);
            k.data = r_i64(b, 16);
            k.udata = r_u64(b, 24);
            k.ext[0] = r_u64(b, 32);
            k.ext[1] = r_u64(b, 40);
        }
        _ => {
            k.qos = r_u32(b, 12);
            k.udata = r_u64(b, 16);
            k.fflags = r_u32(b, 24);
            k.data = r_i64(b, 32);
            k.ext[0] = r_u64(b, 40);
            k.ext[1] = r_u64(b, 48);
            k.ext[2] = r_u64(b, 56);
            k.ext[3] = r_u64(b, 64);
        }
    }
    k
}

/// Serializa un `Kev` al diseño ABI `layout` (0 = 32 B, 1 = 48 B, 2 = 72 B).
pub fn kev_out(layout: usize, k: &Kev, b: &mut [u8]) {
    let sz = kev_size(layout);
    b[..sz].fill(0);
    b[0..8].copy_from_slice(&k.ident.to_ne_bytes());
    b[8..10].copy_from_slice(&k.filter.to_ne_bytes());
    b[10..12].copy_from_slice(&k.flags.to_ne_bytes());
    match layout {
        0 => {
            b[12..16].copy_from_slice(&k.fflags.to_ne_bytes());
            b[16..24].copy_from_slice(&k.data.to_ne_bytes());
            b[24..32].copy_from_slice(&k.udata.to_ne_bytes());
        }
        1 => {
            b[12..16].copy_from_slice(&k.fflags.to_ne_bytes());
            b[16..24].copy_from_slice(&k.data.to_ne_bytes());
            b[24..32].copy_from_slice(&k.udata.to_ne_bytes());
            b[32..40].copy_from_slice(&k.ext[0].to_ne_bytes());
            b[40..48].copy_from_slice(&k.ext[1].to_ne_bytes());
        }
        _ => {
            b[12..16].copy_from_slice(&k.qos.to_ne_bytes());
            b[16..24].copy_from_slice(&k.udata.to_ne_bytes());
            b[24..28].copy_from_slice(&k.fflags.to_ne_bytes());
            b[32..40].copy_from_slice(&k.data.to_ne_bytes());
            b[40..48].copy_from_slice(&k.ext[0].to_ne_bytes());
            b[48..56].copy_from_slice(&k.ext[1].to_ne_bytes());
            b[56..64].copy_from_slice(&k.ext[2].to_ne_bytes());
            b[64..72].copy_from_slice(&k.ext[3].to_ne_bytes());
        }
    }
}

/// Indica si un `EVFILT_TIMER` usa `CLOCK_REALTIME` (`true`) o `CLOCK_MONOTONIC` (`false`).
///
/// Como `filt_timervalidate` de XNU: un plazo `NOTE_ABSOLUTE` sin `NOTE_MACHTIME` se mide en
/// el reloj de pared (`CLOCK_REALTIME`); el resto (relativos o en unidades de `mach_absolute_time`,
/// que aquí son ns de `CLOCK_MONOTONIC`) usa `CLOCK_MONOTONIC`.
pub const fn timer_es_realtime(fflags: u32) -> bool {
    (fflags & NOTE_ABSOLUTE) != 0 && (fflags & NOTE_MACHTIME) == 0
}

/// Convierte `(fflags, data)` de `EVFILT_TIMER` a nanosegundos (por omisión milisegundos).
pub const fn timer_ns(fflags: u32, data: i64) -> i64 {
    if (fflags & NOTE_MACHTIME) != 0 {
        data
    } else if (fflags & NOTE_SECONDS) != 0 {
        data.wrapping_mul(1_000_000_000)
    } else if (fflags & NOTE_USECONDS) != 0 {
        data.wrapping_mul(1_000)
    } else if (fflags & NOTE_NSECONDS) != 0 {
        data
    } else {
        data.wrapping_mul(1_000_000)
    }
}

/// Calcula los parámetros `(it_value_sec, it_value_nsec, absoluto, periodico)` para `timerfd_settime`.
///
/// Un valor `<= 0` se sustituye por 1 ns para disparar de inmediato (en Linux `0` desarmaría el `timerfd`).
pub const fn timer_especificacion(fflags: u32, flags: u16, data: i64) -> (i64, i64, bool, bool) {
    let mut ns = timer_ns(fflags, data);
    if ns <= 0 {
        ns = 1;
    }
    let abs = (fflags & NOTE_ABSOLUTE) != 0;
    let periodico = !abs && (flags & EV_ONESHOT) == 0;
    (ns / 1_000_000_000, ns % 1_000_000_000, abs, periodico)
}

/// Valida un `struct timespec` de Darwin y lo convierte a milisegundos para `epoll_wait`.
///
/// Devuelve `Err(-2)` si el `timespec` es inválido (`EINVAL`, como `timespec_is_valid` en XNU:
/// `tv_sec` fuera de `[0, i32::MAX]` o `tv_nsec` fuera de `[0, 1_000_000_000]`).
/// Satura a `i32::MAX` para no truncar a un número negativo que `epoll_wait` interpretaría como infinito.
pub const fn decodificar_plazo_ts(sec: i64, nsec: i64) -> Result<i32, i32> {
    if sec < 0 || sec > i32::MAX as i64 {
        return Err(-2);
    }
    if nsec < 0 || nsec > 1_000_000_000 {
        return Err(-2);
    }
    let ms = sec * 1_000 + nsec / 1_000_000;
    if ms > i32::MAX as i64 {
        Ok(i32::MAX)
    } else {
        Ok(ms as i32)
    }
}

/// Actualiza las banderas de usuario `fflags` de un knote `EVFILT_USER` según `NOTE_FFAND/FFOR/FFCOPY`.
pub const fn aplicar_user_fflags(actual: u32, nuevo: u32) -> u32 {
    let op = nuevo & NOTE_FFCTRLMASK;
    let v = nuevo & NOTE_FFLAGSMASK;
    if op == NOTE_FFAND {
        actual & v
    } else if op == NOTE_FFOR {
        actual | v
    } else if op == NOTE_FFCOPY {
        v
    } else {
        actual
    }
}

/// Limpia las banderas de registro que el kernel no repite al entregar un evento.
pub const fn flags_entrega_limpias(flags: u16) -> u16 {
    flags & !(EV_ADD | EV_ENABLE | EV_DISABLE | EV_DELETE | EV_RECEIPT | EV_VANISHED)
}

/// Comprueba si un knote coincide con `(kq, ident, filter, flags, udata)` respetando `EV_UDATA_SPECIFIC`.
pub const fn knote_coincide(
    n_kq: i32,
    n_ident: u64,
    n_filter: i16,
    n_udata: u64,
    kq: i32,
    ident: u64,
    filter: i16,
    flags: u16,
    udata: u64,
) -> bool {
    n_kq == kq
        && n_ident == ident
        && n_filter == filter
        && ((flags & EV_UDATA_SPECIFIC) == 0 || n_udata == udata)
}

/// Comprueba la condición de rebote de `EVFILT_WORKLOOP`: `true` si `(leido & mask) != (esperado & mask)`.
pub const fn wl_debounce_stale(leido: u64, mascara: u64, esperado: u64) -> bool {
    (leido & mascara) != (esperado & mascara)
}

/// Traduce una señal de Linux x86_64 al número de Darwin (para `EVFILT_PROC` `NOTE_EXITSTATUS`).
pub const fn linux_a_darwin_senal(s: i32) -> i32 {
    match s {
        1 => 1,   // SIGHUP
        2 => 2,   // SIGINT
        3 => 3,   // SIGQUIT
        4 => 4,   // SIGILL
        5 => 5,   // SIGTRAP
        6 => 6,   // SIGABRT
        7 => 10,  // SIGBUS
        8 => 8,   // SIGFPE
        9 => 9,   // SIGKILL
        11 => 11, // SIGSEGV
        31 => 12, // SIGSYS
        13 => 13, // SIGPIPE
        14 => 14, // SIGALRM
        15 => 15, // SIGTERM
        23 => 16, // SIGURG
        19 => 17, // SIGSTOP
        20 => 18, // SIGTSTP
        18 => 19, // SIGCONT
        17 => 20, // SIGCHLD
        21 => 21, // SIGTTIN
        22 => 22, // SIGTTOU
        29 => 23, // SIGIO
        24 => 24, // SIGXCPU
        25 => 25, // SIGXFSZ
        26 => 26, // SIGVTALRM
        27 => 27, // SIGPROF
        28 => 28, // SIGWINCH
        10 => 30, // SIGUSR1
        12 => 31, // SIGUSR2
        _ => s,
    }
}

/// Traduce una señal de Darwin admitida por `EVFILT_SIGNAL` a Linux x86_64, o `-1` si no es válida.
pub const fn darwin_a_linux_senal_k(d: i32) -> i32 {
    match d {
        1 => 1,   // SIGHUP
        2 => 2,   // SIGINT
        3 => 3,   // SIGQUIT
        6 => 6,   // SIGABRT
        13 => 13, // SIGPIPE
        14 => 14, // SIGALRM
        15 => 15, // SIGTERM
        16 => 23, // SIGURG
        18 => 20, // SIGTSTP
        19 => 18, // SIGCONT
        20 => 17, // SIGCHLD
        21 => 21, // SIGTTIN
        22 => 22, // SIGTTOU
        23 => 29, // SIGIO
        24 => 24, // SIGXCPU
        25 => 25, // SIGXFSZ
        26 => 26, // SIGVTALRM
        27 => 27, // SIGPROF
        28 => 28, // SIGWINCH
        30 => 10, // SIGUSR1
        31 => 12, // SIGUSR2
        _ => -1,
    }
}

/// Calcula el estado de espera Darwin (`wait(2)`) a partir de `siginfo_t` de `waitid` Linux.
///
/// `CLD_EXITED == 1`, `CLD_DUMPED == 3` en Linux x86_64.
pub const fn estado_salida_proc(si_code: i32, si_status: i32) -> i32 {
    if si_code == 1 {
        (si_status & 0xff) << 8
    } else {
        linux_a_darwin_senal(si_status) | if si_code == 3 { 0x80 } else { 0 }
    }
}

/// Operación validada de `kqueue_workloop_ctl`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkloopCtlOp {
    Create(u64),
    Destroy(u64),
}

/// Valida los parámetros empaquetados (36 bytes) de `kqueue_workloop_ctl(cmd, options, addr, sz)`.
///
/// Devuelve `Ok(WorkloopCtlOp)` o un errno positivo de Darwin (`22` `EINVAL`, `45` `ENOTSUP`).
pub fn validar_workloop_ctl(cmd: u64, raw: &[u8; 36], sz: u64) -> Result<WorkloopCtlOp, i64> {
    const CREATE: u64 = 1;
    const DESTROY: u64 = 2;
    const F_PRI: i32 = 0x1;
    const F_POL: i32 = 0x2;
    const F_CPU: i32 = 0x4;
    const F_WI: i32 = 0x8;
    const F_BOUND: i32 = 0x10;
    const EINVAL: i64 = 22;
    const ENOTSUP: i64 = 45;

    if sz < 4 {
        return Err(EINVAL);
    }
    let version = i32::from_ne_bytes([raw[0], raw[1], raw[2], raw[3]]);
    let flags = i32::from_ne_bytes([raw[4], raw[5], raw[6], raw[7]]);
    let id = r_u64(raw, 8);
    let pri = i32::from_ne_bytes([raw[16], raw[17], raw[18], raw[19]]);
    let cpu = i32::from_ne_bytes([raw[24], raw[25], raw[26], raw[27]]);
    let refill = i32::from_ne_bytes([raw[28], raw[29], raw[30], raw[31]]);

    if (version as u64) != sz {
        return Err(EINVAL);
    }
    match cmd {
        CREATE => {
            if flags == 0 {
                return Err(EINVAL);
            }
            if (flags & F_PRI) != 0 && !(1..=63).contains(&pri) {
                return Err(EINVAL);
            }
            if (flags & F_CPU) != 0 && (cpu <= 0 || cpu > 100 || refill <= 0 || refill > 0xff_ffff) {
                return Err(EINVAL);
            }
            if (flags & (F_BOUND | F_WI)) != 0 {
                return Err(ENOTSUP);
            }
            if (flags & (F_PRI | F_POL | F_CPU)) == 0 {
                return Err(EINVAL);
            }
            Ok(WorkloopCtlOp::Create(id))
        }
        DESTROY => Ok(WorkloopCtlOp::Destroy(id)),
        _ => Err(EINVAL),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_tres_layouts_kevent() {
        let orig = Kev {
            ident: 0x1122_3344_5566_7788,
            filter: EVFILT_WORKLOOP,
            flags: EV_ADD | EV_UDATA_SPECIFIC,
            fflags: 0xaabb_ccdd,
            data: -42,
            udata: 0xdead_beef_cafe_babe,
            ext: [1, 2, 3, 4],
            qos: 0x0015_0001,
        };
        for layout in 0..3 {
            let mut raw = [0xffu8; 72];
            kev_out(layout, &orig, &mut raw);
            let dec = kev_in(layout, &raw[..kev_size(layout)]);
            assert_eq!(dec.ident, orig.ident);
            assert_eq!(dec.filter, orig.filter);
            assert_eq!(dec.flags, orig.flags);
            assert_eq!(dec.fflags, orig.fflags);
            assert_eq!(dec.data, orig.data);
            assert_eq!(dec.udata, orig.udata);
            match layout {
                0 => {
                    assert_eq!(dec.ext, [0; 4]);
                    assert_eq!(dec.qos, 0);
                }
                1 => {
                    assert_eq!(dec.ext, [1, 2, 0, 0]);
                    assert_eq!(dec.qos, 0);
                }
                _ => {
                    assert_eq!(dec.ext, orig.ext);
                    assert_eq!(dec.qos, orig.qos);
                }
            }
        }
    }

    #[test]
    fn timer_y_plazo_casos_borde() {
        assert!(!timer_es_realtime(0));
        assert!(timer_es_realtime(NOTE_ABSOLUTE));
        assert!(!timer_es_realtime(NOTE_ABSOLUTE | NOTE_MACHTIME));

        assert_eq!(timer_especificacion(0, 0, 250), (0, 250_000_000, false, true));
        assert_eq!(timer_especificacion(NOTE_SECONDS, EV_ONESHOT, 2), (2, 0, false, false));
        assert_eq!(timer_especificacion(NOTE_USECONDS, 0, 1500), (0, 1_500_000, false, true));
        assert_eq!(timer_especificacion(NOTE_NSECONDS, 0, 0), (0, 1, false, true));
        assert_eq!(timer_especificacion(NOTE_ABSOLUTE | NOTE_MACHTIME, 0, 5_000_000_123), (5, 123, true, false));

        assert_eq!(decodificar_plazo_ts(0, 0), Ok(0));
        assert_eq!(decodificar_plazo_ts(1, 500_000_000), Ok(1500));
        assert_eq!(decodificar_plazo_ts(i32::MAX as i64, 0), Ok(i32::MAX));
        assert_eq!(decodificar_plazo_ts(-1, 0), Err(-2));
        assert_eq!(decodificar_plazo_ts(0, 1_000_000_001), Err(-2));
        assert_eq!(decodificar_plazo_ts((i32::MAX as i64) + 1, 0), Err(-2));
    }

    #[test]
    fn user_fflags_senales_y_workloop_ctl() {
        assert_eq!(aplicar_user_fflags(0x0f, NOTE_FFOR | 0xf0), 0xff);
        assert_eq!(aplicar_user_fflags(0xff, NOTE_FFAND | 0x0a), 0x0a);
        assert_eq!(aplicar_user_fflags(0xaa, NOTE_FFCOPY | 0x12), 0x12);
        assert_eq!(aplicar_user_fflags(0xaa, NOTE_TRIGGER | 0x12), 0xaa);

        assert_eq!(darwin_a_linux_senal_k(30), 10); // SIGUSR1
        assert_eq!(darwin_a_linux_senal_k(9), -1); // SIGKILL no registrable
        assert_eq!(estado_salida_proc(1, 42), 42 << 8);
        assert_eq!(estado_salida_proc(3, 11), 11 | 0x80); // SIGSEGV + core
        assert_eq!(estado_salida_proc(2, 10), 30); // Linux SIGUSR1 -> Darwin 30

        assert!(wl_debounce_stale(0x10, 0x10, 0x00));
        assert!(!wl_debounce_stale(0x15, 0x10, 0x10));

        let mut pa = [0u8; 36];
        pa[0..4].copy_from_slice(&36i32.to_ne_bytes());
        pa[4..8].copy_from_slice(&0x1i32.to_ne_bytes()); // F_PRI
        pa[8..16].copy_from_slice(&0x1234u64.to_ne_bytes());
        pa[16..20].copy_from_slice(&31i32.to_ne_bytes());
        assert_eq!(validar_workloop_ctl(1, &pa, 36), Ok(WorkloopCtlOp::Create(0x1234)));
        assert_eq!(validar_workloop_ctl(2, &pa, 36), Ok(WorkloopCtlOp::Destroy(0x1234)));

        // Prioridad fuera de rango -> EINVAL
        pa[16..20].copy_from_slice(&64i32.to_ne_bytes());
        assert_eq!(validar_workloop_ctl(1, &pa, 36), Err(22));
        // F_BOUND -> ENOTSUP (45)
        pa[4..8].copy_from_slice(&0x10i32.to_ne_bytes());
        assert_eq!(validar_workloop_ctl(1, &pa, 36), Err(45));
        // version != sz -> EINVAL
        assert_eq!(validar_workloop_ctl(1, &pa, 20), Err(22));
    }
}
