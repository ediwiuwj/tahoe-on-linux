//! Frontera FFI de red, sockets, terminales (`ioctl`), `/dev/fsevents`, `PF_SYSTEM`,
//! ICMP sin privilegios, `pathconf` y `coalition` (reemplazo completo de `emu_net.c`).
//!
//! Exporta `fsevents_open` y `emu_net_init`, y registra las 27 syscalls BSD del módulo.
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::{CStr, c_char, c_int, c_long, c_ulong, c_void};
use core::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use core::{mem, ptr, slice};

use super::errno::a_darwin as errno_a_darwin;
use super::net::{
    AF_INET6_LINUX, AF_INET_LINUX, AF_UNIX_LINUX, DarwinTermios, LinuxTermios, TablaKevVendor,
    construir_respuesta_arp_bpf, icmp_fix, parsear_mac_proc_arp, pathconf_valor,
    recvmsg_flags_a_darwin, sa_in, sa_out, term_to_darwin, term_to_linux,
};
use super::red::{familia_linux, nucleo_red_msg_flags, opcion_linux};
use super::runtime_ffi::{
    Cerrojo, Ctx, D_EAFNOSUPPORT, D_EFAULT, D_EINVAL, D_EMFILE, D_ENOENT, D_ENOPROTOOPT, D_ENOTTY,
    FD_INTERNAL_LIMIT, __errno_location, err_darwin, escribir_invitado, escribir_u32,
    escribir_u64, fd_hi, leer_invitado, leer_u32, logf_, reg_bsd, trace_all,
};

// Constantes Linux x86_64 (verificadas con `_Static_assert` en pruebas ABI).
const SOCK_DGRAM: c_int = 2;
const SOCK_RAW: c_int = 3;
const IPPROTO_ICMP: c_int = 1;
const SOL_SOCKET: c_int = 1;
const SO_ERROR_LINUX: c_int = 4;
const SCM_RIGHTS: c_int = 1;
const MSG_DONTWAIT_LINUX: c_int = 0x40;
const MSG_NOSIGNAL: c_int = 0x4000;
const EAGAIN_LINUX: c_int = 11;
const D_ENOBUFS: c_long = 55;
const O_RDONLY_CLOEXEC: c_int = 0x80000;
const O_NONBLOCK_LINUX: c_int = 0o4000;
const F_GETFL: c_int = 3;
const F_SETFL: c_int = 4;
const F_SETFD: c_int = 2;
const FD_CLOEXEC: c_int = 1;
const EPERM_LINUX: c_int = 1;
const EINPROGRESS_LINUX: c_int = 115;
const SYS_READ: c_long = 0;
const SYS_OPEN: c_long = 2;
const SYS_FSTAT: c_long = 5;
const SYS_MMAP: c_long = 9;
const SYS_SOCKET: c_long = 41;
const SYS_EVENTFD2: c_long = 290;
const EFD_NONBLOCK: c_int = 0o4000;
const EFD_CLOEXEC: c_int = 0o2000000;
const PROT_READ_LINUX: c_int = 1;
const MAP_PRIVATE_ANON_LINUX: c_int = 0x22;
const S_IFMT: u32 = 0o170000;
const S_IFSOCK: u32 = 0o140000;
const TCSANOW: c_int = 0;
const TCSADRAIN: c_int = 1;
const TCSAFLUSH: c_int = 2;
const FIONREAD_LINUX: c_ulong = 0x541b;
const TIOCGWINSZ_LINUX: c_ulong = 0x5413;
const TIOCSWINSZ_LINUX: c_ulong = 0x5414;
const TIOCSCTTY_LINUX: c_ulong = 0x540e;
const TIOCNOTTY_LINUX: c_ulong = 0x5422;
const TIOCOUTQ_LINUX: c_ulong = 0x5411;
const TIOCSTI_LINUX: c_ulong = 0x5412;

const KEV_MAX_FD: usize = 4096;
const FSEV_MAX_FD: usize = 4096;
const ICMP_MAX_FD: usize = 4096;
const BPF_MAX_FD: usize = 4096;

#[repr(C)]
struct Timeval {
    tv_sec: i64,
    tv_usec: i64,
}

#[repr(C)]
struct Iovec {
    iov_base: *mut c_void,
    iov_len: usize,
}

#[repr(C)]
struct Msghdr {
    msg_name: *mut c_void,
    msg_namelen: u32,
    _pad0: u32,
    msg_iov: *mut Iovec,
    msg_iovlen: usize,
    msg_control: *mut c_void,
    msg_controllen: usize,
    msg_flags: c_int,
    _pad1: c_int,
}

#[repr(C)]
struct Cmsghdr {
    cmsg_len: usize,
    cmsg_level: c_int,
    cmsg_type: c_int,
}

#[repr(C)]
struct Dmsghdr {
    name: u64,
    namelen: u32,
    pad0: u32,
    iov: u64,
    iovlen: i32,
    pad1: i32,
    control: u64,
    controllen: u32,
    flags: i32,
}

const _: () = {
    assert!(mem::size_of::<Dmsghdr>() == 48);
    assert!(mem::size_of::<Cmsghdr>() == 16);
    assert!(mem::size_of::<Msghdr>() == 56);
};

extern "C" {
    static tahoe_root: *const c_char;
    fn tahoe_host_passthrough(p: *const c_char) -> c_int;
    fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn pipe(fds: *mut c_int) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn ioctl(fd: c_int, req: c_ulong, ...) -> c_int;
    fn isatty(fd: c_int) -> c_int;
    fn tcgetattr(fd: c_int, t: *mut LinuxTermios) -> c_int;
    fn tcsetattr(fd: c_int, when: c_int, t: *const LinuxTermios) -> c_int;
    fn tcgetpgrp(fd: c_int) -> c_int;
    fn tcsetpgrp(fd: c_int, pgrp: c_int) -> c_int;
    fn socketpair(domain: c_int, kind: c_int, proto: c_int, sv: *mut c_int) -> c_int;
    fn bind(fd: c_int, addr: *const c_void, len: u32) -> c_int;
    fn connect(fd: c_int, addr: *const c_void, len: u32) -> c_int;
    fn listen(fd: c_int, backlog: c_int) -> c_int;
    fn accept(fd: c_int, addr: *mut c_void, len: *mut u32) -> c_int;
    fn getsockname(fd: c_int, addr: *mut c_void, len: *mut u32) -> c_int;
    fn getpeername(fd: c_int, addr: *mut c_void, len: *mut u32) -> c_int;
    fn shutdown(fd: c_int, how: c_int) -> c_int;
    fn setsockopt(fd: c_int, level: c_int, opt: c_int, val: *const c_void, len: u32) -> c_int;
    fn getsockopt(fd: c_int, level: c_int, opt: c_int, val: *mut c_void, len: *mut u32) -> c_int;
    fn sendto(
        fd: c_int,
        buf: *const c_void,
        len: usize,
        flags: c_int,
        addr: *const c_void,
        addrlen: u32,
    ) -> isize;
    fn recvfrom(
        fd: c_int,
        buf: *mut c_void,
        len: usize,
        flags: c_int,
        addr: *mut c_void,
        addrlen: *mut u32,
    ) -> isize;
    fn sendmsg(fd: c_int, msg: *const c_void, flags: c_int) -> isize;
    fn recvmsg(fd: c_int, msg: *mut c_void, flags: c_int) -> isize;
    fn strerror(errnum: c_int) -> *const c_char;
    fn malloc(size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    fn syscall(n: c_long, ...) -> c_long;
}

static SOCK_NOSIGPIPE: [AtomicU8; FD_INTERNAL_LIMIT as usize] =
    [const { AtomicU8::new(0) }; FD_INTERNAL_LIMIT as usize];
static SOCK_UNIX_DGRAM: [AtomicU8; FD_INTERNAL_LIMIT as usize] =
    [const { AtomicU8::new(0) }; FD_INTERNAL_LIMIT as usize];
static COALITION_NEXT: AtomicU64 = AtomicU64::new(100);

struct KevState {
    ino: [u64; KEV_MAX_FD],
    peer: [c_int; KEV_MAX_FD],
    vendors: TablaKevVendor,
}

static KEV: Cerrojo<KevState> = Cerrojo::nuevo(KevState {
    ino: [0; KEV_MAX_FD],
    peer: [0; KEV_MAX_FD],
    vendors: TablaKevVendor::nueva(),
});

struct FsevState {
    fd: [u8; FSEV_MAX_FD],
    keep: [c_int; FSEV_MAX_FD],
}

static FSEV: Cerrojo<FsevState> = Cerrojo::nuevo(FsevState {
    fd: [0; FSEV_MAX_FD],
    keep: [0; FSEV_MAX_FD],
});

struct IcmpState {
    emul: [u8; ICMP_MAX_FD],
    id: [u16; ICMP_MAX_FD],
}

static ICMP: Cerrojo<IcmpState> = Cerrojo::nuevo(IcmpState {
    emul: [0; ICMP_MAX_FD],
    id: [0; ICMP_MAX_FD],
});

struct BpfState {
    ino: [u64; BPF_MAX_FD],
    peer: [c_int; BPF_MAX_FD],
    ifname: [[u8; 16]; BPF_MAX_FD],
}

static BPF: Cerrojo<BpfState> = Cerrojo::nuevo(BpfState {
    ino: [0; BPF_MAX_FD],
    peer: [0; BPF_MAX_FD],
    ifname: [[0; 16]; BPF_MAX_FD],
});
static BPF_OPEN_EVER: AtomicU8 = AtomicU8::new(0);

struct RouteState {
    ino: [u64; BPF_MAX_FD],
    peer: [c_int; BPF_MAX_FD],
}

static ROUTE: Cerrojo<RouteState> = Cerrojo::nuevo(RouteState {
    ino: [0; BPF_MAX_FD],
    peer: [0; BPF_MAX_FD],
});

struct BufTemp(*mut u8, usize);
impl BufTemp {
    fn nuevo(len: usize) -> Option<Self> {
        // SAFETY: `malloc` devuelve memoria propia o NULL.
        let p = unsafe { malloc(len) }.cast::<u8>();
        if p.is_null() { None } else { Some(Self(p, len)) }
    }
    fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: `self.0` es válido para `self.1` bytes durante la vida de `self`.
        unsafe { slice::from_raw_parts_mut(self.0, self.1) }
    }
}
impl Drop for BufTemp {
    fn drop(&mut self) {
        // SAFETY: `self.0` fue asignado con `malloc`.
        unsafe { free(self.0.cast()) };
    }
}

