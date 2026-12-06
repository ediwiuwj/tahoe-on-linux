//! Lógica pura del subsistema de sistema de archivos y memoria (reemplazo de `emu_fs.c`, sin `unsafe`).
//!
//! Contiene:
//! - conversión de números de dispositivo (`darwin_dev`), alias de terminales (`/dev/ttysNNN` ->
//!   `/dev/pts/N`), discos emulados (`/dev/[r]diskN[sM]`) y rutas del driver Metal (`TAHOE_METAL`);
//! - tabla y resolución canónica de *firmlinks* (`/usr/share/firmlinks`);
//! - traducción de banderas `mmap`, `lseek`, `access_extended`, `flock` (`fcntl`) y `xattr`;
//! - análisis de `/proc/self/mountinfo` (incluidos escapes octales `\040`) para `tmpfs`;
//! - codificación de entradas `getdirentries64`, empaquetado completo de `getattrlist`/`getattrlistbulk`
//!   (objetos y volúmenes) y decodificación de fixups encadenados de `map_with_linking_np`;
//! - dispersión de identificadores de archivo (`fid_hash`).
//!
//! Las llamadas al sistema Linux, memoria invitada y símbolos `extern "C"` viven en [`super::fs_ffi`].
#![forbid(unsafe_code)]

/// Discos emulados presentados en `/dev` (`EMU_DISK_MAJOR = 1`, minor = índice).
/// - `disk0`/`disk0s1`/`disk1`/`disk1s1..s3`: contenedor APFS del sistema macOS.
/// - `disk2`/`disk2s1`: disco puente del anfitrión Linux montado en `/Volumes/Linux`.
pub const EMU_DISKS: [&[u8]; 8] = [
    b"disk0", b"disk0s1", b"disk1", b"disk1s1", b"disk1s2", b"disk1s3", b"disk2", b"disk2s1",
];
pub const EMU_DISK_MAJOR: u32 = 1;
pub const ROOT_VOLUME_MINOR: u32 = 3; // disk1s1
pub const LINUX_DISK_MINOR: u32 = 7; // disk2s1

pub const METAL_GUEST: &[u8] = b"/System/Library/Extensions/TahoeMetal.bundle";
pub const LINUX_MOUNT_GUEST: &[u8] = b"/Volumes/Linux";

/// Modo de exposición de la raíz de Linux dentro de macOS (`/Volumes/Linux`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxRootMode {
    /// Puente desactivado (`TAHOE_LINUX_ROOT=0|off|no`).
    Off,
    /// Solo lectura seguro (`TAHOE_LINUX_ROOT=ro|1` o por omisión): protege Linux de daemons macOS.
    Ro,
    /// Lectura y escritura completas (`TAHOE_LINUX_ROOT=rw`).
    Rw,
}

/// Interpreta `TAHOE_LINUX_ROOT` (por omisión `Ro` para acceso unificado y seguro).
pub fn parsear_linux_root_mode(val: Option<&[u8]>) -> LinuxRootMode {
    let Some(b) = val else {
        return LinuxRootMode::Ro;
    };
    if b.is_empty() || b == b"1" || b.eq_ignore_ascii_case(b"ro") || b.eq_ignore_ascii_case(b"readonly") {
        LinuxRootMode::Ro
    } else if b.eq_ignore_ascii_case(b"rw") || b.eq_ignore_ascii_case(b"readwrite") {
        LinuxRootMode::Rw
    } else if b == b"0" || b.eq_ignore_ascii_case(b"off") || b.eq_ignore_ascii_case(b"no") || b.eq_ignore_ascii_case(b"false") {
        LinuxRootMode::Off
    } else {
        LinuxRootMode::Ro
    }
}

/// Comprueba prefijo insensible a mayúsculas `/Volumes/Linux[/...]` y devuelve la ruta real en Linux
/// (`b"/"` o `&guest[14..]`, siempre empezando por `'/'`).
pub fn sufijo_linux_invitado(guest: &[u8]) -> Option<&[u8]> {
    let n = LINUX_MOUNT_GUEST.len();
    if guest.len() < n {
        return None;
    }
    if !guest[..n].eq_ignore_ascii_case(LINUX_MOUNT_GUEST) {
        return None;
    }
    if guest.len() == n {
        Some(b"/")
    } else if guest[n] == b'/' {
        Some(&guest[n..])
    } else {
        None
    }
}

// Banderas de montaje XNU (`sys/mount.h`)
pub const MNT_RDONLY: u32 = 0x0000_0001;
pub const MNT_NOSUID: u32 = 0x0000_0008;
pub const MNT_NODEV: u32 = 0x0000_0010;
pub const MNT_LOCAL: u32 = 0x0000_1000;
pub const MNT_ROOTFS: u32 = 0x0000_4000;
pub const MNT_DOVOLFS: u32 = 0x0000_8000;
pub const MNT_UPDATE: u32 = 0x0001_0000;
pub const MNT_DONTBROWSE: u32 = 0x0010_0000;
pub const MNT_JOURNALED: u32 = 0x0080_0000;
pub const MNT_MULTILABEL: u32 = 0x0400_0000;

// Atributos comunes/volumen/directorio/archivo (`sys/attr.h`)
pub const A_CMN_NAME: u32 = 0x0000_0001;
pub const A_CMN_DEVID: u32 = 0x0000_0002;
pub const A_CMN_FSID: u32 = 0x0000_0004;
pub const A_CMN_OBJTYPE: u32 = 0x0000_0008;
pub const A_CMN_OBJTAG: u32 = 0x0000_0010;
pub const A_CMN_OBJID: u32 = 0x0000_0020;
pub const A_CMN_OBJPERMANENTID: u32 = 0x0000_0040;
pub const A_CMN_PAROBJID: u32 = 0x0000_0080;
pub const A_CMN_SCRIPT: u32 = 0x0000_0100;
pub const A_CMN_CRTIME: u32 = 0x0000_0200;
pub const A_CMN_MODTIME: u32 = 0x0000_0400;
pub const A_CMN_CHGTIME: u32 = 0x0000_0800;
pub const A_CMN_ACCTIME: u32 = 0x0000_1000;
pub const A_CMN_BKUPTIME: u32 = 0x0000_2000;
pub const A_CMN_FNDRINFO: u32 = 0x0000_4000;
pub const A_CMN_OWNERID: u32 = 0x0000_8000;
pub const A_CMN_GRPID: u32 = 0x0001_0000;
pub const A_CMN_ACCESSMASK: u32 = 0x0002_0000;
pub const A_CMN_FLAGS: u32 = 0x0004_0000;
pub const A_CMN_GENCOUNT: u32 = 0x0008_0000;
pub const A_CMN_DOCID: u32 = 0x0010_0000;
pub const A_CMN_USERACCESS: u32 = 0x0020_0000;
pub const A_CMN_EXTENDED_SECURITY: u32 = 0x0040_0000;
pub const A_CMN_UUID: u32 = 0x0080_0000;
pub const A_CMN_GRPUUID: u32 = 0x0100_0000;
pub const A_CMN_FILEID: u32 = 0x0200_0000;
pub const A_CMN_PARENTID: u32 = 0x0400_0000;
pub const A_CMN_FULLPATH: u32 = 0x0800_0000;
pub const A_CMN_ADDEDTIME: u32 = 0x1000_0000;
pub const A_CMN_ERROR: u32 = 0x2000_0000;
pub const A_CMN_DPFLAGS: u32 = 0x4000_0000;
pub const A_CMN_RETURNED: u32 = 0x8000_0000;

pub const A_DIR_LINKCOUNT: u32 = 0x1;
pub const A_DIR_ENTRYCOUNT: u32 = 0x2;
pub const A_DIR_MOUNTSTATUS: u32 = 0x4;

pub const A_FILE_LINKCOUNT: u32 = 0x1;
pub const A_FILE_TOTALSIZE: u32 = 0x2;
pub const A_FILE_ALLOCSIZE: u32 = 0x4;
pub const A_FILE_IOBLOCKSIZE: u32 = 0x8;
pub const A_FILE_DEVTYPE: u32 = 0x20;
pub const A_FILE_DATALENGTH: u32 = 0x200;
pub const A_FILE_DATAALLOCSIZE: u32 = 0x400;
pub const A_FILE_RSRCLENGTH: u32 = 0x1000;
pub const A_FILE_RSRCALLOCSIZE: u32 = 0x2000;

