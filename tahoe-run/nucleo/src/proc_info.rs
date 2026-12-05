//! Lógica pura de `proc_info` / `libproc` (serialización ABI XNU x86_64 y análisis de `/proc`).
//!
//! Módulo `#![forbid(unsafe_code)]` compatible con `no_std`: opera únicamente sobre slices y
//! búferes fijos, sin asignación dinámica. La lectura real de `/proc/<pid>` y el despacho de la
//! syscall BSD 336 (`proc_info`) viven en [`super::proc_info_ffi`] y [`super::main_ffi`].
#![forbid(unsafe_code)]

// =========================================================================
// Constantes ABI de XNU (`bsd/sys/proc_info.h`, `sys/vnode.h`, `sys/socket.h`)
// =========================================================================

pub const PROC_INFO_CALL_LISTPIDS: i32 = 1;
pub const PROC_INFO_CALL_PIDINFO: i32 = 2;
pub const PROC_INFO_CALL_PIDFDINFO: i32 = 3;
pub const PROC_INFO_CALL_PIDFILEPORTINFO: i32 = 6;

// Flavors de `PROC_INFO_CALL_PIDINFO`
pub const PROC_PIDLISTFDS: i32 = 1;
pub const PROC_PIDTASKALLINFO: i32 = 2;
pub const PROC_PIDTBSDINFO: i32 = 3;
pub const PROC_PIDTASKINFO: i32 = 4;
pub const PROC_PIDLISTTHREADS: i32 = 6;
pub const PROC_PIDREGIONPATHINFO: i32 = 8;
pub const PROC_PIDVNODEPATHINFO: i32 = 9;
pub const PROC_PIDTHREADPATHINFO: i32 = 10;
pub const PROC_PIDPATHINFO: i32 = 11;
pub const PROC_PIDT_SHORTBSDINFO: i32 = 13;
pub const PROC_PIDLISTFILEPORTS: i32 = 14;
pub const PROC_PIDUNIQIDENTIFIERINFO: i32 = 17;
pub const PROC_PIDT_BSDINFOWITHUNIQID: i32 = 18;
pub const PROC_PIDREGIONPATHINFO2: i32 = 22;
pub const PROC_PIDREGIONPATHINFO3: i32 = 25;

// Flavors de `PROC_INFO_CALL_PIDFDINFO`
pub const PROC_PIDFDVNODEINFO: i32 = 1;
pub const PROC_PIDFDVNODEPATHINFO: i32 = 2;
pub const PROC_PIDFDSOCKETINFO: i32 = 3;
pub const PROC_PIDFDPSEMINFO: i32 = 4;
pub const PROC_PIDFDPSHMINFO: i32 = 5;
pub const PROC_PIDFDPIPEINFO: i32 = 6;
pub const PROC_PIDFDKQUEUEINFO: i32 = 7;
pub const PROC_PIDFDCHANNELINFO: i32 = 10;

// Tipos de descriptor (`PROX_FDTYPE_*`)
pub const PROX_FDTYPE_VNODE: u32 = 1;
pub const PROX_FDTYPE_SOCKET: u32 = 2;
pub const PROX_FDTYPE_PSHM: u32 = 3;
pub const PROX_FDTYPE_PSEM: u32 = 4;
pub const PROX_FDTYPE_KQUEUE: u32 = 5;
pub const PROX_FDTYPE_PIPE: u32 = 6;
pub const PROX_FDTYPE_FSEVENTS: u32 = 7;

// Tamaños ABI exactos en XNU x86_64 (verificados contra `lsof` de macOS 26.7.3)
pub const SZ_PROC_BSDINFO: usize = 136;
pub const SZ_PROC_TASKINFO: usize = 96;
pub const SZ_PROC_TASKALLINFO: usize = 232; // 0xe8
pub const SZ_PROC_FILEINFO: usize = 24; // 0x18
pub const SZ_VINFO_STAT: usize = 136; // 0x88
pub const SZ_VNODE_INFO: usize = 152; // 0x98
pub const SZ_VNODE_INFO_PATH: usize = 1176; // 0x498
pub const SZ_PROC_VNODEPATHINFO: usize = 2352; // 0x930
pub const SZ_PROC_THREADINFO: usize = 112; // 0x70
pub const SZ_PROC_THREADWITHPATHINFO: usize = 1288; // 0x508
pub const SZ_PROC_REGIONINFO: usize = 96; // 0x60
pub const SZ_PROC_REGIONWITHPATHINFO: usize = 1272; // 0x4f8
pub const SZ_VNODE_FDINFO: usize = 176; // 0xb0
pub const SZ_VNODE_FDINFOWITHPATH: usize = 1200; // 0x4b0
pub const SZ_PIPE_FDINFO: usize = 184; // 0xb8
pub const SZ_KQUEUE_FDINFO: usize = 168; // 0xa8
pub const SZ_PSEM_FDINFO: usize = 1184; // 0x4a0
pub const SZ_PSHM_FDINFO: usize = 1192; // 0x4a8
pub const SZ_SOCKET_FDINFO: usize = 792; // 0x318
pub const SZ_CHANNEL_FDINFO: usize = 56; // 0x38

// Banderas `fi_status` (`PROC_FP_*`)
pub const PROC_FP_SHARED: u32 = 0x1;
pub const PROC_FP_CLEXEC: u32 = 0x2;

// Tipos de vnode XNU (`enum vtype`)
pub const VREG: i32 = 1;
pub const VDIR: i32 = 2;
pub const VBLK: i32 = 3;
pub const VCHR: i32 = 4;
pub const VLNK: i32 = 5;
pub const VSOCK: i32 = 6;
pub const VFIFO: i32 = 7;

// Familias y tipos de socket Darwin
pub const AF_UNIX_DARWIN: i32 = 1;
pub const AF_INET_DARWIN: i32 = 2;
pub const AF_INET6_DARWIN: i32 = 30;
pub const SOCK_STREAM_DARWIN: i32 = 1;
pub const SOCK_DGRAM_DARWIN: i32 = 2;
pub const SOCK_RAW_DARWIN: i32 = 3;
pub const IPPROTO_TCP_DARWIN: i32 = 6;
pub const IPPROTO_UDP_DARWIN: i32 = 17;

// `soi_kind` (`SOCKINFO_*`)
pub const SOCKINFO_GENERIC: i32 = 0;
pub const SOCKINFO_IN: i32 = 1;
pub const SOCKINFO_TCP: i32 = 2;
pub const SOCKINFO_UN: i32 = 3;

// `insi_vflag`
pub const INI_IPV4: u8 = 0x1;
pub const INI_IPV6: u8 = 0x2;

// Estados TCP XNU (`TSI_S_*`)
pub const TSI_S_CLOSED: i32 = 0;
pub const TSI_S_LISTEN: i32 = 1;
pub const TSI_S_SYN_SENT: i32 = 2;
pub const TSI_S_SYN_RECEIVED: i32 = 3;
pub const TSI_S_ESTABLISHED: i32 = 4;
pub const TSI_S_CLOSE_WAIT: i32 = 5;
pub const TSI_S_FIN_WAIT_1: i32 = 6;
pub const TSI_S_CLOSING: i32 = 7;
pub const TSI_S_LAST_ACK: i32 = 8;
pub const TSI_S_FIN_WAIT_2: i32 = 9;
pub const TSI_S_TIME_WAIT: i32 = 10;

// =========================================================================
// Estructuras de datos intermedias (sin `unsafe` ni dependencias del SO)
// =========================================================================

/// Resultado completo del análisis de `/proc/<pid>/stat`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcStatCompleto {
    pub comm: [u8; 16],
    pub comm_len: usize,
    pub status_darwin: i32,
    pub ppid: i32,
    pub pgid: i32,
    pub tty_nr: u32,
    pub utime_ticks: u64,
    pub stime_ticks: u64,
    pub priority: i32,
    pub num_threads: i32,
    pub start_ticks: u64,
    pub vsize: u64,
    pub rss_pages: u64,
}

/// Métricas de tarea para `struct proc_taskinfo` (96 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskMetrics {
    pub virtual_size: u64,
    pub resident_size: u64,
    pub total_user_ns: u64,
    pub total_system_ns: u64,
    pub policy: i32,
    pub threadnum: i32,
    pub numrunning: i32,
    pub priority: i32,
}

