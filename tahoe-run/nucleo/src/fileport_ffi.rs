//! Frontera FFI de fileports (`fileport_makeport` 430 / `fileport_makefd` 431).
//!
//! Reemplaza por completo `emu_fileport.c`: exporta `emu_fileport_init` y
//! `fileport_forked_child`, mantiene el servidor Unix abstracto `SOCK_SEQPACKET` +
//! `SCM_RIGHTS` para transferir descriptores entre procesos y utiliza `TablaFileport`
//! para la tabla local.
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::{CStr, c_char, c_int, c_long, c_void};
use core::{mem, ptr};

use super::fileport::{SUN_PATH_LEN, TablaFileport, formatear_sockname};
use super::runtime_ffi::{
    Cerrojo, Ctx, D_EAGAIN, D_EFAULT, D_EINVAL, FD_INTERNAL_BASE, KO_FILEPORT, __errno_location,
    err_darwin, escribir_u32, getpid, kobj_free, kobj_lookup, kobj_new, logf_, mach_trace,
    reg_bsd, trace_all,
};

// Constantes Linux x86_64 (verificadas contra cabeceras anfitrionas).
const AF_UNIX: c_int = 1;
const SOCK_SEQPACKET: c_int = 5;
const SOCK_CLOEXEC: c_int = 0x80000;
const SOL_SOCKET: c_int = 1;
const SCM_RIGHTS: c_int = 1;
const MSG_NOSIGNAL: c_int = 0x4000;
const MSG_CMSG_CLOEXEC: c_int = 0x4000_0000;
const F_DUPFD_CLOEXEC: c_int = 1030;
const EINTR: c_int = 4;
const PTHREAD_CREATE_DETACHED: c_int = 1;