fn root_bytes() -> &'static [u8] {
    // SAFETY: `tahoe_root` es inmutable tras el arranque del emulador.
    let p = unsafe { tahoe_root };
    if p.is_null() {
        b""
    } else {
        // SAFETY: `p` es una cadena C válida.
        unsafe { CStr::from_ptr(p) }.to_bytes()
    }
}

fn fstat_raw(fd: c_int) -> Option<(u64, u32)> {
    // `struct stat` de Linux x86_64: 144 bytes, `st_ino` en +8 (u64), `st_mode` en +24 (u32).
    let mut st = [0u8; 144];
    // SAFETY: `SYS_fstat` escribe 144 bytes en `st`.
    if unsafe { syscall(SYS_FSTAT, fd, st.as_mut_ptr()) } != 0 {
        return None;
    }
    let ino = u64::from_ne_bytes([st[8], st[9], st[10], st[11], st[12], st[13], st[14], st[15]]);
    let mode = u32::from_ne_bytes([st[24], st[25], st[26], st[27]]);
    Some((ino, mode))
}

fn sock_state_new(fd: c_int) {
    if fd >= 0 && (fd as usize) < FD_INTERNAL_LIMIT as usize {
        SOCK_NOSIGPIPE[fd as usize].store(0, Ordering::Relaxed);
        SOCK_UNIX_DGRAM[fd as usize].store(0, Ordering::Relaxed);
    }
}

fn sock_unix_dgram_set(fd: c_int, v: bool) {
    if fd >= 0 && (fd as usize) < FD_INTERNAL_LIMIT as usize {
        SOCK_UNIX_DGRAM[fd as usize].store(u8::from(v), Ordering::Relaxed);
    }
}

fn sock_is_unix_dgram(fd: c_int) -> bool {
    fd >= 0
        && (fd as usize) < FD_INTERNAL_LIMIT as usize
        && SOCK_UNIX_DGRAM[fd as usize].load(Ordering::Relaxed) != 0
}

fn sock_nosigpipe_get(fd: c_int) -> c_int {
    if fd >= 0 && (fd as usize) < FD_INTERNAL_LIMIT as usize {
        c_int::from(SOCK_NOSIGPIPE[fd as usize].load(Ordering::Relaxed))
    } else {
        0
    }
}

fn sa_in_con_root(d: &[u8]) -> Result<([u8; 128], u32), c_long> {
    let passthrough = if d.len() >= 2 && d[1] == 1 {
        let mut g = [0u8; 128];
        let pl = (d.len() - 2).min(107);
        g[..pl].copy_from_slice(&d[2..2 + pl]);
        // SAFETY: `g` termina en NUL.
        unsafe { tahoe_host_passthrough(g.as_ptr().cast()) != 0 }
    } else {
        false
    };
    sa_in(d, root_bytes(), passthrough).map_err(|e| -c_long::from(e))
}

fn is_kev(fd: c_int) -> bool {
    if fd < 0 || (fd as usize) >= KEV_MAX_FD {
        return false;
    }
    let esperado = KEV.bloquear().ino[fd as usize];
    if esperado == 0 {
        return false;
    }
    fstat_raw(fd).is_some_and(|(ino, _)| ino == esperado)
}

fn kev_socket() -> c_long {
    let mut sv = [0 as c_int; 2];
    if unsafe { socketpair(c_int::from(AF_UNIX_LINUX), SOCK_DGRAM, 0, sv.as_mut_ptr()) } < 0 {
        return err_darwin();
    }
    if sv[0] < 0 || (sv[0] as usize) >= KEV_MAX_FD {
        unsafe {
            close(sv[0]);
            close(sv[1]);
        }
        return -D_EMFILE;
    }
    unsafe {
        let _ = fcntl(sv[1], F_SETFD, FD_CLOEXEC);
        sv[1] = fd_hi(sv[1]);
    }
    let ino = fstat_raw(sv[0]).map_or(0, |(i, _)| i);
    let mut old_peer = -1;
    {
        let mut k = KEV.bloquear();
        let idx = sv[0] as usize;
        if k.ino[idx] != 0 && k.peer[idx] > 0 {
            old_peer = k.peer[idx];
        }
        k.ino[idx] = ino;
        k.peer[idx] = sv[1];
    }
    if old_peer > 0 {
        unsafe { close(old_peer) };
    }
    sock_state_new(sv[0]);
    c_long::from(sv[0])
}

fn is_icmp(fd: c_int) -> bool {
    fd >= 0 && (fd as usize) < ICMP_MAX_FD && ICMP.bloquear().emul[fd as usize] != 0
}

fn icmp_note_send_guest(fd: c_int, addr: u64, len: usize) {
    if len >= 8 && is_icmp(fd) {
        let mut h = [0u8; 8];
        if leer_invitado(addr, &mut h).is_ok() {
            let id = u16::from_ne_bytes([h[4], h[5]]);
            ICMP.bloquear().id[fd as usize] = id;
        }
    }
}

fn icmp_id_get(fd: c_int) -> u16 {
    if fd >= 0 && (fd as usize) < ICMP_MAX_FD {
        ICMP.bloquear().id[fd as usize]
    } else {
        0
    }
}

fn alloc_dgram_pair(nonblock: bool, cloexec_front: bool) -> Result<(c_int, c_int, u64), c_long> {
    let mut sv = [0 as c_int; 2];
    if unsafe { socketpair(c_int::from(AF_UNIX_LINUX), SOCK_DGRAM, 0, sv.as_mut_ptr()) } < 0 {
        return Err(err_darwin());
    }
    if sv[0] < 0 || (sv[0] as usize) >= BPF_MAX_FD {
        unsafe {
            close(sv[0]);
            close(sv[1]);
        }
        return Err(-D_EMFILE);
    }
    unsafe {
        if nonblock {
            let fl = fcntl(sv[0], F_GETFL);
            if fl >= 0 {
                let _ = fcntl(sv[0], F_SETFL, fl | O_NONBLOCK_LINUX);
            }
        }
        if cloexec_front {
            let _ = fcntl(sv[0], F_SETFD, FD_CLOEXEC);
        }
        let _ = fcntl(sv[1], F_SETFD, FD_CLOEXEC);
        sv[1] = fd_hi(sv[1]);
    }
    let ino = fstat_raw(sv[0]).map_or(0, |(i, _)| i);
    Ok((sv[0], sv[1], ino))
}

fn route_socket() -> c_long {
    let (fd, peer, ino) = match alloc_dgram_pair(true, false) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut old_peer = -1;
    {
        let mut rt = ROUTE.bloquear();
        let idx = fd as usize;
        if rt.ino[idx] != 0 && rt.peer[idx] > 0 {
            old_peer = rt.peer[idx];
        }
        rt.ino[idx] = ino;
        rt.peer[idx] = peer;
    }
    if old_peer > 0 {
        unsafe { close(old_peer) };
    }
    sock_state_new(fd);
    c_long::from(fd)
}

/// Abre un descriptor emulado para `/dev/bpf*` (no bloqueante, `SOCK_DGRAM` UNIX).
#[unsafe(no_mangle)]
pub extern "C" fn bpf_open() -> c_int {
    let Ok((fd, peer, ino)) = alloc_dgram_pair(true, true) else {
        return -1;
    };
    let mut old_peer = -1;
    {
        let mut b = BPF.bloquear();
        let idx = fd as usize;
        if b.ino[idx] != 0 && b.peer[idx] > 0 {
            old_peer = b.peer[idx];
        }
        b.ino[idx] = ino;
        b.peer[idx] = peer;
        b.ifname[idx] = *b"en0\0\0\0\0\0\0\0\0\0\0\0\0\0";
    }
    if old_peer > 0 {
        unsafe { close(old_peer) };
    }
    BPF_OPEN_EVER.store(1, Ordering::Relaxed);
    fd
}

/// Comprueba rápido (sin candado) si algún proceso abrió `/dev/bpf*`.
pub(crate) fn bpf_activo() -> bool {
    BPF_OPEN_EVER.load(Ordering::Relaxed) != 0
}

fn leer_proc_pequeno(path: *const c_char, buf: &mut [u8]) -> usize {
    // SAFETY: `path` es un literal C NUL-terminado y `buf` es escribible.
    let fd = unsafe { syscall(SYS_OPEN, path, O_RDONLY_CLOEXEC, 0) } as c_int;
    if fd < 0 {
        return 0;
    }
    let mut tot = 0usize;
    while tot < buf.len() {
        // SAFETY: `fd` abierto y `buf[tot..]` escribible.
        let n = unsafe { syscall(SYS_READ, fd as c_long, buf.as_mut_ptr().add(tot), buf.len() - tot) };
        if n <= 0 {
            break;
        }
        tot += n as usize;
    }
    // SAFETY: cierra `fd`.
    unsafe { close(fd) };
    tot
}

