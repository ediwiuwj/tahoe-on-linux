//! Opciones de apertura Darwin → Linux x86-64. Las llamadas al anfitrión
//! y el tratamiento posterior de enlaces simbólicos quedan en el llamador.
#![forbid(unsafe_code)]

const APERTURA: [(i32, i32); 13] = [
    (0x0004, 0o4000),       // O_NONBLOCK
    (0x0008, 0o2000),       // O_APPEND
    (0x0040, 0o20000),      // O_ASYNC
    (0x0080, 0o4010000),    // O_SYNC
    (0x0100, 0o400000),     // O_NOFOLLOW
    (0x0200, 0o100),        // O_CREAT
    (0x0400, 0o1000),       // O_TRUNC
    (0x0800, 0o200),        // O_EXCL
    (0x20000, 0o400),       // O_NOCTTY
    (0x100000, 0o200000),   // O_DIRECTORY
    (0x400000, 0o10000),    // O_DSYNC
    (0x1000000, 0o2000000), // O_CLOEXEC
    (0x200000, 0o400000),   // O_SYMLINK se intenta con O_NOFOLLOW
];

pub(crate) fn opciones_apertura(flags: i32) -> i32 {
    APERTURA.iter().fold(flags & 3, |linux, &(darwin, bit)| {
        if flags & darwin != 0 {
            linux | bit
        } else {
            linux
        }
    })
}

// En la petición solo pasan los eventos que Darwin y Linux comparten.
// Darwin usa 0x100 para WRBAND; Linux reserva ese bit para WRNORM.
pub(crate) fn poll_a_linux(eventos: i16) -> i16 {
    (eventos & 0x0c7) | if eventos & 0x100 != 0 { 0x200 } else { 0 }
}

// En la respuesta también se conservan ERR, HUP y NVAL. Darwin expresa
// WRNORM con el mismo bit que POLLOUT, así que ambos terminan en 0x4.
pub(crate) fn poll_a_darwin(eventos: i16) -> i16 {
    (eventos & 0x0ff)
        | if eventos & 0x100 != 0 { 0x4 } else { 0 }
        | if eventos & 0x200 != 0 { 0x100 } else { 0 }
}

// F_SETFL solo cambia las dos banderas mutables que ya admitía el emulador.
// F_GETFL devuelve además el modo de acceso; no pasar ese modo a F_SETFL.
pub(crate) fn estado_fd_a_linux(flags: i32) -> i32 {
    (if flags & 4 != 0 { 0o4000 } else { 0 }) | (if flags & 8 != 0 { 0o2000 } else { 0 })
}

pub(crate) fn estado_fd_a_darwin(flags: i32) -> i32 {
    (flags & 3)
        | (if flags & 0o4000 != 0 { 4 } else { 0 })
        | (if flags & 0o2000 != 0 { 8 } else { 0 })
}

/// Conserva las opciones soportadas por `renameat2`: SWAP mantiene su bit,
/// EXCL pasa al bit NOREPLACE. Linux sigue rechazando la combinación de ambas.
pub(crate) fn renombrar_a_linux(flags: u32) -> u32 {
    (flags & 2) | ((flags & 4) >> 2)
}

/// Solo se traduce el descriptor especial del directorio actual.
pub(crate) fn dirfd_a_linux(fd: i32) -> i32 {
    if fd == -2 {
        -100
    } else {
        fd
    }
}

/// Tanto REMOVEDIR como REMOVEDIR_DATALESS piden borrar un directorio.
pub(crate) fn unlinkat_a_linux(flags: u32) -> i32 {
    if flags & 0x180 != 0 {
        0x200
    } else {
        0
    }
}

/// Ambas variantes Darwin de NOFOLLOW se aproximan al mismo bit Linux.
pub(crate) fn nofollow_a_linux(flags: u32) -> i32 {
    if flags & 0x820 != 0 {
        0x100
    } else {
        0
    }
}

/// EACCESS solo se traduce para las consultas de acceso.
pub(crate) fn acceso_a_linux(flags: u32) -> i32 {
    nofollow_a_linux(flags) | if flags & 0x10 != 0 { 0x200 } else { 0 }
}

/// `pselect` expresa el plazo en nanosegundos. Conserva el redondeo
/// anterior: solo aumenta la cifra si no rebasa el límite de `timeval`.
pub(crate) fn pselect_microsegundos(nanosegundos: i64) -> i64 {
    let us = nanosegundos / 1000;
    us + i64::from(nanosegundos % 1000 != 0 && us < 999_999)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plazo_pselect_conserva_redondeo_y_limites() {
        for (ns, us) in [
            (0, 0),
            (1, 1),
            (1000, 1),
            (1001, 2),
            (999_998_999, 999_999),
            (999_999_999, 999_999),
            (1_000_000_001, 1_000_000),
            (-1001, 0),
        ] {
            assert_eq!(pselect_microsegundos(ns), us);
        }
    }

    #[test]
    fn acceso_combina_eaccess_y_ambos_aliases_nofollow() {
        for f in 0..=0xfff {
            let nofollow = if f & 0x20 != 0 || f & 0x800 != 0 {
                0x100
            } else {
                0
            };
            assert_eq!(nofollow_a_linux(f), nofollow);
            assert_eq!(
                acceso_a_linux(f),
                nofollow + if f & 0x10 != 0 { 0x200 } else { 0 }
            );
        }
    }

    #[test]
    fn opciones_at_preservan_descriptores_y_ambos_aliases() {
        assert_eq!(dirfd_a_linux(-2), -100);
        for fd in [i32::MIN, -1, 0, 9, i32::MAX] {
            assert_eq!(dirfd_a_linux(fd), fd);
        }
        for (flags, esperado) in [
            (0, 0),
            (0x80, 0x200),
            (0x100, 0x200),
            (0x180, 0x200),
            (0x200, 0),
        ] {
            assert_eq!(unlinkat_a_linux(flags), esperado);
        }
    }

    #[test]
    fn renombrar_ignora_opciones_no_emuladas() {
        for (flags, esperado) in [(0, 0), (2, 2), (4, 1), (6, 3), (u32::MAX, 3)] {
            assert_eq!(renombrar_a_linux(flags), esperado);
        }
    }

    #[test]
    fn fcntl_conserva_el_modo_solo_en_lectura() {
        assert_eq!(estado_fd_a_linux(0xf), 0o6000);
        assert_eq!(estado_fd_a_linux(0x1000003), 0);
        assert_eq!(estado_fd_a_darwin(0o26002), 14);
        assert_eq!(estado_fd_a_darwin(0o20001), 1);
    }

    #[test]
    fn eventos_poll_en_ambos_sentidos() {
        assert_eq!(poll_a_linux(0x13d), 0x205);
        assert_eq!(poll_a_darwin(0x338), 0x13c);
        assert_eq!(poll_a_linux(-1), 0x2c7);
        assert_eq!(poll_a_darwin(-1), 0x1ff);
    }

    #[test]
    fn conserva_modo_y_descarta_bits_no_reconocidos() {
        for modo in 0..=3 {
            assert_eq!(opciones_apertura(modo | i32::MIN | 0x30), modo);
        }
    }

    #[test]
    fn combina_flags_y_respeta_alias() {
        assert_eq!(opciones_apertura(0x40_0202), 0o10102);
        assert_eq!(opciones_apertura(0x200100), 0o400000);
        assert_eq!(opciones_apertura(0x400080), 0o4010000);
    }
}