/// Espejo lógico de `struct vinfo_stat` (136 bytes en XNU).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VinfoStat {
    pub dev: u32,
    pub mode: u16,
    pub nlink: u16,
    pub ino: u64,
    pub uid: u32,
    pub gid: u32,
    pub atime: i64,
    pub atimensec: i64,
    pub mtime: i64,
    pub mtimensec: i64,
    pub ctime: i64,
    pub ctimensec: i64,
    pub birthtime: i64,
    pub birthtimensec: i64,
    pub size: i64,
    pub blocks: i64,
    pub blksize: i32,
    pub flags: u32,
    pub gen: u32,
    pub rdev: u32,
}

/// Cabecera común `struct proc_fileinfo` (24 bytes en XNU).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FileInfo {
    pub openflags: u32,
    pub status: u32,
    pub offset: i64,
    pub ftype: i32,
    pub guardflags: u32,
}

/// Metadatos de un descriptor obtenidos de `/proc/<pid>/fdinfo/<fd>`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FdInfoParsed {
    pub pos: i64,
    pub flags_linux: u32,
    pub ino: u64,
    pub epoll_tfds: u64,
}

/// Clasificación del enlace simbólico `/proc/<pid>/fd/<fd>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FdTarget<'a> {
    Socket(u64),
    Pipe(u64),
    Kqueue,
    Memfd(&'a [u8]),
    AnonInode(&'a [u8]),
    Path { path: &'a [u8], deleted: bool },
}

/// Región parseada desde `/proc/<pid>/maps`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapRegion<'a> {
    pub start: u64,
    pub end: u64,
    pub prot: u32,
    /// `true` si los permisos de `/proc/<pid>/maps` terminan en `s` (`MAP_SHARED`).
    pub shared: bool,
    pub offset: u64,
    pub inode: u64,
    pub path: &'a [u8],
    pub deleted: bool,
}

/// Información de un socket IPv4/IPv6 extraída de `/proc/net/{tcp,tcp6,udp,udp6}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetSockEntry {
    pub ipv6: bool,
    pub es_tcp: bool,
    pub laddr: [u8; 16],
    pub lport: u16,
    pub faddr: [u8; 16],
    pub fport: u16,
    pub tcp_state_xnu: i32,
    pub tx_queue: u32,
    pub rx_queue: u32,
    pub inode: u64,
}

/// Información de un socket `AF_UNIX` extraída de `/proc/net/unix`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnixSockEntry<'a> {
    pub pcb: u64,
    pub sock_type: i32,
    pub state: u32,
    pub inode: u64,
    pub path: &'a [u8],
}