/// Si `fd` es un `/dev/bpf*` virtual y el paquete escrito es una solicitud ARP a puerta,
/// drena el paquete saliente e inyecta la respuesta ARP con cabecera BPF en el descriptor.
pub(crate) fn bpf_post_write(fd: c_int, data: &[u8]) {
    if !bpf_activo() || !is_bpf(fd) {
        return;
    }
    let peer = BPF.bloquear().peer[fd as usize];
    bpf_drain_peer(peer);
    if peer <= 0 || data.len() < 42 || data[12..14] != [0x08, 0x06] || data[20..22] != [0, 1] {
        return;
    }
    let tpa = [data[38], data[39], data[40], data[41]];
    let mut arp_buf = [0u8; 4096];
    let n = leer_proc_pequeno(c"/proc/net/arp".as_ptr(), &mut arp_buf);
    let target_mac = parsear_mac_proc_arp(&arp_buf[..n], tpa)
        .unwrap_or([0x02, 0x00, 0x54, 0x41, 0x48, 0x01]);
    let ts = super::candado::reloj(0);
    if let Some(pkt) = construir_respuesta_arp_bpf(data, target_mac, ts.tv_sec as i32, (ts.tv_nsec / 1000) as i32) {
        // SAFETY: `peer` es un socket UNIX DGRAM válido del par BPF; envía los 60 bytes sin bloquear.
        unsafe {
            sendto(
                peer,
                pkt.as_ptr().cast(),
                pkt.len(),
                MSG_DONTWAIT_LINUX,
                ptr::null(),
                0,
            );
        }
    }
}

fn is_bpf(fd: c_int) -> bool {
    if fd < 0 || (fd as usize) >= BPF_MAX_FD {
        return false;
    }
    let esperado = BPF.bloquear().ino[fd as usize];
    if esperado == 0 {
        return false;
    }
    fstat_raw(fd).is_some_and(|(ino, _)| ino == esperado)
}

fn bpf_drain_peer(peer: c_int) {
    if peer <= 0 {
        return;
    }
    let mut tmp = [0u8; 512];
    loop {
        let n = unsafe { recvfrom(peer, tmp.as_mut_ptr().cast(), tmp.len(), MSG_DONTWAIT_LINUX, ptr::null_mut(), ptr::null_mut()) };
        if n <= 0 {
            break;
        }
    }
}

fn bpf_ioctl(fd: c_int, req: u32, arg: u64) -> Option<c_long> {
    if ((req >> 8) & 0xff) != u32::from(b'B') || !is_bpf(fd) {
        return None;
    }
    let nr = req & 0xff;
    let len = ((req >> 16) & 0x1fff) as usize;
    match nr {
        102 => {
            // BIOCGBLEN (0x40044266) / BIOCSBLEN (0xc0044266)
            if (req & 0x8000_0000) != 0 {
                let v = leer_u32(arg).unwrap_or(4096).clamp(1024, 65536);
                Some(escribir_u32(arg, v).map_or_else(|e| e, |()| 0))
            } else {
                Some(escribir_u32(arg, 4096).map_or_else(|e| e, |()| 0))
            }
        }
        104 => {
            // BIOCFLUSH
            let peer = BPF.bloquear().peer[fd as usize];
            bpf_drain_peer(peer);
            Some(0)
        }
        106 => {
            // BIOCGDLT -> DLT_EN10MB (1)
            Some(escribir_u32(arg, 1).map_or_else(|e| e, |()| 0))
        }
        107 => {
            // BIOCGETIF
            let ifn = BPF.bloquear().ifname[fd as usize];
            Some(escribir_invitado(arg, &ifn).map_or_else(|e| e, |()| 0))
        }
        108 => {
            // BIOCSETIF
            let mut ifn = [0u8; 16];
            if let Err(e) = leer_invitado(arg, &mut ifn) {
                return Some(e);
            }
            BPF.bloquear().ifname[fd as usize] = ifn;
            Some(0)
        }
        113 => {
            // BIOCVERSION (bv_major=1, bv_minor=1)
            Some(escribir_invitado(arg, &[1, 0, 1, 0]).map_or_else(|e| e, |()| 0))
        }
        121 => {
            // BIOCGDLTLIST
            let bfl_len = leer_u32(arg).unwrap_or(0);
            let mut uptr_b = [0u8; 8];
            let _ = leer_invitado(arg.wrapping_add(8), &mut uptr_b);
            let bfl_list = u64::from_ne_bytes(uptr_b);
            if bfl_list != 0 && bfl_len >= 1 {
                let _ = escribir_u32(bfl_list, 1);
            }
            Some(escribir_u32(arg, 1).map_or_else(|e| e, |()| 0))
        }
        _ => {
            if (req & 0x4000_0000) != 0 && len > 0 && len <= 256 && arg != 0 {
                let z = [0u8; 256];
                return Some(escribir_invitado(arg, &z[..len]).map_or_else(|e| e, |()| 0));
            }
            Some(0)
        }
    }
}

/// Abre un descriptor emulado para `/dev/fsevents`.
// SAFETY: símbolo único que coincide con `int fsevents_open(void)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn fsevents_open() -> c_int {
    // SAFETY: ruta literal terminada en NUL.
    let fd = unsafe { open(c"/dev/null".as_ptr(), O_RDONLY_CLOEXEC) };
    if fd >= 0 && (fd as usize) < FSEV_MAX_FD {
        FSEV.bloquear().fd[fd as usize] = 1;
    }
    fd
}

fn fsev_ioctl(fd: c_int, req: u32, arg: u64) -> Option<c_long> {
    if fd < 0 || (fd as usize) >= FSEV_MAX_FD || ((req >> 8) & 0xff) != u32::from(b's') {
        return None;
    }
    if FSEV.bloquear().fd[fd as usize] == 0 {
        return None;
    }
    match req & 0xff {
        1 => {
            // FSEVENTS_CLONE
            let mut a = [0u8; 24];
            if let Err(e) = leer_invitado(arg, &mut a) {
                return Some(e);
            }
            let fd_out_addr = u64::from_ne_bytes([
                a[16], a[17], a[18], a[19], a[20], a[21], a[22], a[23],
            ]);
            let mut p = [0 as c_int; 2];
            if unsafe { pipe(p.as_mut_ptr()) } < 0 {
                return Some(err_darwin());
            }
            // SAFETY: movemos el extremo de escritura al rango interno del emulador.
            p[1] = unsafe { fd_hi(p[1]) };
            if p[0] >= 0 && (p[0] as usize) < FSEV_MAX_FD {
                let mut st = FSEV.bloquear();
                st.fd[p[0] as usize] = 2;
                st.keep[p[0] as usize] = p[1];
            }
            unsafe {
                let _ = fcntl(p[1], F_SETFD, FD_CLOEXEC);
            }
            Some(escribir_u32(fd_out_addr, p[0] as u32).map_or_else(|e| e, |()| 0))
        }
        103 => Some(escribir_u64(arg, 0).map_or_else(|e| e, |()| 0)),
        _ => Some(0),
    }
}

fn tty_ioctl(fd: c_int, req: u32, arg: u64) -> Option<c_long> {
    match req {
        0x4048_7413 => {
            // TIOCGETA
            let mut t = LinuxTermios {
                c_iflag: 0, c_oflag: 0, c_cflag: 0, c_lflag: 0, c_line: 0,
                c_cc: [0; 32], _pad: [0; 3], c_ispeed: 0, c_ospeed: 0,
            };
            if unsafe { tcgetattr(fd, &mut t) } < 0 {
                return Some(err_darwin());
            }
            let d = term_to_darwin(&t);
            // SAFETY: `DarwinTermios` es `#[repr(C)]` de 72 bytes sin relleno sin inicializar.
            let bytes = unsafe {
                slice::from_raw_parts((&d as *const DarwinTermios).cast::<u8>(), mem::size_of::<DarwinTermios>())
            };
            Some(escribir_invitado(arg, bytes).map_or_else(|e| e, |()| 0))
        }
        0x8048_7414 | 0x8048_7415 | 0x8048_7416 => {
            // TIOCSETA / TIOCSETAW / TIOCSETAF
            let mut raw = [0u8; mem::size_of::<DarwinTermios>()];
            if let Err(e) = leer_invitado(arg, &mut raw) {
                return Some(e);
            }
            // SAFETY: todos los patrones de bits son válidos para `DarwinTermios`.
            let d: DarwinTermios = unsafe { ptr::read_unaligned(raw.as_ptr().cast()) };
            let mut t = LinuxTermios {
                c_iflag: 0, c_oflag: 0, c_cflag: 0, c_lflag: 0, c_line: 0,
                c_cc: [0; 32], _pad: [0; 3], c_ispeed: 0, c_ospeed: 0,
            };
            if unsafe { tcgetattr(fd, &mut t) } < 0 {
                return Some(err_darwin());
            }
            term_to_linux(&d, &mut t);
            let when = match req {
                0x8048_7414 => TCSANOW,
                0x8048_7415 => TCSADRAIN,
                _ => TCSAFLUSH,
            };
            Some(if unsafe { tcsetattr(fd, when, &t) } < 0 { err_darwin() } else { 0 })
        }
        0x4008_7468 => {
            // TIOCGWINSZ (8 bytes)
            let mut w = [0u8; 8];
            if unsafe { ioctl(fd, TIOCGWINSZ_LINUX, w.as_mut_ptr()) } < 0 {
                return Some(err_darwin());
            }
            Some(escribir_invitado(arg, &w).map_or_else(|e| e, |()| 0))
        }
        0x8008_7467 => {
            // TIOCSWINSZ (8 bytes)
            let mut w = [0u8; 8];
            if let Err(e) = leer_invitado(arg, &mut w) {
                return Some(e);
            }
            Some(if unsafe { ioctl(fd, TIOCSWINSZ_LINUX, w.as_ptr()) } < 0 { err_darwin() } else { 0 })
        }
        0x4004_7477 => {
            // TIOCGPGRP
            let g = unsafe { tcgetpgrp(fd) };
            if g < 0 {
                return Some(err_darwin());
            }
            Some(escribir_u32(arg, g as u32).map_or_else(|e| e, |()| 0))
        }
        0x8004_7476 => {
            // TIOCSPGRP
            let g = match leer_u32(arg) {
                Ok(v) => v as c_int,
                Err(e) => return Some(e),
            };
            Some(if unsafe { tcsetpgrp(fd, g) } < 0 { err_darwin() } else { 0 })
        }
        0x2000_7461 => Some(if unsafe { ioctl(fd, TIOCSCTTY_LINUX, 0 as c_int) } < 0 { err_darwin() } else { 0 }),
        0x2000_7471 => Some(if unsafe { ioctl(fd, TIOCNOTTY_LINUX) } < 0 { err_darwin() } else { 0 }),
        0x4004_7473 => {
            let mut n: c_int = 0;
            if unsafe { ioctl(fd, TIOCOUTQ_LINUX, &mut n) } < 0 {
                return Some(err_darwin());
            }
            Some(escribir_u32(arg, n as u32).map_or_else(|e| e, |()| 0))
        }
        0x8001_7472 => {
            let mut ch = [0u8; 1];
            if let Err(e) = leer_invitado(arg, &mut ch) {
                return Some(e);
            }
            Some(if unsafe { ioctl(fd, TIOCSTI_LINUX, ch.as_ptr()) } < 0 { err_darwin() } else { 0 })
        }
        0x4004_667a => {
            // FIODTYPE
            if unsafe { isatty(fd) } == 0 {
                return Some(-D_ENOTTY);
            }
            Some(escribir_u32(arg, 3).map_or_else(|e| e, |()| 0))
        }
        _ => None,
    }
}