#[repr(C)]
struct SockaddrUn {
    sun_family: u16,
    sun_path: [u8; SUN_PATH_LEN],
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

/// Búfer alineado de mensaje de control para un único descriptor (`CMSG_SPACE(sizeof(int)) == 24`).
#[repr(C, align(8))]
struct CmsgFd {
    hdr: Cmsghdr,
    fd: c_int,
    _pad: c_int,
}

/// Espejo de `pthread_attr_t` en glibc x86_64 (56 bytes, alineación 8).
#[repr(C, align(8))]
struct PthreadAttr {
    datos: [u64; 7],
}

const _: () = {
    assert!(mem::size_of::<SockaddrUn>() == 110);
    assert!(mem::offset_of!(SockaddrUn, sun_path) == 2);
    assert!(mem::size_of::<Iovec>() == 16);
    assert!(mem::size_of::<Msghdr>() == 56);
    assert!(mem::offset_of!(Msghdr, msg_iov) == 16);
    assert!(mem::offset_of!(Msghdr, msg_control) == 32);
    assert!(mem::offset_of!(Msghdr, msg_flags) == 48);
    assert!(mem::size_of::<Cmsghdr>() == 16);
    assert!(mem::size_of::<CmsgFd>() == 24);
    assert!(mem::offset_of!(CmsgFd, fd) == 16);
    assert!(mem::size_of::<PthreadAttr>() == 56);
};

extern "C" {
    fn getenv(name: *const c_char) -> *const c_char;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn socket(domain: c_int, kind: c_int, protocol: c_int) -> c_int;
    fn bind(fd: c_int, addr: *const c_void, len: u32) -> c_int;
    fn listen(fd: c_int, backlog: c_int) -> c_int;
    fn accept4(fd: c_int, addr: *mut c_void, len: *mut u32, flags: c_int) -> c_int;
    fn connect(fd: c_int, addr: *const c_void, len: u32) -> c_int;
    fn send(fd: c_int, buf: *const c_void, len: usize, flags: c_int) -> isize;
    fn recv(fd: c_int, buf: *mut c_void, len: usize, flags: c_int) -> isize;
    fn sendmsg(fd: c_int, msg: *const c_void, flags: c_int) -> isize;
    fn recvmsg(fd: c_int, msg: *mut c_void, flags: c_int) -> isize;
    fn strerror(errnum: c_int) -> *const c_char;
    fn pthread_attr_init(attr: *mut PthreadAttr) -> c_int;
    fn pthread_attr_destroy(attr: *mut PthreadAttr) -> c_int;
    fn pthread_attr_setdetachstate(attr: *mut PthreadAttr, state: c_int) -> c_int;
    fn pthread_attr_setstacksize(attr: *mut PthreadAttr, size: usize) -> c_int;
    fn pthread_create(
        thread: *mut usize,
        attr: *const PthreadAttr,
        start: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
        arg: *mut c_void,
    ) -> c_int;
}

static FP_TAB: Cerrojo<TablaFileport> = Cerrojo::nuevo(TablaFileport::nueva());
static FP_SRV_INICIADO: Cerrojo<bool> = Cerrojo::nuevo(false);

fn construir_sockaddr(pid: i32) -> (SockaddrUn, u32) {
    // SAFETY: cadena literal terminada en NUL; `getenv` devuelve NULL o cadena válida.
    let tag_ptr = unsafe { getenv(c"TAHOE_PORTS_OWNER".as_ptr()) };
    let tag: &[u8] = if tag_ptr.is_null() {
        b"x"
    } else {
        // SAFETY: `tag_ptr` es una cadena C válida del entorno.
        unsafe { CStr::from_ptr(tag_ptr) }.to_bytes()
    };
    let mut addr = SockaddrUn {
        sun_family: AF_UNIX as u16,
        sun_path: [0u8; SUN_PATH_LEN],
    };
    let len = formatear_sockname(tag, pid, &mut addr.sun_path) as u32;
    (addr, len)
}

fn enviar_fd(s: c_int, fd: c_int) -> bool {
    let mut ok: u8 = u8::from(fd >= 0);
    let mut io = Iovec {
        iov_base: (&mut ok as *mut u8).cast(),
        iov_len: 1,
    };
    let mut cm = CmsgFd {
        hdr: Cmsghdr {
            cmsg_len: mem::size_of::<Cmsghdr>() + mem::size_of::<c_int>(),
            cmsg_level: SOL_SOCKET,
            cmsg_type: SCM_RIGHTS,
        },
        fd,
        _pad: 0,
    };
    let (ctrl, clen) = if fd >= 0 {
        ((&mut cm as *mut CmsgFd).cast(), mem::size_of::<CmsgFd>())
    } else {
        (ptr::null_mut(), 0)
    };
    let msg = Msghdr {
        msg_name: ptr::null_mut(),
        msg_namelen: 0,
        _pad0: 0,
        msg_iov: &mut io,
        msg_iovlen: 1,
        msg_control: ctrl,
        msg_controllen: clen,
        msg_flags: 0,
        _pad1: 0,
    };
    // SAFETY: `msg`, `io` y `cm` permanecen válidos durante la llamada síncrona `sendmsg`.
    unsafe { sendmsg(s, (&msg as *const Msghdr).cast(), MSG_NOSIGNAL) == 1 }
}

unsafe extern "C" fn fp_server(arg: *mut c_void) -> *mut c_void {
    let ls = arg as isize as c_int;
    loop {
        // SAFETY: `ls` es un socket servidor en escucha poseído en exclusiva por este hilo.
        let s = unsafe { accept4(ls, ptr::null_mut(), ptr::null_mut(), SOCK_CLOEXEC) };
        if s < 0 {
            // SAFETY: `__errno_location` devuelve el errno del hilo actual.
            if unsafe { *__errno_location() } == EINTR {
                continue;
            }
            break;
        }
        let mut name: u32 = 0;
        // SAFETY: `name` es un entero local escribible de 4 bytes.
        if unsafe { recv(s, (&mut name as *mut u32).cast(), mem::size_of::<u32>(), 0) }
            == mem::size_of::<u32>() as isize
        {
            let fd = FP_TAB.bloquear().buscar(name).unwrap_or(-1);
            let _ = enviar_fd(s, fd);
        }
        // SAFETY: `s` es el descriptor aceptado en esta iteración.
        unsafe { close(s) };
    }
    ptr::null_mut()
}

fn asegurar_servidor() {
    let mut iniciado = FP_SRV_INICIADO.bloquear();
    if *iniciado {
        return;
    }
    *iniciado = true;
    // SAFETY: `socket` crea un descriptor de escucha Unix seqpacket.
    let ls = unsafe { socket(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0) };
    // SAFETY: `getpid` no tiene precondiciones.
    let pid = unsafe { getpid() };
    let (addr, alen) = construir_sockaddr(pid);
    // SAFETY: `addr` es un `SockaddrUn` inicializado de longitud `alen`.
    let ok = ls >= 0
        && unsafe { bind(ls, (&addr as *const SockaddrUn).cast(), alen) } == 0
        && unsafe { listen(ls, 16) } == 0;
    if !ok {
        // SAFETY: `errno` y `strerror` devuelven una descripción válida; `logf_` recibe tipos coincidentes.
        unsafe {
            let e = *__errno_location();
            logf_(
                c"    fileport: no puedo abrir el servidor de <%d>: %s\n".as_ptr(),
                pid,
                strerror(e),
            );
        }
        if ls >= 0 {
            // SAFETY: `ls` es un descriptor abierto válido.
            unsafe { close(ls) };
        }
        return;
    }
    let mut at = PthreadAttr { datos: [0; 7] };
    let mut th: usize = 0;
    // SAFETY: inicializamos `at`, configuramos detached y pila de 2 MiB (requerida por TLS estático) y creamos el hilo.
    let creado = unsafe {
        pthread_attr_init(&mut at);
        pthread_attr_setdetachstate(&mut at, PTHREAD_CREATE_DETACHED);
        pthread_attr_setstacksize(&mut at, 1usize << 21);
        let r = pthread_create(&mut th, &at, fp_server, ls as isize as *mut c_void);
        pthread_attr_destroy(&mut at);
        r == 0
    };
    if !creado {
        // SAFETY: el hilo no se lanzó, así que seguimos siendo dueños de `ls`.
        unsafe { close(ls) };
    }
}

/// Reinicia la tabla y el estado del servidor tras un `fork` en el proceso hijo.
// SAFETY: símbolo único que coincide con `void fileport_forked_child(void)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn fileport_forked_child() {
    // SAFETY: solo se invoca inmediatamente después de `fork` en el hijo con un único hilo vivo.
    unsafe {
        FP_SRV_INICIADO.reiniciar_tras_fork();
        FP_TAB.reiniciar_tras_fork();
    }
    *FP_SRV_INICIADO.bloquear() = false;
    FP_TAB.bloquear().reiniciar();
}