/// Datos normalizados para serializar `struct socket_fdinfo` (792 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SocketProto {
    Generic,
    Inet {
        ipv6: bool,
        es_tcp: bool,
        laddr: [u8; 16],
        lport: u16,
        faddr: [u8; 16],
        fport: u16,
        tcp_state_xnu: i32,
        rcv_cc: u32,
        snd_cc: u32,
    },
    Unix {
        conn_pcb: u64,
        path: [u8; 104],
        path_len: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SocketDatos {
    pub so_addr: u64,
    pub pcb_addr: u64,
    pub sock_type: i32,
    pub protocol: i32,
    pub family: i32,
    pub proto: SocketProto,
}

// =========================================================================
// Conversiones de estado y banderas (Linux -> XNU)
// =========================================================================

/// Traduce el modo POSIX (`S_IFMT`) al tipo de vnode XNU (`enum vtype`).
pub const fn vtype_desde_mode(mode: u16) -> i32 {
    match mode & 0o17_0000 {
        0o10_0000 => VREG,
        0o04_0000 => VDIR,
        0o06_0000 => VBLK,
        0o02_0000 => VCHR,
        0o12_0000 => VLNK,
        0o14_0000 => VSOCK,
        0o01_0000 => VFIFO,
        _ => 0,
    }
}

/// Traduce las banderas `flags:` de `/proc/<pid>/fdinfo/<fd>` (Linux octal) a `(fi_openflags, fi_status)` XNU.
///
/// En XNU `fi_openflags` guarda `FFLAGS(oflags)` donde los 2 bits bajos son `FREAD=1`, `FWRITE=2`,
/// `FREAD|FWRITE=3` (es decir `(oflags & 3) + 1`), verificados en `lsof` (`process_fileinfo`).
pub const fn linux_fdinfo_flags_a_xnu(linux_flags: u32) -> (u32, u32) {
    let acc = match linux_flags & 3 {
        0 => 1, // O_RDONLY -> FREAD
        1 => 2, // O_WRONLY -> FWRITE
        2 => 3, // O_RDWR   -> FREAD | FWRITE
        _ => 0,
    };
    let mut openflags = acc;
    if linux_flags & 0o4000 != 0 {
        openflags |= 0x0004; // O_NONBLOCK
    }
    if linux_flags & 0o2000 != 0 {
        openflags |= 0x0008; // O_APPEND
    }
    if linux_flags & 0o20000 != 0 {
        openflags |= 0x0040; // O_ASYNC
    }
    if linux_flags & 0o4010000 != 0 {
        openflags |= 0x0080; // O_SYNC
    }
    let mut status = 0u32;
    if linux_flags & 0o2000000 != 0 {
        status |= PROC_FP_CLEXEC;
    }
    (openflags, status)
}

/// Traduce el estado TCP de Linux `/proc/net/tcp{,6}` (`TCP_*`) al `TSI_S_*` de XNU.
pub const fn linux_tcp_state_a_xnu(linux_st: u8) -> i32 {
    match linux_st {
        0x01 => TSI_S_ESTABLISHED,
        0x02 => TSI_S_SYN_SENT,
        0x03 => TSI_S_SYN_RECEIVED,
        0x04 => TSI_S_FIN_WAIT_1,
        0x05 => TSI_S_FIN_WAIT_2,
        0x06 => TSI_S_TIME_WAIT,
        0x07 => TSI_S_CLOSED,
        0x08 => TSI_S_CLOSE_WAIT,
        0x09 => TSI_S_LAST_ACK,
        0x0a => TSI_S_LISTEN,
        0x0b => TSI_S_CLOSING,
        _ => TSI_S_CLOSED,
    }
}

/// Si `host` tiene la forma exacta `/dev/pts/<N>`, escribe `/dev/ttysNNN` en `out` (con NUL) y
/// devuelve la longitud sin NUL.
pub fn formatear_ttys_desde_pts(host: &[u8], out: &mut [u8]) -> Option<usize> {
    let rest = host.strip_prefix(b"/dev/pts/")?;
    if rest.is_empty() || !rest.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut n = 0u32;
    for &b in rest {
        n = n.checked_mul(10)?.checked_add(u32::from(b - b'0'))?;
    }
    let prefix = b"/dev/ttys";
    let mut digits = [0u8; 10];
    let mut k = digits.len();
    let mut v = n;
    loop {
        k -= 1;
        digits[k] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    while digits.len() - k < 3 {
        k -= 1;
        digits[k] = b'0';
    }
    let dlen = digits.len() - k;
    let total = prefix.len() + dlen;
    if total + 1 > out.len() {
        return None;
    }
    out[..prefix.len()].copy_from_slice(prefix);
    out[prefix.len()..total].copy_from_slice(&digits[k..]);
    out[total] = 0;
    Some(total)
}

// =========================================================================
// Serializadores ABI XNU x86_64
// =========================================================================

fn copy_cstr_fixed(dst: &mut [u8], src: &[u8]) {
    dst.fill(0);
    if dst.is_empty() {
        return;
    }
    let len = src
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(src.len())
        .min(dst.len() - 1);
    dst[..len].copy_from_slice(&src[..len]);
}

/// Serializa `struct proc_taskinfo` (96 bytes).
pub fn put_taskinfo(out: &mut [u8; SZ_PROC_TASKINFO], tm: &TaskMetrics) {
    out.fill(0);
    out[0..8].copy_from_slice(&tm.virtual_size.to_le_bytes());
    out[8..16].copy_from_slice(&tm.resident_size.to_le_bytes());
    out[16..24].copy_from_slice(&tm.total_user_ns.to_le_bytes());
    out[24..32].copy_from_slice(&tm.total_system_ns.to_le_bytes());
    out[32..40].copy_from_slice(&tm.total_user_ns.to_le_bytes());
    out[40..48].copy_from_slice(&tm.total_system_ns.to_le_bytes());
    out[48..52].copy_from_slice(&tm.policy.to_le_bytes());
    out[84..88].copy_from_slice(&tm.threadnum.to_le_bytes());
    out[88..92].copy_from_slice(&tm.numrunning.to_le_bytes());
    out[92..96].copy_from_slice(&tm.priority.to_le_bytes());
}

/// Serializa `struct proc_fileinfo` (24 bytes).
pub fn put_proc_fileinfo(out: &mut [u8; SZ_PROC_FILEINFO], fi: &FileInfo) {
    out.fill(0);
    out[0..4].copy_from_slice(&fi.openflags.to_le_bytes());
    out[4..8].copy_from_slice(&fi.status.to_le_bytes());
    out[8..16].copy_from_slice(&fi.offset.to_le_bytes());
    out[16..20].copy_from_slice(&fi.ftype.to_le_bytes());
    out[20..24].copy_from_slice(&fi.guardflags.to_le_bytes());
}

/// Serializa `struct vinfo_stat` (136 bytes).
pub fn put_vinfo_stat(out: &mut [u8; SZ_VINFO_STAT], st: &VinfoStat) {
    out.fill(0);
    out[0..4].copy_from_slice(&st.dev.to_le_bytes());
    out[4..6].copy_from_slice(&st.mode.to_le_bytes());
    out[6..8].copy_from_slice(&st.nlink.to_le_bytes());
    out[8..16].copy_from_slice(&st.ino.to_le_bytes());
    out[16..20].copy_from_slice(&st.uid.to_le_bytes());
    out[20..24].copy_from_slice(&st.gid.to_le_bytes());
    out[24..32].copy_from_slice(&st.atime.to_le_bytes());
    out[32..40].copy_from_slice(&st.atimensec.to_le_bytes());
    out[40..48].copy_from_slice(&st.mtime.to_le_bytes());
    out[48..56].copy_from_slice(&st.mtimensec.to_le_bytes());
    out[56..64].copy_from_slice(&st.ctime.to_le_bytes());
    out[64..72].copy_from_slice(&st.ctimensec.to_le_bytes());
    out[72..80].copy_from_slice(&st.birthtime.to_le_bytes());
    out[80..88].copy_from_slice(&st.birthtimensec.to_le_bytes());
    out[88..96].copy_from_slice(&st.size.to_le_bytes());
    out[96..104].copy_from_slice(&st.blocks.to_le_bytes());
    out[104..108].copy_from_slice(&st.blksize.to_le_bytes());
    out[108..112].copy_from_slice(&st.flags.to_le_bytes());
    out[112..116].copy_from_slice(&st.gen.to_le_bytes());
    out[116..120].copy_from_slice(&st.rdev.to_le_bytes());
}

/// Serializa `struct vnode_info` (152 bytes).
pub fn put_vnode_info(out: &mut [u8; SZ_VNODE_INFO], st: &VinfoStat, fsid: [i32; 2]) {
    out.fill(0);
    let mut vs = [0u8; SZ_VINFO_STAT];
    put_vinfo_stat(&mut vs, st);
    out[0..136].copy_from_slice(&vs);
    out[136..140].copy_from_slice(&vtype_desde_mode(st.mode).to_le_bytes());
    out[144..148].copy_from_slice(&fsid[0].to_le_bytes());
    out[148..152].copy_from_slice(&fsid[1].to_le_bytes());
}

/// Serializa `struct vnode_info_path` (1176 bytes).
pub fn put_vnode_info_path(
    out: &mut [u8; SZ_VNODE_INFO_PATH],
    st: &VinfoStat,
    fsid: [i32; 2],
    path: &[u8],
) {
    out.fill(0);
    let mut vi = [0u8; SZ_VNODE_INFO];
    put_vnode_info(&mut vi, st, fsid);
    out[0..152].copy_from_slice(&vi);
    copy_cstr_fixed(&mut out[152..1176], path);
}

/// Serializa `struct vnode_fdinfo` (176 bytes).
pub fn put_vnode_fdinfo(
    out: &mut [u8; SZ_VNODE_FDINFO],
    fi: &FileInfo,
    st: &VinfoStat,
    fsid: [i32; 2],
) {
    out.fill(0);
    let mut pfi = [0u8; SZ_PROC_FILEINFO];
    put_proc_fileinfo(&mut pfi, fi);
    out[0..24].copy_from_slice(&pfi);
    let mut vi = [0u8; SZ_VNODE_INFO];
    put_vnode_info(&mut vi, st, fsid);
    out[24..176].copy_from_slice(&vi);
}

/// Serializa `struct vnode_fdinfowithpath` (1200 bytes = `0x4b0`).
pub fn put_vnode_fdinfowithpath(
    out: &mut [u8; SZ_VNODE_FDINFOWITHPATH],
    fi: &FileInfo,
    st: &VinfoStat,
    fsid: [i32; 2],
    path: &[u8],
) {
    out.fill(0);
    let mut pfi = [0u8; SZ_PROC_FILEINFO];
    put_proc_fileinfo(&mut pfi, fi);
    out[0..24].copy_from_slice(&pfi);
    let mut vip = [0u8; SZ_VNODE_INFO_PATH];
    put_vnode_info_path(&mut vip, st, fsid, path);
    out[24..1200].copy_from_slice(&vip);
}

/// Serializa `struct pipe_fdinfo` (184 bytes = `0xb8`).
pub fn put_pipe_fdinfo(
    out: &mut [u8; SZ_PIPE_FDINFO],
    fi: &FileInfo,
    st: &VinfoStat,
    handle: u64,
    peer_handle: u64,
    buf_size: i32,
    cnt: i64,
) {
    out.fill(0);
    let mut pfi = [0u8; SZ_PROC_FILEINFO];
    put_proc_fileinfo(&mut pfi, fi);
    out[0..24].copy_from_slice(&pfi);
    let mut pst = *st;
    pst.size = cnt;
    if pst.blksize <= 0 {
        pst.blksize = buf_size;
    }
    let mut vs = [0u8; SZ_VINFO_STAT];
    put_vinfo_stat(&mut vs, &pst);
    out[24..160].copy_from_slice(&vs);
    // pipe_handle en +0xa0 (160), pipe_peerhandle en +0xa8 (168)
    out[160..168].copy_from_slice(&handle.to_le_bytes());
    out[168..176].copy_from_slice(&peer_handle.to_le_bytes());
}

/// Serializa `struct kqueue_fdinfo` (168 bytes = `0xa8`).
pub fn put_kqueue_fdinfo(
    out: &mut [u8; SZ_KQUEUE_FDINFO],
    fi: &FileInfo,
    st: &VinfoStat,
    count: i64,
    state: u32,
) {
    out.fill(0);
    let mut pfi = [0u8; SZ_PROC_FILEINFO];
    put_proc_fileinfo(&mut pfi, fi);
    out[0..24].copy_from_slice(&pfi);
    let mut kst = *st;
    kst.size = count;
    let mut vs = [0u8; SZ_VINFO_STAT];
    put_vinfo_stat(&mut vs, &kst);
    out[24..160].copy_from_slice(&vs);
    // kq_state en +0xa0 (160)
    out[160..164].copy_from_slice(&state.to_le_bytes());
}

/// Serializa `struct pshm_fdinfo` (1192 bytes = `0x4a8`).
pub fn put_pshm_fdinfo(
    out: &mut [u8; SZ_PSHM_FDINFO],
    fi: &FileInfo,
    st: &VinfoStat,
    maddr: u64,
    name: &[u8],
) {
    out.fill(0);
    let mut pfi = [0u8; SZ_PROC_FILEINFO];
    put_proc_fileinfo(&mut pfi, fi);
    out[0..24].copy_from_slice(&pfi);
    let mut vs = [0u8; SZ_VINFO_STAT];
    put_vinfo_stat(&mut vs, st);
    out[24..160].copy_from_slice(&vs);
    // pshm_maddr en +0xa0 (160), pshm_name[1024] en +0xa8 (168)
    out[160..168].copy_from_slice(&maddr.to_le_bytes());
    copy_cstr_fixed(&mut out[168..1192], name);
}

/// Serializa `struct psem_fdinfo` (1184 bytes = `0x4a0`).
pub fn put_psem_fdinfo(
    out: &mut [u8; SZ_PSEM_FDINFO],
    fi: &FileInfo,
    st: &VinfoStat,
    name: &[u8],
) {
    out.fill(0);
    let mut pfi = [0u8; SZ_PROC_FILEINFO];
    put_proc_fileinfo(&mut pfi, fi);
    out[0..24].copy_from_slice(&pfi);
    let mut vs = [0u8; SZ_VINFO_STAT];
    put_vinfo_stat(&mut vs, st);
    out[24..160].copy_from_slice(&vs);
    // psem_name[1024] en +0xa0 (160)
    copy_cstr_fixed(&mut out[160..1184], name);
}

/// Serializa `struct socket_fdinfo` (792 bytes = `0x318`).
pub fn put_socket_fdinfo(
    out: &mut [u8; SZ_SOCKET_FDINFO],
    fi: &FileInfo,
    st: &VinfoStat,
    sd: &SocketDatos,
) {
    out.fill(0);
    let mut pfi = [0u8; SZ_PROC_FILEINFO];
    put_proc_fileinfo(&mut pfi, fi);
    out[0..24].copy_from_slice(&pfi);
    let mut vs = [0u8; SZ_VINFO_STAT];
    put_vinfo_stat(&mut vs, st);
    out[24..160].copy_from_slice(&vs);
    // socket_info (inicio en +0x18 = 24; tras soi_stat en +0xa0 = 160)
    out[0xa0..0xa8].copy_from_slice(&sd.so_addr.to_le_bytes());
    out[0xa8..0xb0].copy_from_slice(&sd.pcb_addr.to_le_bytes());
    out[0xb0..0xb4].copy_from_slice(&sd.sock_type.to_le_bytes());
    out[0xb4..0xb8].copy_from_slice(&sd.protocol.to_le_bytes());
    out[0xb8..0xbc].copy_from_slice(&sd.family.to_le_bytes());

    match &sd.proto {
        SocketProto::Generic => {
            out[0x100..0x104].copy_from_slice(&SOCKINFO_GENERIC.to_le_bytes());
        }
        SocketProto::Inet {
            ipv6,
            es_tcp,
            laddr,
            lport,
            faddr,
            fport,
            tcp_state_xnu,
            rcv_cc,
            snd_cc,
        } => {
            // soi_rcv.sbi_cc (+0xd0), soi_snd.sbi_cc (+0xe8)
            out[0xd0..0xd4].copy_from_slice(&rcv_cc.to_le_bytes());
            out[0xe8..0xec].copy_from_slice(&snd_cc.to_le_bytes());
            let kind = if *es_tcp { SOCKINFO_TCP } else { SOCKINFO_IN };
            out[0x100..0x104].copy_from_slice(&kind.to_le_bytes());
            // insi_fport (+0x108) e insi_lport (+0x10c): 16 bits bajos en orden de red (big-endian)
            out[0x108..0x10a].copy_from_slice(&fport.to_be_bytes());
            out[0x10c..0x10e].copy_from_slice(&lport.to_be_bytes());
            // insi_vflag (+0x120)
            out[0x120] = if *ipv6 { INI_IPV6 } else { INI_IPV4 };
            if *ipv6 {
                // insi_faddr (+0x128..+0x138), insi_laddr (+0x138..+0x148)
                out[0x128..0x138].copy_from_slice(faddr);
                out[0x138..0x148].copy_from_slice(laddr);
            } else {
                // ina_46.i46a_addr4 al final de cada bloque de 16 bytes (+0x134 y +0x144)
                out[0x134..0x138].copy_from_slice(&faddr[0..4]);
                out[0x144..0x148].copy_from_slice(&laddr[0..4]);
            }
            if *es_tcp {
                // tcpsi_state (+0x158), tcpsi_tp (+0x178)
                out[0x158..0x15c].copy_from_slice(&tcp_state_xnu.to_le_bytes());
                out[0x178..0x180].copy_from_slice(&sd.pcb_addr.to_le_bytes());
            }
        }
        SocketProto::Unix {
            conn_pcb,
            path,
            path_len,
        } => {
            out[0x100..0x104].copy_from_slice(&SOCKINFO_UN.to_le_bytes());
            out[0x108..0x110].copy_from_slice(&conn_pcb.to_le_bytes());
            out[0x110..0x118].copy_from_slice(&conn_pcb.to_le_bytes());
            if *path_len > 0 {
                let n = (*path_len).min(103);
                // sockaddr_un en +0x118: sun_len (+0x118), sun_family (+0x119), sun_path (+0x11a)
                out[0x118] = (2 + n) as u8;
                out[0x119] = AF_UNIX_DARWIN as u8;
                out[0x11a..0x11a + n].copy_from_slice(&path[..n]);
                out[0x11a + n] = 0;
            }
        }
    }
}

/// Serializa `struct proc_regionwithpathinfo` (1272 bytes = `0x4f8`).
pub fn put_region_pathinfo(
    out: &mut [u8; SZ_PROC_REGIONWITHPATHINFO],
    addr: u64,
    size: u64,
    offset: u64,
    prot: u32,
    st: &VinfoStat,
    fsid: [i32; 2],
    path: &[u8],
) {
    out.fill(0);
    // proc_regioninfo (0x00..0x60): pri_protection (+0x00), pri_max_protection (+0x04),
    // pri_offset (+0x10), pri_address (+0x50), pri_size (+0x58)
    out[0x00..0x04].copy_from_slice(&prot.to_le_bytes());
    out[0x04..0x08].copy_from_slice(&prot.to_le_bytes());
    out[0x10..0x18].copy_from_slice(&offset.to_le_bytes());
    out[0x50..0x58].copy_from_slice(&addr.to_le_bytes());
    out[0x58..0x60].copy_from_slice(&size.to_le_bytes());
    let mut vip = [0u8; SZ_VNODE_INFO_PATH];
    put_vnode_info_path(&mut vip, st, fsid, path);
    out[0x60..0x4f8].copy_from_slice(&vip);
}

/// Serializa `struct proc_threadwithpathinfo` (1288 bytes = `0x508`).
pub fn put_thread_pathinfo(
    out: &mut [u8; SZ_PROC_THREADWITHPATHINFO],
    pri: i32,
    run_state: i32,
    name: &[u8],
    vnode: Option<(&VinfoStat, [i32; 2], &[u8])>,
) {
    out.fill(0);
    // proc_threadinfo (0x00..0x70 = 112 B):
    // pth_curpri (+0x18), pth_priority (+0x1c), pth_run_state (+0x20), pth_name[64] (+0x28..+0x68)
    out[0x18..0x1c].copy_from_slice(&pri.to_le_bytes());
    out[0x1c..0x20].copy_from_slice(&pri.to_le_bytes());
    out[0x20..0x24].copy_from_slice(&run_state.to_le_bytes());
    copy_cstr_fixed(&mut out[0x28..0x68], name);
    if let Some((st, fsid, path)) = vnode {
        let mut vip = [0u8; SZ_VNODE_INFO_PATH];
        put_vnode_info_path(&mut vip, st, fsid, path);
        out[0x70..0x508].copy_from_slice(&vip);
    }
}

// =========================================================================
// Parsers puros de `/proc/<pid>` y `/proc/net/*` (`no_std`)
// =========================================================================

fn parse_u64_dec(s: &[u8]) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let mut v = 0u64;
    for &b in s {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
    }
    Some(v)
}

fn parse_i64_dec(s: &[u8]) -> Option<i64> {
    if let Some(rest) = s.strip_prefix(b"-") {
        let mag = parse_u64_dec(rest)?;
        i64::try_from(mag).ok().map(|v| -v)
    } else {
        let mag = parse_u64_dec(s)?;
        i64::try_from(mag).ok()
    }
}

fn parse_u64_oct(s: &[u8]) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let mut v = 0u64;
    for &b in s {
        if !(b'0'..=b'7').contains(&b) {
            return None;
        }
        v = v.checked_mul(8)?.checked_add(u64::from(b - b'0'))?;
    }
    Some(v)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_u64_hex(s: &[u8]) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let mut v = 0u64;
    for &b in s {
        let d = hex_val(b)?;
        v = v.checked_shl(4)?.checked_add(u64::from(d))?;
    }
    Some(v)
}