unsafe extern "C" fn net_ioctl(c: *mut Ctx) -> c_long {
    let (fd, req, arg) = unsafe { ((*c).a[0] as c_int, (*c).a[1] as u32, (*c).a[2]) };
    match req {
        0x8004_667e => {
            // FIONBIO
            let on = match leer_u32(arg) {
                Ok(v) => v as c_int,
                Err(e) => return e,
            };
            let fl = unsafe { fcntl(fd, F_GETFL) };
            if fl < 0 {
                return err_darwin();
            }
            let nfl = if on != 0 { fl | O_NONBLOCK_LINUX } else { fl & !O_NONBLOCK_LINUX };
            return if unsafe { fcntl(fd, F_SETFL, nfl) } < 0 { err_darwin() } else { 0 };
        }
        0x4004_667f => {
            // FIONREAD
            let mut v: c_int = 0;
            if unsafe { ioctl(fd, FIONREAD_LINUX, &mut v) } < 0 {
                return err_darwin();
            }
            return escribir_u32(arg, v as u32).map_or_else(|e| e, |()| 0);
        }
        0x2000_6601 => return if unsafe { fcntl(fd, F_SETFD, FD_CLOEXEC) } < 0 { err_darwin() } else { 0 },
        0x2000_6602 => return if unsafe { fcntl(fd, F_SETFD, 0 as c_int) } < 0 { err_darwin() } else { 0 },
        _ => {}
    }
    if let Some(r) = fsev_ioctl(fd, req, arg) {
        return r;
    }
    if let Some(r) = bpf_ioctl(fd, req, arg) {
        return r;
    }
    if let Some(r) = tty_ioctl(fd, req, arg) {
        return r;
    }
    if is_kev(fd) {
        match req {
            0x4004_6501 => return escribir_u32(arg, 0).map_or_else(|e| e, |()| 0),
            0x800c_6502 => return 0,
            0x400c_6503 => return escribir_invitado(arg, &[0u8; 12]).map_or_else(|e| e, |()| 0),
            0xc0cc_6504 => {
                let mut v = [0u8; 204];
                if let Err(e) = leer_invitado(arg, &mut v) {
                    return e;
                }
                v[203] = 0;
                let nlen = v[4..].iter().position(|&b| b == 0).unwrap_or(199);
                let code = KEV.bloquear().vendors.resolver(&v[4..4 + nlen]);
                if code == 0 {
                    return -D_ENOENT;
                }
                return escribir_u32(arg, code).map_or_else(|e| e, |()| 0);
            }
            _ => {}
        }
    }
    if ((req >> 8) & 0xff) == u32::from(b'i') {
        if fstat_raw(fd).is_some_and(|(_, mode)| (mode & S_IFMT) == S_IFSOCK) {
            let nr = req & 0xff;
            let len = ((req >> 16) & 0x1fff) as usize;
            let mut dname = [0u8; 17];
            if arg != 0 {
                let _ = leer_invitado(arg, &mut dname[..16]);
            }
            let dlen = dname[..16].iter().position(|&b| b == 0).unwrap_or(16);
            dname[dlen] = 0;
            let is_lo0 = &dname[..dlen] == b"lo0";
            let mut lifr = [0u8; 40];
            let has_lif = unsafe {
                crate::sysctl_ffi::net_name_to_linux(
                    dname.as_ptr().cast(),
                    lifr.as_mut_ptr().cast(),
                    16,
                ) == 0
            };
            match nr {
                // SIOCSIFFLAGS(16), SIOCDIFADDR(25), SIOCAIFADDR(26), SIOCAUTOADDR(38),
                // SIOCPROTOATTACH(80), SIOCSDEFIFACE_IN6(85), SIOCSIFINFO_FLAGS(87),
                // SIOCPROTOATTACH_IN6(110), SIOCLL_START(130), SIOCSIFCONSTRAINED(205)
                16 | 25 | 26 | 38 | 80 | 85 | 87 | 110 | 130 | 205 => return 0,
                // SIOCGIFFLAGS(17)
                17 if len >= 20 => {
                    let df: i16 = if has_lif && unsafe { ioctl(fd, 0x8913, lifr.as_mut_ptr()) } == 0 {
                        let lf = i16::from_ne_bytes([lifr[16], lifr[17]]) as u32;
                        let mut res = 0u32;
                        if lf & 1 != 0 { res |= 1; }         // UP
                        if lf & 2 != 0 { res |= 2; }         // BROADCAST
                        if lf & 8 != 0 { res |= 8; }         // LOOPBACK
                        if lf & 0x10 != 0 { res |= 0x10; }   // POINTOPOINT
                        if lf & 0x40 != 0 { res |= 0x40; }   // RUNNING
                        if lf & 0x80 != 0 { res |= 0x80; }   // NOARP
                        if lf & 0x100 != 0 { res |= 0x100; } // PROMISC
                        if lf & 0x200 != 0 { res |= 0x200; } // ALLMULTI
                        if lf & 0x1000 != 0 { res |= 0x8000; } // MULTICAST
                        res |= 0x800; // SIMPLEX
                        res as i16
                    } else if is_lo0 {
                        0x8049u16 as i16
                    } else {
                        0x8843u16 as i16
                    };
                    return escribir_invitado(arg.wrapping_add(16), &df.to_ne_bytes())
                        .map_or_else(|e| e, |()| 0);
                }
                // SIOCGIFADDR(33) / SIOCGIFNETMASK(37)
                33 | 37 if len >= 32 => {
                    let lreq: c_ulong = if nr == 33 { 0x8915 } else { 0x891b };
                    if has_lif && unsafe { ioctl(fd, lreq, lifr.as_mut_ptr()) } == 0 {
                        let mut dsa = [0u8; 16];
                        dsa[0] = 16;
                        dsa[1] = 2; // AF_INET
                        dsa[4..8].copy_from_slice(&lifr[20..24]);
                        return escribir_invitado(arg.wrapping_add(16), &dsa)
                            .map_or_else(|e| e, |()| 0);
                    }
                    return -D_ENOENT;
                }
                // SIOCGIFMTU(51)
                51 if len >= 20 => {
                    let mtu: i32 = if has_lif && unsafe { ioctl(fd, 0x8921, lifr.as_mut_ptr()) } == 0 {
                        i32::from_ne_bytes([lifr[16], lifr[17], lifr[18], lifr[19]])
                    } else if is_lo0 {
                        16384
                    } else {
                        1500
                    };
                    return escribir_invitado(arg.wrapping_add(16), &mtu.to_ne_bytes())
                        .map_or_else(|e| e, |()| 0);
                }
                // SIOCGIFMEDIA(56)
                56 if len >= 36 => {
                    if is_lo0 {
                        let z = [0u8; 20];
                        return escribir_invitado(arg.wrapping_add(16), &z)
                            .map_or_else(|e| e, |()| 0);
                    }
                    let req_cnt = leer_u32(arg.wrapping_add(32)).unwrap_or(0);
                    let ulist = if len >= 48 {
                        let mut b = [0u8; 8];
                        let _ = leer_invitado(arg.wrapping_add(40), &mut b);
                        u64::from_ne_bytes(b)
                    } else {
                        0
                    };
                    // IFM_ETHER (0x20) | IFM_1000_T (0x10) | IFM_FDX (0x100000)
                    let media: u32 = 0x0010_0030;
                    let status: u32 = 3; // IFM_AVALID | IFM_ACTIVE
                    let mut hdr = [0u8; 20];
                    hdr[0..4].copy_from_slice(&media.to_ne_bytes());
                    hdr[8..12].copy_from_slice(&status.to_ne_bytes());
                    hdr[12..16].copy_from_slice(&media.to_ne_bytes());
                    hdr[16..20].copy_from_slice(&1u32.to_ne_bytes());
                    if req_cnt >= 1 && ulist != 0 {
                        let _ = escribir_u32(ulist, media);
                    }
                    return escribir_invitado(arg.wrapping_add(16), &hdr)
                        .map_or_else(|e| e, |()| 0);
                }
                // SIOCGIFDEVMTU(68)
                68 if len >= 28 => {
                    let mut dm = [0u8; 12];
                    dm[0..4].copy_from_slice(&1500i32.to_ne_bytes());
                    dm[4..8].copy_from_slice(&68i32.to_ne_bytes());
                    dm[8..12].copy_from_slice(&1500i32.to_ne_bytes());
                    return escribir_invitado(arg.wrapping_add(16), &dm)
                        .map_or_else(|e| e, |()| 0);
                }
                // IPv6/ND6 consultas: SIOCGIFAFLAG_IN6(73), SIOCGIFINFO_IN6(76),
                // SIOCGIFALIFETIME_IN6(81), OSIOCGIFINFO_IN6(108)
                73 | 76 | 81 | 108 if len > 16 && len <= 512 => {
                    let z = [0u8; 512];
                    return escribir_invitado(arg.wrapping_add(16), &z[..len - 16])
                        .map_or_else(|e| e, |()| 0);
                }
                // SIOCGIFEFLAGS(142)
                142 if len >= 24 => {
                    return escribir_u64(arg.wrapping_add(16), 0).map_or_else(|e| e, |()| 0);
                }
                // SIOCGIFXFLAGS(157)
                157 if len >= 24 => {
                    return escribir_u64(arg.wrapping_add(16), 0).map_or_else(|e| e, |()| 0);
                }
                // SIOCGIFTYPE(159): [ift_type, ift_family, ift_subfamily]
                159 if len >= 28 => {
                    let mut it = [0u8; 12];
                    if is_lo0 {
                        it[0..4].copy_from_slice(&24u32.to_ne_bytes()); // IFT_LOOP
                        it[4..8].copy_from_slice(&1u32.to_ne_bytes()); // IFRTYPE_FAMILY_LOOPBACK
                    } else {
                        it[0..4].copy_from_slice(&6u32.to_ne_bytes()); // IFT_ETHER
                        it[4..8].copy_from_slice(&2u32.to_ne_bytes()); // IFRTYPE_FAMILY_ETHERNET
                    }
                    return escribir_invitado(arg.wrapping_add(16), &it)
                        .map_or_else(|e| e, |()| 0);
                }
                // SIOCGIFGENERATIONID(217)
                217 if len >= 24 => {
                    return escribir_u64(arg.wrapping_add(16), 1).map_or_else(|e| e, |()| 0);
                }
                _ => {
                    if unsafe { trace_all != 0 } {
                        unsafe {
                            logf_(
                                c"    ioctl_i(fd=%d, req=0x%x, nr=%u, len=%u) -> ENOENT\n".as_ptr(),
                                fd,
                                req,
                                nr,
                                len as u32,
                            );
                        }
                    }
                }
            }
            return -D_ENOENT;
        }
    }
    if unsafe { trace_all != 0 } {
        unsafe { logf_(c"    ioctl(fd=%d, 0x%x) sin traducir\n".as_ptr(), fd, req) };
    }
    -D_ENOTTY
}