pub const ATTR_VOL_CAPABILITIES: u32 = 0x0002_0000;
pub const ATTR_VOL_UUID: u32 = 0x0004_0000;

pub const KNOWN_BULK_COMMON: u32 = A_CMN_NAME
    | A_CMN_DEVID
    | A_CMN_FSID
    | A_CMN_OBJTYPE
    | A_CMN_OBJTAG
    | A_CMN_OBJID
    | A_CMN_OBJPERMANENTID
    | A_CMN_PAROBJID
    | A_CMN_SCRIPT
    | A_CMN_CRTIME
    | A_CMN_MODTIME
    | A_CMN_CHGTIME
    | A_CMN_ACCTIME
    | A_CMN_BKUPTIME
    | A_CMN_FNDRINFO
    | A_CMN_OWNERID
    | A_CMN_GRPID
    | A_CMN_ACCESSMASK
    | A_CMN_FLAGS
    | A_CMN_GENCOUNT
    | A_CMN_DOCID
    | A_CMN_USERACCESS
    | A_CMN_EXTENDED_SECURITY
    | A_CMN_UUID
    | A_CMN_GRPUUID
    | A_CMN_FILEID
    | A_CMN_PARENTID
    | A_CMN_ADDEDTIME
    | A_CMN_ERROR
    | A_CMN_DPFLAGS
    | A_CMN_RETURNED;

pub const KNOWN_BULK_FILE: u32 = A_FILE_LINKCOUNT
    | A_FILE_TOTALSIZE
    | A_FILE_ALLOCSIZE
    | A_FILE_IOBLOCKSIZE
    | A_FILE_DEVTYPE
    | A_FILE_DATALENGTH
    | A_FILE_DATAALLOCSIZE
    | A_FILE_RSRCLENGTH
    | A_FILE_RSRCALLOCSIZE;

pub const KNOWN_VOL_COMMON: u32 = A_CMN_DEVID
    | A_CMN_FSID
    | A_CMN_OBJTYPE
    | A_CMN_OBJID
    | A_CMN_PAROBJID
    | A_CMN_SCRIPT
    | A_CMN_OWNERID
    | A_CMN_GRPID
    | A_CMN_ACCESSMASK
    | A_CMN_FLAGS
    | A_CMN_FULLPATH
    | A_CMN_RETURNED;

pub const KNOWN_VOL_ATTRS: u32 = 0xf0ff_ffff;

/// `dev_t` de Darwin: mayor en los 8 bits altos, menor en los 24 bajos.
/// Las pseudoterminales de Linux (mayores 136..=143) se traducen al mayor 16 de macOS.
pub const fn darwin_dev_calc(mut ma: u32, mut mi: u32) -> u32 {
    if ma >= 136 && ma <= 143 {
        mi = mi.wrapping_add((ma - 136) * 256);
        ma = 16;
    }
    ((ma & 0xff) << 24) | (mi & 0x00ff_ffff)
}

/// Comprueba si una ruta pertenece a `/dev` del anfitrión.
pub fn es_host_passthrough(p: &[u8]) -> bool {
    p == b"/dev" || p.starts_with(b"/dev/")
}

/// Comprueba si una ruta pertenece a `/dev/bpf` o `/dev/bpf<N>` (solo dígitos ASCII).
pub fn es_dev_bpf(p: &[u8]) -> bool {
    let Some(rest) = p.strip_prefix(b"/dev/bpf") else {
        return false;
    };
    rest.is_empty() || rest.iter().all(u8::is_ascii_digit)
}

/// Si `p` tiene la forma exacta `/dev/ttys<N>` (solo dígitos ASCII), devuelve `Some(N)`.
pub fn parsear_dev_ttys(p: &[u8]) -> Option<u32> {
    let rest = p.strip_prefix(b"/dev/ttys")?;
    if rest.is_empty() {
        return None;
    }
    let mut n = 0u32;
    for &b in rest {
        if !b.is_ascii_digit() {
            return None;
        }
        n = n.checked_mul(10)?.checked_add(u32::from(b - b'0'))?;
    }
    Some(n)
}

/// Identifica `/dev/[r]diskN[sM]` y devuelve `(minor, es_raw)`.
pub fn emu_disk_node(p: &[u8]) -> Option<(usize, bool)> {
    let mut n = p.strip_prefix(b"/dev/")?;
    let raw = n.first() == Some(&b'r');
    if raw {
        n = &n[1..];
    }
    for (i, &d) in EMU_DISKS.iter().enumerate() {
        if n == d {
            return Some((i, raw));
        }
    }
    None
}

/// Comprueba prefijo insensible a mayúsculas `/System/Library/Extensions/TahoeMetal.bundle[/...]`.
pub fn sufijo_metal_invitado(guest: &[u8]) -> Option<&[u8]> {
    let n = METAL_GUEST.len();
    if guest.len() < n {
        return None;
    }
    if !guest[..n].eq_ignore_ascii_case(METAL_GUEST) {
        return None;
    }
    if guest.len() == n || guest[n] == b'/' {
        Some(&guest[n..])
    } else {
        None
    }
}

/// Inverso de `sufijo_metal_invitado`: si `host` está dentro de `<dir>/TahoeMetal.bundle[/...]`,
/// devuelve el sufijo tras `TahoeMetal.bundle`.
pub fn sufijo_metal_anfitrion<'a>(host: &'a [u8], dir: &[u8]) -> Option<&'a [u8]> {
    if dir.is_empty() {
        return None;
    }
    let rest = host.strip_prefix(dir)?;
    let rest = rest.strip_prefix(b"/TahoeMetal.bundle")?;
    if rest.is_empty() || rest[0] == b'/' {
        Some(rest)
    } else {
        None
    }
}

/// Extrae `major` y `minor` de un `dev_t` de Linux glibc x86_64.
pub const fn linux_major(d: u64) -> u32 {
    (((d >> 8) & 0xfff) | ((d >> 32) & !0xfff)) as u32
}

pub const fn linux_minor(d: u64) -> u32 {
    ((d & 0xff) | ((d >> 12) & !0xff)) as u32
}

pub const fn linux_makedev(ma: u32, mi: u32) -> u64 {
    (((ma & 0xfff) as u64) << 8)
        | (((ma & !0xfff) as u64) << 32)
        | ((mi & 0xff) as u64)
        | (((mi & !0xff) as u64) << 12)
}

/// Dispersión multiplicativa de 64 bits usada por la tabla compartida `fid_tab` (16.384 ranuras).
pub const FID_N: usize = 16384;
pub const fn fid_hash(ino: u64) -> usize {
    ((ino.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 40) as usize) % FID_N
}

/// Traduce banderas de `mmap` de Darwin a Linux x86_64, indicando si es anónimo (`MAP_ANON`).
pub const fn mmap_flags_a_linux(flags: u64) -> (i32, bool) {
    let mut lf = 0i32;
    if (flags & 0x0001) != 0 {
        lf |= 0x01; // MAP_SHARED
    }
    if (flags & 0x0002) != 0 {
        lf |= 0x02; // MAP_PRIVATE
    }
    if (flags & 0x0010) != 0 {
        lf |= 0x10; // MAP_FIXED
    }
    if (flags & 0x0040) != 0 {
        lf |= 0x4000; // MAP_NORESERVE
    }
    let anon = (flags & 0x1000) != 0;
    if anon {
        lf |= 0x20; // MAP_ANONYMOUS
    }
    (lf, anon)
}

/// Traduce `whence` de `lseek` de Darwin a Linux (`SEEK_HOLE=3`/`SEEK_DATA=4` van invertidos).
pub const fn lseek_whence_a_linux(wh: i32) -> i32 {
    match wh {
        3 => 4, // SEEK_HOLE
        4 => 3, // SEEK_DATA
        _ => wh,
    }
}