fn parse_u32_hex_fixed(s: &[u8]) -> Option<u32> {
    if s.len() != 8 {
        return None;
    }
    let mut v = 0u32;
    for &b in s {
        v = (v << 4) | u32::from(hex_val(b)?);
    }
    Some(v)
}

fn trim_ws(mut s: &[u8]) -> &[u8] {
    while let Some((&b, rest)) = s.split_first() {
        if b == b' ' || b == b'\t' || b == b'\r' {
            s = rest;
        } else {
            break;
        }
    }
    while let Some((&b, rest)) = s.split_last() {
        if b == b' ' || b == b'\t' || b == b'\r' {
            s = rest;
        } else {
            break;
        }
    }
    s
}

/// Parsea `/proc/<pid>/stat` completo: nombre `comm`, estado, `ppid`, `pgid`, `tty_nr`,
/// tiempos de CPU, prioridad, `num_threads`, `starttime`, `vsize` y `rss` (en páginas).
pub fn parsear_proc_stat_completo(stat_bytes: &[u8]) -> Option<ProcStatCompleto> {
    let lparen = stat_bytes.iter().position(|&b| b == b'(')?;
    let rparen = stat_bytes.iter().rposition(|&b| b == b')')?;
    if rparen <= lparen {
        return None;
    }
    let raw_comm = &stat_bytes[lparen + 1..rparen];
    let mut comm = [0u8; 16];
    let comm_len = raw_comm.len().min(15);
    comm[..comm_len].copy_from_slice(&raw_comm[..comm_len]);

    let rest = stat_bytes.get(rparen + 2..)?;
    let s = core::str::from_utf8(rest).ok()?;
    let mut it = s.split_ascii_whitespace();
    let st = it.next()?.as_bytes().first().copied()?; // campo 3: state
    let ppid: i32 = it.next()?.parse().ok()?; // campo 4
    let pgid: i32 = it.next()?.parse().ok()?; // campo 5
    let _session = it.next()?; // campo 6
    let tty_nr_i: i32 = it.next()?.parse().ok()?; // campo 7
    let _tpgid = it.next()?; // campo 8
    let _flags = it.next()?; // campo 9
    let _minflt = it.next()?; // campo 10
    let _cminflt = it.next()?; // campo 11
    let _majflt = it.next()?; // campo 12
    let _cmajflt = it.next()?; // campo 13
    let utime_ticks: u64 = it.next()?.parse().ok()?; // campo 14
    let stime_ticks: u64 = it.next()?.parse().ok()?; // campo 15
    let _cutime = it.next()?; // campo 16
    let _cstime = it.next()?; // campo 17
    let priority: i32 = it.next()?.parse().ok()?; // campo 18
    let _nice = it.next()?; // campo 19
    let num_threads: i32 = it.next()?.parse().ok()?; // campo 20
    let _itrealvalue = it.next()?; // campo 21
    let start_ticks: u64 = it.next()?.parse().ok()?; // campo 22
    let vsize: u64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0); // campo 23
    let rss_i: i64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0); // campo 24

    let status_darwin = match st {
        b'Z' => 5, // SZOMB
        b'T' => 4, // SSTOP
        b'R' => 2, // SRUN
        _ => 3,    // SSLEEP
    };
    Some(ProcStatCompleto {
        comm,
        comm_len,
        status_darwin,
        ppid,
        pgid,
        tty_nr: tty_nr_i as u32,
        utime_ticks,
        stime_ticks,
        priority,
        num_threads: num_threads.max(1),
        start_ticks,
        vsize,
        rss_pages: rss_i.max(0) as u64,
    })
}

