//! Lógica pura de red, terminales (`termios`), `sockaddr`, ICMP, `kev_vendor` y `pathconf`
//! para la migración completa de `emu_net.c` a Rust.
//!
//! Este módulo no utiliza `unsafe`. Las syscalls de red, `ioctl`, copia de memoria invitada
//! y estado por descriptor viven en `net_ffi.rs`.
#![forbid(unsafe_code)]

pub const AF_UNIX_LINUX: u16 = 1;
pub const AF_INET_LINUX: u16 = 2;
pub const AF_INET6_LINUX: u16 = 10;

pub const D_EINVAL_I32: i32 = 22;
pub const D_EAFNOSUPPORT_I32: i32 = 47;

/// Espejo `#[repr(C)]` de `struct dtermios` de Darwin x86_64 (72 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DarwinTermios {
    pub iflag: u64,
    pub oflag: u64,
    pub cflag: u64,
    pub lflag: u64,
    pub cc: [u8; 20],
    pub pad: [u8; 4],
    pub ispeed: u64,
    pub ospeed: u64,
}

/// Espejo `#[repr(C)]` de `struct termios` de glibc Linux x86_64 (60 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinuxTermios {
    pub c_iflag: u32,
    pub c_oflag: u32,
    pub c_cflag: u32,
    pub c_lflag: u32,
    pub c_line: u8,
    pub c_cc: [u8; 32],
    pub _pad: [u8; 3],
    pub c_ispeed: u32,
    pub c_ospeed: u32,
}

const _: () = {
    assert!(core::mem::size_of::<DarwinTermios>() == 72);
    assert!(core::mem::size_of::<LinuxTermios>() == 60);
    assert!(core::mem::offset_of!(LinuxTermios, c_cc) == 17);
    assert!(core::mem::offset_of!(LinuxTermios, c_ispeed) == 52);
    assert!(core::mem::offset_of!(LinuxTermios, c_ospeed) == 56);
};

// Mapas de bits Darwin <-> Linux x86_64 (verificados con `_Static_assert` en compilación).
const IMAP: [(u64, u32); 14] = [
    (0x1, 0o000001),     // IGNBRK
    (0x2, 0o000002),     // BRKINT
    (0x4, 0o000004),     // IGNPAR
    (0x8, 0o000010),     // PARMRK
    (0x10, 0o000020),    // INPCK
    (0x20, 0o000040),    // ISTRIP
    (0x40, 0o000100),    // INLCR
    (0x80, 0o000200),    // IGNCR
    (0x100, 0o000400),   // ICRNL
    (0x200, 0o002000),   // IXON
    (0x400, 0o010000),   // IXOFF
    (0x800, 0o004000),   // IXANY
    (0x2000, 0o020000),  // IMAXBEL
    (0x4000, 0o040000),  // IUTF8
];

const OMAP: [(u64, u32); 6] = [
    (0x1, 0o000001),  // OPOST
    (0x2, 0o000004),  // ONLCR
    (0x4, 0o014000),  // XTABS (TAB3)
    (0x10, 0o000010), // OCRNL
    (0x20, 0o000020), // ONOCR
    (0x40, 0o000040), // ONLRET
];

const CMAP: [(u64, u32); 6] = [
    (0x400, 0o000100),  // CSTOPB
    (0x800, 0o000200),  // CREAD
    (0x1000, 0o000400), // PARENB
    (0x2000, 0o001000), // PARODD
    (0x4000, 0o002000), // HUPCL
    (0x8000, 0o004000), // CLOCAL
];