/// Convierte los permisos extendidos de `accessx_descriptor` (Darwin) en máscara `R_OK|W_OK|X_OK`.
pub const fn accessx_a_modo(fl: i32) -> i32 {
    let mut mode = fl & 7;
    if (fl & ((1 << 9) | (1 << 15) | (1 << 17) | (1 << 19))) != 0 {
        mode |= 4; // R_OK
    }
    if (fl
        & ((1 << 10)
            | (1 << 12)
            | (1 << 13)
            | (1 << 14)
            | (1 << 16)
            | (1 << 18)
            | (1 << 20)
            | (1 << 21)))
        != 0
    {
        mode |= 2; // W_OK
    }
    if (fl & (1 << 11)) != 0 {
        mode |= 1; // X_OK
    }
    mode
}

/// Convierte tipo de bloqueo `flock` Darwin (`1=RD, 2=UN, 3=WR`) a Linux (`0=RD, 1=WR, 2=UN`).
pub const fn flock_tipo_a_linux(dt: i16) -> i16 {
    match dt {
        1 => 0, // F_RDLCK
        3 => 1, // F_WRLCK
        _ => 2, // F_UNLCK
    }
}

/// Convierte tipo de bloqueo `flock` Linux a Darwin.
pub const fn flock_tipo_a_darwin(lt: i16) -> i16 {
    match lt {
        0 => 1, // F_RDLCK
        1 => 3, // F_WRLCK
        _ => 2, // F_UNLCK
    }
}

/// Filtra la lista NUL-separada de atributos extendidos de Linux, quitando `"user."` y ocultando `"user.tahoe.*"`.
pub fn filtrar_listxattr(raw: &[u8], out: &mut [u8]) -> usize {
    let mut i = 0usize;
    let mut o = 0usize;
    while i < raw.len() {
        let end = raw[i..].iter().position(|&b| b == 0).map_or(raw.len(), |p| i + p);
        let entry = &raw[i..end];
        i = (end + 1).min(raw.len());
        if let Some(sin_user) = entry.strip_prefix(b"user.") {
            if !entry.starts_with(b"user.tahoe.") {
                let need = sin_user.len() + 1;
                if o + need <= out.len() {
                    out[o..o + sin_user.len()].copy_from_slice(sin_user);
                    out[o + sin_user.len()] = 0;
                    o += need;
                }
            }
        }
    }
    o
}

/// Tabla estática de hasta 48 *firmlinks* leídos de `/usr/share/firmlinks`.
pub struct FirmlinkTabla {
    pub src: [[u8; 96]; 48],
    pub src_len: [usize; 48],
    pub dst: [[u8; 128]; 48],
    pub dst_len: [usize; 48],
    pub n: usize,
    pub cargado: bool,
}

impl FirmlinkTabla {
    pub const fn vacia() -> Self {
        Self {
            src: [[0; 96]; 48],
            src_len: [0; 48],
            dst: [[0; 128]; 48],
            dst_len: [0; 48],
            n: 0,
            cargado: false,
        }
    }

    /// Parsea el contenido de `/usr/share/firmlinks` (líneas `<src>\t<dst>`).
    pub fn cargar_bytes(&mut self, contenido: &[u8]) {
        self.cargado = true;
        self.n = 0;
        for linea in contenido.split(|&b| b == b'\n') {
            if self.n >= 48 {
                break;
            }
            let Some(tab) = linea.iter().position(|&b| b == b'\t') else {
                continue;
            };
            let src = &linea[..tab];
            if src.first() != Some(&b'/') {
                continue;
            }
            let mut dst = &linea[tab + 1..];
            if let Some(cr) = dst.iter().position(|&b| b == b'\r' || b == b'\n') {
                dst = &dst[..cr];
            }
            let sl = src.len().min(95);
            self.src[self.n][..sl].copy_from_slice(&src[..sl]);
            self.src_len[self.n] = sl;

            let pref = b"/System/Volumes/Data/";
            let mut dl = 0usize;
            let k1 = pref.len().min(127);
            self.dst[self.n][..k1].copy_from_slice(&pref[..k1]);
            dl += k1;
            let k2 = dst.len().min(127 - dl);
            self.dst[self.n][dl..dl + k2].copy_from_slice(&dst[..k2]);
            dl += k2;
            self.dst_len[self.n] = dl;
            self.n += 1;
        }
    }

    /// Devuelve `true` si `guest` (sin `TAHOE_ROOT`) es el origen de algún firmlink.
    pub fn es_firmlink_invitado(&self, guest: &[u8]) -> bool {
        let mut gl = guest.len();
        while gl > 1 && guest[gl - 1] == b'/' {
            gl -= 1;
        }
        let g = &guest[..gl];
        for i in 0..self.n {
            if &self.src[i][..self.src_len[i]] == g {
                return true;
            }
        }
        false
    }

    /// Convierte `/System/Volumes/Data/<dst>/...` a su ruta canónica con firmlink (`/<src>/...`).
    /// Devuelve la nueva longitud escrita en `out`, o `None` si no coincide ningún firmlink.
    pub fn canonizar(&self, g: &[u8], out: &mut [u8]) -> Option<usize> {
        let mut best: Option<usize> = None;
        let mut bl = 0usize;
        for i in 0..self.n {
            let dl = self.dst_len[i];
            if dl > bl && g.starts_with(&self.dst[i][..dl]) && (g.len() == dl || g[dl] == b'/') {
                best = Some(i);
                bl = dl;
            }
        }
        let idx = best?;
        let src = &self.src[idx][..self.src_len[idx]];
        let suf = &g[bl..];
        let max = out.len().saturating_sub(1);
        let k1 = src.len().min(max);
        out[..k1].copy_from_slice(&src[..k1]);
        let k2 = suf.len().min(max - k1);
        out[k1..k1 + k2].copy_from_slice(&suf[..k2]);
        let total = k1 + k2;
        if total < out.len() {
            out[total] = 0;
        }
        Some(total)
    }
}

/// Decodifica escapes octales (`\040`, etc.) de un campo de `/proc/self/mountinfo`.
pub fn decodificar_octal_mountinfo(src: &[u8], out: &mut [u8]) -> usize {
    let mut i = 0usize;
    let mut k = 0usize;
    let max = out.len().saturating_sub(1);
    while i < src.len() && k < max {
        if src[i] == b'\\'
            && i + 3 < src.len()
            && (b'0'..=b'7').contains(&src[i + 1])
            && (b'0'..=b'7').contains(&src[i + 2])
            && (b'0'..=b'7').contains(&src[i + 3])
        {
            out[k] = (src[i + 1] - b'0') * 64 + (src[i + 2] - b'0') * 8 + (src[i + 3] - b'0');
            k += 1;
            i += 4;
        } else {
            out[k] = src[i];
            k += 1;
            i += 1;
        }
    }
    if k < out.len() {
        out[k] = 0;
    }
    k
}

/// Extrae el punto de montaje anfitrión de una línea de `/proc/self/mountinfo` si su tipo es `tmpfs`
/// y vive estrictamente bajo `root`.
pub fn parsear_linea_mountinfo_tmpfs(linea: &[u8], root: &[u8], host_out: &mut [u8]) -> Option<usize> {
    if root.is_empty() {
        return None;
    }
    let sep = linea.windows(3).position(|w| w == b" - ")?;
    let mut after = linea[sep + 3..].split(|&b| b == b' ' || b == b'\t').filter(|s| !s.is_empty());
    let fs = after.next()?;
    if fs != b"tmpfs" {
        return None;
    }
    let mut before = linea[..sep].split(|&b| b == b' ' || b == b'\t').filter(|s| !s.is_empty());
    let mp = before.nth(4)?;
    let n = decodificar_octal_mountinfo(mp, host_out);
    let h = &host_out[..n];
    if !h.starts_with(root) || h.get(root.len()) != Some(&b'/') {
        return None;
    }
    Some(n)
}

/// Codifica una entrada `struct dirent` de Darwin (64 bits de inodo, alineada a 8).
/// Devuelve los bytes escritos o `None` si no cabe en `out`.
pub fn codificar_dirent_darwin(ino: u64, off: i64, dtype: u8, name: &[u8], out: &mut [u8]) -> Option<usize> {
    let nl = name.len();
    let dr = (21 + nl + 1 + 7) & !7;
    if dr > out.len() {
        return None;
    }
    out[..dr].fill(0);
    out[0..8].copy_from_slice(&ino.to_ne_bytes());
    out[8..16].copy_from_slice(&off.to_ne_bytes());
    out[16..18].copy_from_slice(&(dr as u16).to_ne_bytes());
    out[18..20].copy_from_slice(&(nl as u16).to_ne_bytes());
    out[20] = dtype;
    out[21..21 + nl].copy_from_slice(name);
    out[21 + nl] = 0;
    Some(dr)
}