unsafe extern "C" fn net_socket(c: *mut Ctx) -> c_long {
    let (a0, a1, a2) = unsafe { ((*c).a[0] as c_int, (*c).a[1] as c_int, (*c).a[2] as c_int) };
    if a0 == 32 && a2 == 1 {
        return kev_socket();
    }
    if a0 == 17 {
        return route_socket();
    }
    let dom = familia_linux(a0);
    if dom != c_int::from(AF_UNIX_LINUX)
        && dom != c_int::from(AF_INET_LINUX)
        && dom != c_int::from(AF_INET6_LINUX)
    {
        return -D_EAFNOSUPPORT;
    }
    let kind = a1 & 0xff;
    let mut r = unsafe { syscall(SYS_SOCKET, dom, kind, a2) };
    if r < 0
        && unsafe { *__errno_location() } == EPERM_LINUX
        && dom == c_int::from(AF_INET_LINUX)
        && kind == SOCK_RAW
        && a2 == IPPROTO_ICMP
    {
        r = unsafe { syscall(SYS_SOCKET, c_int::from(AF_INET_LINUX), SOCK_DGRAM, IPPROTO_ICMP) };
        if r >= 0 && (r as usize) < ICMP_MAX_FD {
            let mut ic = ICMP.bloquear();
            ic.emul[r as usize] = 1;
            ic.id[r as usize] = 0;
        }
    } else if r >= 0 && (r as usize) < ICMP_MAX_FD {
        ICMP.bloquear().emul[r as usize] = 0;
    }
    if r >= 0 {
        sock_state_new(r as c_int);
        sock_unix_dgram_set(r as c_int, dom == c_int::from(AF_UNIX_LINUX) && kind == SOCK_DGRAM);
        r
    } else {
        err_darwin()
    }
}

unsafe extern "C" fn net_socketpair(c: *mut Ctx) -> c_long {
    let (a0, a1, a2, dst) = unsafe { ((*c).a[0] as c_int, (*c).a[1] as c_int, (*c).a[2] as c_int, (*c).a[3]) };
    let dom = familia_linux(a0);
    let mut fds = [0 as c_int; 2];
    if unsafe { socketpair(dom, a1, a2, fds.as_mut_ptr()) } < 0 {
        return err_darwin();
    }
    let ud = dom == c_int::from(AF_UNIX_LINUX) && (a1 & 0xff) == SOCK_DGRAM;
    sock_state_new(fds[0]);
    sock_state_new(fds[1]);
    sock_unix_dgram_set(fds[0], ud);
    sock_unix_dgram_set(fds[1], ud);
    let mut b = [0u8; 8];
    b[0..4].copy_from_slice(&(fds[0] as i32).to_ne_bytes());
    b[4..8].copy_from_slice(&(fds[1] as i32).to_ne_bytes());
    escribir_invitado(dst, &b).map_or_else(|e| e, |()| 0)
}

fn log_sock_op(op: *const c_char, ls: &[u8; 128], r: c_int) {
    let fam = u16::from_ne_bytes([ls[0], ls[1]]);
    let desc: *const c_char = if fam == AF_UNIX_LINUX {
        ls[2..].as_ptr().cast()
    } else {
        c"inet".as_ptr()
    };
    let res_str = if r < 0 {
        unsafe { strerror(*__errno_location()) }
    } else {
        c"ok".as_ptr()
    };
    unsafe { logf_(c"    %s(%s) -> %s\n".as_ptr(), op, desc, res_str) };
}

unsafe extern "C" fn net_bind(c: *mut Ctx) -> c_long {
    let (fd, addr, len) = unsafe { ((*c).a[0] as c_int, (*c).a[1], (*c).a[2] as u32) };
    let mut sa = [0u8; 128];
    if (len as usize) > sa.len() || leer_invitado(addr, &mut sa[..len as usize]).is_err() {
        return -D_EFAULT;
    }
    let (ls, ll) = match sa_in_con_root(&sa[..len as usize]) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let r = unsafe { bind(fd, ls.as_ptr().cast(), ll) };
    if unsafe { trace_all != 0 } || r < 0 {
        log_sock_op(c"bind".as_ptr(), &ls, r);
    }
    if r < 0 { err_darwin() } else { 0 }
}

unsafe extern "C" fn net_connect(c: *mut Ctx) -> c_long {
    let (fd, addr, len) = unsafe { ((*c).a[0] as c_int, (*c).a[1], (*c).a[2] as u32) };
    let mut sa = [0u8; 128];
    if (len as usize) > sa.len() || leer_invitado(addr, &mut sa[..len as usize]).is_err() {
        return -D_EFAULT;
    }
    let (ls, ll) = match sa_in_con_root(&sa[..len as usize]) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let r = unsafe { connect(fd, ls.as_ptr().cast(), ll) };
    if unsafe { trace_all != 0 } || (r < 0 && unsafe { *__errno_location() } != EINPROGRESS_LINUX) {
        log_sock_op(c"connect".as_ptr(), &ls, r);
    }
    if r < 0 { err_darwin() } else { 0 }
}

unsafe extern "C" fn net_listen(c: *mut Ctx) -> c_long {
    let r = unsafe { listen((*c).a[0] as c_int, (*c).a[1] as c_int) };
    if r < 0 { err_darwin() } else { 0 }
}

fn write_name(nameaddr: u64, lenaddr: u64, l: &[u8; 128], ll: u32) -> c_long {
    if nameaddr == 0 || lenaddr == 0 {
        return 0;
    }
    let llen = (ll as usize).min(l.len());
    let (d, dl) = sa_out(&l[..llen], root_bytes());
    let cap = leer_u32(lenaddr).unwrap_or(0);
    if dl != 0 {
        let n = (dl.min(cap) as usize).min(d.len());
        if escribir_invitado(nameaddr, &d[..n]).is_err() {
            return -D_EFAULT;
        }
    }
    let _ = escribir_u32(lenaddr, dl);
    0
}

unsafe extern "C" fn net_accept(c: *mut Ctx) -> c_long {
    let (fd, a1, a2) = unsafe { ((*c).a[0] as c_int, (*c).a[1], (*c).a[2]) };
    let mut l = [0u8; 128];
    let mut ll = l.len() as u32;
    let r = unsafe { accept(fd, l.as_mut_ptr().cast(), &mut ll) };
    if r < 0 {
        return err_darwin();
    }
    sock_state_new(r);
    let _ = write_name(a1, a2, &l, ll);
    c_long::from(r)
}

unsafe extern "C" fn net_getsockname(c: *mut Ctx) -> c_long {
    let (fd, a1, a2) = unsafe { ((*c).a[0] as c_int, (*c).a[1], (*c).a[2]) };
    let mut l = [0u8; 128];
    let mut ll = l.len() as u32;
    if unsafe { getsockname(fd, l.as_mut_ptr().cast(), &mut ll) } < 0 {
        return err_darwin();
    }
    write_name(a1, a2, &l, ll)
}