const LMAP: [(u64, u32); 15] = [
    (0x1, 0o004000),        // ECHOKE
    (0x2, 0o000020),        // ECHOE
    (0x4, 0o000040),        // ECHOK
    (0x8, 0o000010),        // ECHO
    (0x10, 0o000100),       // ECHONL
    (0x20, 0o002000),       // ECHOPRT
    (0x40, 0o001000),       // ECHOCTL
    (0x80, 0o000001),       // ISIG
    (0x100, 0o000002),      // ICANON
    (0x400, 0o100000),      // IEXTEN
    (0x800, 0o200000),      // EXTPROC
    (0x400000, 0o000400),   // TOSTOP
    (0x800000, 0o010000),   // FLUSHO
    (0x20000000, 0o040000), // PENDIN
    (0x80000000, 0o000200), // NOFLSH
];

const CSIZE_LINUX: u32 = 0o000060;
const CBAUD_LINUX: u32 = 0o010017;

/// Índices de `c_cc` de Darwin (0..20) mapeados a los índices de Linux x86_64 (`-1` = inexistente).
const CCMAP: [i8; 20] = [
    4,  // VEOF
    11, // VEOL
    16, // VEOL2
    2,  // VERASE
    14, // VWERASE
    3,  // VKILL
    12, // VREPRINT
    -1,
    0,  // VINTR
    1,  // VQUIT
    10, // VSUSP
    -1,
    8,  // VSTART
    9,  // VSTOP
    15, // VLNEXT
    13, // VDISCARD
    6,  // VMIN
    5,  // VTIME
    -1,
    -1,
];

fn to_linux_bits(d: u64, map: &[(u64, u32)]) -> u32 {
    let mut r = 0u32;
    for &(db, lb) in map {
        if d & db != 0 {
            r |= lb;
        }
    }
    r
}

fn to_darwin_bits(l: u32, map: &[(u64, u32)]) -> u64 {
    let mut r = 0u64;
    for &(db, lb) in map {
        if (l & lb) == lb {
            r |= db;
        }
    }
    r
}

pub fn term_to_darwin(t: &LinuxTermios) -> DarwinTermios {
    let mut d = DarwinTermios {
        iflag: to_darwin_bits(t.c_iflag, &IMAP),
        oflag: to_darwin_bits(t.c_oflag, &OMAP),
        cflag: to_darwin_bits(t.c_cflag, &CMAP) | u64::from(((t.c_cflag & CSIZE_LINUX) >> 4) << 8),
        lflag: to_darwin_bits(t.c_lflag, &LMAP),
        cc: [0xff; 20],
        pad: [0; 4],
        ispeed: 38400,
        ospeed: 38400,
    };
    for (i, &li) in CCMAP.iter().enumerate() {
        if li >= 0 {
            d.cc[i] = t.c_cc[li as usize];
        }
    }
    d
}

pub fn term_to_linux(d: &DarwinTermios, t: &mut LinuxTermios) {
    let sp = t.c_cflag & CBAUD_LINUX;
    let ispeed = t.c_ispeed;
    let ospeed = t.c_ospeed;
    t.c_iflag = to_linux_bits(d.iflag, &IMAP);
    t.c_oflag = to_linux_bits(d.oflag, &OMAP);
    t.c_cflag = sp | to_linux_bits(d.cflag, &CMAP) | ((((d.cflag >> 8) & 3) as u32) << 4);
    t.c_lflag = to_linux_bits(d.lflag, &LMAP);
    for (i, &li) in CCMAP.iter().enumerate() {
        if li >= 0 {
            t.c_cc[li as usize] = if d.cc[i] == 0xff { 0 } else { d.cc[i] };
        }
    }
    t.c_ispeed = ispeed;
    t.c_ospeed = ospeed;
}