/// Parsea `/proc/<pid>/fdinfo/<fd>` extrayendo `pos`, `flags` (octal), `ino` y número de `tfd:`
/// (descriptores vigilados por un `epoll`/`kqueue`).
pub fn parsear_fdinfo(bytes: &[u8]) -> FdInfoParsed {
    let mut out = FdInfoParsed::default();
    for linea in bytes.split(|&b| b == b'\n') {
        if let Some(rest) = linea.strip_prefix(b"pos:") {
            if let Some(v) = parse_i64_dec(trim_ws(rest)) {
                out.pos = v;
            }
        } else if let Some(rest) = linea.strip_prefix(b"flags:") {
            if let Some(v) = parse_u64_oct(trim_ws(rest)) {
                out.flags_linux = v as u32;
            }
        } else if let Some(rest) = linea.strip_prefix(b"ino:") {
            if let Some(v) = parse_u64_dec(trim_ws(rest)) {
                out.ino = v;
            }
        } else if linea.starts_with(b"tfd:") {
            out.epoll_tfds = out.epoll_tfds.saturating_add(1);
        }
    }
    out
}

/// Clasifica la cadena devuelta por `readlink("/proc/<pid>/fd/<fd>")`.
pub fn clasificar_fd_target(link: &[u8]) -> FdTarget<'_> {
    if let Some(rest) = link.strip_prefix(b"socket:[") {
        if let Some(num) = rest.strip_suffix(b"]") {
            if let Some(ino) = parse_u64_dec(num) {
                return FdTarget::Socket(ino);
            }
        }
    }
    if let Some(rest) = link.strip_prefix(b"pipe:[") {
        if let Some(num) = rest.strip_suffix(b"]") {
            if let Some(ino) = parse_u64_dec(num) {
                return FdTarget::Pipe(ino);
            }
        }
    }
    if link == b"anon_inode:[eventpoll]" {
        return FdTarget::Kqueue;
    }
    if let Some(rest) = link.strip_prefix(b"anon_inode:") {
        return FdTarget::AnonInode(rest);
    }
    if let Some(rest) = link.strip_prefix(b"/memfd:") {
        let name = rest.strip_suffix(b" (deleted)").unwrap_or(rest);
        return FdTarget::Memfd(name);
    }
    if let Some(clean) = link.strip_suffix(b" (deleted)") {
        FdTarget::Path {
            path: clean,
            deleted: true,
        }
    } else {
        FdTarget::Path {
            path: link,
            deleted: false,
        }
    }
}

/// Clasifica un `FdTarget` en el `proc_fdtype` de `PROC_PIDLISTFDS`.
pub fn fdtype_desde_target(target: FdTarget<'_>, st_mode: u16) -> u32 {
    match target {
        FdTarget::Socket(_) => PROX_FDTYPE_SOCKET,
        FdTarget::Pipe(_) => PROX_FDTYPE_PIPE,
        FdTarget::Kqueue => PROX_FDTYPE_KQUEUE,
        FdTarget::Memfd(_) => PROX_FDTYPE_PSHM,
        FdTarget::AnonInode(_) => PROX_FDTYPE_KQUEUE,
        FdTarget::Path { path, .. } => {
            if path.starts_with(b"/dev/shm/tahoe.") {
                PROX_FDTYPE_PSHM
            } else if (st_mode & 0o17_0000) == 0o14_0000 {
                PROX_FDTYPE_SOCKET
            } else {
                PROX_FDTYPE_VNODE
            }
        }
    }
}

/// Analiza una sola línea de `/proc/<pid>/maps` y devuelve la región si su límite superior (`end`)
/// es estrictamente mayor que `after_addr` (respetando `solo_con_ruta`).
pub fn parsear_linea_maps(
    linea: &[u8],
    after_addr: u64,
    solo_con_ruta: bool,
) -> Option<MapRegion<'_>> {
    if linea.is_empty() {
        return None;
    }
    let mut fields = linea.split(|&b| b == b' ').filter(|f| !f.is_empty());
    let range = fields.next()?;
    let dash = range.iter().position(|&b| b == b'-')?;
    let start = parse_u64_hex(&range[..dash])?;
    let end = parse_u64_hex(&range[dash + 1..])?;
    if end <= after_addr || end <= start {
        return None;
    }
    let perms = fields.next()?;
    let offset_s = fields.next()?;
    let _dev = fields.next()?;
    let inode_s = fields.next()?;

    // La ruta (opcional) empieza después del quinto campo; puede contener espacios.
    let mut path_raw: &[u8] = b"";
    if let Some(after_ino) = inode_s
        .as_ptr()
        .addr()
        .checked_sub(linea.as_ptr().addr())
        .and_then(|off| linea.get(off + inode_s.len()..))
    {
        path_raw = trim_ws(after_ino);
    }

    let (path, deleted) = match path_raw.strip_suffix(b" (deleted)") {
        Some(clean) => (clean, true),
        None => (path_raw, false),
    };

    if solo_con_ruta {
        // Solo regiones respaldadas por archivos reales (rutas absolutas, excluyendo pseudo-rutas).
        if path.first() != Some(&b'/') || path.starts_with(b"/memfd:") {
            return None;
        }
    }

    let mut prot = 0u32;
    if perms.first() == Some(&b'r') {
        prot |= 1;
    }
    if perms.get(1) == Some(&b'w') {
        prot |= 2;
    }
    if perms.get(2) == Some(&b'x') {
        prot |= 4;
    }
    let shared = perms.get(3) == Some(&b's');
    let offset = parse_u64_hex(offset_s).unwrap_or(0);
    let inode = parse_u64_dec(inode_s).unwrap_or(0);
    Some(MapRegion {
        start,
        end,
        prot,
        shared,
        offset,
        inode,
        path,
        deleted,
    })
}

