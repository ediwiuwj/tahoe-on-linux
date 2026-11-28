//! Análisis de firma de código Mach-O (`LC_CODE_SIGNATURE`, SuperBlob, CodeDirectory),
//! extracción de `LC_UUID`, cálculo de `cdhash` (SHA-1 / SHA-256 FIPS 180-4) y análisis de
//! `/proc/<pid>/stat` y `cmdline`.
//!
//! Toda la lógica de formato y criptografía vive aquí sin `unsafe`; la lectura de archivos,
//! `/proc` y el despacho de `csops`/`csops_audittoken` viven en `cs_ffi.rs`.
#![forbid(unsafe_code)]

/// «Ranura» especial para devolver el SuperBlob completo (`CS_OPS_BLOB`).
pub const CS_WHOLE: u32 = 0xffff_ffff;
const FAT_MAGIC: u32 = 0xcafe_babe;
const CPU_TYPE_X86_64: u32 = 0x0100_0007;
const MH_MAGIC_64: u32 = 0xfeed_facf;
const LC_UUID: u32 = 0x1b;
const LC_CODE_SIGNATURE: u32 = 0x1d;
const CSMAGIC_EMBEDDED_SIGNATURE: u32 = 0xfade_0cc0;
const CSMAGIC_CODEDIRECTORY: u32 = 0xfade_0c02;