/// Convierte `sockaddr` de Darwin a Linux x86_64. Para `AF_UNIX`, `prefijo_root` se antepone
/// cuando la ruta empieza por `/` y `passthrough == false`.
pub fn sa_in(
    d: &[u8],
    prefijo_root: &[u8],
    passthrough: bool,
) -> Result<([u8; 128], u32), i32> {
    if d.len() < 2 {
        return Err(D_EINVAL_I32);
    }
    let fam = d[1];
    let mut out = [0u8; 128];
    if fam == 1 {
        // AF_UNIX: {len, fam, path[104]} -> Linux sockaddr_un {u16 family, path[108]}
        out[0..2].copy_from_slice(&AF_UNIX_LINUX.to_ne_bytes());
        let pl = (d.len() - 2).min(107);
        let path_raw = &d[2..2 + pl];
        let sun_len = if !prefijo_root.is_empty() && path_raw.first() == Some(&b'/') && !passthrough {
            let clean_len = path_raw.iter().position(|&b| b == 0).unwrap_or(path_raw.len());
            let clean = &path_raw[..clean_len];
            let max = 107;
            let k1 = prefijo_root.len().min(max);
            out[2..2 + k1].copy_from_slice(&prefijo_root[..k1]);
            let k2 = clean.len().min(max - k1);
            out[2 + k1..2 + k1 + k2].copy_from_slice(&clean[..k2]);
            k1 + k2
        } else {
            out[2..2 + pl].copy_from_slice(path_raw);
            out[2..2 + 108]
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(pl)
        };
        return Ok((out, (2 + sun_len + 1) as u32));
    }
    if fam == 2 && d.len() >= 8 {
        // AF_INET: 16 bytes
        out[0..2].copy_from_slice(&AF_INET_LINUX.to_ne_bytes());
        out[2..4].copy_from_slice(&d[2..4]); // port
        out[4..8].copy_from_slice(&d[4..8]); // addr
        return Ok((out, 16));
    }
    if fam == 30 && d.len() >= 24 {
        // AF_INET6: 28 bytes
        out[0..2].copy_from_slice(&AF_INET6_LINUX.to_ne_bytes());
        out[2..4].copy_from_slice(&d[2..4]); // port
        out[4..8].copy_from_slice(&d[4..8]); // flowinfo
        out[8..24].copy_from_slice(&d[8..24]); // addr
        if d.len() >= 28 {
            out[24..28].copy_from_slice(&d[24..28]); // scope_id
        }
        return Ok((out, 28));
    }
    Err(D_EAFNOSUPPORT_I32)
}

/// Convierte `sockaddr` de Linux x86_64 a Darwin (`{len, fam, ...}`).
pub fn sa_out(l: &[u8], prefijo_root: &[u8]) -> ([u8; 128], u32) {
    let mut d = [0u8; 128];
    if l.len() < 2 {
        return (d, 0);
    }
    let fam = u16::from_ne_bytes([l[0], l[1]]);
    if fam == AF_UNIX_LINUX {
        let mut p = &l[2..];
        if !prefijo_root.is_empty() && p.starts_with(prefijo_root) {
            p = &p[prefijo_root.len()..];
        }
        let pl = p.iter().position(|&b| b == 0).unwrap_or(p.len());
        let copy_len = pl.min(103);
        d[1] = 1;
        d[2..2 + copy_len].copy_from_slice(&p[..copy_len]);
        let dl = (2 + pl + 1) as u8;
        d[0] = dl;
        return (d, u32::from(dl));
    }
    if fam == AF_INET_LINUX && l.len() >= 8 {
        d[0] = 16;
        d[1] = 2;
        d[2..4].copy_from_slice(&l[2..4]);
        d[4..8].copy_from_slice(&l[4..8]);
        return (d, 16);
    }
    if fam == AF_INET6_LINUX && l.len() >= 24 {
        d[0] = 28;
        d[1] = 30;
        d[2..4].copy_from_slice(&l[2..4]);
        d[4..8].copy_from_slice(&l[4..8]);
        d[8..24].copy_from_slice(&l[8..24]);
        if l.len() >= 28 {
            d[24..28].copy_from_slice(&l[24..28]);
        }
        return (d, 28);
    }
    (d, 0)
}

