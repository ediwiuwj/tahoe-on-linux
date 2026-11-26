//! Serialización del `stat` de Darwin x86_64 a partir de valores ya traducidos.
#![forbid(unsafe_code)]

/// Campos de entrada ya normalizados por C. No se comparte el `struct stat`
/// de la libc: su layout no coincide con el formato esperado por Darwin.
#[repr(C)]
pub(crate) struct StatDatos {
    pub dev: i32,
    pub modo: u16,
    pub enlaces: u16,
    pub inodo: u64,
    pub uid: u32,
    pub gid: u32,
    pub rdev: i32,
    pub tiempos: [i64; 6],
    pub tamano: i64,
    pub bloques: i64,
    pub tamano_bloque: i32,
    pub flags: u32,
}

/// Resultado listo para copiar al invitado, sin depender del relleno de Rust.
#[repr(C)]
pub(crate) struct StatDarwin {
    pub bytes: [u8; 144],
}

// Comprobar el contrato de la frontera C/Rust, aparte del formato de salida.
const _: () = {
    assert!(core::mem::size_of::<StatDatos>() == 104);
    assert!(core::mem::offset_of!(StatDatos, tiempos) == 32);
    assert!(core::mem::offset_of!(StatDatos, flags) == 100);
    assert!(core::mem::size_of::<StatDarwin>() == 144);
};

pub(crate) fn codificar(s: StatDatos) -> StatDarwin {
    // El búfer se pone a cero para que los campos reservados y el relleno no
    // dependan del contenido anterior de la pila del anfitrión.
    let mut bytes = [0; 144];
    bytes[0..4].copy_from_slice(&s.dev.to_le_bytes());
    bytes[4..6].copy_from_slice(&s.modo.to_le_bytes());
    bytes[6..8].copy_from_slice(&s.enlaces.to_le_bytes());
    bytes[8..16].copy_from_slice(&s.inodo.to_le_bytes());
    bytes[16..20].copy_from_slice(&s.uid.to_le_bytes());
    bytes[20..24].copy_from_slice(&s.gid.to_le_bytes());
    bytes[24..28].copy_from_slice(&s.rdev.to_le_bytes());
    for (campo, tiempo) in bytes[32..80].chunks_exact_mut(8).zip(s.tiempos) {
        campo.copy_from_slice(&tiempo.to_le_bytes());
    }
    // Igual que antes: birthtime refleja ctime, no una fecha de creación real.
    bytes.copy_within(64..80, 80);
    bytes[96..104].copy_from_slice(&s.tamano.to_le_bytes());
    bytes[104..112].copy_from_slice(&s.bloques.to_le_bytes());
    bytes[112..116].copy_from_slice(&s.tamano_bloque.to_le_bytes());
    bytes[116..120].copy_from_slice(&s.flags.to_le_bytes());
    StatDarwin { bytes }
}

/// Datos y nombres de montaje acotados, sin punteros de C o del invitado.
#[repr(C)]
pub(crate) struct StatfsDatos {
    pub bloque: u32,
    pub iosize: i32,
    pub contadores: [u64; 5],
    pub id: [u32; 2],
    pub tipo: u32,
    pub flags: u32,
    pub nombre_tipo: [u8; 16],
    pub donde: [u8; 1024],
    pub desde: [u8; 1024],
}

#[repr(C)]
pub(crate) struct StatfsDarwin {
    pub bytes: [u8; 2168],
}

const _: () = {
    assert!(core::mem::size_of::<StatfsDatos>() == 2128);
    assert!(core::mem::offset_of!(StatfsDatos, nombre_tipo) == 64);
    assert!(core::mem::offset_of!(StatfsDatos, desde) == 1104);
    assert!(core::mem::size_of::<StatfsDarwin>() == 2168);
};

pub(crate) fn codificar_statfs(s: StatfsDatos) -> StatfsDarwin {
    // Los campos no emulados y el relleno mantienen los ceros del formato anterior.
    let mut bytes = [0; 2168];
    bytes[0..4].copy_from_slice(&s.bloque.to_le_bytes());
    bytes[4..8].copy_from_slice(&s.iosize.to_le_bytes());
    for (campo, valor) in bytes[8..48].chunks_exact_mut(8).zip(s.contadores) {
        campo.copy_from_slice(&valor.to_le_bytes());
    }
    bytes[48..52].copy_from_slice(&s.id[0].to_le_bytes());
    bytes[52..56].copy_from_slice(&s.id[1].to_le_bytes());
    bytes[60..64].copy_from_slice(&s.tipo.to_le_bytes());
    bytes[64..68].copy_from_slice(&s.flags.to_le_bytes());
    // Cada campo conserva su último byte a cero, aun si la entrada no termina en NUL.
    bytes[72..87].copy_from_slice(&s.nombre_tipo[..15]);
    bytes[88..1111].copy_from_slice(&s.donde[..1023]);
    bytes[1112..2135].copy_from_slice(&s.desde[..1023]);
    StatfsDarwin { bytes }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statfs_reserva_campos_y_termina_nombres() {
        let d = codificar_statfs(StatfsDatos {
            bloque: 4096,
            iosize: -1,
            contadores: [1, 2, 3, 4, u64::MAX],
            id: [0x1234, 0x5678],
            tipo: 24,
            flags: 0x1234_5678,
            nombre_tipo: [b'a'; 16],
            donde: [b'b'; 1024],
            desde: [b'c'; 1024],
        })
        .bytes;
        assert_eq!(&d[0..8], &[0, 16, 0, 0, 255, 255, 255, 255]);
        assert_eq!(
            &d[40..56],
            &[255, 255, 255, 255, 255, 255, 255, 255, 52, 18, 0, 0, 120, 86, 0, 0]
        );
        assert_eq!(&d[56..60], &[0; 4]);
        assert_eq!(&d[72..87], &[b'a'; 15]);
        assert_eq!(&d[88..1111], &[b'b'; 1023]);
        assert_eq!(&d[1112..2135], &[b'c'; 1023]);
        assert_eq!([d[87], d[1111]], [0; 2]);
        assert_eq!(&d[2135..], &[0; 33]);
    }

    #[test]
    fn layout_y_campos_reservados() {
        let d = codificar(StatDatos {
            dev: -2,
            modo: 0x1234,
            enlaces: 8,
            inodo: u64::MAX,
            uid: 501,
            gid: 20,
            rdev: 42,
            tiempos: [-1, 2, 3, 4, 5, 6],
            tamano: -1,
            bloques: 7,
            tamano_bloque: 4096,
            flags: 0x8765_4321,
        })
        .bytes;
        assert_eq!(&d[0..8], &[254, 255, 255, 255, 52, 18, 8, 0]);
        assert_eq!(&d[28..32], &[0; 4]);
        assert_eq!(&d[32..40], &[255; 8]);
        assert_eq!(&d[64..80], &d[80..96]);
        assert_eq!(&d[116..120], &[0x21, 0x43, 0x65, 0x87]);
        assert_eq!(&d[120..], &[0; 24]);
    }
}