/// Convierte el tipo de archivo POSIX (`st_mode & S_IFMT`) a `fsobj_type_t` de Darwin.
pub const fn vtype_of(mode: u32) -> u32 {
    match mode & 0o17_0000 {
        0o10_0000 => 1, // VREG
        0o04_0000 => 2, // VDIR
        0o06_0000 => 3, // VBLK
        0o02_0000 => 4, // VCHR
        0o12_0000 => 5, // VLNK
        0o14_0000 => 6, // VSOCK
        0o01_0000 => 7, // VFIFO
        _ => 0,
    }
}

/// Metadatos normalizados de un objeto para `pack_entry` (`getattrlist` / `getattrlistbulk`).
pub struct AttrObjetoMeta<'a> {
    pub guest_dev: u32,
    pub mode: u32,
    pub ino: u64,
    pub par_ino: u64,
    pub nlink: u64,
    pub uid_guest: u32,
    pub gid_guest: u32,
    pub uid_raw: u32,
    pub euid_host: u32,
    pub size: i64,
    pub blocks: i64,
    pub blksize: i64,
    pub rdev: u64,
    pub atime: (i64, i64),
    pub mtime: (i64, i64),
    pub ctime: (i64, i64),
    pub name: &'a [u8],
    pub fullpath: &'a [u8],
    pub nofirm_path: &'a [u8],
    pub is_mountpoint: bool,
}

fn push_u32(o: &mut [u8], n: &mut usize, v: u32) {
    o[*n..*n + 4].copy_from_slice(&v.to_ne_bytes());
    *n += 4;
}
fn push_u64(o: &mut [u8], n: &mut usize, v: u64) {
    o[*n..*n + 8].copy_from_slice(&v.to_ne_bytes());
    *n += 8;
}
fn push_ts(o: &mut [u8], n: &mut usize, ts: (i64, i64)) {
    push_u64(o, n, ts.0 as u64);
    push_u64(o, n, ts.1 as u64);
}
fn push_ref_str(o: &mut [u8], n: &mut usize, ref_pos: usize, s: &[u8]) -> bool {
    let len = s.len() + 1;
    let aligned = (len + 3) & !3;
    if *n + aligned > o.len() {
        return false;
    }
    let off = (*n - ref_pos) as i32;
    o[ref_pos..ref_pos + 4].copy_from_slice(&off.to_ne_bytes());
    o[ref_pos + 4..ref_pos + 8].copy_from_slice(&(len as u32).to_ne_bytes());
    o[*n..*n + s.len()].copy_from_slice(s);
    o[*n + s.len()..*n + aligned].fill(0);
    *n += aligned;
    true
}