/// Suma de comprobación de 16 bits en complemento a uno (RFC 1071) para IPv4/ICMP.
pub fn icmp_csum(p: &[u8]) -> u16 {
    let mut s = 0u32;
    let mut chunks = p.chunks_exact(2);
    for ch in &mut chunks {
        s += (u32::from(ch[0]) << 8) | u32::from(ch[1]);
    }
    if let Some(&last) = chunks.remainder().first() {
        s += u32::from(last) << 8;
    }
    while (s >> 16) != 0 {
        s = (s & 0xffff) + (s >> 16);
    }
    !(s as u16)
}

/// Antepone una cabecera IPv4 de 20 bytes al paquete ICMP recibido de Linux y restaura el
/// identificador de eco original (`icmp_id`) recalculando el checksum ICMP.
pub fn icmp_fix(in_pkt: &[u8], src_ipv4: Option<[u8; 4]>, icmp_id_ne: u16, out: &mut [u8]) -> usize {
    let total = 20 + in_pkt.len();
    debug_assert!(out.len() >= total);
    out[..20].fill(0);
    out[0] = 0x45;
    let tl = total as u16;
    out[2] = (tl >> 8) as u8;
    out[3] = (tl & 0xff) as u8;
    out[8] = 64;
    out[9] = 1;
    if let Some(ip) = src_ipv4 {
        out[12..16].copy_from_slice(&ip);
    }
    let hc = icmp_csum(&out[..20]);
    out[10] = (hc >> 8) as u8;
    out[11] = (hc & 0xff) as u8;

    out[20..total].copy_from_slice(in_pkt);
    if in_pkt.len() >= 8 {
        let ic = &mut out[20..total];
        ic[4..6].copy_from_slice(&icmp_id_ne.to_ne_bytes());
        ic[2] = 0;
        ic[3] = 0;
        let cc = icmp_csum(ic);
        ic[2] = (cc >> 8) as u8;
        ic[3] = (cc & 0xff) as u8;
    }
    total
}

/// Convierte las banderas devueltas por `recvmsg` de Linux a Darwin (`MSG_TRUNC/CTRUNC/EOR`).
pub fn recvmsg_flags_a_darwin(linux_flags: i32) -> i32 {
    let mut fl = 0;
    if linux_flags & 0x20 != 0 {
        fl |= 0x10; // MSG_TRUNC
    }
    if linux_flags & 0x8 != 0 {
        fl |= 0x20; // MSG_CTRUNC
    }
    if linux_flags & 0x80 != 0 {
        fl |= 0x8; // MSG_EOR
    }
    fl
}

/// Valores típicos de APFS para `pathconf` / `fpathconf`.
pub fn pathconf_valor(name: i32) -> Option<i64> {
    match name {
        1 => Some(32767),
        2 | 3 | 5 => Some(1024),
        4 | 9 => Some(255),
        6 => Some(512),
        7 | 8 | 13 | 14 | 15 => Some(1),
        18 => Some(64),
        _ => None,
    }
}

fn parsear_byte_hex(a: u8, b: u8) -> Option<u8> {
    let hex = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    Some((hex(a)? << 4) | hex(b)?)
}

fn parsear_mac_colon_arp(s: &[u8]) -> Option<[u8; 6]> {
    if s.len() != 17 {
        return None;
    }
    let mut mac = [0u8; 6];
    for i in 0..6 {
        let base = i * 3;
        if i > 0 && s[base - 1] != b':' {
            return None;
        }
        mac[i] = parsear_byte_hex(s[base], s[base + 1])?;
    }
    if mac == [0; 6] {
        return None;
    }
    Some(mac)
}

fn formatear_ipv4_texto(ip: [u8; 4], out: &mut [u8; 16]) -> &[u8] {
    let mut n = 0usize;
    for (idx, &oct) in ip.iter().enumerate() {
        if idx > 0 {
            out[n] = b'.';
            n += 1;
        }
        if oct >= 100 {
            out[n] = b'0' + (oct / 100);
            out[n + 1] = b'0' + ((oct / 10) % 10);
            out[n + 2] = b'0' + (oct % 10);
            n += 3;
        } else if oct >= 10 {
            out[n] = b'0' + (oct / 10);
            out[n + 1] = b'0' + (oct % 10);
            n += 2;
        } else {
            out[n] = b'0' + oct;
            n += 1;
        }
    }
    &out[..n]
}

