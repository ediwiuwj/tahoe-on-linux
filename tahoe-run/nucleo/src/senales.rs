//! Conversiones puras del ABI de señales, reinicio de syscalls y `wait4` entre Linux x86_64 y Darwin.
//! No accede a memoria invitada ni manipula contextos de CPU directamente.
#![deny(unsafe_code)]

const SENAL: [i32; 32] = [
    0, 1, 2, 3, 4, 5, 6, 0, 8, 9, 7, 11, 31, 13, 14, 15,
    23, 19, 20, 18, 17, 21, 22, 29, 24, 25, 26, 27, 28, 0, 10, 12,
];

// SAFETY: símbolo único con firma por valor declarada en `nucleo.h`.
#[allow(unsafe_code)]
#[no_mangle]
pub extern "C" fn nucleo_senal_linux(darwin: i32) -> i32 {
    if (1..32).contains(&darwin) { SENAL[darwin as usize] } else { -1 }
}

/// Traduce un número de señal de Linux x86_64 a su número de Darwin (1..=31), o devuelve `linux`
/// si no existe correspondencia directa.
pub fn senal_a_darwin(linux: i32) -> i32 {
    if linux <= 0 {
        return 0;
    }
    for d in 1..32 {
        if SENAL[d] == linux {
            return d as i32;
        }
    }
    linux
}

/// Indica si una señal Darwin (`1..=31`) puede capturarla el código invitado.
///
/// Excluye `SIGKILL` (9) y `SIGSTOP` (17) por POSIX, y las cuatro señales reservadas por el
/// emulador (`SIGILL` 4, `SIGBUS` 10, `SIGSEGV` 11 y `SIGSYS` 12).
pub const fn es_senal_atrapable(darwin: i32) -> bool {
    darwin >= 1 && darwin <= 31 && !matches!(darwin, 4 | 9 | 10 | 11 | 12 | 17)
}

/// Máscara de bits (en numeración Darwin `1 << (sig - 1)`) de todas las señales atrapables.
pub const fn mask_senales_atrapables() -> u32 {
    let mut m = 0u32;
    let mut s = 1i32;
    while s <= 31 {
        if es_senal_atrapable(s) {
            m |= 1u32 << (s - 1);
        }
        s += 1;
    }
    m
}

/// Indica si una syscall BSD de Darwin se reinicia automáticamente cuando es interrumpida por una
/// señal con `SA_RESTART` (según POSIX / XNU `unix_syscall64`).
///
/// Las esperas con plazo o máscara explícita (`poll`, `select`, `pselect`, `sigsuspend`,
/// `kevent*`, `sem_wait`, `__semwait_signal`, `connect`) nunca se reinician automáticamente.
pub const fn es_syscall_reiniciable(bsd_num: u32) -> bool {
    matches!(
        bsd_num,
        3 | 4 | 5 | 7 | 27 | 28 | 29 | 30 | 92 | 120 | 121 | 131 | 133 | 153 | 154
            | 396 | 397 | 398 | 400 | 401 | 402 | 403 | 404 | 406 | 411 | 412 | 413 | 414 | 415
            | 463 | 464 | 540 | 541 | 542 | 543
    )
}

/// Convierte una máscara de señales Darwin (`sigset_t` de 32 bits) en una máscara Linux de 64 bits.
pub const fn darwin_mask_a_linux(dmask: u32) -> u64 {
    let mut lmask = 0u64;
    let mut d = 1usize;
    while d < 32 {
        if (dmask & (1u32 << (d - 1))) != 0 {
            let ls = SENAL[d];
            if ls >= 1 && ls <= 64 {
                lmask |= 1u64 << (ls - 1);
            }
        }
        d += 1;
    }
    lmask
}

/// Máscara de señales Linux de 64 bits correspondiente a todas las señales atrapables (nunca
/// bloquea `SIGSYS`, `SIGSEGV`, `SIGBUS` ni `SIGILL`).
pub const fn linux_mask_atrapables() -> u64 {
    darwin_mask_a_linux(mask_senales_atrapables())
}