#[inline]
fn le32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn be32(b: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

/// Extrae el carácter de estado de `/proc/<pid>/stat` (`pid (comm) S ...`), o `0` si falta.
pub fn estado_proc_stat(datos: &[u8]) -> u8 {
    match datos.iter().rposition(|&b| b == b')') {
        Some(i) if i + 2 < datos.len() && datos[i + 1] == b' ' => datos[i + 2],
        _ => 0,
    }
}

/// Analiza un entero decimal positivo (`> 0`) sin caracteres extra.
pub fn parsear_pid_decimal(b: &[u8]) -> Option<i32> {
    if b.is_empty() {
        return None;
    }
    let mut v: i32 = 0;
    for &c in b {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add(i32::from(c - b'0'))?;
    }
    if v > 0 { Some(v) } else { None }
}

/// Extrae el TID anfitrión del enlace `/proc/thread-self` (`"<tgid>/task/<tid>"`).
pub fn parsear_thread_self_tid(link: &[u8]) -> Option<i32> {
    let slash = link.iter().rposition(|&b| b == b'/')?;
    parsear_pid_decimal(&link[slash + 1..])
}

/// Extrae el último valor de la línea `NSpid:` en `/proc/<pid>/status` (PID/TID en el espacio
/// de nombres más interno).
pub fn parsear_nspid_ultimo(status: &[u8]) -> Option<i32> {
    for linea in status.split(|&b| b == b'\n') {
        let Some(resto) = linea.strip_prefix(b"NSpid:") else {
            continue;
        };
        let mut ultimo: Option<i32> = None;
        for tok in resto.split(|&b| matches!(b, b' ' | b'\t' | b'\r')) {
            if tok.is_empty() {
                continue;
            }
            if let Some(v) = parsear_pid_decimal(tok) {
                ultimo = Some(v);
            }
        }
        return ultimo;
    }
    None
}

/// Extrae el 4.º argumento (`argv[3]`: ruta del ejecutable de macOS) de `/proc/<pid>/cmdline`:
/// `tahoe-run\0<caché>\0<dyld>\0<ejecutable>\0...`.
pub fn extraer_arg3_cmdline(datos: &[u8]) -> Option<&[u8]> {
    let mut pos = 0usize;
    for _ in 0..3 {
        if pos >= datos.len() {
            return None;
        }
        let rel = datos[pos..].iter().position(|&b| b == 0)?;
        pos += rel + 1;
    }
    if pos >= datos.len() || datos[pos] == 0 {
        return None;
    }
    let fin = datos[pos..]
        .iter()
        .position(|&b| b == 0)
        .map_or(datos.len(), |r| pos + r);
    Some(&datos[pos..fin])
}

/// Desplazamiento de la rebanada `x86_64` dentro de un binario universal (`0` si no es universal;
/// `None` si el encabezado es demasiado corto o el universal no contiene `x86_64`).
pub fn fat_x86_64_offset(hdr: &[u8]) -> Option<u64> {
    if hdr.len() < 32 {
        return None;
    }
    if be32(hdr, 0) != FAT_MAGIC {
        return Some(0);
    }
    let nf = be32(hdr, 4) as usize;
    for i in 0..nf {
        let base = 8usize.checked_add(i.checked_mul(20)?)?;
        if base.checked_add(20)? > hdr.len() {
            break;
        }
        if be32(hdr, base) == CPU_TYPE_X86_64 {
            return Some(u64::from(be32(hdr, base + 8)));
        }
    }
    None
}

/// Comprueba la cabecera Mach-O 64 bits y devuelve `(ncmds, sizeofcmds)`.
pub fn macho64_cabecera(hdr: &[u8]) -> Option<(u32, u32)> {
    if hdr.len() < 32 || le32(hdr, 0) != MH_MAGIC_64 {
        return None;
    }
    Some((le32(hdr, 16), le32(hdr, 20)))
}

/// Busca `LC_CODE_SIGNATURE` en el bloque de load commands y devuelve `(dataoff, datasize)`.
pub fn buscar_lc_code_signature(lc: &[u8], ncmds: u32) -> Option<(u64, u64)> {
    let mut off = 0usize;
    for _ in 0..ncmds {
        if off.checked_add(8).is_none_or(|e| e > lc.len()) {
            break;
        }
        let cmd = le32(lc, off);
        let cs = le32(lc, off + 4) as usize;
        if cs < 8 {
            break;
        }
        if cmd == LC_CODE_SIGNATURE && off.checked_add(16).is_some_and(|e| e <= lc.len()) {
            return Some((u64::from(le32(lc, off + 8)), u64::from(le32(lc, off + 12))));
        }
        off = off.checked_add(cs)?;
    }
    None
}

/// Busca `LC_UUID` en el bloque de load commands y devuelve los 16 bytes del UUID.
pub fn buscar_lc_uuid(lc: &[u8], ncmds: u32) -> Option<[u8; 16]> {
    let mut off = 0usize;
    for _ in 0..ncmds {
        if off.checked_add(8).is_none_or(|e| e > lc.len()) {
            break;
        }
        let cmd = le32(lc, off);
        let cs = le32(lc, off + 4) as usize;
        if cs < 8 {
            break;
        }
        if cmd == LC_UUID && cs >= 24 && off.checked_add(24).is_some_and(|e| e <= lc.len()) {
            let mut out = [0u8; 16];
            out.copy_from_slice(&lc[off + 8..off + 24]);
            return Some(out);
        }
        off = off.checked_add(cs)?;
    }
    None
}

/// Extrae una ranura (o el SuperBlob entero si `slot == CS_WHOLE`) del SuperBlob embebido.
/// Todas las comparaciones de límites evitan desbordamiento aritmético.
pub fn extraer_blob_superblob(sb: &[u8], slot: u32) -> Option<&[u8]> {
    if sb.len() < 12 || be32(sb, 0) != CSMAGIC_EMBEDDED_SIGNATURE {
        return None;
    }
    if slot == CS_WHOLE {
        let tl = be32(sb, 4) as usize;
        if tl >= 12 && tl <= sb.len() {
            return Some(&sb[..tl]);
        }
        return None;
    }
    let count = be32(sb, 8) as usize;
    for k in 0..count {
        let idx = 12usize.checked_add(k.checked_mul(8)?)?;
        if idx.checked_add(8)? > sb.len() {
            break;
        }
        let tipo = be32(sb, idx);
        let bo = be32(sb, idx + 4) as usize;
        if tipo != slot || bo.checked_add(8).is_none_or(|e| e > sb.len()) {
            continue;
        }
        let bl = be32(sb, bo + 4) as usize;
        if bl < 8 || bo.checked_add(bl).is_none_or(|e| e > sb.len()) {
            return None;
        }
        return Some(&sb[bo..bo + bl]);
    }
    None
}

/// Indica si un `CodeDirectory` corresponde a un binario de plataforma de Apple
/// (firmado, sin Team ID y no ad-hoc). Devuelve `None` si el blob no es un `CodeDirectory` válido.
pub fn es_plataforma_apple(cd: &[u8]) -> Option<bool> {
    if cd.len() < 44 || be32(cd, 0) != CSMAGIC_CODEDIRECTORY {
        return None;
    }
    let team = if cd.len() >= 52 && be32(cd, 8) >= 0x2_0200 {
        be32(cd, 48)
    } else {
        0
    };
    let flags = be32(cd, 12);
    Some(team == 0 && (flags & 0x2) == 0)
}

/// Calcula la palabra de estado de `CS_OPS_STATUS` a partir del `CodeDirectory` y de si existen
/// entitlements XML en la ranura 5.
pub fn cs_status_flags(cd: &[u8], tiene_entitlements: bool) -> u32 {
    if cd.len() < 44 || be32(cd, 0) != CSMAGIC_CODEDIRECTORY {
        return 0;
    }
    let mut st: u32 = 0x0000_0001 | 0x2000_0000; // CS_VALID | CS_SIGNED
    st |= be32(cd, 12) & (0x2 | 0x100 | 0x200 | 0x800 | 0x1000 | 0x2000 | 0x10000 | 0x20000);
    let team = if cd.len() >= 52 && be32(cd, 8) >= 0x2_0200 {
        be32(cd, 48)
    } else {
        0
    };
    if team == 0 && (st & 0x2) == 0 {
        st |= 0x0400_0000 | 0x0200_0000; // CS_PLATFORM_BINARY | CS_DYLD_PLATFORM
    }
    if tiene_entitlements {
        st |= 0x4000; // CS_ENTITLEMENTS_VALIDATED
    }
    st
}

/// Extrae la cadena `identity` (`team_id == false`) o `teamID` (`team_id == true`) del
/// `CodeDirectory`, incluyendo el terminador NUL.
pub fn cs_cadena_cd(cd: &[u8], team_id: bool) -> Option<&[u8]> {
    if cd.len() < 52 || be32(cd, 0) != CSMAGIC_CODEDIRECTORY {
        return None;
    }
    let off = if !team_id {
        be32(cd, 20) as usize
    } else if be32(cd, 8) >= 0x2_0200 {
        be32(cd, 48) as usize
    } else {
        0
    };
    if off == 0 || off >= cd.len() {
        return None;
    }
    let nul = cd[off..].iter().position(|&b| b == 0)?;
    Some(&cd[off..=off + nul])
}

/// Prioridad del tipo de hash de un `CodeDirectory` (para elegir el mejor `cdhash`).
pub fn cs_cd_rank(cd: &[u8]) -> u8 {
    match cd.get(37).copied() {
        Some(1) => 1, // SHA1
        Some(3) => 2, // SHA256_TRUNCATED
        Some(2) => 3, // SHA256
        Some(4) => 4, // SHA384
        _ => 0,
    }
}

// ---- SHA-1 y SHA-256 (FIPS 180-4) para `cdhash` ----

fn hash_pad<const N: usize>(m: &[u8], st: &mut [u32; N], blk: fn(&mut [u32; N], &[u8; 64])) {
    let mut chunks = m.chunks_exact(64);
    for ch in &mut chunks {
        let mut arr = [0u8; 64];
        arr.copy_from_slice(ch);
        blk(st, &arr);
    }
    let rem = chunks.remainder();
    let mut t = [0u8; 128];
    t[..rem.len()].copy_from_slice(rem);
    t[rem.len()] = 0x80;
    let tl = if rem.len() + 9 <= 64 { 64 } else { 128 };
    let bits = (m.len() as u64).wrapping_mul(8);
    t[tl - 8..tl].copy_from_slice(&bits.to_be_bytes());
    let mut b0 = [0u8; 64];
    b0.copy_from_slice(&t[..64]);
    blk(st, &b0);
    if tl == 128 {
        let mut b1 = [0u8; 64];
        b1.copy_from_slice(&t[64..128]);
        blk(st, &b1);
    }
}

fn sha1_blk(h: &mut [u32; 5], p: &[u8; 64]) {
    let mut w = [0u32; 80];
    for i in 0..16 {
        w[i] = be32(p, 4 * i);
    }
    for i in 16..80 {
        w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
    }
    let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
    for (i, &wi) in w.iter().enumerate() {
        let (f, k) = match i {
            0..=19 => ((b & c) | (!b & d), 0x5a82_7999u32),
            20..=39 => (b ^ c ^ d, 0x6ed9_eba1u32),
            40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdcu32),
            _ => (b ^ c ^ d, 0xca62_c1d6u32),
        };
        let t = a
            .rotate_left(5)
            .wrapping_add(f)
            .wrapping_add(e)
            .wrapping_add(k)
            .wrapping_add(wi);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = t;
    }
    h[0] = h[0].wrapping_add(a);
    h[1] = h[1].wrapping_add(b);
    h[2] = h[2].wrapping_add(c);
    h[3] = h[3].wrapping_add(d);
    h[4] = h[4].wrapping_add(e);
}