/// Empaqueta atributos de un objeto para `getattrlist` y `getattrlistbulk` en orden exacto de `sys/attr.h`.
#[allow(clippy::too_many_arguments)]
pub fn pack_entry(
    o: &mut [u8],
    common: u32,
    mut dir: u32,
    mut file: u32,
    cmnext: u32,
    m: &AttrObjetoMeta<'_>,
    pack_inval: bool,
) -> usize {
    let mut n = 4usize;
    let ret_at = n;
    if (common & A_CMN_RETURNED) != 0 {
        n += 20;
    }
    let (mut rc, mut rd, mut rf) = (0u32, 0u32, 0u32);
    let isdir = (m.mode & 0o17_0000) == 0o04_0000;
    let mut name_ref = 0usize;
    let mut path_ref = 0usize;

    if (common & A_CMN_NAME) != 0 {
        name_ref = n;
        n += 8;
        rc |= A_CMN_NAME;
    }
    if (common & A_CMN_DEVID) != 0 {
        push_u32(o, &mut n, m.guest_dev);
        rc |= A_CMN_DEVID;
    }
    if (common & A_CMN_FSID) != 0 {
        push_u32(o, &mut n, m.guest_dev);
        push_u32(o, &mut n, 0x18);
        rc |= A_CMN_FSID;
    }
    if (common & A_CMN_OBJTYPE) != 0 {
        push_u32(o, &mut n, vtype_of(m.mode));
        rc |= A_CMN_OBJTYPE;
    }
    if (common & A_CMN_OBJTAG) != 0 {
        push_u32(o, &mut n, 0x17); // VT_APFS
        rc |= A_CMN_OBJTAG;
    }
    if (common & A_CMN_OBJID) != 0 {
        push_u32(o, &mut n, m.ino as u32);
        push_u32(o, &mut n, (m.ino >> 32) as u32);
        rc |= A_CMN_OBJID;
    }
    if (common & A_CMN_OBJPERMANENTID) != 0 {
        push_u32(o, &mut n, m.ino as u32);
        push_u32(o, &mut n, (m.ino >> 32) as u32);
        rc |= A_CMN_OBJPERMANENTID;
    }
    if (common & A_CMN_PAROBJID) != 0 {
        push_u32(o, &mut n, m.par_ino as u32);
        push_u32(o, &mut n, (m.par_ino >> 32) as u32);
        rc |= A_CMN_PAROBJID;
    }
    if (common & A_CMN_SCRIPT) != 0 {
        push_u32(o, &mut n, 0);
        rc |= A_CMN_SCRIPT;
    }
    if (common & A_CMN_CRTIME) != 0 {
        push_ts(o, &mut n, m.ctime);
        rc |= A_CMN_CRTIME;
    }
    if (common & A_CMN_MODTIME) != 0 {
        push_ts(o, &mut n, m.mtime);
        rc |= A_CMN_MODTIME;
    }
    if (common & A_CMN_CHGTIME) != 0 {
        push_ts(o, &mut n, m.ctime);
        rc |= A_CMN_CHGTIME;
    }
    if (common & A_CMN_ACCTIME) != 0 {
        push_ts(o, &mut n, m.atime);
        rc |= A_CMN_ACCTIME;
    }
    if (common & A_CMN_BKUPTIME) != 0 {
        push_ts(o, &mut n, (0, 0));
        rc |= A_CMN_BKUPTIME;
    }
    if (common & A_CMN_FNDRINFO) != 0 {
        o[n..n + 32].fill(0);
        n += 32;
        rc |= A_CMN_FNDRINFO;
    }
    if (common & A_CMN_OWNERID) != 0 {
        push_u32(o, &mut n, m.uid_guest);
        rc |= A_CMN_OWNERID;
    }
    if (common & A_CMN_GRPID) != 0 {
        push_u32(o, &mut n, m.gid_guest);
        rc |= A_CMN_GRPID;
    }
    if (common & A_CMN_ACCESSMASK) != 0 {
        push_u32(o, &mut n, m.mode & 0o7777);
        rc |= A_CMN_ACCESSMASK;
    }
    if (common & A_CMN_FLAGS) != 0 {
        push_u32(o, &mut n, 0);
        rc |= A_CMN_FLAGS;
    }
    if (common & A_CMN_GENCOUNT) != 0 {
        push_u32(o, &mut n, 0);
        rc |= A_CMN_GENCOUNT;
    }
    if (common & A_CMN_DOCID) != 0 {
        push_u32(o, &mut n, 0);
        rc |= A_CMN_DOCID;
    }
    if (common & A_CMN_USERACCESS) != 0 {
        let mut ua = 0u32;
        let sh = if m.euid_host == m.uid_raw { 6 } else { 0 };
        if m.euid_host == 0 || ((m.mode >> sh) & 4) != 0 {
            ua |= 4;
        }
        if m.euid_host == 0 || ((m.mode >> sh) & 2) != 0 {
            ua |= 2;
        }
        if m.euid_host == 0 || ((m.mode >> sh) & 1) != 0 {
            ua |= 1;
        }
        push_u32(o, &mut n, ua);
        rc |= A_CMN_USERACCESS;
    }
    if (common & A_CMN_EXTENDED_SECURITY) != 0 {
        push_u32(o, &mut n, 0);
        push_u32(o, &mut n, 0);
        rc |= A_CMN_EXTENDED_SECURITY;
    }
    if (common & A_CMN_UUID) != 0 {
        o[n..n + 16].fill(0);
        n += 16;
        rc |= A_CMN_UUID;
    }
    if (common & A_CMN_GRPUUID) != 0 {
        o[n..n + 16].fill(0);
        n += 16;
        rc |= A_CMN_GRPUUID;
    }
    if (common & A_CMN_FILEID) != 0 {
        push_u64(o, &mut n, m.ino);
        rc |= A_CMN_FILEID;
    }
    if (common & A_CMN_PARENTID) != 0 {
        push_u64(o, &mut n, m.par_ino);
        rc |= A_CMN_PARENTID;
    }
    if (common & A_CMN_FULLPATH) != 0 {
        path_ref = n;
        n += 8;
        rc |= A_CMN_FULLPATH;
    }
    if (common & A_CMN_ADDEDTIME) != 0 {
        push_ts(o, &mut n, m.ctime);
        rc |= A_CMN_ADDEDTIME;
    }
    if (common & A_CMN_DPFLAGS) != 0 {
        push_u32(o, &mut n, 0);
        rc |= A_CMN_DPFLAGS;
    }

    if !pack_inval {
        if isdir {
            file = 0;
        } else {
            dir = 0;
        }
    }
    if dir != 0 {
        if (dir & A_DIR_LINKCOUNT) != 0 {
            push_u32(o, &mut n, if isdir { m.nlink as u32 } else { 0 });
            if isdir {
                rd |= A_DIR_LINKCOUNT;
            }
        }
        if (dir & A_DIR_ENTRYCOUNT) != 0 {
            push_u32(o, &mut n, 0);
            if isdir {
                rd |= A_DIR_ENTRYCOUNT;
            }
        }
        if (dir & A_DIR_MOUNTSTATUS) != 0 {
            push_u32(o, &mut n, u32::from(isdir && m.is_mountpoint));
            if isdir {
                rd |= A_DIR_MOUNTSTATUS;
            }
        }
    }
    if (file & A_FILE_LINKCOUNT) != 0 {
        push_u32(o, &mut n, if isdir { 0 } else { m.nlink as u32 });
        if !isdir {
            rf |= A_FILE_LINKCOUNT;
        }
    }
    if (file & A_FILE_TOTALSIZE) != 0 {
        push_u64(o, &mut n, if isdir { 0 } else { m.size as u64 });
        if !isdir {
            rf |= A_FILE_TOTALSIZE;
        }
    }
    if (file & A_FILE_ALLOCSIZE) != 0 {
        push_u64(o, &mut n, if isdir { 0 } else { (m.blocks as u64).wrapping_mul(512) });
        if !isdir {
            rf |= A_FILE_ALLOCSIZE;
        }
    }
    if (file & A_FILE_IOBLOCKSIZE) != 0 {
        push_u32(o, &mut n, if isdir { 0 } else { m.blksize as u32 });
        if !isdir {
            rf |= A_FILE_IOBLOCKSIZE;
        }
    }
    if (file & A_FILE_DEVTYPE) != 0 {
        push_u32(o, &mut n, if isdir { 0 } else { m.rdev as u32 });
        if !isdir {
            rf |= A_FILE_DEVTYPE;
        }
    }
    if (file & A_FILE_DATALENGTH) != 0 {
        push_u64(o, &mut n, if isdir { 0 } else { m.size as u64 });
        if !isdir {
            rf |= A_FILE_DATALENGTH;
        }
    }
    if (file & A_FILE_DATAALLOCSIZE) != 0 {
        push_u64(o, &mut n, if isdir { 0 } else { (m.blocks as u64).wrapping_mul(512) });
        if !isdir {
            rf |= A_FILE_DATAALLOCSIZE;
        }
    }
    if (file & A_FILE_RSRCLENGTH) != 0 {
        push_u64(o, &mut n, 0);
        if !isdir {
            rf |= A_FILE_RSRCLENGTH;
        }
    }
    if (file & A_FILE_RSRCALLOCSIZE) != 0 {
        push_u64(o, &mut n, 0);
        if !isdir {
            rf |= A_FILE_RSRCALLOCSIZE;
        }
    }

    let mut rx = 0u32;
    let mut relpath_ref = 0usize;
    let mut nofirm_ref = 0usize;
    if (cmnext & 0x4) != 0 {
        relpath_ref = n;
        n += 8;
        rx |= 0x4;
    }
    if (cmnext & 0x8) != 0 {
        push_u64(o, &mut n, 0);
        rx |= 0x8;
    }
    if (cmnext & 0x10) != 0 {
        push_u64(o, &mut n, m.ino);
        rx |= 0x10;
    }
    if (cmnext & 0x20) != 0 {
        nofirm_ref = n;
        n += 8;
        rx |= 0x20;
    }
    if (cmnext & 0x40) != 0 {
        push_u32(o, &mut n, m.guest_dev);
        rx |= 0x40;
    }
    if (cmnext & 0x80) != 0 {
        push_u32(o, &mut n, m.guest_dev);
        push_u32(o, &mut n, 0x18);
        rx |= 0x80;
    }
    if (cmnext & 0x100) != 0 {
        push_u64(o, &mut n, m.ino);
        rx |= 0x100;
    }
    if (cmnext & 0x200) != 0 {
        push_u64(o, &mut n, 0);
        rx |= 0x200;
    }
    if (cmnext & 0x400) != 0 {
        push_u64(o, &mut n, 0);
        rx |= 0x400;
    }
    if (cmnext & 0x800) != 0 {
        push_u64(o, &mut n, 0);
        rx |= 0x800;
    }
    if (cmnext & 0x1000) != 0 {
        push_u32(o, &mut n, 1);
        rx |= 0x1000;
    }

    if (common & A_CMN_NAME) != 0 {
        let _ = push_ref_str(o, &mut n, name_ref, m.name);
    }
    if (common & A_CMN_FULLPATH) != 0 {
        let _ = push_ref_str(o, &mut n, path_ref, m.fullpath);
    }
    if relpath_ref != 0 {
        let _ = push_ref_str(o, &mut n, relpath_ref, m.fullpath);
    }
    if nofirm_ref != 0 {
        let s = if m.nofirm_path.is_empty() { m.fullpath } else { m.nofirm_path };
        let _ = push_ref_str(o, &mut n, nofirm_ref, s);
    }

    if (common & A_CMN_RETURNED) != 0 {
        let ret = [rc | A_CMN_RETURNED, 0, rd, rf, rx];
        for (i, &w) in ret.iter().enumerate() {
            o[ret_at + i * 4..ret_at + (i + 1) * 4].copy_from_slice(&w.to_ne_bytes());
        }
    }
    o[0..4].copy_from_slice(&(n as u32).to_ne_bytes());
    n
}

/// Metadatos de volumen para `getattrlist` con `volattr != 0`.
pub struct AttrVolumenMeta<'a> {
    pub guest_dev: u32,
    pub mode: u32,
    pub ino: u64,
    pub par_ino: u64,
    pub uid_guest: u32,
    pub gid_guest: u32,
    pub flags_obj: u32,
    pub fullpath: &'a [u8],
    pub bsize: u64,
    pub blocks: u64,
    pub bfree: u64,
    pub bavail: u64,
    pub files: u64,
    pub ffree: u64,
    pub mnt_on: &'a [u8],
    pub mnt_from: &'a [u8],
    pub mnt_type: &'a [u8],
    pub mnt_flags: u32,
    pub vol_name: &'a [u8],
    pub vol_uuid_last_byte: u8,
}

