//! Traducción de familias, opciones y banderas de sockets Darwin → Linux x86_64.
//! No accede a memoria invitada, no reserva memoria y no usa `unsafe`.

const MAPA: [(u32, u32); 8] = [
    (0x01, 0x01),  // OOB
    (0x02, 0x02),  // PEEK
    (0x04, 0x04),  // DONTROUTE
    (0x08, 0x80),  // EOR
    (0x10, 0x20),  // TRUNC
    (0x20, 0x08),  // CTRUNC
    (0x40, 0x100), // WAITALL
    (0x80, 0x40),  // DONTWAIT
];
const NOSIGNAL: u32 = 0x4000;

/// Conserva la política anterior: suprimir SIGPIPE en el anfitrión hasta que
/// el emulador pueda entregarlo al invitado. Los bits sin equivalente se ignoran;
/// pasarlos directamente activaría opciones distintas de Linux.
#[no_mangle]
pub extern "C" fn nucleo_red_msg_flags(darwin: u32) -> u32 {
    let mut linux = NOSIGNAL;
    for (origen, destino) in MAPA {
        if darwin & origen != 0 {
            linux |= destino;
        }
    }
    linux
}

/// Darwin numera AF_INET6 como 30; los otros dominios pasan sin cambios.
pub(crate) fn familia_linux(darwin: i32) -> i32 {
    if darwin == 30 {
        10
    } else {
        darwin
    }
}

/// Solo se aplica a SOL_SOCKET. `-1` deja las opciones no admitidas en manos
/// del llamador, incluida la opción 0x1009, como antes en C.
pub(crate) fn opcion_linux(darwin: i32) -> i32 {
    match darwin {
        0x4 => 2,     // SO_REUSEADDR
        0x8 => 9,     // SO_KEEPALIVE
        0x10 => 5,    // SO_DONTROUTE
        0x20 => 6,    // SO_BROADCAST
        0x80 => 13,   // SO_LINGER
        0x100 => 10,  // SO_OOBINLINE
        0x200 => 15,  // SO_REUSEPORT
        0x1001 => 7,  // SO_SNDBUF
        0x1002 => 8,  // SO_RCVBUF
        0x1005 => 21, // SO_SNDTIMEO
        0x1006 => 20, // SO_RCVTIMEO
        0x1007 => 4,  // SO_ERROR
        0x1008 => 3,  // SO_TYPE
        _ => -1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn todas_las_combinaciones_conocidas() {
        // Oráculo independiente de la tabla usada en producción.
        for f in 0u32..=255 {
            let esperado = NOSIGNAL
                | (f & 7)
                | ((f & 8) << 4)
                | ((f & 16) << 1)
                | ((f & 32) >> 2)
                | ((f & 64) << 2)
                | ((f & 128) >> 1);
            assert_eq!(nucleo_red_msg_flags(f), esperado, "banderas {f:#x}");
        }
    }

    #[test]
    fn familia_ipv6_y_valores_sin_conversion() {
        assert_eq!(familia_linux(30), 10);
        for familia in [i32::MIN, 0, 1, 2, 10, 29, 31, i32::MAX] {
            assert_eq!(familia_linux(familia), familia);
        }
    }

    #[test]
    fn opciones_sol_socket_y_huecos() {
        for (darwin, linux) in [
            (0x4, 2),
            (0x8, 9),
            (0x10, 5),
            (0x20, 6),
            (0x80, 13),
            (0x100, 10),
            (0x200, 15),
            (0x1001, 7),
            (0x1002, 8),
            (0x1005, 21),
            (0x1006, 20),
            (0x1007, 4),
            (0x1008, 3),
        ] {
            assert_eq!(opcion_linux(darwin), linux);
        }
        for darwin in [i32::MIN, 0, 0xc, 0x1003, 0x1004, 0x1009, i32::MAX] {
            assert_eq!(opcion_linux(darwin), -1);
        }
    }

    #[test]
    fn bits_desconocidos_no_se_filtran() {
        for bit in 8..32 {
            assert_eq!(nucleo_red_msg_flags(1u32 << bit), NOSIGNAL);
        }
        assert_eq!(nucleo_red_msg_flags(u32::MAX), nucleo_red_msg_flags(255));
    }
}