const K256: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256_blk(h: &mut [u32; 8], p: &[u8; 64]) {
    let mut w = [0u32; 64];
    for i in 0..16 {
        w[i] = be32(p, 4 * i);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }
    let mut v = *h;
    for i in 0..64 {
        let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
        let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
        let t1 = v[7]
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(K256[i])
            .wrapping_add(w[i]);
        let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
        let mj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
        let t2 = s0.wrapping_add(mj);
        v[7] = v[6];
        v[6] = v[5];
        v[5] = v[4];
        v[4] = v[3].wrapping_add(t1);
        v[3] = v[2];
        v[2] = v[1];
        v[1] = v[0];
        v[0] = t1.wrapping_add(t2);
    }
    for i in 0..8 {
        h[i] = h[i].wrapping_add(v[i]);
    }
}

pub fn sha1(datos: &[u8]) -> [u8; 20] {
    let mut st = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476, 0xc3d2_e1f0];
    hash_pad(datos, &mut st, sha1_blk);
    let mut out = [0u8; 20];
    for (i, w) in st.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&w.to_be_bytes());
    }
    out
}

pub fn sha256(datos: &[u8]) -> [u8; 32] {
    let mut st = [
        0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a,
        0x510e_527f, 0x9b05_688c, 0x1f83_d9ab, 0x5be0_cd19,
    ];
    hash_pad(datos, &mut st, sha256_blk);
    let mut out = [0u8; 32];
    for (i, w) in st.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&w.to_be_bytes());
    }
    out
}