/// Busca en `/proc/<pid>/maps` la primera región cuyo límite superior (`end`) sea estrictamente
/// mayor que `after_addr` (respetando `solo_con_ruta` para `PROC_PIDREGIONPATHINFO2`).
pub fn buscar_region_maps(
    maps: &[u8],
    after_addr: u64,
    solo_con_ruta: bool,
) -> Option<MapRegion<'_>> {
    for linea in maps.split(|&b| b == b'\n') {
        if let Some(reg) = parsear_linea_maps(linea, after_addr, solo_con_ruta) {
            return Some(reg);
        }
    }
    None
}

/// Mitad canónica alta de x86_64. `[vsyscall]` (`0xffffffffff600000`) empieza aquí
/// o por encima; no es una región del invitado.
pub const MACH_VM_MAX_ADDRESS: u64 = 0x0000_8000_0000_0000;

/// Región de `/proc/<pid>/maps` ya recortada al mapa de usuario.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionAcotada {
    pub start: u64,
    pub end: u64,
    pub prot: u32,
    pub shared: bool,
    pub offset: u64,
}

/// Recorta `end` a `MACH_VM_MAX_ADDRESS`. `Err(1)` es `KERN_INVALID_ADDRESS`
/// (la dirección ya pasó el final del mapa, o la región empieza en el vsyscall).
pub fn acotar_region_guest(start: u64, end: u64) -> Result<(u64, u64), i32> {
    if start >= MACH_VM_MAX_ADDRESS || end <= start {
        return Err(1);
    }
    let end = end.min(MACH_VM_MAX_ADDRESS);
    if end <= start {
        Err(1)
    } else {
        Ok((start, end))
    }
}

fn region_acotada_de_linea(linea: &[u8], addr: u64) -> Option<Result<RegionAcotada, i32>> {
    let reg = parsear_linea_maps(linea, addr, false)?;
    Some(match acotar_region_guest(reg.start, reg.end) {
        Ok((start, end)) => Ok(RegionAcotada {
            start,
            end,
            prot: reg.prot,
            shared: reg.shared,
            offset: reg.offset,
        }),
        Err(kr) => Err(kr),
    })
}

/// Lee `/proc/pid/maps` por trozos de como máximo 4 KiB. Una línea más larga se descarta
/// hasta el siguiente `'\n'`. `cerrar` interpreta el resto si no termina en salto de línea.
pub struct EscannerMapas {
    buf: [u8; 4096],
    used: usize,
    skip: bool,
}

impl EscannerMapas {
    pub const fn nuevo() -> Self {
        Self {
            buf: [0; 4096],
            used: 0,
            skip: false,
        }
    }

    pub fn empujar(&mut self, chunk: &[u8], addr: u64) -> Option<Result<RegionAcotada, i32>> {
        if addr >= MACH_VM_MAX_ADDRESS {
            return Some(Err(1));
        }
        let mut off = 0usize;
        while off < chunk.len() {
            if self.used == self.buf.len() {
                self.used = 0;
                self.skip = true;
            }
            let n = (chunk.len() - off).min(self.buf.len() - self.used);
            self.buf[self.used..self.used + n].copy_from_slice(&chunk[off..off + n]);
            self.used += n;
            off += n;
            if let Some(r) = self.drenar(addr) {
                return Some(r);
            }
        }
        None
    }

    pub fn cerrar(&mut self, addr: u64) -> Result<RegionAcotada, i32> {
        if addr >= MACH_VM_MAX_ADDRESS {
            return Err(1);
        }
        if !self.skip && self.used > 0 {
            let linea = &self.buf[..self.used];
            if let Some(r) = region_acotada_de_linea(linea, addr) {
                return r;
            }
        }
        Err(1)
    }

    fn drenar(&mut self, addr: u64) -> Option<Result<RegionAcotada, i32>> {
        let mut start = 0usize;
        while let Some(rel) = self.buf[start..self.used].iter().position(|&b| b == b'\n') {
            let end = start + rel;
            let skip = self.skip;
            self.skip = false;
            if !skip {
                if let Some(r) = region_acotada_de_linea(&self.buf[start..end], addr) {
                    return Some(r);
                }
            }
            start = end + 1;
        }
        if start < self.used {
            self.buf.copy_within(start..self.used, 0);
            self.used -= start;
        } else {
            self.used = 0;
        }
        None
    }
}

fn parse_proc_net_addr_port(tok: &[u8], ipv6: bool) -> Option<([u8; 16], u16)> {
    let colon = tok.iter().position(|&b| b == b':')?;
    let addr_hex = &tok[..colon];
    let port_hex = &tok[colon + 1..];
    let port = parse_u64_hex(port_hex)? as u16;
    let mut addr = [0u8; 16];
    if ipv6 {
        if addr_hex.len() != 32 {
            return None;
        }
        for i in 0..4 {
            let word = parse_u32_hex_fixed(&addr_hex[i * 8..(i + 1) * 8])?;
            // En x86_64 (little-endian), cada palabra de 32 bits en `/proc/net/tcp6`
            // está escrita en orden de host; `to_ne_bytes()` produce los 4 bytes en orden de red.
            addr[i * 4..(i + 1) * 4].copy_from_slice(&word.to_ne_bytes());
        }
    } else {
        let word = parse_u32_hex_fixed(addr_hex)?;
        addr[0..4].copy_from_slice(&word.to_ne_bytes());
    }
    Some((addr, port))
}

/// Analiza una línea de `/proc/net/{tcp,tcp6,udp,udp6}` y devuelve la entrada si coincide el inodo.
pub fn parsear_linea_socket_inet(
    linea: &[u8],
    inodo_objetivo: u64,
    ipv6: bool,
    es_tcp: bool,
) -> Option<NetSockEntry> {
    if inodo_objetivo == 0 || linea.is_empty() {
        return None;
    }
    let mut fields = linea.split(|&b| b == b' ' || b == b'\t').filter(|f| !f.is_empty());
    let _sl = fields.next()?;
    let local = fields.next()?;
    let remote = fields.next()?;
    let st_hex = fields.next()?;
    let queues = fields.next()?;
    let _tr_tm = fields.next()?;
    let _retr = fields.next()?;
    let _uid = fields.next()?;
    let _timeout = fields.next()?;
    let ino_s = fields.next()?;
    let ino = parse_u64_dec(ino_s)?;
    if ino != inodo_objetivo {
        return None;
    }
    let (laddr, lport) = parse_proc_net_addr_port(local, ipv6)?;
    let (faddr, fport) = parse_proc_net_addr_port(remote, ipv6)?;
    let st_linux = parse_u64_hex(st_hex).unwrap_or(7) as u8;
    let (tx_queue, rx_queue) = match queues.iter().position(|&b| b == b':') {
        Some(c) => (
            parse_u64_hex(&queues[..c]).unwrap_or(0) as u32,
            parse_u64_hex(&queues[c + 1..]).unwrap_or(0) as u32,
        ),
        None => (0, 0),
    };
    Some(NetSockEntry {
        ipv6,
        es_tcp,
        laddr,
        lport,
        faddr,
        fport,
        tcp_state_xnu: linux_tcp_state_a_xnu(st_linux),
        tx_queue,
        rx_queue,
        inode: ino,
    })
}

/// Busca un socket por inodo en el texto de `/proc/net/{tcp,tcp6,udp,udp6}`.
pub fn buscar_socket_inet(
    tabla: &[u8],
    inodo_objetivo: u64,
    ipv6: bool,
    es_tcp: bool,
) -> Option<NetSockEntry> {
    if inodo_objetivo == 0 {
        return None;
    }
    for (idx, linea) in tabla.split(|&b| b == b'\n').enumerate() {
        if idx == 0 {
            continue;
        }
        if let Some(e) = parsear_linea_socket_inet(linea, inodo_objetivo, ipv6, es_tcp) {
            return Some(e);
        }
    }
    None
}