unsafe extern "C" fn net_getpeername(c: *mut Ctx) -> c_long {
    let (fd, a1, a2) = unsafe { ((*c).a[0] as c_int, (*c).a[1], (*c).a[2]) };
    let mut l = [0u8; 128];
    let mut ll = l.len() as u32;
    if unsafe { getpeername(fd, l.as_mut_ptr().cast(), &mut ll) } < 0 {
        return err_darwin();
    }
    write_name(a1, a2, &l, ll)
}

unsafe extern "C" fn net_shutdown(c: *mut Ctx) -> c_long {
    let r = unsafe { shutdown((*c).a[0] as c_int, (*c).a[1] as c_int) };
    if r < 0 { err_darwin() } else { 0 }
}

unsafe extern "C" fn net_setsockopt(c: *mut Ctx) -> c_long {
    let (fd, level, opt, addr, len) = unsafe {
        (
            (*c).a[0] as c_int,
            (*c).a[1] as c_int,
            (*c).a[2] as c_int,
            (*c).a[3],
            (*c).a[4] as u32,
        )
    };
    let mut v = [0u8; 64];
    if (len as usize) > v.len() || (len > 0 && leer_invitado(addr, &mut v[..len as usize]).is_err()) {
        return -D_EFAULT;
    }
    if level == 0xffff {
        if opt == 0x1022 {
            // SO_NOSIGPIPE
            let on = if len >= 4 {
                i32::from_ne_bytes([v[0], v[1], v[2], v[3]])
            } else {
                0
            };
            if fd >= 0 && (fd as usize) < FD_INTERNAL_LIMIT as usize {
                SOCK_NOSIGPIPE[fd as usize].store(u8::from(on != 0), Ordering::Relaxed);
            }
            return 0;
        }
        let lo = opcion_linux(opt);
        if lo < 0 {
            return 0;
        }
        if (opt == 0x1005 || opt == 0x1006) && len >= 16 {
            let s = i64::from_ne_bytes([v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7]]);
            let us = i32::from_ne_bytes([v[8], v[9], v[10], v[11]]);
            let tv = Timeval { tv_sec: s, tv_usec: i64::from(us) };
            let r = unsafe {
                setsockopt(fd, SOL_SOCKET, lo, (&tv as *const Timeval).cast(), mem::size_of::<Timeval>() as u32)
            };
            return if r < 0 { err_darwin() } else { 0 };
        }
        let r = unsafe { setsockopt(fd, SOL_SOCKET, lo, v.as_ptr().cast(), len) };
        return if r < 0 { err_darwin() } else { 0 };
    }
    if matches!(level, 0 | 6 | 41) {
        return 0;
    }
    -D_ENOPROTOOPT
}

unsafe extern "C" fn net_getsockopt(c: *mut Ctx) -> c_long {
    let (fd, level, opt, dst, len_addr) = unsafe {
        (
            (*c).a[0] as c_int,
            (*c).a[1] as c_int,
            (*c).a[2] as c_int,
            (*c).a[3],
            (*c).a[4],
        )
    };
    let cap = match leer_u32(len_addr) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut v = [0u8; 64];
    let mut l: u32 = v.len() as u32;
    if level == 0xffff {
        let lo = opcion_linux(opt);
        if opt == 0x1007 {
            let mut e: c_int = 0;
            let mut el = mem::size_of::<c_int>() as u32;
            if unsafe { getsockopt(fd, SOL_SOCKET, SO_ERROR_LINUX, (&mut e as *mut c_int).cast(), &mut el) } < 0 {
                return err_darwin();
            }
            let de = if e != 0 { errno_a_darwin(e) } else { 0 };
            v[0..4].copy_from_slice(&de.to_ne_bytes());
            l = 4;
        } else if opt == 0x1022 {
            let on = sock_nosigpipe_get(fd);
            v[0..4].copy_from_slice(&on.to_ne_bytes());
            l = 4;
        } else if lo < 0 {
            v[0..4].fill(0);
            l = 4;
        } else if unsafe { getsockopt(fd, SOL_SOCKET, lo, v.as_mut_ptr().cast(), &mut l) } < 0 {
            return err_darwin();
        }
    } else {
        return -D_ENOPROTOOPT;
    }
    let n = l.min(cap).min(v.len() as u32);
    if n > 0 && escribir_invitado(dst, &v[..n as usize]).is_err() {
        return -D_EFAULT;
    }
    let _ = escribir_u32(len_addr, n);
    0
}

unsafe extern "C" fn net_sendto(c: *mut Ctx) -> c_long {
    let (fd, buf, len, flags, to_addr, to_len) = unsafe {
        (
            (*c).a[0] as c_int,
            (*c).a[1],
            (*c).a[2] as usize,
            (*c).a[3] as u32,
            (*c).a[4],
            (*c).a[5] as u32,
        )
    };
    let ls;
    let mut ll = 0u32;
    let mut tp: *const c_void = ptr::null();
    if to_addr != 0 && to_len != 0 {
        let mut sa = [0u8; 128];
        if (to_len as usize) > sa.len() || leer_invitado(to_addr, &mut sa[..to_len as usize]).is_err() {
            return -D_EFAULT;
        }
        match sa_in_con_root(&sa[..to_len as usize]) {
            Ok((out_ls, out_ll)) => {
                ls = out_ls;
                ll = out_ll;
                tp = ls.as_ptr().cast();
            }
            Err(e) => return e,
        }
    }
    icmp_note_send_guest(fd, buf, len);
    let lflags = nucleo_red_msg_flags(flags) as c_int;
    let ud = sock_is_unix_dgram(fd);
    // En XNU (`uipc_usrreq.c`), enviar por un `AF_UNIX SOCK_DGRAM` nunca bloquea esperando al
    // lector: si la cola del receptor está llena devuelve `ENOBUFS`. En Linux, en cambio,
    // `net.unix.max_dgram_qlen` (por omisión 10) bloquea en `unix_wait_for_peer` y provoca un
    // interbloqueo cuando `launchd` crea `/var/run/syslog` y registra >10 avisos antes de
    // arrancar `syslogd`.
    let eff = if ud { lflags | MSG_DONTWAIT_LINUX } else { lflags };
    let r = unsafe { sendto(fd, buf as usize as *const c_void, len, eff, tp, ll) };
    if r < 0 {
        if ud && (lflags & MSG_DONTWAIT_LINUX) == 0 && unsafe { *__errno_location() } == EAGAIN_LINUX {
            return -D_ENOBUFS;
        }
        err_darwin()
    } else {
        r as c_long
    }
}

unsafe extern "C" fn net_recvfrom(c: *mut Ctx) -> c_long {
    let (fd, buf, len, flags, from_addr, from_len_addr) = unsafe {
        (
            (*c).a[0] as c_int,
            (*c).a[1],
            (*c).a[2] as usize,
            (*c).a[3] as u32,
            (*c).a[4],
            (*c).a[5],
        )
    };
    let mut l = [0u8; 128];
    let mut ll = l.len() as u32;
    let lflags = (nucleo_red_msg_flags(flags) as c_int) & !MSG_NOSIGNAL;
    if is_icmp(fd) {
        let (Some(mut b_in), Some(mut b_out)) = (BufTemp::nuevo(65536), BufTemp::nuevo(65536 + 20)) else {
            return -12; // ENOMEM
        };
        let r = unsafe { recvfrom(fd, b_in.0.cast(), 65536, lflags, l.as_mut_ptr().cast(), &mut ll) };
        if r < 0 {
            return err_darwin();
        }
        let src_ip = if ll >= 8 { Some([l[4], l[5], l[6], l[7]]) } else { None };
        let n = icmp_fix(&b_in.as_mut_slice()[..r as usize], src_ip, icmp_id_get(fd), b_out.as_mut_slice()).min(len);
        if escribir_invitado(buf, &b_out.as_mut_slice()[..n]).is_err() {
            return -D_EFAULT;
        }
        if from_addr != 0 {
            let _ = write_name(from_addr, from_len_addr, &l, ll);
        }
        return n as c_long;
    }
    let (lp, llp) = if from_addr != 0 {
        (l.as_mut_ptr().cast(), &mut ll as *mut u32)
    } else {
        (ptr::null_mut(), ptr::null_mut())
    };
    let r = unsafe { recvfrom(fd, buf as usize as *mut c_void, len, lflags, lp, llp) };
    if r < 0 {
        return err_darwin();
    }
    if from_addr != 0 {
        let _ = write_name(from_addr, from_len_addr, &l, ll);
    }
    r as c_long
}