unsafe extern "C" fn bsd_fileport_makeport(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador de syscalls.
    let (fd, dst_name) = unsafe { ((*c).a[0] as c_int, (*c).a[1]) };
    // SAFETY: `fcntl(F_DUPFD_CLOEXEC)` duplica `fd` en el rango interno `>= FD_INTERNAL_BASE`.
    let dup = unsafe { fcntl(fd, F_DUPFD_CLOEXEC, FD_INTERNAL_BASE) };
    if dup < 0 {
        return err_darwin();
    }
    asegurar_servidor();
    // SAFETY: `getpid` y `kobj_new` tienen interfaces válidas en `tahoe.h`.
    let pid = unsafe { getpid() };
    let name = unsafe { kobj_new(KO_FILEPORT, pid) };
    if name == 0 {
        // SAFETY: `dup` fue abierto arriba y no se insertó en la tabla.
        unsafe { close(dup) };
        return -D_EAGAIN;
    }
    let expulsado = FP_TAB.bloquear().insertar(name, dup);
    if let Some((old_name, old_fd)) = expulsado {
        // SAFETY: la entrada desplazada ya no pertenece a la tabla.
        unsafe {
            close(old_fd);
            kobj_free(old_name);
        }
    }
    // SAFETY: lectura de `trace_all` y formato literal con 3 enteros coincidentes.
    if unsafe { trace_all != 0 } || mach_trace() {
        unsafe {
            logf_(
                c"    fileport_makeport <%d>: fd %d -> 0x%x\n".as_ptr(),
                pid,
                fd,
                name,
            );
        }
    }
    match escribir_u32(dst_name, name) {
        Ok(()) => 0,
        Err(_) => -D_EFAULT,
    }
}