/// Analiza una línea de `/proc/net/unix` y devuelve la entrada si coincide el inodo.
pub fn parsear_linea_socket_unix(linea: &[u8], inodo_objetivo: u64) -> Option<UnixSockEntry<'_>> {
    if inodo_objetivo == 0 || linea.is_empty() {
        return None;
    }
    let mut fields = linea.split(|&b| b == b' ' || b == b'\t').filter(|f| !f.is_empty());
    let num_s = fields.next()?;
    let _refcnt = fields.next()?;
    let _proto = fields.next()?;
    let _flags = fields.next()?;
    let type_s = fields.next()?;
    let st_s = fields.next()?;
    let ino_s = fields.next()?;
    let ino = parse_u64_dec(ino_s)?;
    if ino != inodo_objetivo {
        return None;
    }
    let pcb = parse_u64_hex(num_s.strip_suffix(b":").unwrap_or(num_s)).unwrap_or(0);
    let sock_type = parse_u64_hex(type_s).unwrap_or(1) as i32;
    let state = parse_u64_hex(st_s).unwrap_or(1) as u32;
    let path = ino_s
        .as_ptr()
        .addr()
        .checked_sub(linea.as_ptr().addr())
        .and_then(|off| linea.get(off + ino_s.len()..))
        .map(trim_ws)
        .unwrap_or(b"");
    Some(UnixSockEntry {
        pcb,
        sock_type,
        state,
        inode: ino,
        path,
    })
}