/// Empaqueta atributos comunes y de volumen para `getattrlist`. Devuelve `None` si no cabe en `out`.
pub fn pack_volumen(out: &mut [u8], common: u32, vol: u32, m: &AttrVolumenMeta<'_>) -> Option<usize> {
    let mut n = 4usize;
    let mut refs: [(usize, &[u8]); 8] = [(0, b""); 8];
    let mut nrefs = 0usize;

    if (common & A_CMN_RETURNED) != 0 {
        for &w in &[common, vol, 0u32, 0u32, 0u32] {
            push_u32(out, &mut n, w);
        }
    }
    if (common & A_CMN_DEVID) != 0 {
        push_u32(out, &mut n, m.guest_dev);
    }
    if (common & A_CMN_FSID) != 0 {
        push_u32(out, &mut n, m.guest_dev);
        push_u32(out, &mut n, 0x18);
    }
    if (common & A_CMN_OBJTYPE) != 0 {
        let vt = match m.mode & 0o17_0000 {
            0o04_0000 => 2,
            0o12_0000 => 5,
            _ => 1,
        };
        push_u32(out, &mut n, vt);
    }
    if (common & A_CMN_OBJID) != 0 {
        push_u32(out, &mut n, m.ino as u32);
        push_u32(out, &mut n, 0);
    }
    if (common & A_CMN_PAROBJID) != 0 {
        push_u32(out, &mut n, m.par_ino as u32);
        push_u32(out, &mut n, 0);
    }
    if (common & A_CMN_SCRIPT) != 0 {
        push_u32(out, &mut n, 0);
    }
    if (common & A_CMN_OWNERID) != 0 {
        push_u32(out, &mut n, m.uid_guest);
    }
    if (common & A_CMN_GRPID) != 0 {
        push_u32(out, &mut n, m.gid_guest);
    }
    if (common & A_CMN_ACCESSMASK) != 0 {
        push_u32(out, &mut n, m.mode & 0o7777);
    }
    if (common & A_CMN_FLAGS) != 0 {
        push_u32(out, &mut n, m.flags_obj);
    }
    if (common & A_CMN_FULLPATH) != 0 {
        refs[nrefs] = (n, m.fullpath);
        nrefs += 1;
        n += 8;
    }

    let bs = if m.bsize != 0 { m.bsize } else { 4096 };
    if (vol & 0x1) != 0 {
        push_u32(out, &mut n, 0x1c);
    }
    if (vol & 0x2) != 0 {
        push_u32(out, &mut n, 0x4244);
    }
    if (vol & 0x4) != 0 {
        push_u64(out, &mut n, m.blocks.wrapping_mul(bs));
    }
    if (vol & 0x8) != 0 {
        push_u64(out, &mut n, m.bfree.wrapping_mul(bs));
    }
    if (vol & 0x10) != 0 {
        push_u64(out, &mut n, m.bavail.wrapping_mul(bs));
    }
    if (vol & 0x20) != 0 {
        push_u64(out, &mut n, bs);
    }
    if (vol & 0x40) != 0 {
        push_u64(out, &mut n, bs);
    }
    if (vol & 0x80) != 0 {
        push_u32(out, &mut n, bs as u32);
    }
    if (vol & 0x100) != 0 {
        push_u32(out, &mut n, m.files.wrapping_sub(m.ffree) as u32);
    }
    if (vol & 0x200) != 0 {
        push_u32(out, &mut n, m.files.wrapping_sub(m.ffree) as u32);
    }
    if (vol & 0x400) != 0 {
        push_u32(out, &mut n, 0);
    }
    if (vol & 0x800) != 0 {
        push_u32(out, &mut n, m.files as u32);
    }
    if (vol & 0x1000) != 0 {
        refs[nrefs] = (n, m.mnt_on);
        nrefs += 1;
        n += 8;
    }
    if (vol & 0x2000) != 0 {
        refs[nrefs] = (n, m.vol_name);
        nrefs += 1;
        n += 8;
    }
    if (vol & 0x4000) != 0 {
        push_u32(out, &mut n, m.mnt_flags);
    }
    if (vol & 0x8000) != 0 {
        refs[nrefs] = (n, m.mnt_from);
        nrefs += 1;
        n += 8;
    }
    if (vol & 0x1_0000) != 0 {
        push_u64(out, &mut n, 0);
    }
    if (vol & ATTR_VOL_CAPABILITIES) != 0 {
        let caps: [u32; 8] = [
            0x1 | 0x2 | 0x4 | 0x40 | 0x80 | 0x200 | 0x400 | 0x800 | 0x2000 | 0x4000 | 0x2_0000,
            0x2 | 0x10 | 0x20 | 0x40 | 0x100 | 0x200 | 0x400 | 0x800 | 0x4000 | 0x1_0000,
            0,
            0,
            0x03ff_ffff,
            0x000f_ffff,
            0,
            0,
        ];
        for &w in &caps {
            push_u32(out, &mut n, w);
        }
    }
    if (vol & ATTR_VOL_UUID) != 0 {
        let mut uuid: [u8; 16] = [
            0xB0, 0x07, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            m.vol_uuid_last_byte,
        ];
        out[n..n + 16].copy_from_slice(&uuid);
        let _ = &mut uuid;
        n += 16;
    }
    if (vol & 0x8_0000) != 0 {
        push_u32(out, &mut n, 0);
    }
    if (vol & 0x10_0000) != 0 {
        refs[nrefs] = (n, m.mnt_type);
        nrefs += 1;
        n += 8;
    }
    if (vol & 0x20_0000) != 0 {
        push_u32(out, &mut n, 0);
    }
    if (vol & 0x40_0000) != 0 {
        push_u32(out, &mut n, 0);
    }
    if (vol & 0x80_0000) != 0 {
        push_u64(out, &mut n, m.blocks.wrapping_sub(m.bfree).wrapping_mul(bs));
    }
    if (vol & 0x1000_0000) != 0 {
        push_u64(out, &mut n, 0);
    }
    if (vol & 0x2000_0000) != 0 {
        push_u64(out, &mut n, 0);
    }
    if (vol & 0x4000_0000) != 0 {
        let va: [u32; 10] = [
            0xffff_ffff,
            0xf0ff_ffff,
            0xffff_ffff,
            0xffff_ffff,
            0xffff_ffff,
            0xffff_ffff,
            0xf0ff_ffff,
            0xffff_ffff,
            0xffff_ffff,
            0xffff_ffff,
        ];
        for &w in &va {
            push_u32(out, &mut n, w);
        }
    }
    for &(pos, s) in &refs[..nrefs] {
        if !push_ref_str(out, &mut n, pos, s) {
            return None;
        }
    }
    out[0..4].copy_from_slice(&(n as u32).to_ne_bytes());
    Some(n)
}

/// Decodifica una entrada de fixup encadenado de `map_with_linking_np` (`DYLD_CHAINED_PTR_64[_OFFSET]`).
/// Devuelve `Some((valor_resuelto, paso_siguiente_palabras_4b))` o `None` si el ordinal excede `binds`.
pub fn mwl_resolver_entrada(
    raw: u64,
    fmt: u16,
    binds: &[u64],
    slide: u64,
    image_address: u64,
) -> Option<(u64, u64)> {
    let next = (raw >> 51) & 0xfff;
    let nv = if (raw >> 63) != 0 {
        let ord = (raw & 0x00ff_ffff) as usize;
        let add = (raw >> 24) & 0xff;
        binds.get(ord)?.wrapping_add(add)
    } else {
        let target = raw & 0x000f_ffff_ffff;
        let high8 = (raw >> 36) & 0xff;
        let base = if fmt == 6 {
            image_address.wrapping_add(target)
        } else {
            target.wrapping_add(slide)
        };
        base | (high8 << 56)
    };
    Some((nv, next))
}

/// Selector `AMFI_SYSCALL_CHECK_DYLD_POLICY_SELF` de `__mac_syscall("AMFI", 90, arg)`.
pub const AMFI_SYSCALL_CHECK_DYLD_POLICY_SELF: i32 = 90;

/// Bits de salida de `amfi_check_dyld_policy_self` (`dyld4::SyscallDelegate::amfiFlags`).
pub const AMFI_DYLD_OUTPUT_ALLOW_AT_PATH: u64 = 1 << 0;
pub const AMFI_DYLD_OUTPUT_ALLOW_PATH_VARS: u64 = 1 << 1;
pub const AMFI_DYLD_OUTPUT_ALLOW_CUSTOM_SHARED_CACHE: u64 = 1 << 2;
pub const AMFI_DYLD_OUTPUT_ALLOW_FALLBACK_PATHS: u64 = 1 << 3;
pub const AMFI_DYLD_OUTPUT_ALLOW_PRINT_VARS: u64 = 1 << 4;
pub const AMFI_DYLD_OUTPUT_ALLOW_FAILED_LIBRARY_INSERTION: u64 = 1 << 5;
pub const AMFI_DYLD_OUTPUT_ALLOW_LIBRARY_INTERPOSING: u64 = 1 << 6;
pub const AMFI_DYLD_OUTPUT_ALLOW_EMBEDDED_VARS: u64 = 1 << 7;
pub const AMFI_DYLD_INPUT_PROC_HAS_RESTRICT_SEG: u64 = 1 << 1;