unsafe extern "C" fn net_sendmsg(c: *mut Ctx) -> c_long {
    let (fd, msg_addr, flags) = unsafe { ((*c).a[0] as c_int, (*c).a[1], (*c).a[2] as u32) };
    let mut raw_d = [0u8; mem::size_of::<Dmsghdr>()];
    if let Err(e) = leer_invitado(msg_addr, &mut raw_d) {
        return e;
    }
    // SAFETY: todos los patrones de bits son válidos para `Dmsghdr`.
    let d: Dmsghdr = unsafe { ptr::read_unaligned(raw_d.as_ptr().cast()) };
    let mut m = Msghdr {
        msg_name: ptr::null_mut(), msg_namelen: 0, _pad0: 0,
        msg_iov: d.iov as usize as *mut Iovec, msg_iovlen: d.iovlen as usize,
        msg_control: ptr::null_mut(), msg_controllen: 0,
        msg_flags: 0, _pad1: 0,
    };
    let mut ls;
    if d.name != 0 && d.namelen != 0 {
        let mut sa = [0u8; 128];
        if (d.namelen as usize) > sa.len() || leer_invitado(d.name, &mut sa[..d.namelen as usize]).is_err() {
            return -D_EFAULT;
        }
        match sa_in_con_root(&sa[..d.namelen as usize]) {
            Ok((out_ls, out_ll)) => {
                ls = out_ls;
                m.msg_name = ls.as_mut_ptr().cast();
                m.msg_namelen = out_ll;
            }
            Err(e) => return e,
        }
    }
    #[repr(C, align(8))]
    struct Cbuf([u8; 256]);
    let mut cbuf = Cbuf([0u8; 256]);
    if d.control != 0 && d.controllen >= 12 {
        let mut dc = [0u8; 256];
        let cl = (d.controllen as usize).min(dc.len());
        if let Err(e) = leer_invitado(d.control, &mut dc[..cl]) {
            return e;
        }
        let clen = u32::from_ne_bytes([dc[0], dc[1], dc[2], dc[3]]) as usize;
        let lvl = i32::from_ne_bytes([dc[4], dc[5], dc[6], dc[7]]);
        let typ = i32::from_ne_bytes([dc[8], dc[9], dc[10], dc[11]]);
        if lvl == 0xffff && typ == 1 && clen >= 12 && clen <= cl {
            let dl = clen - 12;
            let space = (16 + dl + 7) & !7;
            if space <= cbuf.0.len() {
                let ch = Cmsghdr {
                    cmsg_len: 16 + dl,
                    cmsg_level: SOL_SOCKET,
                    cmsg_type: SCM_RIGHTS,
                };
                // SAFETY: `cbuf` está alineado a 8 bytes y tiene tamaño suficiente.
                unsafe { ptr::write(cbuf.0.as_mut_ptr().cast::<Cmsghdr>(), ch) };
                cbuf.0[16..16 + dl].copy_from_slice(&dc[12..12 + dl]);
                m.msg_control = cbuf.0.as_mut_ptr().cast();
                m.msg_controllen = space;
            }
        }
    }
    if is_icmp(fd) && d.iovlen >= 1 {
        let mut io = [0u8; 16];
        if leer_invitado(d.iov, &mut io).is_ok() {
            let base = u64::from_ne_bytes([io[0], io[1], io[2], io[3], io[4], io[5], io[6], io[7]]);
            let ilen = usize::from_ne_bytes([io[8], io[9], io[10], io[11], io[12], io[13], io[14], io[15]]);
            icmp_note_send_guest(fd, base, ilen);
        }
    }
    let lflags = nucleo_red_msg_flags(flags) as c_int;
    let ud = sock_is_unix_dgram(fd);
    let eff = if ud { lflags | MSG_DONTWAIT_LINUX } else { lflags };
    let r = unsafe { sendmsg(fd, (&m as *const Msghdr).cast(), eff) };
    if r < 0 {
        if ud && (lflags & MSG_DONTWAIT_LINUX) == 0 && unsafe { *__errno_location() } == EAGAIN_LINUX {
            return -D_ENOBUFS;
        }
        err_darwin()
    } else {
        r as c_long
    }
}

unsafe extern "C" fn net_recvmsg(c: *mut Ctx) -> c_long {
    let (fd, msg_addr, flags) = unsafe { ((*c).a[0] as c_int, (*c).a[1], (*c).a[2] as u32) };
    let mut raw_d = [0u8; mem::size_of::<Dmsghdr>()];
    if let Err(e) = leer_invitado(msg_addr, &mut raw_d) {
        return e;
    }
    let mut d: Dmsghdr = unsafe { ptr::read_unaligned(raw_d.as_ptr().cast()) };
    let mut l = [0u8; 128];
    #[repr(C, align(8))]
    struct Cbuf([u8; 256]);
    let mut cbuf = Cbuf([0u8; 256]);

    let icmp = is_icmp(fd);
    let mut b_in = None;
    let mut b_out = None;
    let mut iv1 = Iovec { iov_base: ptr::null_mut(), iov_len: 0 };
    if icmp {
        let (Some(bi), Some(bo)) = (BufTemp::nuevo(65536), BufTemp::nuevo(65536 + 20)) else {
            return -12;
        };
        iv1 = Iovec { iov_base: bi.0.cast(), iov_len: 65536 };
        b_in = Some(bi);
        b_out = Some(bo);
    }

    let mut m = Msghdr {
        msg_name: if d.name != 0 { l.as_mut_ptr().cast() } else { ptr::null_mut() },
        msg_namelen: if d.name != 0 { l.len() as u32 } else { 0 },
        _pad0: 0,
        msg_iov: if icmp { &mut iv1 } else { d.iov as usize as *mut Iovec },
        msg_iovlen: if icmp { 1 } else { d.iovlen as usize },
        msg_control: if d.control != 0 { cbuf.0.as_mut_ptr().cast() } else { ptr::null_mut() },
        msg_controllen: if d.control != 0 { cbuf.0.len() } else { 0 },
        msg_flags: 0,
        _pad1: 0,
    };
    let lflags = (nucleo_red_msg_flags(flags) as c_int) & !MSG_NOSIGNAL;
    let mut r = unsafe { recvmsg(fd, (&mut m as *mut Msghdr).cast(), lflags) };
    if r < 0 {
        return err_darwin();
    }
    if icmp {
        let (Some(mut bi), Some(mut bo)) = (b_in, b_out) else {
            return -12;
        };
        let src_ip = if m.msg_namelen >= 8 { Some([l[4], l[5], l[6], l[7]]) } else { None };
        let n = icmp_fix(&bi.as_mut_slice()[..r as usize], src_ip, icmp_id_get(fd), bo.as_mut_slice());
        let mut done = 0usize;
        let out_slice = bo.as_mut_slice();
        for i in 0..d.iovlen.max(0) as usize {
            if done >= n {
                break;
            }
            let mut io = [0u8; 16];
            if leer_invitado(d.iov.wrapping_add((i * 16) as u64), &mut io).is_err() {
                break;
            }
            let base = u64::from_ne_bytes([io[0], io[1], io[2], io[3], io[4], io[5], io[6], io[7]]);
            let ilen = usize::from_ne_bytes([io[8], io[9], io[10], io[11], io[12], io[13], io[14], io[15]]);
            let k = (n - done).min(ilen);
            if escribir_invitado(base, &out_slice[done..done + k]).is_err() {
                break;
            }
            done += k;
        }
        r = done as isize;
    }
    if d.name != 0 {
        let llen = (m.msg_namelen as usize).min(l.len());
        let (dd, dl) = sa_out(&l[..llen], root_bytes());
        if dl != 0 {
            let k = (dl.min(d.namelen) as usize).min(dd.len());
            let _ = escribir_invitado(d.name, &dd[..k]);
        }
        d.namelen = dl;
    }
    let mut used = 0u32;
    if d.control != 0 {
        let mut off = 0usize;
        let total = m.msg_controllen.min(cbuf.0.len());
        while off + 16 <= total {
            // SAFETY: `off` está alineado a 8 bytes y `off + 16 <= total`.
            let ch: Cmsghdr = unsafe { ptr::read(cbuf.0.as_ptr().add(off).cast()) };
            if ch.cmsg_len < 16 || off + ch.cmsg_len > total {
                break;
            }
            if ch.cmsg_level == SOL_SOCKET && ch.cmsg_type == SCM_RIGHTS {
                let dl = ch.cmsg_len - 16;
                let clen = (12 + dl) as u32;
                let step = (clen + 3) & !3;
                if used + step > d.controllen || 12 + dl > 256 {
                    break;
                }
                let mut o = [0u8; 256];
                o[0..4].copy_from_slice(&clen.to_ne_bytes());
                o[4..8].copy_from_slice(&0xffffi32.to_ne_bytes());
                o[8..12].copy_from_slice(&1i32.to_ne_bytes());
                o[12..12 + dl].copy_from_slice(&cbuf.0[off + 16..off + 16 + dl]);
                let _ = escribir_invitado(d.control.wrapping_add(u64::from(used)), &o[..clen as usize]);
                used += step;
            }
            let adv = (ch.cmsg_len + 7) & !7;
            if adv == 0 {
                break;
            }
            off += adv;
        }
    }
    d.controllen = used;
    d.flags = recvmsg_flags_a_darwin(m.msg_flags);
    // SAFETY: `Dmsghdr` es `#[repr(C)]` de 48 bytes sin relleno sin inicializar.
    let out_d = unsafe { slice::from_raw_parts((&d as *const Dmsghdr).cast::<u8>(), mem::size_of::<Dmsghdr>()) };
    let _ = escribir_invitado(msg_addr, out_d);
    r as c_long
}

unsafe extern "C" fn net_pathconf(c: *mut Ctx) -> c_long {
    let name = unsafe { (*c).a[1] as i32 };
    match pathconf_valor(name) {
        Some(v) => v as c_long,
        None => -D_EINVAL,
    }
}

unsafe extern "C" fn net_coalition(c: *mut Ctx) -> c_long {
    let (op, dst) = unsafe { ((*c).a[0] as c_int, (*c).a[1]) };
    if op == 1 {
        let id = COALITION_NEXT.fetch_add(1, Ordering::Relaxed) + 1;
        if dst != 0 {
            let _ = escribir_u64(dst, id);
        }
    }
    0
}

unsafe extern "C" fn net_coalition_policy_set(_c: *mut Ctx) -> c_long {
    0
}

static NECP_NEXT_ID: AtomicU64 = AtomicU64::new(1);
static NECP_SYSCTLS_PAGE: AtomicU64 = AtomicU64::new(0);

#[repr(C)]
struct NecpInterfaceSignature {
    signature: [u8; 20],
    signature_len: u8,
}

#[repr(C)]
struct NecpInterfaceDetails {
    name: [u8; 16],
    index: u32,
    generation: u32,
    functional_type: u32,
    delegate_index: u32,
    flags: u32,
    mtu: u32,
    ipv4_signature: NecpInterfaceSignature,
    ipv6_signature: NecpInterfaceSignature,
    ipv4_netmask: u32,
    ipv4_broadcast: u32,
    tso_max_segment_size_v4: u32,
    tso_max_segment_size_v6: u32,
    hwcsum_flags: u32,
    radio_type: u8,
    radio_channel: u8,
    l4s_mode: u8,
}