/// Busca un socket `AF_UNIX` por inodo en el texto de `/proc/net/unix`.
pub fn buscar_socket_unix(tabla: &[u8], inodo_objetivo: u64) -> Option<UnixSockEntry<'_>> {
    if inodo_objetivo == 0 {
        return None;
    }
    for (idx, linea) in tabla.split(|&b| b == b'\n').enumerate() {
        if idx == 0 {
            continue;
        }
        if let Some(e) = parsear_linea_socket_unix(linea, inodo_objetivo) {
            return Some(e);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tamanos_abi_coinciden_con_lsof_macos_26() {
        assert_eq!(SZ_PROC_TASKALLINFO, 0xe8);
        assert_eq!(SZ_PROC_VNODEPATHINFO, 0x930);
        assert_eq!(SZ_PROC_THREADWITHPATHINFO, 0x508);
        assert_eq!(SZ_PROC_REGIONWITHPATHINFO, 0x4f8);
        assert_eq!(SZ_VNODE_FDINFOWITHPATH, 0x4b0);
        assert_eq!(SZ_PIPE_FDINFO, 0xb8);
        assert_eq!(SZ_KQUEUE_FDINFO, 0xa8);
        assert_eq!(SZ_PSEM_FDINFO, 0x4a0);
        assert_eq!(SZ_PSHM_FDINFO, 0x4a8);
        assert_eq!(SZ_SOCKET_FDINFO, 0x318);
    }

    #[test]
    fn fdinfo_flags_y_tcp_states() {
        // O_RDONLY -> FREAD(1); O_WRONLY -> FWRITE(2); O_RDWR -> FREAD|FWRITE(3)
        assert_eq!(linux_fdinfo_flags_a_xnu(0o0), (1, 0));
        assert_eq!(linux_fdinfo_flags_a_xnu(0o1), (2, 0));
        assert_eq!(linux_fdinfo_flags_a_xnu(0o2 | 0o4000 | 0o2000 | 0o2000000), (3 | 4 | 8, PROC_FP_CLEXEC));

        assert_eq!(linux_tcp_state_a_xnu(0x01), TSI_S_ESTABLISHED);
        assert_eq!(linux_tcp_state_a_xnu(0x0a), TSI_S_LISTEN);
        assert_eq!(linux_tcp_state_a_xnu(0x06), TSI_S_TIME_WAIT);
        assert_eq!(linux_tcp_state_a_xnu(0x08), TSI_S_CLOSE_WAIT);
        assert_eq!(linux_tcp_state_a_xnu(0x07), TSI_S_CLOSED);
    }

    #[test]
    fn parsear_stat_completo_y_comm_con_espacios() {
        let stat = b"42 (my (proc) 1) S 1 42 42 34816 42 4194304 100 0 0 0 15 25 0 0 20 0 4 0 98765 8388608 512 18446744073709551615\n";
        let p = parsear_proc_stat_completo(stat).expect("stat válido");
        assert_eq!(&p.comm[..p.comm_len], b"my (proc) 1");
        assert_eq!(p.status_darwin, 3);
        assert_eq!(p.ppid, 1);
        assert_eq!(p.pgid, 42);
        assert_eq!(p.tty_nr, 34816);
        assert_eq!(p.utime_ticks, 15);
        assert_eq!(p.stime_ticks, 25);
        assert_eq!(p.priority, 20);
        assert_eq!(p.num_threads, 4);
        assert_eq!(p.start_ticks, 98765);
        assert_eq!(p.vsize, 8_388_608);
        assert_eq!(p.rss_pages, 512);
    }

    #[test]
    fn parsear_fdinfo_y_clasificar_targets() {
        let info = b"pos:\t1234\nflags:\t02004002\nmnt_id:\t42\nino:\t999\ntfd: 5 events: 19\ntfd: 6 events: 1\n";
        let fi = parsear_fdinfo(info);
        assert_eq!(fi.pos, 1234);
        assert_eq!(fi.flags_linux, 0o2004002);
        assert_eq!(fi.ino, 999);
        assert_eq!(fi.epoll_tfds, 2);

        assert_eq!(clasificar_fd_target(b"socket:[54321]"), FdTarget::Socket(54321));
        assert_eq!(clasificar_fd_target(b"pipe:[11111]"), FdTarget::Pipe(11111));
        assert_eq!(clasificar_fd_target(b"anon_inode:[eventpoll]"), FdTarget::Kqueue);
        assert_eq!(
            clasificar_fd_target(b"/tmp/foo (deleted)"),
            FdTarget::Path { path: b"/tmp/foo", deleted: true }
        );
        assert_eq!(clasificar_fd_target(b"/memfd:tahoe (deleted)"), FdTarget::Memfd(b"tahoe"));

        let mut tty = [0u8; 32];
        let n = formatear_ttys_desde_pts(b"/dev/pts/3", &mut tty).unwrap();
        assert_eq!(&tty[..n], b"/dev/ttys003");
        let n2 = formatear_ttys_desde_pts(b"/dev/pts/1234", &mut tty).unwrap();
        assert_eq!(&tty[..n2], b"/dev/ttys1234");
        assert!(formatear_ttys_desde_pts(b"/dev/null", &mut tty).is_none());
    }

    #[test]
    fn serializar_vnode_pipe_kqueue_y_region() {
        let fi = FileInfo {
            openflags: 3,
            status: PROC_FP_CLEXEC,
            offset: 512,
            ftype: 1,
            guardflags: 0,
        };
        let st = VinfoStat {
            dev: 0x0100_0003,
            mode: 0o10_0644,
            nlink: 1,
            ino: 0x1122_3344_5566_7788,
            size: 4096,
            blksize: 4096,
            rdev: 0x1000_0000,
            ..Default::default()
        };
        let mut vfp = [0u8; SZ_VNODE_FDINFOWITHPATH];
        put_vnode_fdinfowithpath(&mut vfp, &fi, &st, [0x0100_0003, 0x18], b"/etc/hosts");
        // fi_openflags en +0x00, fi_offset en +0x08
        assert_eq!(u32::from_le_bytes(vfp[0..4].try_into().unwrap()), 3);
        assert_eq!(i64::from_le_bytes(vfp[8..16].try_into().unwrap()), 512);
        // vst_dev en +0x18, vst_mode en +0x1c, vst_ino en +0x20, vst_size en +0x70, vst_rdev en +0x8c
        assert_eq!(u32::from_le_bytes(vfp[0x18..0x1c].try_into().unwrap()), 0x0100_0003);
        assert_eq!(u16::from_le_bytes(vfp[0x1c..0x1e].try_into().unwrap()), 0o10_0644);
        assert_eq!(u64::from_le_bytes(vfp[0x20..0x28].try_into().unwrap()), 0x1122_3344_5566_7788);
        assert_eq!(i64::from_le_bytes(vfp[0x70..0x78].try_into().unwrap()), 4096);
        assert_eq!(u32::from_le_bytes(vfp[0x8c..0x90].try_into().unwrap()), 0x1000_0000);
        // vip_path empieza en 0x18 + 0x98 = 0xb0
        assert_eq!(&vfp[0xb0..0xba], b"/etc/hosts");
        assert_eq!(vfp[0xba], 0);

        let mut pipe = [0u8; SZ_PIPE_FDINFO];
        put_pipe_fdinfo(&mut pipe, &fi, &st, 0xaa, 0xbb, 65536, 77);
        assert_eq!(i64::from_le_bytes(pipe[0x70..0x78].try_into().unwrap()), 77);
        assert_eq!(i32::from_le_bytes(pipe[0x80..0x84].try_into().unwrap()), 4096);
        assert_eq!(u64::from_le_bytes(pipe[0xa0..0xa8].try_into().unwrap()), 0xaa);
        assert_eq!(u64::from_le_bytes(pipe[0xa8..0xb0].try_into().unwrap()), 0xbb);

        let mut kq = [0u8; SZ_KQUEUE_FDINFO];
        put_kqueue_fdinfo(&mut kq, &fi, &st, 9, 0x3);
        assert_eq!(i64::from_le_bytes(kq[0x70..0x78].try_into().unwrap()), 9);
        assert_eq!(u32::from_le_bytes(kq[0xa0..0xa4].try_into().unwrap()), 0x3);

        let mut reg = [0u8; SZ_PROC_REGIONWITHPATHINFO];
        put_region_pathinfo(&mut reg, 0x1_0000_0000, 0x4000, 0, 5, &st, [0x0100_0003, 0x18], b"/bin/bash");
        assert_eq!(u64::from_le_bytes(reg[0x50..0x58].try_into().unwrap()), 0x1_0000_0000);
        assert_eq!(u64::from_le_bytes(reg[0x58..0x60].try_into().unwrap()), 0x4000);
        assert_eq!(u32::from_le_bytes(reg[0x60..0x64].try_into().unwrap()), 0x0100_0003);
        assert_eq!(u64::from_le_bytes(reg[0x68..0x70].try_into().unwrap()), 0x1122_3344_5566_7788);
        assert_eq!(&reg[0xf8..0x101], b"/bin/bash");
    }

    #[test]
    fn parsear_proc_net_y_serializar_socket_fdinfo() {
        let tcp4 = b"  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 55511 1 00000000\n";
        let e4 = buscar_socket_inet(tcp4, 55511, false, true).expect("tcp4");
        assert_eq!(&e4.laddr[0..4], &[127, 0, 0, 1]);
        assert_eq!(e4.lport, 8080);
        assert_eq!(e4.fport, 0);
        assert_eq!(e4.tcp_state_xnu, TSI_S_LISTEN);

        let tcp6 = b"  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 00000000000000000000000001000000:01BB 00000000000000000000000001000000:C350 01 00000010:00000020 00:00000000 00000000 0 0 77722 1 0\n";
        let e6 = buscar_socket_inet(tcp6, 77722, true, true).expect("tcp6");
        let mut lo6 = [0u8; 16];
        lo6[15] = 1;
        assert_eq!(e6.laddr, lo6);
        assert_eq!(e6.lport, 443);
        assert_eq!(e6.faddr, lo6);
        assert_eq!(e6.fport, 50000);
        assert_eq!(e6.tcp_state_xnu, TSI_S_ESTABLISHED);
        assert_eq!(e6.tx_queue, 0x10);
        assert_eq!(e6.rx_queue, 0x20);

        let mut sbuf = [0u8; SZ_SOCKET_FDINFO];
        let sd = SocketDatos {
            so_addr: 0x1000,
            pcb_addr: 0x2000,
            sock_type: SOCK_STREAM_DARWIN,
            protocol: IPPROTO_TCP_DARWIN,
            family: AF_INET_DARWIN,
            proto: SocketProto::Inet {
                ipv6: false,
                es_tcp: true,
                laddr: e4.laddr,
                lport: e4.lport,
                faddr: e4.faddr,
                fport: e4.fport,
                tcp_state_xnu: e4.tcp_state_xnu,
                rcv_cc: 0,
                snd_cc: 0,
            },
        };
        put_socket_fdinfo(&mut sbuf, &FileInfo::default(), &VinfoStat::default(), &sd);
        assert_eq!(i32::from_le_bytes(sbuf[0xb4..0xb8].try_into().unwrap()), IPPROTO_TCP_DARWIN);
        assert_eq!(i32::from_le_bytes(sbuf[0xb8..0xbc].try_into().unwrap()), AF_INET_DARWIN);
        assert_eq!(i32::from_le_bytes(sbuf[0x100..0x104].try_into().unwrap()), SOCKINFO_TCP);
        assert_eq!(u16::from_be_bytes([sbuf[0x10c], sbuf[0x10d]]), 8080);
        assert_eq!(sbuf[0x120], INI_IPV4);
        assert_eq!(&sbuf[0x144..0x148], &[127, 0, 0, 1]);
        assert_eq!(i32::from_le_bytes(sbuf[0x158..0x15c].try_into().unwrap()), TSI_S_LISTEN);

        let unix = b"Num       RefCount Protocol Flags    Type St Inode Path\n\
0000000000000000: 00000002 00000000 00010000 0001 01 88833 /private/var/run/syslog\n";
        let eu = buscar_socket_unix(unix, 88833).expect("unix");
        assert_eq!(eu.sock_type, 1);
        assert_eq!(eu.path, b"/private/var/run/syslog");
    }

    #[test]
    fn buscar_region_maps_itera_y_filtra_rutas() {
        let maps = b"00400000-00405000 r-xp 00000000 08:01 12345 /bin/bash\n\
00600000-00610000 rw-s 00000000 00:00 0 [heap]\n\
7f000000-7f010000 r--p 00001000 08:01 67890 /usr/lib/dyld (deleted)\n";
        let r1 = buscar_region_maps(maps, 0, true).expect("r1");
        assert_eq!(r1.start, 0x0040_0000);
        assert_eq!(r1.end, 0x0040_5000);
        assert_eq!(r1.prot, 5);
        assert!(!r1.shared);
        assert_eq!(r1.path, b"/bin/bash");
        assert!(!r1.deleted);

        // Hueco: la siguiente región por encima, como `mach_vm_region` cuando la
        // dirección no está asignada. `rw-s` es un mapa compartido.
        let hueco = buscar_region_maps(maps, 0x0050_0000, false).expect("hueco");
        assert_eq!(hueco.start, 0x0060_0000);
        assert!(hueco.shared);

        let r2 = buscar_region_maps(maps, r1.end, true).expect("r2");
        assert_eq!(r2.start, 0x7f00_0000);
        assert_eq!(r2.offset, 0x1000);
        assert_eq!(r2.path, b"/usr/lib/dyld");
        assert!(r2.deleted);

        assert!(buscar_region_maps(maps, r2.end, true).is_none());
    }

    #[test]
    fn escaner_descarta_vsyscall_linea_larga_y_fin_sin_salto() {
        let mut esc = EscannerMapas::nuevo();
        let mut basura = [b'x'; 5001];
        basura[5000] = b'\n';
        assert!(esc.empujar(&basura, 0).is_none());
        let mapa = b"00400000-00405000 r-xp 00000000 08:01 1 /bin/bash\nffffffffff600000-ffffffffff601000 --xp 00000000 00:00 0 [vsyscall]\n";
        let dentro = esc.empujar(mapa, 0x0040_1000).expect("region").expect("ok");
        assert_eq!(dentro.start, 0x0040_0000);
        assert!(dentro.end <= MACH_VM_MAX_ADDRESS);

        let mut esc = EscannerMapas::nuevo();
        let solo = b"00400000-00405000 r-xp 00000000 08:01 1 /bin/bash";
        assert!(esc.empujar(solo, 0x0040_1000).is_none());
        let sin_salto = esc.cerrar(0x0040_1000).expect("sin salto");
        assert_eq!(sin_salto.end, 0x0040_5000);

        let mut esc = EscannerMapas::nuevo();
        let vs = b"ffffffffff600000-ffffffffff601000 --xp 00000000 00:00 0 [vsyscall]\n";
        assert_eq!(esc.empujar(vs, 0xffff_ffff_ff60_0000).expect("vsyscall").unwrap_err(), 1);
        let mut esc = EscannerMapas::nuevo();
        let _ = esc.empujar(b"00400000-00405000 r-xp 00000000 08:01 1 /bin/bash\n", 0);
        assert_eq!(esc.cerrar(0x0050_0000).unwrap_err(), 1);
        assert_eq!(esc.cerrar(MACH_VM_MAX_ADDRESS).unwrap_err(), 1);

        let mut esc = EscannerMapas::nuevo();
        let alta = b"7ffffffff000-800000001000 rw-p 00000000 00:00 0\n";
        let cerca = esc.empujar(alta, 0x7fff_ffff_f000).expect("alta").expect("aceptada");
        assert_eq!(cerca.start, 0x7fff_ffff_f000);
        assert_eq!(cerca.end, MACH_VM_MAX_ADDRESS);
    }
}