/// Calcula la máscara de salida de `AMFI_SYSCALL_CHECK_DYLD_POLICY_SELF` (90).
/// Sin esto, `dyld` conserva su centinela `0xAAAAAAAAAAAAAAAA` (bit 0 = 0) y rechaza
/// `@executable_path`/`@loader_path`/`@rpath` en herramientas como `python3`, `ld` y `libtool`.
#[must_use]
pub const fn amfi_dyld_policy_flags(in_flags: u64) -> u64 {
    if (in_flags & AMFI_DYLD_INPUT_PROC_HAS_RESTRICT_SEG) != 0 {
        AMFI_DYLD_OUTPUT_ALLOW_AT_PATH | AMFI_DYLD_OUTPUT_ALLOW_FALLBACK_PATHS
    } else {
        AMFI_DYLD_OUTPUT_ALLOW_AT_PATH
            | AMFI_DYLD_OUTPUT_ALLOW_PATH_VARS
            | AMFI_DYLD_OUTPUT_ALLOW_CUSTOM_SHARED_CACHE
            | AMFI_DYLD_OUTPUT_ALLOW_FALLBACK_PATHS
            | AMFI_DYLD_OUTPUT_ALLOW_PRINT_VARS
            | AMFI_DYLD_OUTPUT_ALLOW_FAILED_LIBRARY_INSERTION
            | AMFI_DYLD_OUTPUT_ALLOW_LIBRARY_INTERPOSING
            | AMFI_DYLD_OUTPUT_ALLOW_EMBEDDED_VARS
    }
}

/// Decodifica `struct fstore` de Darwin (`F_PREALLOCATE = 42`, 32 bytes en x86_64):
/// `{ fst_flags: u32, fst_posmode: i32, fst_offset: i64, fst_length: i64, fst_bytesalloc: i64 }`.
/// Devuelve `Some((inicio, longitud))` para `fallocate(FALLOC_FL_KEEP_SIZE)` o `None` si los
/// parámetros son inválidos (`fst_length < 0` o desplazamiento negativo).
#[must_use]
pub fn decodificar_fstore(raw: &[u8; 32], eof: i64) -> Option<(i64, i64)> {
    const F_PEOFPOSMODE: i32 = 3;
    let posmode = i32::from_ne_bytes([raw[4], raw[5], raw[6], raw[7]]);
    let offset = i64::from_ne_bytes([raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15]]);
    let length = i64::from_ne_bytes([raw[16], raw[17], raw[18], raw[19], raw[20], raw[21], raw[22], raw[23]]);
    if length < 0 {
        return None;
    }
    let base = if posmode == F_PEOFPOSMODE { eof.max(0) } else { 0 };
    let start = base.checked_add(offset)?;
    if start < 0 {
        return None;
    }
    Some((start, length))
}