/// Busca la dirección MAC de `ip` dentro del contenido de `/proc/net/arp`.
pub fn parsear_mac_proc_arp(tabla: &[u8], ip: [u8; 4]) -> Option<[u8; 6]> {
    let mut ip_buf = [0u8; 16];
    let ip_txt = formatear_ipv4_texto(ip, &mut ip_buf);
    for line in tabla.split(|&b| b == b'\n').skip(1) {
        let mut cols = line.split(|&b| b.is_ascii_whitespace()).filter(|s| !s.is_empty());
        let Some(c_ip) = cols.next() else { continue };
        if c_ip != ip_txt {
            continue;
        }
        let _hw_type = cols.next()?;
        let _flags = cols.next()?;
        let c_mac = cols.next()?;
        if let Some(mac) = parsear_mac_colon_arp(c_mac) {
            return Some(mac);
        }
    }
    None
}

/// Construye una respuesta ARP envuelta en cabecera BPF de XNU (`struct bpf_hdr`, 18 + 42 = 60 bytes)
/// para responder solicitudes ARP Ethernet/IPv4 salientes hacia puerta de enlace.
pub fn construir_respuesta_arp_bpf(
    tx: &[u8],
    target_mac: [u8; 6],
    tv_sec: i32,
    tv_usec: i32,
) -> Option<[u8; 60]> {
    if tx.len() < 42 || tx[12..14] != [0x08, 0x06] {
        return None;
    }
    if tx[14..22] != [0, 1, 8, 0, 6, 4, 0, 1] {
        return None;
    }
    let sha = &tx[22..28];
    let spa = &tx[28..32];
    let tpa = &tx[38..42];
    if spa == [0, 0, 0, 0] || spa == tpa {
        return None;
    }
    let mut pkt = [0u8; 60];
    pkt[0..4].copy_from_slice(&tv_sec.to_le_bytes());
    pkt[4..8].copy_from_slice(&tv_usec.to_le_bytes());
    pkt[8..12].copy_from_slice(&42u32.to_le_bytes());
    pkt[12..16].copy_from_slice(&42u32.to_le_bytes());
    pkt[16..18].copy_from_slice(&18u16.to_le_bytes());
    pkt[18..24].copy_from_slice(sha);
    pkt[24..30].copy_from_slice(&target_mac);
    pkt[30..32].copy_from_slice(&[0x08, 0x06]);
    pkt[32..40].copy_from_slice(&[0, 1, 8, 0, 6, 4, 0, 2]);
    pkt[40..46].copy_from_slice(&target_mac);
    pkt[46..50].copy_from_slice(tpa);
    pkt[50..56].copy_from_slice(sha);
    pkt[56..60].copy_from_slice(spa);
    Some(pkt)
}

/// Tabla de códigos de fabricante para `SIOCGKEVVENDOR` (`"com.apple" -> 1`, resto desde `1000`).
pub struct TablaKevVendor {
    names: [[u8; 200]; 32],
    lens: [usize; 32],
    n: usize,
}

impl TablaKevVendor {
    pub const fn nueva() -> Self {
        Self {
            names: [[0; 200]; 32],
            lens: [0; 32],
            n: 0,
        }
    }