unsafe extern "C" fn bsd_fileport_makefd(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador de syscalls.
    let name = unsafe { (*c).a[0] } as u32;
    let mut kind: c_int = 0;
    let mut owner: i32 = 0;
    // SAFETY: `kind` y `owner` son variables locales válidas.
    if unsafe { kobj_lookup(name, &mut kind, &mut owner) } == 0 || kind != KO_FILEPORT {
        return -D_EINVAL;
    }
    // SAFETY: `getpid` no tiene precondiciones.
    let pid = unsafe { getpid() };
    let mut fd: c_int = -1;
    if owner == pid {
        if let Some(local) = FP_TAB.bloquear().buscar(name) {
            // SAFETY: `local` es un descriptor duplicado válido en nuestra tabla.
            fd = unsafe { fcntl(local, F_DUPFD_CLOEXEC, 0 as c_int) };
        }
    } else {
        // SAFETY: creamos un socket cliente temporal para solicitar el fd al proceso dueño.
        let s = unsafe { socket(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0) };
        if s >= 0 {
            let (addr, alen) = construir_sockaddr(owner);
            // SAFETY: `addr` y `name` son locales válidos durante `connect` y `send`.
            let enviado = unsafe {
                connect(s, (&addr as *const SockaddrUn).cast(), alen) == 0
                    && send(
                        s,
                        (&name as *const u32).cast(),
                        mem::size_of::<u32>(),
                        MSG_NOSIGNAL,
                    ) == mem::size_of::<u32>() as isize
            };
            if enviado {
                let mut ok: u8 = 0;
                let mut io = Iovec {
                    iov_base: (&mut ok as *mut u8).cast(),
                    iov_len: 1,
                };
                let mut cm = CmsgFd {
                    hdr: Cmsghdr {
                        cmsg_len: 0,
                        cmsg_level: 0,
                        cmsg_type: 0,
                    },
                    fd: -1,
                    _pad: 0,
                };
                let mut msg = Msghdr {
                    msg_name: ptr::null_mut(),
                    msg_namelen: 0,
                    _pad0: 0,
                    msg_iov: &mut io,
                    msg_iovlen: 1,
                    msg_control: (&mut cm as *mut CmsgFd).cast(),
                    msg_controllen: mem::size_of::<CmsgFd>(),
                    msg_flags: 0,
                    _pad1: 0,
                };
                // SAFETY: `msg`, `io` y `cm` son locales válidos durante `recvmsg`.
                if unsafe { recvmsg(s, (&mut msg as *mut Msghdr).cast(), MSG_CMSG_CLOEXEC) } == 1
                    && ok != 0
                    && msg.msg_controllen >= mem::size_of::<Cmsghdr>() + mem::size_of::<c_int>()
                    && cm.hdr.cmsg_level == SOL_SOCKET
                    && cm.hdr.cmsg_type == SCM_RIGHTS
                    && cm.hdr.cmsg_len >= mem::size_of::<Cmsghdr>() + mem::size_of::<c_int>()
                {
                    fd = cm.fd;
                }
            }
            // SAFETY: `s` es el socket temporal abierto arriba.
            unsafe { close(s) };
        }
    }
    // SAFETY: lectura de `trace_all` y formato literal con argumentos coincidentes.
    if unsafe { trace_all != 0 } || mach_trace() {
        unsafe {
            logf_(
                c"    fileport_makefd <%d>: 0x%x (dueño %d) -> %d\n".as_ptr(),
                pid,
                name,
                owner,
                fd,
            );
        }
    }
    if fd >= 0 {
        c_long::from(fd)
    } else {
        -D_EINVAL
    }
}

/// Registra `fileport_makeport` (430) y `fileport_makefd` (431).
// SAFETY: símbolo único que coincide con `void emu_fileport_init(void)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn emu_fileport_init() {
    // SAFETY: `reg_bsd` registra manejadores `EmuFn` durante la inicialización.
    unsafe {
        reg_bsd(430, bsd_fileport_makeport);
        reg_bsd(431, bsd_fileport_makefd);
    }
}