/// Devuelve el índice de volumen del sistema (`0 = Data`, `1 = Preboot`) si la ruta del anfitrión
/// `hp` pertenece a `<root>/System/Volumes/{Data,Preboot}`.
#[must_use]
pub fn indice_sysvol_en_host(hp: &[u8], root: &[u8]) -> Option<usize> {
    if root.is_empty() || !hp.starts_with(root) {
        return None;
    }
    let rel = &hp[root.len()..];
    if !rel.is_empty() && !rel.starts_with(b"/") {
        return None;
    }
    for (k, pref) in [b"/System/Volumes/Data".as_slice(), b"/System/Volumes/Preboot".as_slice()]
        .into_iter()
        .enumerate()
    {
        if rel == pref || (rel.starts_with(pref) && rel.get(pref.len()) == Some(&b'/')) {
            return Some(k);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispositivos_alias_metal_y_discos() {
        assert_eq!(darwin_dev_calc(136, 3), (16 << 24) | 3);
        assert_eq!(darwin_dev_calc(137, 2), (16 << 24) | 258);
        assert_eq!(darwin_dev_calc(1, 3), (1 << 24) | 3);
        assert_eq!(linux_major(linux_makedev(1, 5)), 1);
        assert_eq!(linux_minor(linux_makedev(1, 5)), 5);

        assert!(es_host_passthrough(b"/dev"));
        assert!(es_host_passthrough(b"/dev/null"));
        assert!(!es_host_passthrough(b"/dev2"));

        assert_eq!(parsear_dev_ttys(b"/dev/ttys003"), Some(3));
        assert_eq!(parsear_dev_ttys(b"/dev/ttys0x"), None);
        assert_eq!(parsear_dev_ttys(b"/dev/null"), None);
        assert!(es_dev_bpf(b"/dev/bpf"));
        assert!(es_dev_bpf(b"/dev/bpf0"));
        assert!(es_dev_bpf(b"/dev/bpf12"));
        assert!(!es_dev_bpf(b"/dev/bpf0a"));

        assert_eq!(emu_disk_node(b"/dev/disk1s1"), Some((3, false)));
        assert_eq!(emu_disk_node(b"/dev/rdisk1s3"), Some((5, true)));
        assert_eq!(emu_disk_node(b"/dev/disk2"), Some((6, false)));
        assert_eq!(emu_disk_node(b"/dev/rdisk2s1"), Some((7, true)));
        assert_eq!(emu_disk_node(b"/dev/disk9"), None);
        assert_eq!(parsear_linux_root_mode(None), LinuxRootMode::Ro);
        assert_eq!(parsear_linux_root_mode(Some(b"ro")), LinuxRootMode::Ro);
        assert_eq!(parsear_linux_root_mode(Some(b"rw")), LinuxRootMode::Rw);
        assert_eq!(parsear_linux_root_mode(Some(b"0")), LinuxRootMode::Off);
        assert_eq!(parsear_linux_root_mode(Some(b"off")), LinuxRootMode::Off);
        assert_eq!(sufijo_linux_invitado(b"/Volumes/Linux"), Some(&b"/"[..]));
        assert_eq!(sufijo_linux_invitado(b"/volumes/linux/etc/os-release"), Some(&b"/etc/os-release"[..]));
        assert_eq!(sufijo_linux_invitado(b"/Volumes/LinuxExtra"), None);

        assert_eq!(
            sufijo_metal_invitado(b"/system/library/extensions/tahoemetal.bundle/Contents/Info.plist"),
            Some(b"/Contents/Info.plist".as_slice())
        );
        assert_eq!(sufijo_metal_invitado(b"/System/Library/Extensions/TahoeMetal.bundle2"), None);
        assert_eq!(
            sufijo_metal_anfitrion(b"/opt/m/TahoeMetal.bundle/a", b"/opt/m"),
            Some(b"/a".as_slice())
        );
    }

    #[test]
    fn firmlinks_mountinfo_xattr_y_dirent() {
        let mut fl = FirmlinkTabla::vacia();
        fl.cargar_bytes(b"/Library\tLibrary\n/Users\tUsers\n/System/Library/Caches\tSystem/Library/Caches\n");
        assert!(fl.es_firmlink_invitado(b"/Library/"));
        assert!(fl.es_firmlink_invitado(b"/Users"));
        assert!(!fl.es_firmlink_invitado(b"/Library/Keychains"));

        let mut out = [0u8; 128];
        let n = fl.canonizar(b"/System/Volumes/Data/Library/Keychains/System.keychain", &mut out).unwrap();
        assert_eq!(&out[..n], b"/Library/Keychains/System.keychain");

        let mut h = [0u8; 128];
        let line = b"42 1 0:44 / /mnt/mac\\040base/System/Volumes/Data rw - tmpfs tmpfs rw\n";
        let hn = parsear_linea_mountinfo_tmpfs(line, b"/mnt/mac base", &mut h).unwrap();
        assert_eq!(&h[..hn], b"/mnt/mac base/System/Volumes/Data");

        let mut xout = [0u8; 64];
        let xn = filtrar_listxattr(b"user.com.apple.a\0user.tahoe.flags\0security.x\0user.b\0", &mut xout);
        assert_eq!(&xout[..xn], b"com.apple.a\0b\0");

        let mut d = [0u8; 64];
        let dn = codificar_dirent_darwin(1234, 99, 8, b"hola", &mut d).unwrap();
        assert_eq!(dn, 32); // (21 + 4 + 1 + 7) & !7 = 32
        assert_eq!(u16::from_ne_bytes([d[16], d[17]]), 32);
        assert_eq!(u16::from_ne_bytes([d[18], d[19]]), 4);
        assert_eq!(d[20], 8);
        assert_eq!(&d[21..26], b"hola\0");
    }

    #[test]
    fn getattrlist_pack_y_mwl_fixups() {
        let meta = AttrObjetoMeta {
            guest_dev: 0x0100_0003,
            mode: 0o10_0644,
            ino: 77,
            par_ino: 42,
            nlink: 1,
            uid_guest: 0,
            gid_guest: 0,
            uid_raw: 1000,
            euid_host: 1000,
            size: 1234,
            blocks: 8,
            blksize: 4096,
            rdev: 0,
            atime: (1, 2),
            mtime: (3, 4),
            ctime: (5, 6),
            name: b"test.txt",
            fullpath: b"/tmp/test.txt",
            nofirm_path: b"/System/Volumes/Data/tmp/test.txt",
            is_mountpoint: false,
        };
        let mut buf = [0u8; 512];
        let len = pack_entry(
            &mut buf,
            A_CMN_RETURNED | A_CMN_NAME | A_CMN_OBJTYPE,
            A_DIR_LINKCOUNT,
            A_FILE_DATALENGTH,
            0,
            &meta,
            false,
        );
        assert_eq!(u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize, len);
        // returned_attrs: common incluye RETURNED|NAME|OBJTYPE, dir=0 (es archivo), file=DATALENGTH
        assert_eq!(
            u32::from_ne_bytes([buf[4], buf[5], buf[6], buf[7]]),
            A_CMN_RETURNED | A_CMN_NAME | A_CMN_OBJTYPE
        );
        assert_eq!(u32::from_ne_bytes([buf[12], buf[13], buf[14], buf[15]]), 0);
        assert_eq!(u32::from_ne_bytes([buf[16], buf[17], buf[18], buf[19]]), A_FILE_DATALENGTH);

        // CarbonCore GetPathVolFSAttributes: incluye SCRIPT, BKUPTIME, FILEID, PARENTID y CMNEXT_LINKID (0x10).
        let mut cbuf = [0u8; 512];
        let clen = pack_entry(
            &mut cbuf,
            A_CMN_NAME | A_CMN_OBJPERMANENTID | A_CMN_PAROBJID | A_CMN_SCRIPT | A_CMN_BKUPTIME | A_CMN_FILEID | A_CMN_PARENTID,
            0,
            0,
            0x10,
            &meta,
            false,
        );
        assert!(clen > 64);
        // layout: len(4) + name_ref(8) + objpermid(8) + parobjid(8) + script(4) + bkuptime(16) + fileid(8) + parentid(8) + linkid(8)
        // offsets: 0..4, 4..12, 12..20, 20..28, 28..32, 32..48, 48..56, 56..64, 64..72
        assert_eq!(u64::from_ne_bytes(cbuf[48..56].try_into().unwrap()), 77);
        assert_eq!(u64::from_ne_bytes(cbuf[56..64].try_into().unwrap()), 42);
        assert_eq!(u64::from_ne_bytes(cbuf[64..72].try_into().unwrap()), 77);
        assert_eq!(&cbuf[72..81], b"test.txt\0");

        // En getattrlistbulk sin FSOPT_PACK_INVAL_ATTRS (`pack_inval = false`), un directorio no debe
        // emitir relleno para atributos de archivo antes de CMNEXT_LINKID (evita desplazar `linkID64`).
        let mut dmeta = meta;
        dmeta.mode = 0o04_0755;
        dmeta.ino = 0x41ebe;
        dmeta.name = b"AppleScript.component";
        let mut dbuf = [0u8; 512];
        let _dlen = pack_entry(
            &mut dbuf,
            A_CMN_RETURNED | A_CMN_OBJTYPE,
            A_DIR_MOUNTSTATUS,
            A_FILE_LINKCOUNT,
            0x10,
            &dmeta,
            false,
        );
        // layout: len(4) + returned(20) + objtype(4) + mountstatus(4) + linkid(8) => linkid en 32..40
        assert_eq!(u32::from_ne_bytes(dbuf[16..20].try_into().unwrap()), 0);
        assert_eq!(u64::from_ne_bytes(dbuf[32..40].try_into().unwrap()), 0x41ebe);

        let binds = [0x1000_0000u64, 0x2000_0000];
        let raw_bind = (1u64 << 63) | (3u64 << 51) | (0x10u64 << 24) | 1u64;
        assert_eq!(mwl_resolver_entrada(raw_bind, 6, &binds, 0, 0x4000), Some((0x2000_0010, 3)));
        let raw_bad_ord = (1u64 << 63) | 99u64;
        assert_eq!(mwl_resolver_entrada(raw_bad_ord, 6, &binds, 0, 0x4000), None);
        let raw_rebase = (2u64 << 51) | (0xabu64 << 36) | 0x1234u64;
        assert_eq!(
            mwl_resolver_entrada(raw_rebase, 6, &binds, 0x100, 0x5000_0000),
            Some(((0xabu64 << 56) | 0x5000_1234, 2))
        );
    }

    #[test]
    fn amfi_dyld_policy_permite_at_path() {
        let normal = amfi_dyld_policy_flags(0);
        assert_eq!(normal, 0x00ff);
        assert_ne!(normal & AMFI_DYLD_OUTPUT_ALLOW_AT_PATH, 0);
        assert_ne!(normal & AMFI_DYLD_OUTPUT_ALLOW_PATH_VARS, 0);

        let restricted = amfi_dyld_policy_flags(AMFI_DYLD_INPUT_PROC_HAS_RESTRICT_SEG);
        assert_ne!(restricted & AMFI_DYLD_OUTPUT_ALLOW_AT_PATH, 0);
        assert_eq!(restricted & AMFI_DYLD_OUTPUT_ALLOW_PATH_VARS, 0);

        let r = b"/content/macos26";
        assert_eq!(indice_sysvol_en_host(b"/content/macos26/System/Volumes/Data", r), Some(0));
        assert_eq!(indice_sysvol_en_host(b"/content/macos26/System/Volumes/Data/Library/foo", r), Some(0));
        assert_eq!(indice_sysvol_en_host(b"/content/macos26/System/Volumes/Preboot/Cryptexes", r), Some(1));
        assert_eq!(indice_sysvol_en_host(b"/content/macos26/System/Volumes/DataExtra", r), None);
        assert_eq!(indice_sysvol_en_host(b"/content/macos26/usr/bin/clang", r), None);
        assert_eq!(indice_sysvol_en_host(b"/etc/hosts", r), None);
    }

    #[test]
    fn fstore_preallocate_decodifica_peof_y_vol() {
        let mut raw = [0u8; 32];
        // F_PEOFPOSMODE = 3, offset = 0, length = 4096
        raw[0..4].copy_from_slice(&4u32.to_ne_bytes());
        raw[4..8].copy_from_slice(&3i32.to_ne_bytes());
        raw[8..16].copy_from_slice(&0i64.to_ne_bytes());
        raw[16..24].copy_from_slice(&4096i64.to_ne_bytes());
        assert_eq!(decodificar_fstore(&raw, 1024), Some((1024, 4096)));

        // F_VOLPOSMODE = 4, offset = 512, length = 8192
        raw[4..8].copy_from_slice(&4i32.to_ne_bytes());
        raw[8..16].copy_from_slice(&512i64.to_ne_bytes());
        raw[16..24].copy_from_slice(&8192i64.to_ne_bytes());
        assert_eq!(decodificar_fstore(&raw, 9999), Some((512, 8192)));

        // Longitud negativa o inicio negativo => None
        raw[16..24].copy_from_slice(&(-1i64).to_ne_bytes());
        assert_eq!(decodificar_fstore(&raw, 0), None);
    }
}