fn linux_tiene_ruta_default() -> bool {
    let mut buf = [0u8; 4096];
    let tot = leer_proc_pequeno(c"/proc/net/route".as_ptr(), &mut buf);
    for line in buf[..tot].split(|&b| b == b'\n').skip(1) {
        if let Some(rt) = super::sysctl::parsear_ruta_proc(line) {
            if rt.dst == 0 && (rt.flags & 1) != 0 {
                return true;
            }
        }
    }
    false
}

fn necp_push_tlv(dst: &mut [u8], pos: &mut usize, ty: u8, val: &[u8]) {
    let need = 5 + val.len();
    if *pos + need > dst.len() {
        return;
    }
    dst[*pos] = ty;
    dst[*pos + 1..*pos + 5].copy_from_slice(&(val.len() as u32).to_le_bytes());
    dst[*pos + 5..*pos + need].copy_from_slice(val);
    *pos += need;
}

unsafe extern "C" fn net_necp_open(_c: *mut Ctx) -> c_long {
    // SAFETY: `eventfd2` devuelve un fd cerrable y compatible con `kqueue`/`poll`.
    let r = unsafe { syscall(SYS_EVENTFD2, 0 as c_long, (EFD_CLOEXEC | EFD_NONBLOCK) as c_long) };
    if r < 0 { err_darwin() } else { r }
}

unsafe extern "C" fn net_necp_client_action(c: *mut Ctx) -> c_long {
    let (_fd, action, cid_ptr, cid_len, buf_ptr, buf_sz) = unsafe {
        (
            (*c).a[0] as c_int,
            (*c).a[1] as u32,
            (*c).a[2],
            (*c).a[3] as usize,
            (*c).a[4],
            (*c).a[5] as usize,
        )
    };
    match action {
        // 1 = NECP_CLIENT_ACTION_ADD
        1 => {
            if cid_ptr != 0 && cid_len >= 16 {
                let seq = NECP_NEXT_ID.fetch_add(1, Ordering::Relaxed);
                let mut uuid = [0u8; 16];
                uuid[0..8].copy_from_slice(&0x5441_484f_454e_4543u64.to_le_bytes());
                uuid[8..16].copy_from_slice(&seq.to_le_bytes());
                if escribir_invitado(cid_ptr, &uuid).is_err() {
                    return -D_EFAULT;
                }
            }
            0
        }
        // 2 = REMOVE, 14 = UPDATE_CACHE, 17 = ADD_FLOW, 18 = REMOVE_FLOW, 19 = CLAIM
        2 | 14 | 17 | 18 | 19 => 0,
        // 4 = COPY_RESULT, 16 = COPY_UPDATED_RESULT, 26 = COPY_UPDATED_RESULT_FINAL
        4 | 16 | 26 => {
            let mut cid = [0u8; 16];
            if cid_ptr != 0 && cid_len >= 16 {
                let _ = leer_invitado(cid_ptr, &mut cid);
            }
            let online = linux_tiene_ruta_default();
            let en0_idx = {
                let i = crate::sysctl_ffi::en0_info().0;
                if i != 0 { i } else { 2 }
            };
            let mut out = [0u8; 256];
            let mut pos = 0usize;
            necp_push_tlv(&mut out, &mut pos, 1, &cid);
            // 2 = POLICY_RESULT (1 = PASS, 2 = DROP)
            necp_push_tlv(&mut out, &mut pos, 2, &(if online { 1u32 } else { 2u32 }).to_le_bytes());
            // 5 = INTERFACE_INDEX (índice real de en0 en Linux)
            necp_push_tlv(&mut out, &mut pos, 5, &(if online { en0_idx } else { 0u32 }).to_le_bytes());
            // 7 = FLAGS: HAS_IPV4(0x4) | SATISFIED(0x20) | FLOW_VIABLE(0x80) | IS_GLOBAL_INTERNET(0x100000)
            let flags: u32 = if online { 0x0010_00a4 } else { 0 };
            necp_push_tlv(&mut out, &mut pos, 7, &flags.to_le_bytes());
            if online {
                // 8 = INTERFACE (`generation=1, index=en0_idx`)
                let mut ifc = [0u8; 8];
                ifc[0..4].copy_from_slice(&1u32.to_le_bytes());
                ifc[4..8].copy_from_slice(&en0_idx.to_le_bytes());
                necp_push_tlv(&mut out, &mut pos, 8, &ifc);
                // 10 = EFFECTIVE_MTU
                necp_push_tlv(&mut out, &mut pos, 10, &1500u32.to_le_bytes());
            }
            if buf_ptr == 0 || buf_sz < pos {
                return -D_ENOBUFS;
            }
            if escribir_invitado(buf_ptr, &out[..pos]).is_err() {
                return -D_EFAULT;
            }
            pos as c_long
        }
        // 9 = COPY_INTERFACE
        9 => {
            let mut cid = [0u8; 4];
            if cid_ptr != 0 && cid_len >= 4 {
                let _ = leer_invitado(cid_ptr, &mut cid);
            }
            let ifidx = u32::from_le_bytes(cid);
            let en0_idx = {
                let i = crate::sysctl_ffi::en0_info().0;
                if i != 0 { i } else { 2 }
            };
            let mut det: NecpInterfaceDetails = unsafe { mem::zeroed() };
            if ifidx == 1 {
                det.name[..3].copy_from_slice(b"lo0");
                det.index = 1;
                det.functional_type = 1;
                det.mtu = 16384;
                det.flags = 0x1080; // HAS_NETMASK | IPV4_ROUTABLE
            } else {
                det.name[..3].copy_from_slice(b"en0");
                det.index = if ifidx == 0 { en0_idx } else { ifidx };
                det.functional_type = 2; // IFRTYPE_FUNCTIONAL_WIRED
                det.mtu = 1500;
                det.flags = 0x1780; // HAS_NETMASK | HAS_BROADCAST | SUPPORTS_MULTICAST | HAS_DNS | IPV4_ROUTABLE
            }
            det.generation = 1;
            let sz = mem::size_of::<NecpInterfaceDetails>();
            if buf_ptr == 0 || buf_sz < sz {
                return -D_ENOBUFS;
            }
            // SAFETY: `NecpInterfaceDetails` es `#[repr(C)]` POD inicializado con ceros.
            let raw = unsafe { slice::from_raw_parts((&det as *const NecpInterfaceDetails).cast::<u8>(), sz) };
            if escribir_invitado(buf_ptr, raw).is_err() {
                return -D_EFAULT;
            }
            sz as c_long
        }
        // 13 = MAP_SYSCTLS
        13 => {
            let mut page = NECP_SYSCTLS_PAGE.load(Ordering::Acquire);
            if page == 0 {
                // SAFETY: reserva una página anónima de solo lectura para la tabla de sysctls NECP.
                let m = unsafe {
                    syscall(
                        SYS_MMAP,
                        0 as c_long,
                        4096 as c_long,
                        PROT_READ_LINUX as c_long,
                        MAP_PRIVATE_ANON_LINUX as c_long,
                        -1 as c_long,
                        0 as c_long,
                    )
                };
                if m <= 0 {
                    return err_darwin();
                }
                page = m as u64;
                NECP_SYSCTLS_PAGE.store(page, Ordering::Release);
            }
            if buf_ptr != 0 && buf_sz >= 8 && escribir_u64(buf_ptr, page).is_err() {
                return -D_EFAULT;
            }
            0
        }
        _ => -D_EINVAL,
    }
}

unsafe extern "C" fn net_necp_session_action(_c: *mut Ctx) -> c_long {
    0
}

unsafe extern "C" fn net_change_fdguard_np(c: *mut Ctx) -> c_long {
    let (fd, fdflagsp) = unsafe { ((*c).a[0] as c_int, (*c).a[5]) };
    if fd < 0 {
        return -9; // EBADF
    }
    if fdflagsp != 0 {
        let _ = escribir_u32(fdflagsp, 0);
    }
    0
}

/// Registra las 28 syscalls BSD de red, terminales, `pathconf` y `coalition`.
// SAFETY: símbolo único que coincide con `void emu_net_init(void)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn emu_net_init() {
    // SAFETY: registro de manejadores `EmuFn` durante la inicialización.
    unsafe {
        reg_bsd(97, net_socket);
        reg_bsd(54, net_ioctl);
        reg_bsd(98, net_connect);
        reg_bsd(409, net_connect);
        reg_bsd(104, net_bind);
        reg_bsd(106, net_listen);
        reg_bsd(30, net_accept);
        reg_bsd(404, net_accept);
        reg_bsd(32, net_getsockname);
        reg_bsd(31, net_getpeername);
        reg_bsd(134, net_shutdown);
        reg_bsd(135, net_socketpair);
        reg_bsd(105, net_setsockopt);
        reg_bsd(118, net_getsockopt);
        reg_bsd(133, net_sendto);
        reg_bsd(413, net_sendto);
        reg_bsd(29, net_recvfrom);
        reg_bsd(403, net_recvfrom);
        reg_bsd(28, net_sendmsg);
        reg_bsd(402, net_sendmsg);
        reg_bsd(27, net_recvmsg);
        reg_bsd(401, net_recvmsg);
        reg_bsd(191, net_pathconf);
        reg_bsd(192, net_pathconf);
        reg_bsd(458, net_coalition);
        reg_bsd(459, net_coalition);
        reg_bsd(532, net_coalition);
        reg_bsd(556, net_coalition_policy_set);
        reg_bsd(501, net_necp_open);
        reg_bsd(502, net_necp_client_action);
        reg_bsd(522, net_necp_open);
        reg_bsd(523, net_necp_session_action);
        reg_bsd(444, net_change_fdguard_np);
    }
}