    pub fn resolver(&mut self, name: &[u8]) -> u32 {
        if name == b"com.apple" {
            return 1;
        }
        let acotado = &name[..name.len().min(199)];
        for i in 0..self.n {
            if &self.names[i][..self.lens[i]] == acotado {
                return 1000 + i as u32;
            }
        }
        if self.n < 32 {
            let idx = self.n;
            self.names[idx][..acotado.len()].copy_from_slice(acotado);
            self.lens[idx] = acotado.len();
            self.n += 1;
            return 1000 + idx as u32;
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sockaddr_unix_inet_inet6_y_errores() {
        // AF_UNIX bajo root y strip a la vuelta.
        let mut du = [0u8; 32];
        du[0] = 12;
        du[1] = 1;
        du[2..11].copy_from_slice(b"/tmp/s.sk");
        let (lu, llen) = sa_in(&du[..12], b"/root", false).unwrap();
        assert_eq!(u16::from_ne_bytes([lu[0], lu[1]]), AF_UNIX_LINUX);
        assert_eq!(&lu[2..16], b"/root/tmp/s.sk");
        assert_eq!(llen, 2 + 14 + 1);

        let (back, blen) = sa_out(&lu[..llen as usize], b"/root");
        assert_eq!(back[1], 1);
        assert_eq!(&back[2..11], b"/tmp/s.sk");
        assert_eq!(blen, 12);

        // AF_INET6 (Darwin 30 <-> Linux 10)
        let mut d6 = [0u8; 28];
        d6[0] = 28;
        d6[1] = 30;
        d6[2..4].copy_from_slice(&8080u16.to_be_bytes());
        d6[23] = 1; // ::1
        d6[24..28].copy_from_slice(&7u32.to_ne_bytes());
        let (l6, l6len) = sa_in(&d6, b"", false).unwrap();
        assert_eq!(l6len, 28);
        assert_eq!(u16::from_ne_bytes([l6[0], l6[1]]), AF_INET6_LINUX);
        let (d6b, d6blen) = sa_out(&l6[..28], b"");
        assert_eq!(d6blen, 28);
        assert_eq!(&d6b[..28], &d6);

        // Errores: corto y familia no soportada
        assert_eq!(sa_in(&[1], b"", false), Err(D_EINVAL_I32));
        assert_eq!(sa_in(&[4, 18, 0, 0], b"", false), Err(D_EAFNOSUPPORT_I32));
    }

    #[test]
    fn termios_ida_y_vuelta() {
        let mut lt = LinuxTermios {
            c_iflag: 0o000400 | 0o002000 | 0o040000, // ICRNL | IXON | IUTF8
            c_oflag: 0o000001 | 0o000004,            // OPOST | ONLCR
            c_cflag: 0o000060 | 0o000200 | 0o000017, // CS8 | CREAD | B38400
            c_lflag: 0o000001 | 0o000002 | 0o000010 | 0o000020, // ISIG | ICANON | ECHO | ECHOE
            c_line: 0,
            c_cc: [0; 32],
            _pad: [0; 3],
            c_ispeed: 38400,
            c_ospeed: 38400,
        };
        lt.c_cc[0] = 3; // VINTR = ^C
        lt.c_cc[4] = 4; // VEOF = ^D
        let dt = term_to_darwin(&lt);
        assert_eq!(dt.cc[8], 3);
        assert_eq!(dt.cc[0], 4);
        assert_eq!(dt.cc[7], 0xff); // sin equivalente

        let mut lt2 = lt;
        lt2.c_iflag = 0;
        lt2.c_oflag = 0;
        lt2.c_lflag = 0;
        lt2.c_cc = [0; 32];
        term_to_linux(&dt, &mut lt2);
        assert_eq!(lt2.c_iflag, lt.c_iflag);
        assert_eq!(lt2.c_oflag, lt.c_oflag);
        assert_eq!(lt2.c_cflag, lt.c_cflag);
        assert_eq!(lt2.c_lflag, lt.c_lflag);
        assert_eq!(lt2.c_cc[0], 3);
        assert_eq!(lt2.c_cc[4], 4);
    }

    #[test]
    fn icmp_cabecera_checksum_y_kev_vendor() {
        let pkt = [0u8, 0, 0, 0, 0xaa, 0xbb, 0, 1, b'h', b'o', b'l'];
        let mut out = [0u8; 64];
        let n = icmp_fix(&pkt, Some([127, 0, 0, 1]), 0x1234, &mut out);
        assert_eq!(n, 20 + pkt.len());
        assert_eq!(icmp_csum(&out[..20]), 0);
        assert_eq!(icmp_csum(&out[20..n]), 0);
        assert_eq!(&out[24..26], &0x1234u16.to_ne_bytes());

        let mut tv = TablaKevVendor::nueva();
        assert_eq!(tv.resolver(b"com.apple"), 1);
        assert_eq!(tv.resolver(b"com.foo"), 1000);
        assert_eq!(tv.resolver(b"com.foo"), 1000);
        assert_eq!(tv.resolver(b"com.bar"), 1001);

        assert_eq!(pathconf_valor(1), Some(32767));
        assert_eq!(pathconf_valor(999), None);
        assert_eq!(recvmsg_flags_a_darwin(0x20 | 0x8 | 0x80), 0x10 | 0x20 | 0x8);
    }

    #[test]
    fn arp_proc_y_respuesta_bpf() {
        let tabla = b"IP address       HW type     Flags       HW address            Mask     Device\n\
                      172.28.0.1       0x1         0x2         02:42:54:97:f2:c1     *        eth0\n\
                      172.28.0.99      0x1         0x0         00:00:00:00:00:00     *        eth0\n";
        assert_eq!(
            parsear_mac_proc_arp(tabla, [172, 28, 0, 1]),
            Some([0x02, 0x42, 0x54, 0x97, 0xf2, 0xc1])
        );
        assert_eq!(parsear_mac_proc_arp(tabla, [172, 28, 0, 99]), None);
        assert_eq!(parsear_mac_proc_arp(tabla, [10, 0, 0, 1]), None);

        let mut req = [0u8; 42];
        req[0..6].copy_from_slice(&[0xff; 6]);
        req[6..12].copy_from_slice(&[0x02, 0x42, 0xac, 0x1c, 0x00, 0x0c]);
        req[12..14].copy_from_slice(&[0x08, 0x06]);
        req[14..22].copy_from_slice(&[0, 1, 8, 0, 6, 4, 0, 1]);
        req[22..28].copy_from_slice(&[0x02, 0x42, 0xac, 0x1c, 0x00, 0x0c]);
        req[28..32].copy_from_slice(&[172, 28, 0, 12]);
        req[38..42].copy_from_slice(&[172, 28, 0, 1]);

        let gw_mac = [0x02, 0x42, 0x54, 0x97, 0xf2, 0xc1];
        let pkt = construir_respuesta_arp_bpf(&req, gw_mac, 123, 456).unwrap();
        assert_eq!(u32::from_le_bytes(pkt[8..12].try_into().unwrap()), 42);
        assert_eq!(u16::from_le_bytes(pkt[16..18].try_into().unwrap()), 18);
        assert_eq!(&pkt[18..24], &[0x02, 0x42, 0xac, 0x1c, 0x00, 0x0c]);
        assert_eq!(&pkt[24..30], &gw_mac);
        assert_eq!(&pkt[38..40], &[0, 2]);
        assert_eq!(&pkt[40..46], &gw_mac);
        assert_eq!(&pkt[46..50], &[172, 28, 0, 1]);
        assert_eq!(&pkt[56..60], &[172, 28, 0, 12]);

        let mut probe = req;
        probe[28..32].copy_from_slice(&[0, 0, 0, 0]);
        assert!(construir_respuesta_arp_bpf(&probe, gw_mac, 1, 2).is_none());
        probe[28..32].copy_from_slice(&[172, 28, 0, 12]);
        probe[38..42].copy_from_slice(&[172, 28, 0, 12]);
        assert!(construir_respuesta_arp_bpf(&probe, gw_mac, 1, 2).is_none());
    }
}