/// Calcula el `cdhash` de 20 bytes de un `CodeDirectory` (SHA-1 si `cd[37] == 1`, si no SHA-256).
pub fn cd_hash20(cd: &[u8]) -> [u8; 20] {
    if cd.get(37) == Some(&1) {
        sha1(cd)
    } else {
        let full = sha256(cd);
        let mut out = [0u8; 20];
        out.copy_from_slice(&full[..20]);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vectores_fips_sha1_y_sha256() {
        // Vectores oficiales FIPS 180-4 para "" y "abc" y límite de 56 bytes (relleno de 2 bloques).
        assert_eq!(
            sha1(b"abc"),
            [
                0xa9, 0x99, 0x3e, 0x36, 0x47, 0x06, 0x81, 0x6a, 0xba, 0x3e,
                0x25, 0x71, 0x78, 0x50, 0xc2, 0x6c, 0x9c, 0xd0, 0xd8, 0x9d,
            ]
        );
        assert_eq!(
            sha256(b"abc"),
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea,
                0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22, 0x23,
                0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c,
                0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00, 0x15, 0xad,
            ]
        );
        assert_eq!(
            sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            [
                0x24, 0x8d, 0x6a, 0x61, 0xd2, 0x06, 0x38, 0xb8,
                0xe5, 0xc0, 0x26, 0x93, 0x0c, 0x3e, 0x60, 0x39,
                0xa3, 0x3c, 0xe4, 0x59, 0x64, 0xff, 0x21, 0x67,
                0xf6, 0xec, 0xed, 0xd4, 0x19, 0xdb, 0x06, 0xc1,
            ]
        );
    }

    #[test]
    fn proc_stat_y_cmdline() {
        assert_eq!(estado_proc_stat(b"123 (mi (app) rara) S 1 2"), b'S');
        assert_eq!(estado_proc_stat(b"123 (bash) Z 1 2"), b'Z');
        assert_eq!(estado_proc_stat(b"roto"), 0);

        let cmd = b"/usr/bin/tahoe-run\0/cache\0/dyld\0/bin/bash\0-c\0id\0";
        assert_eq!(extraer_arg3_cmdline(cmd), Some(b"/bin/bash".as_slice()));
        assert_eq!(extraer_arg3_cmdline(b"a\0b\0c\0"), None);
    }

    #[test]
    fn superblob_codedirectory_y_limites() {
        // Construir un CodeDirectory mínimo válido (versión 0x20200, sin teamID, identity "com.apple.ls\0").
        let mut cd = [0u8; 80];
        let cd_len = cd.len() as u32;
        cd[0..4].copy_from_slice(&CSMAGIC_CODEDIRECTORY.to_be_bytes());
        cd[4..8].copy_from_slice(&cd_len.to_be_bytes());
        cd[8..12].copy_from_slice(&0x2_0200u32.to_be_bytes());
        cd[12..16].copy_from_slice(&0x10000u32.to_be_bytes()); // runtime
        cd[20..24].copy_from_slice(&56u32.to_be_bytes()); // identOffset
        cd[37] = 2; // SHA256
        cd[56..69].copy_from_slice(b"com.apple.ls\0");

        let mut sb = [0u8; 100];
        sb[0..4].copy_from_slice(&CSMAGIC_EMBEDDED_SIGNATURE.to_be_bytes());
        sb[4..8].copy_from_slice(&100u32.to_be_bytes());
        sb[8..12].copy_from_slice(&1u32.to_be_bytes());
        sb[12..16].copy_from_slice(&0u32.to_be_bytes()); // slot 0
        sb[16..20].copy_from_slice(&20u32.to_be_bytes()); // offset 20
        sb[20..100].copy_from_slice(&cd);

        let extraido = extraer_blob_superblob(&sb, 0).unwrap();
        assert_eq!(extraido, &cd);
        assert_eq!(extraer_blob_superblob(&sb, CS_WHOLE).unwrap().len(), 100);
        assert_eq!(es_plataforma_apple(extraido), Some(true));
        let st = cs_status_flags(extraido, true);
        assert_eq!(st, 0x0000_0001 | 0x2000_0000 | 0x10000 | 0x0400_0000 | 0x0200_0000 | 0x4000);
        assert_eq!(cs_cadena_cd(extraido, false), Some(b"com.apple.ls\0".as_slice()));
        assert_eq!(cs_cadena_cd(extraido, true), None);
        assert_eq!(cs_cd_rank(extraido), 3);

        // Desplazamiento fuera de límites en el SuperBlob se rechaza sin pánico.
        sb[16..20].copy_from_slice(&0xffff_fff0u32.to_be_bytes());
        assert_eq!(extraer_blob_superblob(&sb, 0), None);
    }

    #[test]
    fn fat_y_load_commands() {
        let mut fat = [0u8; 64];
        fat[0..4].copy_from_slice(&FAT_MAGIC.to_be_bytes());
        fat[4..8].copy_from_slice(&2u32.to_be_bytes());
        fat[8..12].copy_from_slice(&0x0100_000cu32.to_be_bytes()); // arm64
        fat[16..20].copy_from_slice(&0x4000u32.to_be_bytes());
        fat[28..32].copy_from_slice(&CPU_TYPE_X86_64.to_be_bytes());
        fat[36..40].copy_from_slice(&0x8000u32.to_be_bytes());
        assert_eq!(fat_x86_64_offset(&fat), Some(0x8000));

        let mut lc = [0u8; 40];
        lc[0..4].copy_from_slice(&LC_UUID.to_le_bytes());
        lc[4..8].copy_from_slice(&24u32.to_le_bytes());
        lc[8..24].fill(0x7a);
        lc[24..28].copy_from_slice(&LC_CODE_SIGNATURE.to_le_bytes());
        lc[28..32].copy_from_slice(&16u32.to_le_bytes());
        lc[32..36].copy_from_slice(&0x1000u32.to_le_bytes());
        lc[36..40].copy_from_slice(&0x200u32.to_le_bytes());
        assert_eq!(buscar_lc_uuid(&lc, 2), Some([0x7a; 16]));
        assert_eq!(buscar_lc_code_signature(&lc, 2), Some((0x1000, 0x200)));
    }

    #[test]
    fn parseo_nspid_y_thread_self() {
        assert_eq!(parsear_pid_decimal(b"27304"), Some(27304));
        assert_eq!(parsear_pid_decimal(b"0"), None);
        assert_eq!(parsear_pid_decimal(b"12a"), None);
        assert_eq!(parsear_thread_self_tid(b"27304/task/27309"), Some(27309));
        assert_eq!(parsear_thread_self_tid(b"invalido"), None);
        let status = b"Name:\ttahoe-run\nTgid:\t27304\nPid:\t27309\nNSpid:\t27309\t7\nUid:\t0\n";
        assert_eq!(parsear_nspid_ultimo(status), Some(7));
        let status_plano = b"Name:\ttahoe-run\nNSpid:\t42\n";
        assert_eq!(parsear_nspid_ultimo(status_plano), Some(42));
        assert_eq!(parsear_nspid_ultimo(b"Name:\tsin_nspid\n"), None);
    }
}