// SAFETY: símbolo único con firma por valor declarada en `nucleo.h`.
#[allow(unsafe_code)]
#[no_mangle]
pub extern "C" fn nucleo_wait_estado(estado: i32) -> i32 {
    let signo = estado & 0x7f;
    if signo == 0 { return estado & 0xff00; }
    if signo < 0x7f { return senal_a_darwin(signo) | (estado & 0x80); }
    if estado & 0xff == 0x7f {
        return 0x7f | (senal_a_darwin((estado >> 8) & 0xff) << 8);
    }
    if estado == 0xffff { return 0x137f; }
    estado
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn limites_y_senales() {
        for d in [-1, 0, 32, i32::MAX] { assert_eq!(nucleo_senal_linux(d), -1); }
        assert_eq!(nucleo_senal_linux(30), 10);
        assert_eq!(nucleo_senal_linux(20), 17);
        assert_eq!(nucleo_senal_linux(7), 0);
        assert_eq!(senal_a_darwin(17), 20); // SIGCHLD
        assert_eq!(senal_a_darwin(10), 30); // SIGUSR1
        assert_eq!(senal_a_darwin(12), 31); // SIGUSR2
        assert_eq!(senal_a_darwin(13), 13); // SIGPIPE
        assert_eq!(senal_a_darwin(28), 28); // SIGWINCH
    }
    #[test]
    fn atrapables_reiniciables_y_mascaras() {
        assert!(!es_senal_atrapable(0));
        assert!(!es_senal_atrapable(4));
        assert!(!es_senal_atrapable(9));
        assert!(!es_senal_atrapable(10));
        assert!(!es_senal_atrapable(11));
        assert!(!es_senal_atrapable(12));
        assert!(!es_senal_atrapable(17));
        for s in [1, 2, 3, 6, 13, 14, 15, 18, 19, 20, 21, 22, 28, 30, 31] {
            assert!(es_senal_atrapable(s), "señal {s} debe ser atrapable");
        }
        // La máscara Linux atrapable nunca debe incluir SIGILL(4), SIGBUS(7), SIGKILL(9), SIGSEGV(11), SIGSTOP(19) ni SIGSYS(31).
        let lm = linux_mask_atrapables();
        for reserved in [4u32, 7, 9, 11, 19, 31] {
            assert_eq!(lm & (1u64 << (reserved - 1)), 0);
        }
        // SIGCHLD (Darwin 20 -> Linux 17) y SIGUSR1 (Darwin 30 -> Linux 10) sí están.
        assert_ne!(darwin_mask_a_linux((1 << 19) | (1 << 29)) & ((1 << 16) | (1 << 9)), 0);
        assert!(es_syscall_reiniciable(3)); // read
        assert!(es_syscall_reiniciable(7)); // wait4
        assert!(es_syscall_reiniciable(400)); // wait4_nocancel
        assert!(!es_syscall_reiniciable(93)); // select
        assert!(!es_syscall_reiniciable(111)); // sigsuspend
        assert!(!es_syscall_reiniciable(230)); // poll
        assert!(!es_syscall_reiniciable(363)); // kevent
        assert!(!es_syscall_reiniciable(394)); // pselect
    }
    #[test]
    fn salidas_normales() {
        for codigo in 0..=255 { assert_eq!(nucleo_wait_estado(codigo << 8), codigo << 8); }
    }
    #[test]
    fn terminacion_y_core() {
        assert_eq!(nucleo_wait_estado(10), 30);
        assert_eq!(nucleo_wait_estado(11 | 0x80), 11 | 0x80);
        assert_eq!(nucleo_wait_estado(31), 12);
    }
    #[test]
    fn parada_y_continuacion() {
        assert_eq!(nucleo_wait_estado((19 << 8) | 0x7f), (17 << 8) | 0x7f);
        assert_eq!(nucleo_wait_estado((20 << 8) | 0x7f), (18 << 8) | 0x7f);
        assert_eq!(nucleo_wait_estado(0xffff), 0x137f);
    }
}
