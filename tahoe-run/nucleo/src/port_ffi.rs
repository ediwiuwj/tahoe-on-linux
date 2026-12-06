//! Adaptador FFI del subsistema de puertos Mach compartidos (reemplazo de `emu_port.c`).
//!
//! Gestiona la región compartida `/dev/shm/tahoe-ports-<tag>` entre todos los procesos de un
//! arranque de `tahoe-run`, serializada mediante el candado futex entre procesos de
//! [`super::candado`]. Toda la lógica pura de transiciones de puertos, colas, derechos,
//! notificaciones, descriptores y formatos reside en [`super::mach_puerto`], [`super::mach_cola`],
//! [`super::mach_derechos`], [`super::mach_notificacion`], [`super::mensaje`] y [`super::port`].
//!
//! Invariante de memoria compartida (`docs/migracion-mach-rust.md`):
//! nunca se forman referencias Rust `&` ni `&mut` sobre la región `MAP_SHARED` `Shm` (salvo sobre
//! las palabras `AtomicU32` diseñadas para sincronización entre procesos). Todas las lecturas y
//! escrituras de campos de `Shm` se efectúan mediante punteros crudos (`ptr::addr_of!`,
//! `ptr::read`, `ptr::write`, `ptr::copy_nonoverlapping`) bajo `shm->lk`, pasando copias por
//! valor (*snapshots*) a los módulos puros.
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::{CStr, c_char, c_int, c_long, c_uint, c_ulong, c_void};
use core::mem::{self, MaybeUninit};
use core::ptr::{self, addr_of, addr_of_mut};
use core::slice;
use core::sync::atomic::{AtomicBool, AtomicI8, AtomicI32, AtomicPtr, AtomicU32, AtomicU64, Ordering};

use super::candado::{self, EOWNERDEAD, ETIMEDOUT, Timespec};
use super::desborde::{nucleo_desborde_borrar, nucleo_desborde_guardar, nucleo_desborde_leer};
use super::mach_mig::RanuraDyld;
use super::mach_cola;
use super::mach_derechos;
use super::mach_notificacion::{self, Entry as Dnreq, Note};
use super::mach_puerto::{self, Batch, NSETS, Sport};
use super::mensaje::{self, Clase, Desc};
use super::port::{
    FIRST_PORT_NAME, KERN_INVALID_NAME, KERN_INVALID_RIGHT, KERN_INVALID_VALUE, KERN_OK,
    KERN_RESOURCE_SHORTAGE, KO_TASK, KO_TASK_NAME, MACH_RCV_INVALID_DATA, MACH_RCV_INVALID_NAME,
    MACH_RCV_PORT_DIED, MACH_RCV_TIMED_OUT, MACH_RCV_TOO_LARGE, MAXDN, MAXEXECW, MAXKOBJ, MAXMER,
    MAXMSG, MAXPORTS, MAXPROC, MAXRMAP, MAXSH, MAXSO, MAXSP, MSLOT_DATA, NBUCKET, PORT_NAME_STEP,
    RMAP_BASE, RMAP_SIZE, SHM_MAGIC, VFSWATCH_TARGET, bucket_of, extraer_syslog_imprimible,
    formatear_herencia_puertos, formatear_nombre_socket_aviso, kobj_type_bits, mk_timer_msg,
    ool_scan_desc, parsear_proc_stat_inicio, parsear_proc_status_euid, parsear_tahoe_reg,
    port_get_refs_calc, port_pack_attributes, port_type_bits, rmap_reservar, vfs_event_msg,
};
use super::runtime_ffi::{
    Cerrojo, Ctx, KO_FILEPORT, KO_THREAD, __errno_location, access, ctx_arg, escribir_invitado,
    escribir_u32, escribir_u64, fd_hi, getpid, leer_invitado, leer_u32, logf_, mach_trace, reg_bsd,
    reg_mach, trace_all, trace_file_on,
};

// Constantes Linux x86_64
const O_RDONLY: c_int = 0;
const O_RDWR: c_int = 2;
const O_CREAT: c_int = 0o100;
const O_DIRECTORY: c_int = 0o200000;
const O_CLOEXEC: c_int = 0o2000000;

const PROT_READ: c_int = 1;
const PROT_WRITE: c_int = 2;
const MAP_SHARED: c_int = 0x01;
const MAP_PRIVATE: c_int = 0x02;
const MAP_FIXED: c_int = 0x10;
const MAP_ANONYMOUS: c_int = 0x20;
const MAP_FAILED: *mut u8 = usize::MAX as *mut u8;

const AF_UNIX: c_int = 1;
const SOCK_DGRAM: c_int = 2;
const SOCK_NONBLOCK: c_int = 0o4000;
const SOCK_CLOEXEC: c_int = 0o2000000;
const MSG_DONTWAIT: c_int = 0x40;

const CLOCK_REALTIME: c_int = 0;
const CLOCK_MONOTONIC: c_int = 1;
const TFD_CLOEXEC: c_int = 0o2000000;
const TFD_TIMER_ABSTIME: c_int = 1;

const EINTR: c_int = 4;
const ESRCH: c_int = 3;

const SYS_GETTID: c_long = 186;
const SYS_GETDENTS64: c_long = 217;

const MAX_NOTES: usize = 512;

#[repr(C)]
#[derive(Clone, Copy)]
struct SockAddrUn {
    sun_family: u16,
    sun_path: [u8; 108],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ITimerSpec {
    it_interval: Timespec,
    it_value: Timespec,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Mslot {
    next: u32,
    size: u32,
    total: u32,
    spid: u32,
    suid: u32,
    sgid: u32,
    sauid: u32,
    sasid: u32,
    spill: u64,
    data: [u8; MSLOT_DATA],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Sonce {
    port: u32,
    holder: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Sproc {
    pid: i32,
    start: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Shold {
    port: u32,
    holder: i32,
    refs: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Skobj {
    name: u32,
    kind: u16,
    pid: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Sexecw {
    target: i32,
    watcher: i32,
    port: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Meref {
    port: u32,
    pid: i32,
    refs: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Srmap {
    pid: i32,
    prot: i32,
    addr: u64,
    len: u64,
    off: u64,
    path: [u8; 96],
}

impl Default for Srmap {
    fn default() -> Self {
        Self {
            pid: 0,
            prot: 0,
            addr: 0,
            len: 0,
            off: 0,
            path: [0; 96],
        }
    }
}

/// Región compartida entre todos los procesos de un arranque (`MAP_SHARED` en `/dev/shm`).
///
/// Nunca se crean referencias `&Shm` o `&mut Shm` sobre la región mapeada; se accede campo por
/// campo con punteros crudos bajo el candado futex `lk`.
#[repr(C)]
struct Shm {
    lk: AtomicU32,
    cv: AtomicU32,
    next_name: u32,
    free_head: u32,
    magic: u32,
    special: [u32; 8],
    hiwater: u32,
    sh_hw: u32,
    port_free_head: i32,
    sh_free_head: i32,
    dn_hw: u32,
    so_hw: u32,
    ports: [Sport; MAXPORTS],
    bucket: [i32; NBUCKET],
    sh_bucket: [i32; NBUCKET],
    sh_next: [i32; MAXSH],
    msgs: [Mslot; MAXMSG],
    so: [Sonce; MAXSO],
    dn: [Dnreq; MAXDN],
    sp: [Dnreq; MAXSP],
    procs: [Sproc; MAXPROC],
    sh: [Shold; MAXSH],
    kobjs: [Skobj; MAXKOBJ],
    rmaps: [Srmap; MAXRMAP],
    rmap_next: u64,
    osvariant_status: u64,
    spill_next: AtomicU64,
    execw: [Sexecw; MAXEXECW],
    mer: [Meref; MAXMER],
    pid_map: [AtomicU64; 4096],
    /// `all_image_info` de dyld por PID invitado. Palabras atómicas: se leen sin `lk`
    /// (igual que `pid_map`) para que `task_info` entre procesos no dependa del candado.
    dyld: [RanuraDyld; MAXPROC],
}

const _: () = {
    assert!(mem::size_of::<Mslot>() == 65536);
    assert!(mem::offset_of!(Mslot, data) == 40);
    assert!(mem::size_of::<Dnreq>() == 16);
    assert!(mem::size_of::<Sport>() == 208);
    assert!(mem::offset_of!(Sport, cv) == 156);
    assert!(mem::offset_of!(SockAddrUn, sun_path) == 2);
    assert!(mem::size_of::<RanuraDyld>() == 24);
};

#[repr(C, align(8))]
struct PthreadAttr {
    datos: [u64; 7],
}

extern "C" {
    static tahoe_root: *const c_char;
    fn populate_data_volume();
    fn cred_euid() -> u32;
    fn cred_egid() -> u32;
    fn cred_auid() -> u32;
    fn cred_asid() -> u32;
    fn proc_dir(pid: c_int, out: *mut c_char, cap: usize) -> c_int;
    fn diag_target() -> c_int;
    fn diag_stack(uc: *mut c_void, what: *const c_char);
    fn msg_trace() -> c_int;

    fn syscall(n: c_long, ...) -> c_long;
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn read(fd: c_int, buf: *mut u8, n: usize) -> isize;
    fn close(fd: c_int) -> c_int;
    fn unlink(path: *const c_char) -> c_int;
    fn ftruncate(fd: c_int, len: i64) -> c_int;
    fn chmod(path: *const c_char, mode: c_uint) -> c_int;
    fn mmap(addr: *mut u8, len: usize, prot: c_int, flags: c_int, fd: c_int, off: i64) -> *mut u8;
    fn socket(domain: c_int, ty: c_int, proto: c_int) -> c_int;
    fn bind(fd: c_int, addr: *const c_void, len: u32) -> c_int;
    fn sendto(
        fd: c_int,
        buf: *const c_void,
        len: usize,
        flags: c_int,
        addr: *const c_void,
        addrlen: u32,
    ) -> isize;
    fn recv(fd: c_int, buf: *mut c_void, len: usize, flags: c_int) -> isize;
    fn kill(pid: c_int, sig: c_int) -> c_int;
    fn nanosleep(req: *const Timespec, rem: *mut Timespec) -> c_int;
    fn sched_yield() -> c_int;
    fn geteuid() -> c_uint;
    fn getenv(name: *const c_char) -> *const c_char;
    fn setenv(name: *const c_char, val: *const c_char, overwrite: c_int) -> c_int;
    fn atexit(f: extern "C" fn()) -> c_int;
    fn exit(code: c_int) -> !;
    fn malloc(sz: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    fn strerror(errnum: c_int) -> *const c_char;
    fn timerfd_create(clockid: c_int, flags: c_int) -> c_int;
    fn timerfd_settime(
        fd: c_int,
        flags: c_int,
        new_value: *const ITimerSpec,
        old_value: *mut ITimerSpec,
    ) -> c_int;
    fn pthread_create(
        th: *mut usize,
        attr: *const PthreadAttr,
        start: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
        arg: *mut c_void,
    ) -> c_int;
    fn pthread_detach(th: usize) -> c_int;
    fn pthread_key_create(key: *mut u32, dtor: Option<extern "C" fn(*mut c_void)>) -> c_int;
    fn pthread_getspecific(key: u32) -> *mut c_void;
    fn pthread_setspecific(key: u32, val: *const c_void) -> c_int;
}

/// Búfer temporal en el montón de C (para payloads de desbordamiento y respuestas de `port_receive`).
struct BufMalloc {
    ptr: *mut u8,
}

impl BufMalloc {
    fn nuevo(len: usize) -> Option<Self> {
        let alloc_len = len.max(1);
        // SAFETY: `alloc_len >= 1`.
        let ptr = unsafe { malloc(alloc_len) }.cast::<u8>();
        if ptr.is_null() {
            None
        } else {
            Some(Self { ptr })
        }
    }

    fn into_raw(self) -> *mut u8 {
        let p = self.ptr;
        mem::forget(self);
        p
    }
}

impl Drop for BufMalloc {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: `self.ptr` provino de `malloc` y no se entregó con `into_raw`.
            unsafe { free(self.ptr.cast()) };
        }
    }
}

/// Pila local (LIFO) de notificaciones acumuladas bajo `shm->lk` para enviarse al soltar el candado.
/// Reemplaza el `__thread struct note notes[512]` de C sin reservar TLS en cada hilo.
struct NotaCola {
    items: [Note; MAX_NOTES],
    len: usize,
}

impl NotaCola {
    fn nueva() -> Self {
        Self {
            items: [Note::default(); MAX_NOTES],
            len: 0,
        }
    }

    fn agregar(&mut self, dest: u32, id: i32, arg: u32) {
        let action = mach_notificacion::enqueue(dest, self.len as u32, MAX_NOTES as u32);
        if action == 0 {
            return;
        }
        if action == 1 {
            self.items[self.len] = Note { dest, arg, id };
            self.len += 1;
        } else {
            // SAFETY: cadena de formato constante con enteros.
            unsafe {
                logf_(
                    c"    notificaciones: cola llena, se pierde %d para 0x%x\n".as_ptr(),
                    id,
                    dest,
                );
            }
        }
    }

    fn vaciar(&mut self) {
        while self.len > 0 {
            self.len -= 1;
            let n = self.items[self.len];
            let m = mach_notificacion::message(n);
            let r = port_send_k(n.dest, m.bytes.as_ptr(), m.len, 1);
            // SAFETY: `msg_trace` y `logf_` son seguros con cadenas literales.
            if mach_trace() || n.id != 71 {
                let suf = if r != 0 {
                    c" (sin destino)".as_ptr()
                } else {
                    c"".as_ptr()
                };
                // SAFETY: `logf_` recibe formato literal y `suf` es una cadena C estática.
                unsafe {
                    logf_(
                        c"    aviso %d (0x%x) -> 0x%x%s\n".as_ptr(),
                        n.id,
                        n.arg,
                        n.dest,
                        suf,
                    );
                }
            }
            if r != 0 && n.id == 69 {
                let s = lock();
                // SAFETY: `shm->lk` está tomado.
                unsafe {
                    if let Some(idx) = find_locked(s, n.arg) {
                        if sport_read(s, idx).owner == 0 {
                            destroy_locked(s, idx, self);
                        }
                    }
                }
                unlock(s);
            }
        }
    }
}

// Estado global del proceso (protegido con atómicos o `Cerrojo`, nunca referencias sobre `Shm`).
static SHM_PTR: AtomicPtr<Shm> = AtomicPtr::new(ptr::null_mut());
static INIT_DONE: AtomicBool = AtomicBool::new(false);
static INIT_LOCK: Cerrojo<()> = Cerrojo::nuevo(());
static IS_CREATOR: AtomicBool = AtomicBool::new(false);

struct ShmMeta {
    shm_path: [u8; 128],
    tag: [u8; 32],
}
static SHM_META: Cerrojo<ShmMeta> = Cerrojo::nuevo(ShmMeta {
    shm_path: [0; 128],
    tag: [0; 32],
});

static LOCAL_SOCK: [AtomicI32; MAXPORTS] = [const { AtomicI32::new(-1) }; MAXPORTS];

struct SoUsedState {
    ring: [Sonce; 256],
    next: usize,
}
static SO_USED: Cerrojo<SoUsedState> = Cerrojo::nuevo(SoUsedState {
    ring: [Sonce { port: 0, holder: 0 }; 256],
    next: 0,
});

struct SpecialState {
    inited: bool,
    special: [u32; 8],
}
static SPECIAL_PORTS: Cerrojo<SpecialState> = Cerrojo::nuevo(SpecialState {
    inited: false,
    special: [0; 8],
});

struct RegState {
    inited: bool,
    known: bool,
    local: [u32; 3],
}
static REG_PORTS: Cerrojo<RegState> = Cerrojo::nuevo(RegState {
    inited: false,
    known: false,
    local: [0; 3],
});

#[derive(Clone, Copy)]
struct MkTimer {
    name: u32,
    tfd: c_int,
    live: bool,
}
static TIMERS: Cerrojo<[MkTimer; 64]> = Cerrojo::nuevo(
    [MkTimer {
        name: 0,
        tfd: -1,
        live: false,
    }; 64],
);

static SPECIAL_REPLY_KEY_READY: AtomicBool = AtomicBool::new(false);
static SPECIAL_REPLY_KEY: AtomicU32 = AtomicU32::new(0);
static SPECIAL_REPLY_INIT: Cerrojo<()> = Cerrojo::nuevo(());

// Contadores de diagnóstico únicos por proceso (reemplazan `static int` locales).
static DUMPED_PORTS_FULL: AtomicBool = AtomicBool::new(false);
static DUMPED_KOBJ_FULL: AtomicBool = AtomicBool::new(false);
static DUMPED_EXECW_FULL: AtomicBool = AtomicBool::new(false);
static BOOTSTRAP_DICHO: AtomicBool = AtomicBool::new(false);
static NO_ES_MIO_COUNT: AtomicI32 = AtomicI32::new(0);
static ACTIVITY_NEXT: AtomicU64 = AtomicU64::new(1);
static SR_TRACE_CACHE: AtomicI8 = AtomicI8::new(-1);
static REAPER_CURSOR: AtomicU32 = AtomicU32::new(0);

fn errno_linux() -> c_int {
    // SAFETY: `__errno_location` devuelve un puntero válido al errno del hilo actual.
    unsafe { *__errno_location() }
}

fn pid_actual() -> i32 {
    // SAFETY: `getpid` no tiene precondiciones.
    unsafe { getpid() as i32 }
}

fn tid_actual() -> c_long {
    // SAFETY: `SYS_gettid` no recibe argumentos y no falla.
    unsafe { syscall(SYS_GETTID) }
}

fn muerto(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    // SAFETY: señal 0 solo consulta existencia del proceso.
    unsafe { kill(pid, 0) != 0 && errno_linux() == ESRCH }
}

fn copiar_cstr(dst: &mut [u8], partes: &[&[u8]]) -> usize {
    let mut n = 0usize;
    let lim = dst.len().saturating_sub(1);
    for p in partes {
        let take = p.len().min(lim.saturating_sub(n));
        dst[n..n + take].copy_from_slice(&p[..take]);
        n += take;
    }
    if !dst.is_empty() {
        dst[n] = 0;
    }
    n
}

fn formatear_u64_hex(mut v: u64, buf: &mut [u8; 16]) -> &[u8] {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut k = buf.len();
    loop {
        k -= 1;
        buf[k] = HEX[(v & 0xf) as usize];
        v >>= 4;
        if v == 0 {
            break;
        }
    }
    &buf[k..]
}

fn formatear_u64_dec(mut v: u64, buf: &mut [u8; 20]) -> &[u8] {
    let mut k = buf.len();
    loop {
        k -= 1;
        buf[k] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    &buf[k..]
}

fn cstr_bytes(buf: &[u8]) -> &[u8] {
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    &buf[..n]
}

fn obtener_tag(dst: &mut [u8; 32]) -> usize {
    let meta = SHM_META.bloquear();
    dst.copy_from_slice(&meta.tag);
    cstr_bytes(dst).len()
}

fn env_owner_tag(dst: &mut [u8; 32]) -> usize {
    // SAFETY: cadena literal NUL-terminada.
    let p = unsafe { getenv(c"TAHOE_PORTS_OWNER".as_ptr()) };
    if p.is_null() {
        dst[0] = b'x';
        dst[1] = 0;
        1
    } else {
        // SAFETY: `getenv` devuelve una cadena C válida si no es nula.
        let b = unsafe { CStr::from_ptr(p) }.to_bytes();
        copiar_cstr(dst, &[b])
    }
}

// ---------------------------------------------------------------- accesos crudos a `Shm`
// SAFETY de todos los helpers `*_read` / `*_write`: el llamador garantiza que `s` apunta a la
// región `Shm` inicializada y que posee el candado `(*s).lk` (o está en inicialización exclusiva).

unsafe fn sport_ptr(s: *mut Shm, idx: usize) -> *mut Sport {
    // SAFETY: `idx < MAXPORTS` validado por los llamadores.
    unsafe { addr_of_mut!((*s).ports).cast::<Sport>().add(idx) }
}

unsafe fn sport_read(s: *mut Shm, idx: usize) -> Sport {
    // SAFETY: `idx < MAXPORTS` y `shm->lk` está tomado.
    unsafe { sport_ptr(s, idx).read() }
}

unsafe fn sport_write(s: *mut Shm, idx: usize, v: Sport) {
    // SAFETY: `idx < MAXPORTS` y `shm->lk` está tomado.
    unsafe { sport_ptr(s, idx).write(v) }
}

unsafe fn sport_cv_atomic<'a>(s: *mut Shm, idx: usize) -> &'a AtomicU32 {
    // SAFETY: `cv` es un `u32` alineado a 4 bytes dentro de `Sport` (offset 156); el tamaño y la
    // alineación coinciden con `AtomicU32`, y la región `Shm` vive durante todo el proceso.
    unsafe {
        let p = addr_of!((*sport_ptr(s, idx)).cv);
        &*p.cast::<AtomicU32>()
    }
}

unsafe fn mslot_ptr(s: *mut Shm, idx0: usize) -> *mut Mslot {
    // SAFETY: `idx0 < MAXMSG` validado por los llamadores.
    unsafe { addr_of_mut!((*s).msgs).cast::<Mslot>().add(idx0) }
}

unsafe fn find_locked(s: *mut Shm, name: u32) -> Option<usize> {
    let b = bucket_of(name);
    // SAFETY: `b < NBUCKET` y `shm->lk` está tomado.
    let mut i = unsafe { addr_of!((*s).bucket).cast::<i32>().add(b).read() };
    while i > 0 && (i as usize) <= MAXPORTS {
        let idx = (i - 1) as usize;
        // SAFETY: `idx < MAXPORTS` y `shm->lk` está tomado; lee solo 3 campos en vez de 208 B.
        unsafe {
            let sp = sport_ptr(s, idx);
            if addr_of!((*sp).used).read() != 0 && addr_of!((*sp).name).read() == name {
                return Some(idx);
            }
            i = addr_of!((*sp).hnext).read();
        }
    }
    None
}

unsafe fn port_free_push_locked(s: *mut Shm, idx: usize) {
    // SAFETY: `idx < MAXPORTS` y `shm->lk` está tomado; `used` ya es 0 y `idx` salió de `bucket`.
    unsafe {
        let fh_ptr = addr_of_mut!((*s).port_free_head);
        let old = fh_ptr.read();
        addr_of_mut!((*sport_ptr(s, idx)).hnext).write(old);
        fh_ptr.write((idx as i32) + 1);
    }
}

unsafe fn sh_find_locked(s: *mut Shm, port: u32, holder: i32) -> Option<usize> {
    let b = bucket_of(port);
    // SAFETY: `b < NBUCKET` y `shm->lk` está tomado.
    let mut cur = unsafe { addr_of!((*s).sh_bucket).cast::<i32>().add(b).read() };
    while cur > 0 && (cur as usize) <= MAXSH {
        let idx = (cur - 1) as usize;
        // SAFETY: `idx < MAXSH` y `shm->lk` está tomado.
        let e = unsafe { addr_of!((*s).sh).cast::<Shold>().add(idx).read() };
        if e.port == port && e.holder == holder {
            return Some(idx);
        }
        cur = unsafe { addr_of!((*s).sh_next).cast::<i32>().add(idx).read() };
    }
    None
}

unsafe fn sh_has_holders_locked(s: *mut Shm, port: u32) -> bool {
    let b = bucket_of(port);
    // SAFETY: `b < NBUCKET` y `shm->lk` está tomado.
    let mut cur = unsafe { addr_of!((*s).sh_bucket).cast::<i32>().add(b).read() };
    while cur > 0 && (cur as usize) <= MAXSH {
        let idx = (cur - 1) as usize;
        // SAFETY: `idx < MAXSH` y `shm->lk` está tomado.
        if unsafe { addr_of!((*s).sh).cast::<Shold>().add(idx).read().port } == port {
            return true;
        }
        cur = unsafe { addr_of!((*s).sh_next).cast::<i32>().add(idx).read() };
    }
    false
}

unsafe fn sh_count_holders_locked(s: *mut Shm, port: u32) -> i32 {
    let b = bucket_of(port);
    let mut count = 0i32;
    // SAFETY: `b < NBUCKET` y `shm->lk` está tomado.
    let mut cur = unsafe { addr_of!((*s).sh_bucket).cast::<i32>().add(b).read() };
    while cur > 0 && (cur as usize) <= MAXSH {
        let idx = (cur - 1) as usize;
        // SAFETY: `idx < MAXSH` y `shm->lk` está tomado.
        if unsafe { addr_of!((*s).sh).cast::<Shold>().add(idx).read().port } == port {
            count += 1;
        }
        cur = unsafe { addr_of!((*s).sh_next).cast::<i32>().add(idx).read() };
    }
    count
}

unsafe fn sh_alloc_and_link_locked(s: *mut Shm, entry: Shold) -> Option<usize> {
    // SAFETY: `shm->lk` está tomado.
    let slot = unsafe {
        let fh_ptr = addr_of_mut!((*s).sh_free_head);
        let mut found = None;
        while fh_ptr.read() > 0 {
            let head = fh_ptr.read();
            let idx = (head - 1) as usize;
            if idx >= MAXSH {
                fh_ptr.write(0);
                break;
            }
            let nxt = addr_of!((*s).sh_next).cast::<i32>().add(idx).read();
            fh_ptr.write(nxt);
            addr_of_mut!((*s).sh_next).cast::<i32>().add(idx).write(0);
            if addr_of!((*s).sh).cast::<Shold>().add(idx).read().port == 0 {
                found = Some(idx);
                break;
            }
        }
        if found.is_none() {
            let hw = (addr_of!((*s).sh_hw).read() as usize).min(MAXSH);
            if hw < MAXSH {
                addr_of_mut!((*s).sh_hw).write((hw + 1) as u32);
                found = Some(hw);
            }
        }
        found
    }?;
    let b = bucket_of(entry.port);
    // SAFETY: `slot < MAXSH`, `b < NBUCKET` y `shm->lk` está tomado.
    unsafe {
        addr_of_mut!((*s).sh).cast::<Shold>().add(slot).write(entry);
        let head_ptr = addr_of_mut!((*s).sh_bucket).cast::<i32>().add(b);
        let old = head_ptr.read();
        addr_of_mut!((*s).sh_next).cast::<i32>().add(slot).write(old);
        head_ptr.write((slot as i32) + 1);
    }
    Some(slot)
}

unsafe fn sh_unlink_and_free_locked(s: *mut Shm, slot: usize, port: u32) {
    let me = (slot as i32) + 1;
    let b = bucket_of(port);
    // SAFETY: `slot < MAXSH`, `b < NBUCKET` y `shm->lk` está tomado.
    unsafe {
        let mut q = addr_of_mut!((*s).sh_bucket).cast::<i32>().add(b);
        loop {
            let cur = q.read();
            if cur <= 0 || (cur as usize) > MAXSH {
                break;
            }
            let cidx = (cur - 1) as usize;
            let next_ptr = addr_of_mut!((*s).sh_next).cast::<i32>().add(cidx);
            if cur == me {
                let nxt = next_ptr.read();
                q.write(nxt);
                break;
            }
            q = next_ptr;
        }
        addr_of_mut!((*s).sh).cast::<Shold>().add(slot).write(Shold::default());
        let fh_ptr = addr_of_mut!((*s).sh_free_head);
        let old_fh = fh_ptr.read();
        addr_of_mut!((*s).sh_next).cast::<i32>().add(slot).write(old_fh);
        fh_ptr.write(me);
    }
}

unsafe fn sh_clear_port_locked(s: *mut Shm, port: u32) {
    let b = bucket_of(port);
    // SAFETY: `b < NBUCKET` y `shm->lk` está tomado.
    unsafe {
        let mut q = addr_of_mut!((*s).sh_bucket).cast::<i32>().add(b);
        loop {
            let cur = q.read();
            if cur <= 0 || (cur as usize) > MAXSH {
                break;
            }
            let cidx = (cur - 1) as usize;
            let next_ptr = addr_of_mut!((*s).sh_next).cast::<i32>().add(cidx);
            let nxt = next_ptr.read();
            if addr_of!((*s).sh).cast::<Shold>().add(cidx).read().port == port {
                q.write(nxt);
                addr_of_mut!((*s).sh).cast::<Shold>().add(cidx).write(Shold::default());
                let fh_ptr = addr_of_mut!((*s).sh_free_head);
                let old_fh = fh_ptr.read();
                next_ptr.write(old_fh);
                fh_ptr.write(cur);
            } else {
                q = next_ptr;
            }
        }
    }
}

unsafe fn bucket_add_locked(s: *mut Shm, idx: usize, name: u32) {
    let b = bucket_of(name);
    // SAFETY: `b < NBUCKET`, `idx < MAXPORTS` y `shm->lk` está tomado.
    unsafe {
        let head_ptr = addr_of_mut!((*s).bucket).cast::<i32>().add(b);
        let old = head_ptr.read();
        addr_of_mut!((*sport_ptr(s, idx)).hnext).write(old);
        head_ptr.write((idx as i32) + 1);
    }
}

unsafe fn bucket_del_locked(s: *mut Shm, idx: usize, name: u32) {
    let me = (idx as i32) + 1;
    let b = bucket_of(name);
    // SAFETY: `b < NBUCKET`, `idx < MAXPORTS` y `shm->lk` está tomado.
    unsafe {
        let mut q = addr_of_mut!((*s).bucket).cast::<i32>().add(b);
        loop {
            let cur = q.read();
            if cur <= 0 || (cur as usize) > MAXPORTS {
                return;
            }
            let cur_idx = (cur - 1) as usize;
            let next_ptr = addr_of_mut!((*sport_ptr(s, cur_idx)).hnext);
            if cur == me {
                let hnext = next_ptr.read();
                q.write(hnext);
                next_ptr.write(0);
                return;
            }
            q = next_ptr;
        }
    }
}

// ---------------------------------------------------------------- inicialización y limpieza SHM

/// Elimina la región compartida y los archivos auxiliares `/dev/shm/tahoe.<tag>.*` si este
/// proceso fue el creador del arranque.
#[no_mangle]
pub extern "C" fn ports_cleanup() {
    // SAFETY: `getpid` no tiene precondiciones. Cada salida borra su entrada, no solo el creador.
    dyld_info_olvidar(unsafe { getpid() });
    if !IS_CREATOR.load(Ordering::Acquire) {
        return;
    }
    let mut path = [0u8; 128];
    let mut tag = [0u8; 32];
    {
        let meta = SHM_META.bloquear();
        path.copy_from_slice(&meta.shm_path);
        tag.copy_from_slice(&meta.tag);
    }
    // SAFETY: `path` está terminado en NUL.
    unsafe { unlink(path.as_ptr().cast()) };

    let tag_bytes = cstr_bytes(&tag);
    // SAFETY: cadena literal NUL-terminada.
    let dfd = unsafe { open(c"/dev/shm".as_ptr(), O_RDONLY | O_DIRECTORY | O_CLOEXEC) };
    if dfd < 0 {
        return;
    }
    let mut dbuf = [0u8; 8192];
    loop {
        // SAFETY: `dfd` abierto y `dbuf` escribible.
        let n = unsafe { syscall(SYS_GETDENTS64, dfd, dbuf.as_mut_ptr(), dbuf.len()) };
        if n <= 0 {
            break;
        }
        let mut pos = 0usize;
        while pos + 19 < n as usize {
            let reclen = u16::from_ne_bytes([dbuf[pos + 16], dbuf[pos + 17]]) as usize;
            if reclen == 0 || pos + reclen > n as usize {
                break;
            }
            let name_slice = &dbuf[pos + 19..pos + reclen];
            let nm = cstr_bytes(name_slice);
            if crate::port::archivo_shm_del_arranque(nm, tag_bytes) {
                let mut full = [0u8; 320];
                copiar_cstr(&mut full, &[b"/dev/shm/", nm]);
                // SAFETY: `full` termina en NUL.
                unsafe { unlink(full.as_ptr().cast()) };
            }
            pos += reclen;
        }
    }
    // SAFETY: `dfd` abierto arriba.
    unsafe { close(dfd) };
}

/// Registra el mapeo `inner_id -> host_id` en la tabla sin candados de `Shm` (cuando `/proc`
/// pertenece a un espacio de nombres PID exterior, como en contenedores sin `--mount-proc`).
pub(crate) fn shm_pid_map_set(inner: i32, host: i32) {
    if inner <= 0 || host <= 0 {
        return;
    }
    let s = SHM_PTR.load(Ordering::Acquire);
    if s.is_null() {
        return;
    }
    let idx = (inner as usize) & 4095;
    let val = ((inner as u64) << 32) | (host as u32 as u64);
    // SAFETY: `s` apunta a la región `Shm` viva y `pid_map` es un arreglo de `AtomicU64`.
    unsafe {
        (*addr_of!((*s).pid_map))[idx].store(val, Ordering::Relaxed);
    }
}

/// Consulta el mapeo `inner_id -> host_id` sin candados en `Shm` (`0` si no está en caché).
pub(crate) fn shm_pid_map_get(inner: i32) -> i32 {
    if inner <= 0 {
        return 0;
    }
    let s = SHM_PTR.load(Ordering::Acquire);
    if s.is_null() {
        return 0;
    }
    let idx = (inner as usize) & 4095;
    // SAFETY: `s` apunta a la región `Shm` viva y `pid_map` es un arreglo de `AtomicU64`.
    let val = unsafe { (*addr_of!((*s).pid_map))[idx].load(Ordering::Relaxed) };
    if (val >> 32) as i32 == inner {
        (val & 0xffff_ffff) as i32
    } else {
        0
    }
}

/// Publica `all_image_info` de `pid` para que otro proceso pueda leerlo con `task_info`.
///
/// La llama `SETDYLD_INFO` y el hijo tras `fork`, cuando el emulador ya está en marcha.
/// No debe llamarse desde `load_macho`: ahí todavía no hay que crear `/dev/shm`.
pub(crate) fn dyld_info_publicar(pid: i32, addr: u64, size: u64) {
    if pid <= 0 || addr == 0 {
        return;
    }
    let s = ensure_init();
    // SAFETY: `dyld` es un arreglo de `RanuraDyld` (solo atómicos) en la región compartida.
    unsafe {
        let base = addr_of!((*s).dyld).cast::<RanuraDyld>();
        for n in 0..MAXPROC {
            let slot = &*base.add(idx_dyld(pid, n));
            if slot.pid.load(Ordering::Acquire) == pid {
                let _ = slot.publicar(pid, pid, addr, size);
                return;
            }
        }
        for n in 0..MAXPROC {
            let slot = &*base.add(idx_dyld(pid, n));
            let cur = slot.pid.load(Ordering::Acquire);
            if (cur == 0 || (cur > 0 && pid_muerto(cur))) && slot.publicar(cur, pid, addr, size) {
                return;
            }
        }
        logf_(
            c"    dyld: sin hueco en la tabla compartida para el pid %d\n".as_ptr(),
            pid,
        );
    }
}

/// Quita la entrada de `pid`. No crea la región si este proceso todavía no la tiene.
pub(crate) fn dyld_info_olvidar(pid: i32) {
    if pid <= 0 {
        return;
    }
    let s = SHM_PTR.load(Ordering::Acquire);
    if s.is_null() {
        return;
    }
    // SAFETY: igual que `dyld_info_publicar`, solo se tocan los atómicos de la ranura.
    unsafe {
        let base = addr_of!((*s).dyld).cast::<RanuraDyld>();
        for n in 0..MAXPROC {
            let slot = &*base.add(idx_dyld(pid, n));
            if slot.olvidar(pid) {
                return;
            }
        }
    }
}

fn idx_dyld(pid: i32, n: usize) -> usize {
    (pid as usize).wrapping_add(n) % MAXPROC
}

/// `all_image_info` publicado por `pid`, o `(0, 0)` si todavía no lo anunció.
pub(crate) fn dyld_info_consultar(pid: i32) -> (u64, u64) {
    if pid <= 0 {
        return (0, 0);
    }
    let s = SHM_PTR.load(Ordering::Acquire);
    if s.is_null() {
        return (0, 0);
    }
    // SAFETY: lectura del seqlock; `pid == -1` no coincide con ningún pid real.
    unsafe {
        let base = addr_of!((*s).dyld).cast::<RanuraDyld>();
        for n in 0..MAXPROC {
            if let Some((addr, size)) = (*base.add(idx_dyld(pid, n))).consultar(pid) {
                return (addr, size);
            }
        }
    }
    (0, 0)
}

fn pid_muerto(pid: i32) -> bool {
    // `pid < 0` es el centinela del seqlock, no un proceso.
    if pid <= 0 {
        return false;
    }
    // SAFETY: `kill` con señal 0 solo comprueba existencia; `ESRCH` es 3 en Linux.
    unsafe { kill(pid, 0) != 0 && *__errno_location() == 3 }
}

/// Marca el proceso actual como hijo tras `fork`: no debe borrar la región compartida al salir.
#[no_mangle]
pub extern "C" fn ports_forked_child() {
    IS_CREATOR.store(false, Ordering::Release);
    crate::cs_ffi::proc_ns_after_fork();
    // El hijo hereda el espacio de direcciones, así que la dirección de dyld del padre
    // sigue siendo válida hasta que el hijo haga `exec` y dyld la vuelva a publicar.
    let (addr, size) = crate::main_ffi::dyld_all_image_info_get();
    if addr != 0 {
        // SAFETY: `getpid` no tiene precondiciones.
        dyld_info_publicar(unsafe { getpid() }, addr, size);
    }
}

fn shm_init() -> *mut Shm {
    let mut shm_path = [0u8; 128];
    let mut tag = [0u8; 32];
    let mut creator = false;

    // SAFETY: cadena literal NUL-terminada.
    let env = unsafe { getenv(c"TAHOE_PORTS".as_ptr()) };
    if !env.is_null() {
        // SAFETY: `getenv` devuelve una cadena C válida.
        let b = unsafe { CStr::from_ptr(env) }.to_bytes();
        copiar_cstr(&mut shm_path, &[b]);
    } else {
        let tsn = candado::reloj(CLOCK_REALTIME);
        let mut h1 = [0u8; 16];
        let mut h2 = [0u8; 16];
        let s1 = formatear_u64_hex(tsn.tv_sec as u64, &mut h1);
        let s2 = formatear_u64_hex(tsn.tv_nsec as u64, &mut h2);
        copiar_cstr(&mut tag, &[s1, s2]);
        copiar_cstr(&mut shm_path, &[b"/dev/shm/tahoe-ports-", cstr_bytes(&tag)]);
        creator = true;
    }

    let flags = O_RDWR | (if creator { O_CREAT } else { 0 }) | O_CLOEXEC;
    // SAFETY: `shm_path` termina en NUL; modo 0600 pasado como tercer argumento.
    let fd = unsafe { open(shm_path.as_ptr().cast(), flags, 0o600 as c_int) };
    if fd < 0 {
        // SAFETY: formato literal con cadenas C válidas.
        unsafe {
            logf_(
                c"    puertos: no puedo abrir %s: %s\n".as_ptr(),
                shm_path.as_ptr(),
                strerror(errno_linux()),
            );
            exit(70);
        }
    }
    let shm_size = mem::size_of::<Shm>();
    if creator {
        // SAFETY: `fd` válido.
        if unsafe { ftruncate(fd, shm_size as i64) } != 0 {
            // SAFETY: formato literal con cadena de `strerror`.
            unsafe {
                logf_(c"    puertos: ftruncate: %s\n".as_ptr(), strerror(errno_linux()));
                exit(70);
            }
        }
    }
    // SAFETY: mapeo compartido de `shm_size` bytes respaldado por `fd`.
    let mapped = unsafe { mmap(ptr::null_mut(), shm_size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0) };
    // SAFETY: `fd` abierto arriba.
    unsafe { close(fd) };
    if mapped == MAP_FAILED {
        // SAFETY: formato literal con cadena de `strerror`.
        unsafe {
            logf_(c"    puertos: mmap: %s\n".as_ptr(), strerror(errno_linux()));
            exit(70);
        }
    }
    let s = mapped.cast::<Shm>();

    if creator {
        IS_CREATOR.store(true, Ordering::Release);
        // SAFETY: inicialización del creador antes de exponer la región a otros procesos.
        unsafe {
            populate_data_volume();
        }
        start_syslog_listener();
        // SAFETY: solo el creador tiene acceso a `s` todavía; `ftruncate` dejó el archivo a cero.
        unsafe {
            addr_of_mut!((*s).next_name).write(FIRST_PORT_NAME);
            for i in 0..MAXMSG {
                let nxt = if i + 1 < MAXMSG { (i + 2) as u32 } else { 0 };
                addr_of_mut!((*mslot_ptr(s, i)).next).write(nxt);
            }
            addr_of_mut!((*s).free_head).write(1);
            addr_of_mut!((*s).magic).write(SHM_MAGIC);
            setenv(c"TAHOE_PORTS".as_ptr(), shm_path.as_ptr().cast(), 1);
            setenv(c"TAHOE_PORTS_OWNER".as_ptr(), tag.as_ptr().cast(), 1);
            let mut pbuf = [0u8; 20];
            let ps = formatear_u64_dec(pid_actual().max(0) as u64, &mut pbuf);
            let mut pcstr = [0u8; 24];
            copiar_cstr(&mut pcstr, &[ps]);
            setenv(c"TAHOE_PORTS_CREATOR_PID".as_ptr(), pcstr.as_ptr().cast(), 1);
            atexit(ports_cleanup);
        }
    } else {
        env_owner_tag(&mut tag);
        // Si el proceso heredó `TAHOE_PORTS` tras un `execve` (mismo PID que el creador,
        // no un hijo de `fork`), conserva la responsabilidad de limpiar `/dev/shm` al salir.
        // SAFETY: literal NUL-terminado.
        let cp = unsafe { getenv(c"TAHOE_PORTS_CREATOR_PID".as_ptr()) };
        if !cp.is_null() {
            // SAFETY: `getenv` devuelve una cadena C válida.
            let cb = unsafe { CStr::from_ptr(cp) }.to_bytes();
            let mut pbuf = [0u8; 20];
            let ps = formatear_u64_dec(pid_actual().max(0) as u64, &mut pbuf);
            if cb == ps {
                IS_CREATOR.store(true, Ordering::Release);
                // SAFETY: registra manejador `atexit` válido.
                unsafe { atexit(ports_cleanup) };
            }
        }
    }
    {
        let mut meta = SHM_META.bloquear();
        meta.shm_path.copy_from_slice(&shm_path);
        meta.tag.copy_from_slice(&tag);
    }
    for slot in &LOCAL_SOCK {
        slot.store(-1, Ordering::Relaxed);
    }
    s
}

fn ensure_init() -> *mut Shm {
    if INIT_DONE.load(Ordering::Acquire) {
        return SHM_PTR.load(Ordering::Acquire);
    }
    let _g = INIT_LOCK.bloquear();
    if INIT_DONE.load(Ordering::Acquire) {
        return SHM_PTR.load(Ordering::Acquire);
    }
    let s = shm_init();
    SHM_PTR.store(s, Ordering::Release);
    crate::cs_ffi::proc_ns_after_fork();
    let me = pid_actual();
    let start = proc_start(me);
    // SAFETY: `s` es válido y `lk` es un `AtomicU32` en memoria compartida.
    unsafe {
        let _ = candado::tomar(&*addr_of!((*s).lk));
        let idx = (me as usize) % MAXPROC;
        addr_of_mut!((*s).procs)
            .cast::<Sproc>()
            .add(idx)
            .write(Sproc { pid: me, start });
        candado::soltar(&*addr_of!((*s).lk));
    }
    INIT_DONE.store(true, Ordering::Release);
    if IS_CREATOR.load(Ordering::Acquire) {
        start_reaper();
    }
    s
}

fn lock() -> *mut Shm {
    let s = ensure_init();
    // SAFETY: `s` apunta a la región `Shm` viva durante todo el proceso.
    let r = unsafe { candado::tomar(&*addr_of!((*s).lk)) };
    if r == EOWNERDEAD {
        // SAFETY: formato literal con entero.
        unsafe {
            logf_(
                c"    puertos: <%d> el dueño del candado murió con él tomado; se sigue\n".as_ptr(),
                pid_actual(),
            );
        }
    }
    s
}

fn unlock(s: *mut Shm) {
    // SAFETY: `s` es válido y el llamador posee `(*s).lk`.
    unsafe { candado::soltar(&*addr_of!((*s).lk)) };
}

// ---------------------------------------------------------------- asignación y sockets de despertar

#[no_mangle]
pub extern "C" fn alloc_port() -> u32 {
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let n = unsafe {
        let p = addr_of_mut!((*s).next_name);
        let v = p.read();
        p.write(v.wrapping_add(PORT_NAME_STEP));
        v
    };
    unlock(s);
    n
}

fn poke(name: u32, rpid: i32) {
    // SAFETY: syscall `socket` estándar.
    let s = unsafe { socket(AF_UNIX, SOCK_DGRAM | SOCK_CLOEXEC | SOCK_NONBLOCK, 0) };
    if s < 0 {
        return;
    }
    let mut tag = [0u8; 32];
    let tlen = env_owner_tag(&mut tag);
    let mut addr = SockAddrUn {
        sun_family: AF_UNIX as u16,
        sun_path: [0; 108],
    };
    let n = formatear_nombre_socket_aviso(&tag[..tlen], name, rpid, &mut addr.sun_path);
    let b: u8 = 1;
    let alen = (2 + n) as u32;
    // SAFETY: `s` válido, `b` y `addr` válidos por `alen` bytes.
    let r = unsafe { sendto(s, (&b as *const u8).cast(), 1, 0, (&addr as *const SockAddrUn).cast(), alen) };
    if r < 0 && mach_trace() {
        // SAFETY: formato literal con `strerror`.
        unsafe {
            logf_(
                c"    poke 0x%x -> pid %d FALLÓ: %s\n".as_ptr(),
                name,
                rpid,
                strerror(errno_linux()),
            );
        }
    }
    // SAFETY: `s` abierto arriba.
    unsafe { close(s) };
}

fn drain_all(fd: c_int) {
    if fd < 0 {
        return;
    }
    let mut b = [0u8; 64];
    loop {
        // SAFETY: `fd` válido y `b` escribible.
        let r = unsafe { recv(fd, b.as_mut_ptr().cast(), b.len(), MSG_DONTWAIT) };
        if r <= 0 {
            break;
        }
    }
}

fn drain_recheck(name: u32, fd: c_int) {
    if fd < 0 {
        return;
    }
    drain_all(fd);
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let (cnt, rp) = unsafe {
        match find_locked(s, name) {
            Some(idx) => {
                let p = sport_read(s, idx);
                (p.count, p.rpid)
            }
            None => (0, 0),
        }
    };
    unlock(s);
    if cnt != 0 {
        poke(name, rp);
    }
}

fn make_wake_socket(name: u32, rpid: i32) -> c_int {
    // SAFETY: syscall `socket` estándar.
    let s = unsafe { socket(AF_UNIX, SOCK_DGRAM | SOCK_CLOEXEC | SOCK_NONBLOCK, 0) };
    if s < 0 {
        return -1;
    }
    let mut tag = [0u8; 32];
    let tlen = env_owner_tag(&mut tag);
    let mut addr = SockAddrUn {
        sun_family: AF_UNIX as u16,
        sun_path: [0; 108],
    };
    let n = formatear_nombre_socket_aviso(&tag[..tlen], name, rpid, &mut addr.sun_path);
    let alen = (2 + n) as u32;
    // SAFETY: `s` y `addr` válidos.
    if unsafe { bind(s, (&addr as *const SockAddrUn).cast(), alen) } < 0 {
        // SAFETY: cierra `s`.
        unsafe { close(s) };
        return -1;
    }
    // SAFETY: `fd_hi` traslada `s` por encima de `FD_INTERNAL_BASE`.
    unsafe { fd_hi(s) }
}

fn puertos_de(pid: i32) {
    let (mut n, mut ns, mut held, mut sets, mut queued, mut pd) = (0i32, 0i32, 0i32, 0i32, 0i32, 0i32);
    let (mut insets, mut solo_muertos, mut ns_sin, mut msgs, mut sin_ns_ni_usuarios) =
        (0i32, 0i32, 0i32, 0i32, 0i32);
    let mut recientes = [0u32; 6];

    let s = lock();
    // SAFETY: `shm->lk` está tomado; se leen ranuras dentro de `hiwater` y `sh_hw`.
    unsafe {
        let hw = (addr_of!((*s).hiwater).read() as usize).min(MAXPORTS);
        let sh_hw = (addr_of!((*s).sh_hw).read() as usize).min(MAXSH);
        for i in 0..hw {
            let q = sport_read(s, i);
            if q.used == 0 || q.rpid != pid {
                continue;
            }
            n += 1;
            ns += i32::from(q.nsreq != 0);
            sets += i32::from(q.is_set != 0);
            queued += i32::from(q.count > 0);
            msgs += q.count as i32;
            pd += i32::from(q.pdreq != 0);
            insets += i32::from(q.sets[0] != 0);
            let mut h = 0i32;
            let mut vivos = 0i32;
            for j in 0..sh_hw {
                let sh = addr_of!((*s).sh).cast::<Shold>().add(j).read();
                if sh.port == q.name {
                    h += 1;
                    if !muerto(sh.holder) {
                        vivos += 1;
                    }
                }
            }
            held += i32::from(h > 0);
            solo_muertos += i32::from(h > 0 && vivos == 0);
            ns_sin += i32::from(q.nsreq != 0 && h == 0);
            if q.nsreq == 0 && h == 0 && q.is_set == 0 {
                sin_ns_ni_usuarios += 1;
                for k in 0..6 {
                    if q.name > recientes[k] {
                        for m in (k + 1..6).rev() {
                            recientes[m] = recientes[m - 1];
                        }
                        recientes[k] = q.name;
                        break;
                    }
                }
            }
        }
    }
    unlock(s);

    let mut ejemplos = [0u8; 120];
    let mut epos = 0usize;
    for &r in &recientes {
        if r == 0 {
            break;
        }
        let mut hbuf = [0u8; 16];
        let hs = formatear_u64_hex(u64::from(r), &mut hbuf);
        let avail = ejemplos.len() - 1 - epos;
        if avail < 3 + hs.len() {
            break;
        }
        ejemplos[epos..epos + 3].copy_from_slice(b" 0x");
        epos += 3;
        ejemplos[epos..epos + hs.len()].copy_from_slice(hs);
        epos += hs.len();
    }
    ejemplos[epos] = 0;

    // SAFETY: formato literal con enteros y cadena `ejemplos` terminada en NUL.
    unsafe {
        logf_(
            c"    puertos de %d (%d): no-senders pedido=%d (sin usuarios anotados %d) con usuarios anotados=%d (solo muertos %d) sin aviso ni usuarios=%d conjuntos=%d en conjunto=%d con mensajes=%d (%d mensajes) port-destroyed=%d; sin aviso ni usuarios:%s\n".as_ptr(),
            pid, n, ns, ns_sin, held, solo_muertos, sin_ns_ni_usuarios, sets, insets, queued, msgs, pd, ejemplos.as_ptr(),
        );
    }
}

#[no_mangle]
pub extern "C" fn port_create(is_set: c_int) -> u32 {
    let name = alloc_port();
    let me = pid_actual();
    // Crea el socket de aviso fuera del candado global `shm->lk` (4 syscalls menos en sección crítica).
    let sock = make_wake_socket(name, me);
    let s = lock();
    // SAFETY: `shm->lk` está tomado; asignación O(1) vía lista libre o `hiwater`.
    let slot_opt = unsafe {
        let mut found = None;
        let fh_ptr = addr_of_mut!((*s).port_free_head);
        while fh_ptr.read() > 0 {
            let head = fh_ptr.read();
            let idx = (head - 1) as usize;
            if idx >= MAXPORTS {
                fh_ptr.write(0);
                break;
            }
            let nxt = addr_of!((*sport_ptr(s, idx)).hnext).read();
            fh_ptr.write(nxt);
            addr_of_mut!((*sport_ptr(s, idx)).hnext).write(0);
            if addr_of!((*sport_ptr(s, idx)).used).read() == 0 {
                found = Some(idx);
                break;
            }
        }
        if found.is_none() {
            let hw_ptr = addr_of_mut!((*s).hiwater);
            let hw = (hw_ptr.read() as usize).min(MAXPORTS);
            if hw < MAXPORTS {
                hw_ptr.write((hw + 1) as u32);
                found = Some(hw);
            } else {
                for i in 0..MAXPORTS {
                    if addr_of!((*sport_ptr(s, i)).used).read() == 0 {
                        found = Some(i);
                        break;
                    }
                }
            }
        }
        found
    };
    let Some(idx) = slot_opt else {
        if !DUMPED_PORTS_FULL.swap(true, Ordering::AcqRel) {
            let mut pids = [0i32; 1024];
            let mut cnts = [0i32; 1024];
            let mut np = 0usize;
            // SAFETY: `shm->lk` está tomado.
            unsafe {
                let hw = (addr_of!((*s).hiwater).read() as usize).min(MAXPORTS);
                for i in 0..hw {
                    let r = sport_read(s, i).rpid;
                    let mut k = 0usize;
                    while k < np && pids[k] != r {
                        k += 1;
                    }
                    if k == np && np < 1024 {
                        pids[np] = r;
                        np += 1;
                    }
                    if k < 1024 {
                        cnts[k] += 1;
                    }
                }
            }
            unlock(s);
            // SAFETY: formatos literales.
            unsafe {
                logf_(c"    puertos: tabla llena; por dueño:".as_ptr());
                let mut resto = 0i32;
                let mut nresto = 0i32;
                for k in 0..np {
                    if cnts[k] >= 20 {
                        let vivo = kill(pids[k], 0) == 0;
                        logf_(
                            c" %d:%d%s".as_ptr(),
                            pids[k],
                            cnts[k],
                            if vivo { c"".as_ptr() } else { c"(muerto)".as_ptr() },
                        );
                    } else {
                        resto += cnts[k];
                        nresto += 1;
                    }
                }
                logf_(c" | otros %d dueños con %d\n".as_ptr(), nresto, resto);
            }
            for _ in 0..5.min(np) {
                let mut top: Option<usize> = None;
                for k in 0..np {
                    if cnts[k] > 0 && top.is_none_or(|t| cnts[k] > cnts[t]) {
                        top = Some(k);
                    }
                }
                let Some(t) = top else { break };
                puertos_de(pids[t]);
                cnts[t] = -cnts[t];
            }
        } else {
            unlock(s);
        }
        if sock >= 0 {
            // SAFETY: descriptor propio del proceso.
            unsafe { close(sock) };
        }
        // SAFETY: formato literal.
        unsafe { logf_(c"    puertos: tabla llena\n".as_ptr()) };
        return 0;
    };

    // SAFETY: `shm->lk` está tomado y `idx < MAXPORTS`.
    unsafe {
        let prev = sport_read(s, idx);
        let created = mach_puerto::create(prev, name, me, is_set);
        sport_write(s, idx, created);
        bucket_add_locked(s, idx, name);
        LOCAL_SOCK[idx].store(sock, Ordering::Release);
    }
    unlock(s);

    // SAFETY: `trace_all`, `msg_trace` y `logf_` son seguros.
    if unsafe { trace_all != 0 || mach_trace() || msg_trace() != 0 } {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    puerto 0x%x creado por pid %d.%ld (conjunto=%d) desde %p\n".as_ptr(),
                name,
                me,
                tid_actual(),
                is_set,
                ptr::null::<c_void>(),
            );
        }
    }
    name
}

#[no_mangle]
pub extern "C" fn port_exists(name: u32) -> c_int {
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let r = unsafe { i32::from(find_locked(s, name).is_some()) };
    unlock(s);
    r
}

#[no_mangle]
pub extern "C" fn port_eventfd(name: u32) -> c_int {
    let s = lock();
    let me = pid_actual();
    // SAFETY: `shm->lk` está tomado.
    let r = unsafe {
        if let Some(idx) = find_locked(s, name) {
            let p = sport_read(s, idx);
            let cur_fd = LOCAL_SOCK[idx].load(Ordering::Acquire);
            if p.rpid != me || cur_fd < 0 {
                if cur_fd >= 0 {
                    close(cur_fd);
                }
                addr_of_mut!((*sport_ptr(s, idx)).rpid).write(me);
                let nfd = make_wake_socket(name, me);
                LOCAL_SOCK[idx].store(nfd, Ordering::Release);
                if mach_trace() {
                    logf_(
                        c"    puerto 0x%x: socket de aviso para pid %d fd=%d\n".as_ptr(),
                        name,
                        me,
                        nfd,
                    );
                }
                if p.count != 0 {
                    poke(name, me);
                }
                nfd
            } else {
                cur_fd
            }
        } else {
            -1
        }
    };
    unlock(s);
    r
}

// ---------------------------------------------------------------- derechos y notificaciones

fn sr_trace() -> bool {
    let v = SR_TRACE_CACHE.load(Ordering::Relaxed);
    if v >= 0 {
        return v != 0;
    }
    // SAFETY: cadena literal NUL-terminada.
    let on = unsafe { trace_file_on(c"/dev/shm/tahoe-sr-trace".as_ptr()) != 0 };
    SR_TRACE_CACHE.store(i8::from(on), Ordering::Relaxed);
    on
}

static NS_TRACE_CACHE: AtomicI8 = AtomicI8::new(-1);

fn ns_trace() -> bool {
    let v = NS_TRACE_CACHE.load(Ordering::Relaxed);
    if v >= 0 {
        return v != 0;
    }
    // SAFETY: cadenas literales NUL-terminadas.
    let on = unsafe {
        !getenv(c"TAHOE_NSLOG".as_ptr()).is_null()
            || access(c"/dev/shm/tahoe-ns-trace".as_ptr(), 0) == 0
    };
    NS_TRACE_CACHE.store(i8::from(on), Ordering::Relaxed);
    on
}

unsafe fn ns_check_locked(s: *mut Shm, port: u32, notas: &mut NotaCola) {
    // SAFETY: `shm->lk` está tomado.
    let q_idx = unsafe { find_locked(s, port) };
    let q_snap = match q_idx {
        Some(idx) => unsafe { sport_read(s, idx) },
        None => return,
    };
    if q_snap.used == 0 || q_snap.nsreq == 0 {
        return;
    }
    // SAFETY: `shm->lk` está tomado; búsqueda O(1) en `sh_bucket`.
    let held = u32::from(unsafe { sh_has_holders_locked(s, port) });
    let r = mach_notificacion::event(q_snap, Dnreq::default(), port, 0, 0, held);
    if r.note.dest != 0 {
        if ns_trace() {
            // SAFETY: formato literal.
            unsafe {
                logf_(
                    c"    no-senders: 0x%x (recibe %d) avisado a 0x%x; el último lo soltó %d\n"
                        .as_ptr(),
                    port,
                    q_snap.rpid,
                    r.note.dest,
                    pid_actual(),
                );
            }
        }
        notas.agregar(r.note.dest, r.note.id, r.note.arg);
        if let Some(idx) = q_idx {
            // SAFETY: `idx < MAXPORTS` y `shm->lk` está tomado.
            unsafe { addr_of_mut!((*sport_ptr(s, idx)).nsreq).write(r.port.nsreq) };
        }
    }
}

unsafe fn sr_transition_locked(
    s: *mut Shm,
    port: u32,
    holder: i32,
    delta: i32,
    base: i32,
    kind: u32,
    why: *const c_char,
    notas: &mut NotaCola,
) {
    // SAFETY: `shm->lk` está tomado; búsqueda O(1) en `sh_bucket`.
    let mine = unsafe { sh_find_locked(s, port, holder) };
    let e = match mine {
        Some(i) => {
            // SAFETY: `i < MAXSH`.
            let cur = unsafe { addr_of!((*s).sh).cast::<Shold>().add(i).read() };
            mach_derechos::Entry {
                port: cur.port,
                holder: cur.holder,
                refs: cur.refs,
            }
        }
        None => mach_derechos::Entry::default(),
    };
    // SAFETY: `shm->lk` está tomado.
    let p_snap = unsafe { find_locked(s, port).map_or_else(Sport::default, |i| sport_read(s, i)) };
    let r = mach_derechos::reference(e, p_snap, port, holder, delta, base, kind, 0);
    if r.changed == 0 {
        return;
    }
    match mine {
        Some(slot) => {
            if r.entry.port == 0 {
                // SAFETY: `slot < MAXSH` y `shm->lk` está tomado.
                unsafe { sh_unlink_and_free_locked(s, slot, port) };
            } else {
                // SAFETY: `slot < MAXSH` y `shm->lk` está tomado.
                unsafe {
                    addr_of_mut!((*s).sh).cast::<Shold>().add(slot).write(Shold {
                        port: r.entry.port,
                        holder: r.entry.holder,
                        refs: r.entry.refs,
                    });
                }
            }
        }
        None => {
            if r.entry.port != 0 {
                let entry = Shold {
                    port: r.entry.port,
                    holder: r.entry.holder,
                    refs: r.entry.refs,
                };
                // SAFETY: `shm->lk` está tomado.
                if unsafe { sh_alloc_and_link_locked(s, entry) }.is_none() {
                    // SAFETY: formato literal.
                    unsafe { logf_(c"    no-senders: tabla llena\n".as_ptr()) };
                    return;
                }
            }
        }
    }
    if sr_trace() {
        // SAFETY: `shm->lk` está tomado; `why` es cadena literal C.
        let q = unsafe { find_locked(s, port).map(|i| sport_read(s, i)) };
        let rpid = q.map_or(-1, |x| x.rpid);
        let av = if q.is_some_and(|x| x.nsreq != 0) {
            c"sí".as_ptr()
        } else {
            c"no".as_ptr()
        };
        // SAFETY: formato literal con `why` y `av` cadenas C válidas.
        unsafe {
            logf_(
                c"    SR <%d> %s 0x%x quien=%d %+d -> %d (recibe %d, aviso=%s)\n".as_ptr(),
                pid_actual(),
                why,
                port,
                holder,
                delta,
                r.entry.refs,
                rpid,
                av,
            );
        }
    }
    if r.released != 0 {
        // SAFETY: `shm->lk` está tomado.
        unsafe { ns_check_locked(s, port, notas) };
    }
}

#[no_mangle]
pub extern "C" fn port_send_got(port: u32) {
    let mut notas = NotaCola::nueva();
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    unsafe { sr_transition_locked(s, port, pid_actual(), 1, 0, 2, c"sh_add_locked".as_ptr(), &mut notas) };
    unlock(s);
    notas.vaciar();
}

#[no_mangle]
pub extern "C" fn port_send_release(port: u32, delta: c_int) {
    let mut notas = NotaCola::nueva();
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    unsafe {
        sr_transition_locked(
            s,
            port,
            pid_actual(),
            delta,
            i32::from(delta > 0),
            0,
            c"port_send_release".as_ptr(),
            &mut notas,
        );
    }
    unlock(s);
    notas.vaciar();
}

unsafe fn mer_add_locked(s: *mut Shm, port: u32, pid: i32, delta: i32, notas: &mut NotaCola) {
    // SAFETY: `shm->lk` está tomado.
    let p_idx = unsafe { find_locked(s, port) };
    let p_snap = p_idx.map_or_else(Sport::default, |i| unsafe { sport_read(s, i) });
    let mut fr: Option<usize> = None;
    let mut mine: Option<usize> = None;
    let mut total: i64 = 0;
    for i in 0..MAXMER {
        // SAFETY: `i < MAXMER`.
        let m = unsafe { addr_of!((*s).mer).cast::<Meref>().add(i).read() };
        if m.port == port {
            total += i64::from(m.refs);
            if m.pid == pid {
                mine = Some(i);
            }
        } else if fr.is_none() && m.port == 0 {
            fr = Some(i);
        }
    }
    let e = match mine {
        Some(i) => {
            // SAFETY: `i < MAXMER`.
            let m = unsafe { addr_of!((*s).mer).cast::<Meref>().add(i).read() };
            mach_derechos::Entry {
                port: m.port,
                holder: m.pid,
                refs: m.refs,
            }
        }
        None => mach_derechos::Entry::default(),
    };
    let r = mach_derechos::reference(e, p_snap, port, pid, delta, 0, 1, total);
    if r.changed == 0 {
        return;
    }
    let slot = match mine.or(fr) {
        Some(i) => i,
        None => {
            // SAFETY: formato literal.
            unsafe { logf_(c"    entradas de memoria: tabla llena\n".as_ptr()) };
            return;
        }
    };
    // SAFETY: `slot < MAXMER` y `shm->lk` está tomado.
    unsafe {
        addr_of_mut!((*s).mer).cast::<Meref>().add(slot).write(Meref {
            port: r.entry.port,
            pid: r.entry.holder,
            refs: r.entry.refs,
        });
    }
    if r.destroy != 0 {
        if let Some(idx) = p_idx {
            // SAFETY: `shm->lk` está tomado.
            unsafe { destroy_locked(s, idx, notas) };
        }
    }
}

#[no_mangle]
pub extern "C" fn port_me_created(port: u32) {
    let mut notas = NotaCola::nueva();
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    unsafe {
        if let Some(idx) = find_locked(s, port) {
            addr_of_mut!((*sport_ptr(s, idx)).me).write(1);
            mer_add_locked(s, port, pid_actual(), 1, &mut notas);
        }
    }
    unlock(s);
    notas.vaciar();
}

#[no_mangle]
pub extern "C" fn port_me_hold(port: u32, pid: i32) {
    let mut notas = NotaCola::nueva();
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    unsafe { mer_add_locked(s, port, pid, 1, &mut notas) };
    unlock(s);
    notas.vaciar();
}

fn port_me_release(port: u32, delta: i32) {
    let mut notas = NotaCola::nueva();
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    unsafe { mer_add_locked(s, port, pid_actual(), delta, &mut notas) };
    unlock(s);
    notas.vaciar();
}

fn so_entry(e: Sonce, port: u32, holder: i32, op: u32) -> mach_derechos::Result {
    mach_derechos::once(
        mach_derechos::Entry {
            port: e.port,
            holder: e.holder,
            refs: 0,
        },
        port,
        holder,
        op,
    )
}

fn so_was_used_locked(port: u32, holder: i32) -> bool {
    let st = SO_USED.bloquear();
    st.ring
        .iter()
        .any(|&e| so_entry(e, port, holder, 0).changed != 0)
}

unsafe fn so_add_locked(s: *mut Shm, port: u32, holder: i32) {
    {
        let mut st = SO_USED.bloquear();
        for e in &mut st.ring {
            let r = so_entry(*e, port, holder, 2);
            if r.changed != 0 {
                *e = Sonce {
                    port: r.entry.port,
                    holder: r.entry.holder,
                };
            }
        }
    }
    for i in 0..MAXSO {
        // SAFETY: `i < MAXSO` y `shm->lk` está tomado.
        let p = unsafe { addr_of_mut!((*s).so).cast::<Sonce>().add(i) };
        let cur = unsafe { p.read() };
        let r = so_entry(cur, port, holder, 1);
        if r.changed != 0 {
            // SAFETY: `p` válido bajo `shm->lk`.
            unsafe {
                p.write(Sonce {
                    port: r.entry.port,
                    holder: r.entry.holder,
                });
                let so_hw_ptr = addr_of_mut!((*s).so_hw);
                if (i as u32) >= so_hw_ptr.read() {
                    so_hw_ptr.write((i + 1) as u32);
                }
            }
            return;
        }
    }
    // SAFETY: formato literal.
    unsafe { logf_(c"    send-once: tabla llena\n".as_ptr()) };
}

unsafe fn so_take_locked(s: *mut Shm, port: u32, holder: i32) -> bool {
    // SAFETY: `shm->lk` está tomado.
    let so_hw = unsafe { (addr_of!((*s).so_hw).read() as usize).min(MAXSO) };
    for i in 0..so_hw {
        // SAFETY: `i < MAXSO` y `shm->lk` está tomado.
        let p = unsafe { addr_of_mut!((*s).so).cast::<Sonce>().add(i) };
        let cur = unsafe { p.read() };
        let r = so_entry(cur, port, holder, 2);
        if r.changed != 0 {
            // SAFETY: `p` válido bajo `shm->lk`.
            unsafe {
                p.write(Sonce {
                    port: r.entry.port,
                    holder: r.entry.holder,
                });
            }
            return true;
        }
    }
    false
}

const RIGHTS_SEND: u8 = 0;
const RIGHTS_RECV: u8 = 1;
const RIGHTS_DESTROY: u8 = 2;

unsafe fn msg_rights_locked(
    s: *mut Shm,
    m: &[u8],
    mode: u8,
    dest: u32,
    notas: &mut NotaCola,
) {
    if m.len() < 24 {
        return;
    }
    let bits = u32::from_le_bytes([m[0], m[1], m[2], m[3]]);
    let local = u32::from_le_bytes([m[12], m[13], m[14], m[15]]);
    let rd = bits & 0x1f;
    let ld = (bits >> 8) & 0x1f;
    let me = pid_actual();

    if mode == RIGHTS_SEND && rd == 18 {
        // SAFETY: `shm->lk` está tomado.
        if unsafe { so_take_locked(s, dest, me) } {
            let mut st = SO_USED.bloquear();
            let idx = st.next & 255;
            st.next = st.next.wrapping_add(1);
            st.ring[idx] = Sonce {
                port: dest,
                holder: me,
            };
        } else if so_was_used_locked(dest, me) {
            let id = u32::from_le_bytes([m[20], m[21], m[22], m[23]]);
            // SAFETY: formato literal.
            unsafe {
                logf_(
                    c"    send-once: pid %d responde otra vez por 0x%x (id=%u): derecho ya gastado\n"
                        .as_ptr(),
                    me,
                    dest,
                    id,
                );
            }
        }
    }
    if (ld == 18 || ld == 21) && local != 0 {
        if mode == RIGHTS_SEND && ld == 18 {
            // SAFETY: `shm->lk` está tomado.
            unsafe { so_take_locked(s, local, me) };
        } else if mode == RIGHTS_RECV {
            // SAFETY: `shm->lk` está tomado.
            unsafe { so_add_locked(s, local, me) };
        } else if mode == RIGHTS_DESTROY {
            notas.agregar(local, 71, 0);
        }
    }
    if rd == 17 && dest != 0 {
        // SAFETY: `shm->lk` está tomado.
        unsafe {
            if mode == RIGHTS_SEND {
                sr_transition_locked(s, dest, 0, 1, 0, 0, c"msg_rights_locked".as_ptr(), notas);
                sr_transition_locked(s, dest, me, -1, 0, 0, c"msg_rights_locked".as_ptr(), notas);
            } else {
                sr_transition_locked(s, dest, 0, -1, 0, 0, c"msg_rights_locked".as_ptr(), notas);
            }
        }
    }
    if local != 0 && (ld == 17 || ld == 19 || ld == 20) {
        // SAFETY: `shm->lk` está tomado.
        unsafe {
            if mode == RIGHTS_SEND {
                sr_transition_locked(s, local, 0, 1, 0, 0, c"msg_rights_locked".as_ptr(), notas);
                if ld == 17 {
                    sr_transition_locked(s, local, me, -1, 0, 0, c"msg_rights_locked".as_ptr(), notas);
                }
            } else {
                if mode == RIGHTS_RECV {
                    sr_transition_locked(s, local, me, 1, 0, 2, c"sh_add_locked".as_ptr(), notas);
                }
                sr_transition_locked(s, local, 0, -1, 0, 0, c"msg_rights_locked".as_ptr(), notas);
            }
        }
    }

    let mut descs = [Desc::default(); 64];
    let mut nd = 0usize;
    let total = match mensaje::descriptores(m, |d| {
        if nd < descs.len() {
            descs[nd] = d;
            nd += 1;
        }
    }) {
        Ok(t) => t,
        Err(_) => return,
    };
    if total > 64 {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    puertos: mensaje con %d descriptores, solo se siguen 64\n".as_ptr(),
                total as c_int,
            );
        }
    }
    for d in &descs[..nd] {
        let nm = d.nombre;
        let disp = d.disp;
        if nm == 0
            || (d.clase != Clase::Puerto as u8 && d.clase != Clase::PuertoConGuarda as u8)
        {
            continue;
        }
        if disp == 17 || disp == 19 || disp == 20 {
            // SAFETY: `shm->lk` está tomado.
            unsafe {
                if mode == RIGHTS_SEND {
                    mer_add_locked(s, nm, 0, 1, notas);
                    if disp == 17 {
                        mer_add_locked(s, nm, me, -1, notas);
                    }
                } else if mode == RIGHTS_RECV {
                    mer_add_locked(s, nm, me, 1, notas);
                    mer_add_locked(s, nm, 0, -1, notas);
                } else {
                    mer_add_locked(s, nm, 0, -1, notas);
                }
            }
        }
        if disp == 18 || disp == 21 {
            if mode == RIGHTS_SEND && disp == 18 {
                // SAFETY: `shm->lk` está tomado.
                unsafe { so_take_locked(s, nm, me) };
            } else if mode == RIGHTS_RECV {
                // SAFETY: `shm->lk` está tomado.
                unsafe { so_add_locked(s, nm, me) };
            } else if mode == RIGHTS_DESTROY {
                notas.agregar(nm, 71, 0);
            }
        } else if disp == 17 || disp == 19 || disp == 20 {
            // SAFETY: `shm->lk` está tomado.
            unsafe {
                if mode == RIGHTS_SEND {
                    sr_transition_locked(s, nm, 0, 1, 0, 0, c"msg_rights_locked".as_ptr(), notas);
                    if disp == 17 {
                        sr_transition_locked(s, nm, me, -1, 0, 0, c"msg_rights_locked".as_ptr(), notas);
                    }
                } else {
                    if mode == RIGHTS_RECV {
                        sr_transition_locked(s, nm, me, 1, 0, 2, c"sh_add_locked".as_ptr(), notas);
                    }
                    sr_transition_locked(s, nm, 0, -1, 0, 0, c"msg_rights_locked".as_ptr(), notas);
                }
            }
        } else if disp == 16 {
            // MOVE_RECEIVE
            // SAFETY: `shm->lk` está tomado.
            unsafe {
                if let Some(q_idx) = find_locked(s, nm) {
                    if mode == RIGHTS_SEND {
                        let qp = sport_ptr(s, q_idx);
                        addr_of_mut!((*qp).owner).write(0);
                        addr_of_mut!((*qp).ctx).write(0);
                        addr_of_mut!((*qp).guarded).write(0);
                        addr_of_mut!((*qp).strict_guard).write(0);
                        sr_transition_locked(s, nm, me, 1, 0, 3, c"sh_put_locked".as_ptr(), notas);
                    } else if mode == RIGHTS_DESTROY {
                        destroy_locked(s, q_idx, notas);
                    }
                }
            }
        }
    }
}

unsafe fn destroy_locked(s: *mut Shm, idx: usize, notas: &mut NotaCola) {
    // SAFETY: `idx < MAXPORTS` y `shm->lk` está tomado.
    let p = unsafe { sport_read(s, idx) };
    let name = p.name;

    // SAFETY: `shm->lk` está tomado; limpieza O(1) en `sh_bucket`.
    unsafe { sh_clear_port_locked(s, name) };

    let returned = mach_notificacion::event(p, Dnreq::default(), name, 0, 1, 0);
    if returned.note.dest != 0 {
        // SAFETY: `idx < MAXPORTS` y `shm->lk` está tomado.
        unsafe {
            let pp = sport_ptr(s, idx);
            addr_of_mut!((*pp).pdreq).write(returned.port.pdreq);
            addr_of_mut!((*pp).owner).write(returned.port.owner);
            addr_of_mut!((*pp).ctx).write(returned.port.ctx);
            addr_of_mut!((*pp).guarded).write(returned.port.guarded);
            addr_of_mut!((*pp).strict_guard).write(returned.port.strict_guard);
        }
        notas.agregar(returned.note.dest, returned.note.id, returned.note.arg);
        // SAFETY: formato literal.
        if unsafe { msg_trace() != 0 } {
            unsafe {
                logf_(
                    c"    puerto 0x%x: derecho de recepción devuelto a 0x%x (PORT_DESTROYED, cola=%u)\n"
                        .as_ptr(),
                    name,
                    returned.note.dest,
                    p.count,
                );
            }
        }
        return;
    }

    // SAFETY: formato literal; evita `vsnprintf` + `write` bajo `shm->lk` fuera de traza.
    if unsafe { msg_trace() != 0 } {
        unsafe {
            logf_(
                c"    puerto 0x%x destruido por pid %d (cola=%u)\n".as_ptr(),
                name,
                pid_actual(),
                p.count,
            );
        }
    }

    if p.me != 0 {
        let mut tag = [0u8; 32];
        let tlen = obtener_tag(&mut tag);
        let mut nbuf = [0u8; 20];
        let ns = formatear_u64_dec(u64::from(name), &mut nbuf);
        let mut path = [0u8; 128];
        copiar_cstr(&mut path, &[b"/dev/shm/tahoe-me-", &tag[..tlen], b"-", ns]);
        // SAFETY: `path` termina en NUL.
        unsafe { unlink(path.as_ptr().cast()) };
        for k in 0..MAXMER {
            // SAFETY: `k < MAXMER` y `shm->lk` está tomado.
            let mp = unsafe { addr_of_mut!((*s).mer).cast::<Meref>().add(k) };
            if unsafe { addr_of!((*mp).port).read() } == name {
                unsafe { addr_of_mut!((*mp).port).write(0) };
            }
        }
        // SAFETY: `idx < MAXPORTS`.
        unsafe { addr_of_mut!((*sport_ptr(s, idx)).me).write(0) };
    }

    // Solo los conjuntos de puertos (`is_set != 0`) pueden figurar en `sets[]` de otros puertos.
    if p.is_set != 0 {
        // SAFETY: `shm->lk` está tomado.
        let hw = unsafe { (addr_of!((*s).hiwater).read() as usize).min(MAXPORTS) };
        for k in 0..hw {
            // SAFETY: `k < MAXPORTS`.
            let sp_ptr = unsafe { sport_ptr(s, k) };
            if unsafe { addr_of!((*sp_ptr).used).read() } != 0 {
                let sp = unsafe { sp_ptr.read() };
                let upd = mach_puerto::set_remove(sp, name);
                if upd.sets != sp.sets {
                    // SAFETY: actualiza `sets` bajo `shm->lk`.
                    unsafe { addr_of_mut!((*sp_ptr).sets).write(upd.sets) };
                }
            }
        }
    }
    for &set_name in &p.sets {
        if set_name != 0 {
            // SAFETY: `shm->lk` está tomado.
            if let Some(st_idx) = unsafe { find_locked(s, set_name) } {
                let st_cnt_ptr = unsafe { addr_of_mut!((*sport_ptr(s, st_idx)).count) };
                let st_cnt = unsafe { st_cnt_ptr.read() };
                if st_cnt >= p.count {
                    unsafe { st_cnt_ptr.write(st_cnt - p.count) };
                }
            }
        }
    }

    // SAFETY: `idx < MAXPORTS` y `shm->lk` está tomado.
    unsafe {
        bucket_del_locked(s, idx, name);
        addr_of_mut!((*sport_ptr(s, idx)).used).write(0);
        port_free_push_locked(s, idx);
    }

    let mut head = p.head;
    let mut tag = [0u8; 32];
    let _ = obtener_tag(&mut tag);
    while head != 0 && (head as usize) <= MAXMSG {
        let qidx = (head - 1) as usize;
        // SAFETY: `qidx < MAXMSG` y `shm->lk` está tomado.
        let (nx, sz, spill) = unsafe {
            let qp = mslot_ptr(s, qidx);
            (
                addr_of!((*qp).next).read(),
                addr_of!((*qp).size).read(),
                addr_of!((*qp).spill).read(),
            )
        };
        let copy_sz = (sz as usize).min(MSLOT_DATA);
        if let Some(mcopy) = BufMalloc::nuevo(copy_sz) {
            // SAFETY: copiamos los bytes del mensaje fuera de `Shm` antes de analizar derechos.
            unsafe {
                ptr::copy_nonoverlapping(
                    addr_of!((*mslot_ptr(s, qidx)).data).cast::<u8>(),
                    mcopy.ptr,
                    copy_sz,
                );
                let sl = slice::from_raw_parts(mcopy.ptr, copy_sz);
                msg_rights_locked(s, sl, RIGHTS_DESTROY, name, notas);
            }
        }
        if spill != 0 {
            // SAFETY: `tag` está terminado en NUL.
            unsafe {
                nucleo_desborde_borrar(tag.as_ptr().cast(), spill);
                addr_of_mut!((*mslot_ptr(s, qidx)).spill).write(0);
            }
        }
        // SAFETY: reciclado de la ranura bajo `shm->lk`.
        unsafe {
            let fh = addr_of!((*s).free_head).read();
            addr_of_mut!((*mslot_ptr(s, qidx)).next).write(fh);
            addr_of_mut!((*s).free_head).write(head);
        }
        head = nx;
    }

    // SAFETY: `idx < MAXPORTS` y `shm->lk` está tomado.
    unsafe {
        let pp = sport_ptr(s, idx);
        addr_of_mut!((*pp).head).write(0);
        addr_of_mut!((*pp).tail).write(0);
        addr_of_mut!((*pp).count).write(0);
    }
    // SAFETY: `idx < MAXPORTS` y `shm->lk` está tomado.
    let p_dead = unsafe { sport_read(s, idx) };
    let dn_hw = unsafe { (addr_of!((*s).dn_hw).read() as usize).min(MAXDN) };
    for k in 0..dn_hw {
        // SAFETY: `k < MAXDN` y `shm->lk` está tomado.
        let dp = unsafe { addr_of_mut!((*s).dn).cast::<Dnreq>().add(k) };
        if unsafe { addr_of!((*dp).port).read() } != name {
            continue;
        }
        let cur = unsafe { dp.read() };
        let r = mach_notificacion::event(p_dead, cur, name, 0, 2, 0);
        notas.agregar(r.note.dest, r.note.id, r.note.arg);
        unsafe { dp.write(r.entry) };
    }
    if p.spn != 0 {
        for k in 0..MAXSP {
            // SAFETY: `k < MAXSP` y `shm->lk` está tomado.
            let sp = unsafe { addr_of_mut!((*s).sp).cast::<Dnreq>().add(k) };
            if unsafe { addr_of!((*sp).port).read() } != name {
                continue;
            }
            let cur = unsafe { sp.read() };
            let r = mach_notificacion::event(p_dead, cur, name, 0, 2, 0);
            notas.agregar(r.note.dest, r.note.id, r.note.arg);
            unsafe { sp.write(r.entry) };
        }
    }
    // SAFETY: `idx < MAXPORTS` y `shm->lk` está tomado.
    unsafe { addr_of_mut!((*sport_ptr(s, idx)).spn).write(0) };

    let so_hw = unsafe { (addr_of!((*s).so_hw).read() as usize).min(MAXSO) };
    for k in 0..so_hw {
        // SAFETY: `k < MAXSO` y `shm->lk` está tomado.
        let sop = unsafe { addr_of_mut!((*s).so).cast::<Sonce>().add(k) };
        if unsafe { addr_of!((*sop).port).read() } == name {
            unsafe { addr_of_mut!((*sop).port).write(0) };
        }
    }
    let old_sock = LOCAL_SOCK[idx].swap(-1, Ordering::AcqRel);
    if old_sock >= 0 {
        // SAFETY: descriptor propio del proceso.
        unsafe { close(old_sock) };
    }
    // SAFETY: `sport_cv_atomic` apunta a `ports[idx].cv` dentro de `Shm`.
    unsafe { candado::avisar(sport_cv_atomic(s, idx)) };
}

fn destroy_port(name: u32) {
    let mut notas = NotaCola::nueva();
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    unsafe {
        if let Some(idx) = find_locked(s, name) {
            destroy_locked(s, idx, &mut notas);
        }
    }
    unlock(s);
    notas.vaciar();
}

#[no_mangle]
pub extern "C" fn port_destroy_receive(name: u32) -> c_int {
    let mut notas = NotaCola::nueva();
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let kr = unsafe {
        let idx_opt = find_locked(s, name);
        let snap = idx_opt.map_or_else(Sport::default, |i| sport_read(s, i));
        let kr = mach_puerto::destroy_allowed(snap, pid_actual());
        if kr == 0 {
            if let Some(idx) = idx_opt {
                destroy_locked(s, idx, &mut notas);
            }
        }
        kr
    };
    unlock(s);
    notas.vaciar();
    kr
}

// ---------------------------------------------------------------- recolector de procesos muertos

fn proc_start(pid: i32) -> u64 {
    let hp = crate::cs_ffi::proc_host_pid(pid);
    if hp <= 0 {
        return 0;
    }
    let mut pbuf = [0u8; 20];
    let ps = formatear_u64_dec(hp as u64, &mut pbuf);
    let mut path = [0u8; 64];
    copiar_cstr(&mut path, &[b"/proc/", ps, b"/stat"]);
    // SAFETY: `path` termina en NUL.
    let fd = unsafe { open(path.as_ptr().cast(), O_RDONLY | O_CLOEXEC) };
    if fd < 0 {
        return 0;
    }
    let mut b = [0u8; 1024];
    // SAFETY: `fd` abierto y `b` escribible.
    let n = unsafe { read(fd, b.as_mut_ptr(), b.len() - 1) };
    // SAFETY: cierra `fd`.
    unsafe { close(fd) };
    if n <= 0 {
        return 0;
    }
    parsear_proc_stat_inicio(&b[..n as usize])
}

fn proc_alive_unlocked(pid: i32, want: u64) -> bool {
    if pid <= 0 {
        return true;
    }
    let st = proc_start(pid);
    st != 0 && (want == 0 || st == want)
}

fn ocupacion() {
    let (mut np, mut npm, mut nsh, mut nshm, mut nk, mut nkm) = (0i32, 0i32, 0i32, 0i32, 0i32, 0i32);
    let (mut nx, mut nxm, mut ndn, mut ndnm, mut nso, mut nsom) = (0i32, 0i32, 0i32, 0i32, 0i32, 0i32);
    let mut pp = [0i32; 1024];
    let mut ph = [0i32; 1024];
    let mut cp = [0i32; 1024];
    let mut ch = [0i32; 1024];
    let (mut npp, mut nph) = (0usize, 0usize);

    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    unsafe {
        let hw = (addr_of!((*s).hiwater).read() as usize).min(MAXPORTS);
        let sh_hw = (addr_of!((*s).sh_hw).read() as usize).min(MAXSH);
        for i in 0..hw {
            let p = sport_read(s, i);
            if p.used != 0 {
                np += 1;
                npm += i32::from(muerto(p.owner));
                let mut k = 0usize;
                while k < npp && pp[k] != p.rpid {
                    k += 1;
                }
                if k == npp {
                    if npp < 1024 {
                        pp[npp] = p.rpid;
                        cp[npp] = 1;
                        npp += 1;
                    }
                } else {
                    cp[k] += 1;
                }
            }
        }
        for i in 0..sh_hw {
            let sh = addr_of!((*s).sh).cast::<Shold>().add(i).read();
            if sh.port != 0 {
                nsh += 1;
                nshm += i32::from(muerto(sh.holder));
                let mut k = 0usize;
                while k < nph && ph[k] != sh.holder {
                    k += 1;
                }
                if k == nph {
                    if nph < 1024 {
                        ph[nph] = sh.holder;
                        ch[nph] = 1;
                        nph += 1;
                    }
                } else {
                    ch[k] += 1;
                }
            }
        }
        for i in 0..MAXKOBJ {
            let k = addr_of!((*s).kobjs).cast::<Skobj>().add(i).read();
            if k.name != 0 {
                nk += 1;
                nkm += i32::from(muerto(k.pid));
            }
        }
        for i in 0..MAXEXECW {
            let e = addr_of!((*s).execw).cast::<Sexecw>().add(i).read();
            if e.port != 0 {
                nx += 1;
                nxm += i32::from(muerto(e.target));
            }
        }
        for i in 0..MAXDN {
            let d = addr_of!((*s).dn).cast::<Dnreq>().add(i).read();
            if d.port != 0 {
                ndn += 1;
                ndnm += i32::from(muerto(d.pid));
            }
        }
        for i in 0..MAXSO {
            let o = addr_of!((*s).so).cast::<Sonce>().add(i).read();
            if o.port != 0 {
                nso += 1;
                nsom += i32::from(muerto(o.holder));
            }
        }
    }
    unlock(s);

    let mut top = [0u8; 400];
    let mut tl = 0usize;
    for r in 0..12 {
        let (pv, cv, n) = if r < 6 {
            (&pp[..], &mut cp[..], npp)
        } else {
            (&ph[..], &mut ch[..], nph)
        };
        if r == 6 {
            let tag_s = " | envío:".as_bytes();
            let take = tag_s.len().min(top.len().saturating_sub(1 + tl));
            top[tl..tl + take].copy_from_slice(&tag_s[..take]);
            tl += take;
        }
        let mut best: Option<usize> = None;
        for k in 0..n {
            if cv[k] > 0 && best.is_none_or(|b| cv[k] > cv[b]) {
                best = Some(k);
            }
        }
        let Some(b) = best else { continue };
        if tl + 20 >= top.len() {
            continue;
        }
        let mut d1 = [0u8; 20];
        let mut d2 = [0u8; 20];
        let s1 = formatear_u64_dec(pv[b].unsigned_abs() as u64, &mut d1);
        let s2 = formatear_u64_dec(cv[b] as u64, &mut d2);
        let neg = pv[b] < 0;
        let parts: [&[u8]; 4] = [if neg { b" -" } else { b" " }, s1, b":", s2];
        for part in parts {
            let take = part.len().min(top.len() - 1 - tl);
            top[tl..tl + take].copy_from_slice(&part[..take]);
            tl += take;
        }
        cv[b] = -cv[b];
    }
    top[tl] = 0;

    // SAFETY: formato literal con `top` NUL-terminado.
    unsafe { logf_(c"    ocupación, más puertos:%s\n".as_ptr(), top.as_ptr()) };

    if np > (MAXPORTS as i32) * 3 / 4 {
        let mut hechos = 0usize;
        for _ in 0..npp {
            if hechos >= 6 {
                break;
            }
            let mut best: Option<usize> = None;
            for k in 0..npp {
                if cp[k] < 0 && best.is_none_or(|b| cp[k] < cp[b]) {
                    best = Some(k);
                }
            }
            let Some(b) = best else { break };
            cp[b] = 0;
            puertos_de(pp[b]);
            hechos += 1;
        }
    }

    // SAFETY: formato literal con enteros.
    unsafe {
        logf_(
            c"    ocupación (usados/de muertos): puertos %d/%d de %d, envío %d/%d de %d, kobj %d/%d de %d, NOTE_EXEC %d/%d de %d, dead-name %d/%d de %d, send-once %d/%d de %d\n".as_ptr(),
            np, npm, MAXPORTS as c_int,
            nsh, nshm, MAXSH as c_int,
            nk, nkm, MAXKOBJ as c_int,
            nx, nxm, MAXEXECW as c_int,
            ndn, ndnm, MAXDN as c_int,
            nso, nsom, MAXSO as c_int,
        );
    }
}

unsafe extern "C" fn reaper_thread(_arg: *mut c_void) -> *mut c_void {
    let mut pids = [0i32; 256];
    let mut starts = [0u64; 256];
    let mut dead = [0i32; 256];
    let mut vuelta: u32 = 1;
    loop {
        let ts = Timespec {
            tv_sec: 0,
            tv_nsec: 300_000_000,
        };
        // SAFETY: `ts` es válido.
        unsafe { nanosleep(&ts, ptr::null_mut()) };
        if vuelta % 100 == 0 {
            ocupacion();
        }
        vuelta = vuelta.wrapping_add(1);

        let mut np = 0usize;
        let s = lock();
        // SAFETY: `shm->lk` está tomado.
        unsafe {
            let hw = (addr_of!((*s).hiwater).read() as usize).min(MAXPORTS);
            let total = hw + MAXSO + MAXMER;
            if total > 0 {
                let mut cursor = REAPER_CURSOR.load(Ordering::Relaxed) as usize;
                let j0 = if cursor < total { cursor } else { 0 };
                for j in 0..total {
                    if np >= 256 {
                        break;
                    }
                    let i = (j0 + j) % total;
                    cursor = (i + 1) % total;
                    let pid = if i < hw {
                        let p = sport_read(s, i);
                        if p.used != 0 { p.owner } else { 0 }
                    } else if i < hw + MAXSO {
                        let o = addr_of!((*s).so).cast::<Sonce>().add(i - hw).read();
                        if o.port != 0 { o.holder } else { 0 }
                    } else {
                        let m = addr_of!((*s).mer).cast::<Meref>().add(i - hw - MAXSO).read();
                        if m.port != 0 { m.pid } else { 0 }
                    };
                    if pid <= 1 {
                        continue;
                    }
                    if pids[..np].contains(&pid) {
                        continue;
                    }
                    let sp = addr_of!((*s).procs)
                        .cast::<Sproc>()
                        .add((pid as usize) % MAXPROC)
                        .read();
                    pids[np] = pid;
                    starts[np] = if sp.pid == pid { sp.start } else { 0 };
                    np += 1;
                }
                REAPER_CURSOR.store(cursor as u32, Ordering::Relaxed);
            }
        }
        unlock(s);

        let mut ndead = 0usize;
        for k in 0..np {
            if !proc_alive_unlocked(pids[k], starts[k]) {
                dead[ndead] = pids[k];
                ndead += 1;
            }
        }
        if ndead == 0 {
            continue;
        }

        let mut notas = NotaCola::nueva();
        let s = lock();
        // SAFETY: `shm->lk` está tomado.
        unsafe {
            for &pid in &dead[..ndead] {
                let mut nso = 0i32;
                let mut nrecv = 0i32;
                for i in 0..MAXSO {
                    let sop = addr_of_mut!((*s).so).cast::<Sonce>().add(i);
                    let cur = sop.read();
                    if cur.port != 0 && cur.holder == pid {
                        notas.agregar(cur.port, 71, 0);
                        addr_of_mut!((*sop).port).write(0);
                        nso += 1;
                    }
                }
                for i in 0..MAXDN {
                    let dp = addr_of_mut!((*s).dn).cast::<Dnreq>().add(i);
                    let cur = dp.read();
                    if cur.port != 0 && cur.pid == pid {
                        addr_of_mut!((*dp).port).write(0);
                    }
                }
                for i in 0..MAXMER {
                    let mp = addr_of_mut!((*s).mer).cast::<Meref>().add(i);
                    let cur = mp.read();
                    if cur.port != 0 && cur.pid == pid {
                        if cur.refs > 0 {
                            mer_add_locked(s, cur.port, pid, -cur.refs, &mut notas);
                        }
                        if addr_of!((*mp).port).read() != 0 && addr_of!((*mp).pid).read() == pid {
                            addr_of_mut!((*mp).port).write(0);
                        }
                    }
                }
                for i in 0..MAXSP {
                    let spp = addr_of_mut!((*s).sp).cast::<Dnreq>().add(i);
                    let cur = spp.read();
                    if cur.port != 0 && cur.pid == pid {
                        if let Some(qidx) = find_locked(s, cur.port) {
                            let spn_ptr = addr_of_mut!((*sport_ptr(s, qidx)).spn);
                            let spn = spn_ptr.read();
                            if spn != 0 {
                                spn_ptr.write(spn - 1);
                            }
                        }
                        addr_of_mut!((*spp).port).write(0);
                    }
                }
                let sh_hw = (addr_of!((*s).sh_hw).read() as usize).min(MAXSH);
                for i in 0..sh_hw {
                    let shp = addr_of_mut!((*s).sh).cast::<Shold>().add(i);
                    let cur = shp.read();
                    if cur.port == 0 || cur.holder != pid {
                        continue;
                    }
                    sh_unlink_and_free_locked(s, i, cur.port);
                    ns_check_locked(s, cur.port, &mut notas);
                }
                let hw = (addr_of!((*s).hiwater).read() as usize).min(MAXPORTS);
                if mach_trace() {
                    for i in 0..hw {
                        let p = sport_read(s, i);
                        if p.used != 0 && p.owner == pid {
                            logf_(
                                c"    recolector: 0x%x era de %d (rpid %d)\n".as_ptr(),
                                p.name,
                                pid,
                                p.rpid,
                            );
                        }
                    }
                }
                for i in 0..hw {
                    let p = sport_read(s, i);
                    if p.used != 0 && p.owner == pid {
                        destroy_locked(s, i, &mut notas);
                        nrecv += 1;
                    }
                }
                logf_(
                    c"    recolector: pid %d murió (%d derechos de recepción, %d respuestas pendientes)\n"
                        .as_ptr(),
                    pid,
                    nrecv,
                    nso,
                );
            }
        }
        unlock(s);
        notas.vaciar();
    }
}

fn start_reaper() {
    let mut th: usize = 0;
    // SAFETY: `reaper_thread` tiene firma `extern "C" fn(*mut c_void) -> *mut c_void`; la pila por
    // omisión en Linux x86_64 es de 8 MiB y ya no existen grandes arreglos `__thread`.
    if unsafe { pthread_create(&mut th, ptr::null(), reaper_thread, ptr::null_mut()) } == 0 {
        // SAFETY: hilo creado arriba.
        unsafe { pthread_detach(th) };
    } else {
        // SAFETY: formato literal.
        unsafe { logf_(c"    recolector: no pude crear el hilo\n".as_ptr()) };
    }
}

// ---------------------------------------------------------------- envío y recepción de mensajes

fn ool_scan(msg: &[u8], out_off: &mut [u32; 32], out_len: &mut [u32; 32]) -> usize {
    match ool_scan_desc(msg, out_off, out_len) {
        Ok(n) => n,
        Err(_) => {
            let id = if msg.len() >= 24 {
                i32::from_le_bytes([msg[20], msg[21], msg[22], msg[23]])
            } else {
                -1
            };
            // SAFETY: formato literal.
            unsafe { logf_(c"    puertos: mensaje mal formado (id=%d)\n".as_ptr(), id) };
            0
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn port_send(dest: u32, msg: *const u8, size: u32) -> c_int {
    port_send_t(dest, msg, size, 0, -1, 0)
}

fn port_send_k(dest: u32, msg: *const u8, size: u32, kernel: c_int) -> c_int {
    port_send_t(dest, msg, size, kernel, -1, 0)
}

#[no_mangle]
pub unsafe extern "C" fn port_send_timeout(
    dest: u32,
    msg: *const u8,
    size: u32,
    timeout_ms: c_int,
    notify: c_int,
) -> c_int {
    port_send_t(dest, msg, size, 0, timeout_ms, notify)
}

fn port_send_t(
    dest: u32,
    msg_ptr: *const u8,
    size: u32,
    kernel: c_int,
    timeout_ms: c_int,
    notify: c_int,
) -> c_int {
    if size < 24 || msg_ptr.is_null() {
        return -1;
    }
    // SAFETY: el llamador garantiza que `msg_ptr` apunta a `size` bytes legibles.
    let msg = unsafe { slice::from_raw_parts(msg_ptr, size as usize) };
    let mut ooff = [0u32; 32];
    let mut olen = [0u32; 32];
    let nool = ool_scan(msg, &mut ooff, &mut olen);
    let mut total: u64 = u64::from(size);
    for &l in &olen[..nool] {
        total += u64::from(l);
    }

    let mut tag = [0u8; 32];
    let mut spill: u64 = 0;
    if total > MSLOT_DATA as u64 {
        if (size as usize) > MSLOT_DATA {
            // SAFETY: formato literal.
            unsafe { logf_(c"    puertos: mensaje de %u bytes demasiado grande\n".as_ptr(), size) };
            return -1;
        }
        let ool_total = (total - u64::from(size)) as usize;
        let Some(buf) = BufMalloc::nuevo(ool_total) else {
            return -1;
        };
        let mut pos = 0usize;
        for i in 0..nool {
            let off = ooff[i] as usize;
            let len = olen[i] as usize;
            let addr = u64::from_le_bytes([
                msg[off],
                msg[off + 1],
                msg[off + 2],
                msg[off + 3],
                msg[off + 4],
                msg[off + 5],
                msg[off + 6],
                msg[off + 7],
            ]);
            if len != 0 {
                // SAFETY: `buf.ptr.add(pos)` dispone de `len` bytes escribibles.
                let dst = unsafe { slice::from_raw_parts_mut(buf.ptr.add(pos), len) };
                if leer_invitado(addr, dst).is_err() {
                    dst.fill(0);
                }
            }
            pos += len;
        }
        let s_init = ensure_init();
        let _ = obtener_tag(&mut tag);
        // SAFETY: `spill_next` es un `AtomicU64` en `Shm`.
        spill = unsafe { (*addr_of!((*s_init).spill_next)).fetch_add(1, Ordering::SeqCst) + 1 };
        // SAFETY: `tag` termina en NUL y `buf.ptr` tiene `ool_total` bytes.
        let w = unsafe { nucleo_desborde_guardar(tag.as_ptr().cast(), spill, buf.ptr, ool_total as u64) };
        if w != 0 {
            // SAFETY: formato literal.
            unsafe {
                logf_(
                    c"    puertos: no se pudo desbordar un mensaje de %lu bytes\n".as_ptr(),
                    total as c_ulong,
                );
            }
            return -1;
        }
    }

    let rbits = u32::from_le_bytes([msg[0], msg[1], msg[2], msg[3]]) & 0x1f;
    let dl = if timeout_ms > 0 {
        Some(candado::sumar_ns(
            candado::reloj(CLOCK_MONOTONIC),
            (timeout_ms as u64) * 1_000_000,
        ))
    } else {
        None
    };

    let (suid, sgid, sauid, sasid) = if kernel != 0 {
        (0u32, 0u32, u32::MAX, 0u32)
    } else {
        // Leer credenciales antes de tomar `shm->lk` para no anidar `CRED` bajo el candado global.
        // SAFETY: funciones FFI de lectura de credenciales sin precondiciones.
        unsafe { (cred_euid(), cred_egid(), cred_auid(), cred_asid()) }
    };

    let mut notas = NotaCola::nueva();
    let s = lock();
    let mut expired = 0u32;
    let mut send_waited = 0u32;
    let p_idx = loop {
        // SAFETY: `shm->lk` está tomado.
        let idx_opt = unsafe { find_locked(s, dest) };
        let p_snap = idx_opt.map_or_else(Sport::default, |i| unsafe { sport_read(s, i) });
        let action = mach_cola::send(p_snap, rbits, kernel as u32, timeout_ms, expired, send_waited);
        if action == 0 {
            break idx_opt.unwrap();
        }
        if notify != 0
            && send_waited == 0
            && p_snap.used != 0
            && p_snap.spn != 0
            && (action == 1 || action == 0x1000_0004)
        {
            let me = pid_actual();
            for k in 0..MAXSP {
                // SAFETY: `k < MAXSP` y `shm->lk` está tomado.
                let spp = unsafe { addr_of_mut!((*s).sp).cast::<Dnreq>().add(k) };
                let cur = unsafe { spp.read() };
                let r = mach_notificacion::event(p_snap, cur, dest, me, 4, 0);
                unsafe { spp.write(r.entry) };
            }
        }
        if action != 1 {
            unlock(s);
            if spill != 0 {
                // SAFETY: `tag` termina en NUL.
                unsafe { nucleo_desborde_borrar(tag.as_ptr().cast(), spill) };
            }
            return action;
        }
        let idx = idx_opt.unwrap();
        // SAFETY: `shm->lk` está tomado; `candado::esperar` suelta y retoma `(*s).lk`.
        let r = unsafe { candado::esperar(sport_cv_atomic(s, idx), &*addr_of!((*s).lk), dl.as_ref()) };
        send_waited = 1;
        expired = u32::from(r == ETIMEDOUT);
    };

    // SAFETY: `shm->lk` está tomado y `p_idx < MAXPORTS`.
    let (rp_dest, setnames, rp_sets) = unsafe {
        let p_snap = sport_read(s, p_idx);
        let idx_slot = addr_of!((*s).free_head).read();
        let next = if idx_slot != 0 && (idx_slot as usize) <= MAXMSG {
            addr_of!((*mslot_ptr(s, (idx_slot - 1) as usize)).next).read()
        } else {
            0
        };
        let enq = mach_cola::transition(p_snap, idx_slot, idx_slot, next, 0);
        if enq.action != 0 {
            unlock(s);
            if spill != 0 {
                nucleo_desborde_borrar(tag.as_ptr().cast(), spill);
            }
            return -1;
        }
        let q = mslot_ptr(s, (idx_slot - 1) as usize);
        addr_of_mut!((*s).free_head).write(enq.free);
        addr_of_mut!((*q).next).write(enq.next);
        addr_of_mut!((*q).size).write(size);
        addr_of_mut!((*q).total).write(total as u32);
        addr_of_mut!((*q).spill).write(spill);
        addr_of_mut!((*q).spid).write(if kernel != 0 { 0 } else { pid_actual() as u32 });
        addr_of_mut!((*q).suid).write(suid);
        addr_of_mut!((*q).sgid).write(sgid);
        addr_of_mut!((*q).sauid).write(sauid);
        addr_of_mut!((*q).sasid).write(sasid);
        if kernel == 0 {
            msg_rights_locked(s, msg, RIGHTS_SEND, dest, &mut notas);
        }
        let qdata = addr_of_mut!((*q).data).cast::<u8>();
        ptr::copy_nonoverlapping(msg.as_ptr(), qdata, size as usize);
        let mut pos = size as usize;
        if spill == 0 {
            for i in 0..nool {
                let off = ooff[i] as usize;
                let len = olen[i] as usize;
                let addr = u64::from_le_bytes([
                    msg[off],
                    msg[off + 1],
                    msg[off + 2],
                    msg[off + 3],
                    msg[off + 4],
                    msg[off + 5],
                    msg[off + 6],
                    msg[off + 7],
                ]);
                if len != 0 {
                    // Copiamos mediante búfer intermedio si no queremos crear `&mut [u8]` sobre `Shm`.
                    if let Some(tmp) = BufMalloc::nuevo(len) {
                        let sl = slice::from_raw_parts_mut(tmp.ptr, len);
                        if leer_invitado(addr, sl).is_err() {
                            sl.fill(0);
                        }
                        ptr::copy_nonoverlapping(tmp.ptr, qdata.add(pos), len);
                    } else {
                        ptr::write_bytes(qdata.add(pos), 0, len);
                    }
                }
                pos += len;
            }
        }
        if enq.link != 0 {
            addr_of_mut!((*mslot_ptr(s, (enq.link - 1) as usize)).next).write(enq.link_next);
        }
        let pp = sport_ptr(s, p_idx);
        addr_of_mut!((*pp).head).write(enq.head);
        addr_of_mut!((*pp).tail).write(enq.tail);
        addr_of_mut!((*pp).count).write(enq.count);

        let p_after = sport_read(s, p_idx);
        let setnames = p_after.sets;
        let mut rp_sets = [0i32; NSETS];
        for j in 0..NSETS {
            if setnames[j] != 0 {
                if let Some(st_idx) = find_locked(s, setnames[j]) {
                    let st_p = sport_ptr(s, st_idx);
                    let cnt = addr_of!((*st_p).count).read();
                    addr_of_mut!((*st_p).count).write(mach_cola::set_count(cnt, 1));
                    rp_sets[j] = addr_of!((*st_p).rpid).read();
                }
            }
        }
        candado::avisar(sport_cv_atomic(s, p_idx));
        for &sn in &setnames {
            if sn != 0 {
                if let Some(st_idx) = find_locked(s, sn) {
                    candado::avisar(sport_cv_atomic(s, st_idx));
                }
            }
        }
        (p_after.rpid, setnames, rp_sets)
    };
    unlock(s);
    notas.vaciar();
    poke(dest, rp_dest);
    for j in 0..NSETS {
        if setnames[j] != 0 {
            poke(setnames[j], rp_sets[j]);
        }
    }
    0
}

#[no_mangle]
pub unsafe extern "C" fn port_receive(
    name: u32,
    timeout_ms: c_int,
    out: *mut *mut u8,
    size: *mut u32,
    sender: *mut u32,
    limit: u32,
    large: c_int,
) -> c_int {
    let dl = if timeout_ms >= 0 {
        Some(candado::sumar_ns(
            candado::reloj(CLOCK_MONOTONIC),
            (timeout_ms as u64) * 1_000_000,
        ))
    } else {
        None
    };

    let mut notas = NotaCola::nueva();
    let s = lock();
    let mut waited = false;
    loop {
        // SAFETY: `shm->lk` está tomado.
        let p_idx_opt = unsafe { find_locked(s, name) };
        let Some(p_idx) = p_idx_opt else {
            unlock(s);
            return if waited { MACH_RCV_PORT_DIED } else { MACH_RCV_INVALID_NAME };
        };
        // SAFETY: `shm->lk` está tomado.
        let p_snap = unsafe { sport_read(s, p_idx) };
        let src_idx_opt = if p_snap.is_set == 0 {
            if mach_cola::receive(p_snap, 0, 0, 0) == 0 {
                Some(p_idx)
            } else {
                None
            }
        } else {
            // SAFETY: `shm->lk` está tomado.
            let hw = unsafe { (addr_of!((*s).hiwater).read() as usize).min(MAXPORTS) };
            let mut found = None;
            for i in 0..hw {
                let cand = unsafe { sport_read(s, i) };
                if cand.used != 0
                    && mach_cola::receive(cand, 0, 0, 0) == 0
                    && mach_puerto::in_set(cand, name)
                {
                    found = Some(i);
                    break;
                }
            }
            found
        };

        if let Some(src_idx) = src_idx_opt {
            // SAFETY: `shm->lk` está tomado y `src_idx < MAXPORTS`.
            let src_snap = unsafe { sport_read(s, src_idx) };
            let idx = src_snap.head;
            let q = unsafe { mslot_ptr(s, (idx - 1) as usize) };
            let (q_size, q_total, q_next, q_spill, q_spid, q_suid, q_sgid, q_sauid, q_sasid) = unsafe {
                (
                    addr_of!((*q).size).read(),
                    addr_of!((*q).total).read(),
                    addr_of!((*q).next).read(),
                    addr_of!((*q).spill).read(),
                    addr_of!((*q).spid).read(),
                    addr_of!((*q).suid).read(),
                    addr_of!((*q).sgid).read(),
                    addr_of!((*q).sauid).read(),
                    addr_of!((*q).sasid).read(),
                )
            };

            if mach_cola::receive(src_snap, q_total, limit, large as u32) == MACH_RCV_TOO_LARGE {
                let Some(h) = BufMalloc::nuevo(q_size as usize) else {
                    unlock(s);
                    return MACH_RCV_INVALID_DATA;
                };
                // SAFETY: `h.ptr` tiene `q_size` bytes y `q_size <= MSLOT_DATA`.
                unsafe {
                    ptr::copy_nonoverlapping(
                        addr_of!((*q).data).cast::<u8>(),
                        h.ptr,
                        (q_size as usize).min(MSLOT_DATA),
                    );
                    *size = q_size;
                    *out = h.into_raw();
                }
                unlock(s);
                return MACH_RCV_TOO_LARGE;
            }

            let Some(m) = BufMalloc::nuevo(q_total as usize) else {
                unlock(s);
                return MACH_RCV_INVALID_DATA;
            };
            // SAFETY: `shm->lk` está tomado.
            let fh = unsafe { addr_of!((*s).free_head).read() };
            let deq = mach_cola::transition(src_snap, fh, idx, q_next, 1);
            if deq.action != 0 {
                unlock(s);
                return MACH_RCV_INVALID_NAME;
            }
            // SAFETY: `shm->lk` está tomado.
            let (fd1, rname1, fd2, rname2) = unsafe {
                let sp = sport_ptr(s, src_idx);
                addr_of_mut!((*sp).head).write(deq.head);
                addr_of_mut!((*sp).tail).write(deq.tail);
                addr_of_mut!((*sp).count).write(deq.count);
                candado::avisar(sport_cv_atomic(s, src_idx));
                if deq.possible != 0 {
                    for k in 0..MAXSP {
                        let spp = addr_of_mut!((*s).sp).cast::<Dnreq>().add(k);
                        let cur = spp.read();
                        let cur_src = sport_read(s, src_idx);
                        let r = mach_notificacion::event(cur_src, cur, cur_src.name, 0, 3, 0);
                        notas.agregar(r.note.dest, r.note.id, r.note.arg);
                        spp.write(r.entry);
                        addr_of_mut!((*sp).spn).write(r.port.spn);
                    }
                }
                let copy_n = if q_spill != 0 { q_size } else { q_total } as usize;
                ptr::copy_nonoverlapping(
                    addr_of!((*q).data).cast::<u8>(),
                    m.ptr,
                    copy_n.min(MSLOT_DATA),
                );
                // Analizamos derechos sobre el búfer propio `m.ptr` (fuera de `Shm`).
                msg_rights_locked(
                    s,
                    slice::from_raw_parts(m.ptr, q_size as usize),
                    RIGHTS_RECV,
                    src_snap.name,
                    &mut notas,
                );
                for &sn in &src_snap.sets {
                    if sn != 0 {
                        if let Some(st_idx) = find_locked(s, sn) {
                            let st_p = sport_ptr(s, st_idx);
                            let c = addr_of!((*st_p).count).read();
                            addr_of_mut!((*st_p).count).write(mach_cola::set_count(c, 0));
                        }
                    }
                }
                if !sender.is_null() {
                    sender.add(0).write(q_spid);
                    sender.add(1).write(q_suid);
                    sender.add(2).write(q_sgid);
                    sender.add(3).write(q_sauid);
                    sender.add(4).write(q_sasid);
                }
                addr_of_mut!((*q).spill).write(0);
                let cur_fh = addr_of!((*s).free_head).read();
                let recycle = mach_cola::transition(sport_read(s, src_idx), cur_fh, idx, 0, 2);
                addr_of_mut!((*q).next).write(recycle.next);
                addr_of_mut!((*s).free_head).write(recycle.free);

                let fd1 = LOCAL_SOCK[src_idx].load(Ordering::Acquire);
                let mut fd2 = [-1 as c_int; NSETS];
                let mut rname2 = [0u32; NSETS];
                for j in 0..NSETS {
                    if src_snap.sets[j] != 0 {
                        if let Some(st_idx) = find_locked(s, src_snap.sets[j]) {
                            fd2[j] = LOCAL_SOCK[st_idx].load(Ordering::Acquire);
                            rname2[j] = src_snap.sets[j];
                        }
                    }
                }
                (fd1, src_snap.name, fd2, rname2)
            };
            unlock(s);
            notas.vaciar();

            if q_spill != 0 {
                let mut tag = [0u8; 32];
                let _ = obtener_tag(&mut tag);
                // SAFETY: `tag` termina en NUL y `m.ptr.add(q_size)` tiene `q_total - q_size` bytes.
                let r = unsafe {
                    nucleo_desborde_leer(
                        tag.as_ptr().cast(),
                        q_spill,
                        m.ptr.add(q_size as usize),
                        u64::from(q_total.saturating_sub(q_size)),
                    )
                };
                if r != 0 {
                    // SAFETY: formato literal.
                    unsafe {
                        logf_(
                            c"    puertos: datos desbordados %lu perdidos\n".as_ptr(),
                            q_spill as c_ulong,
                        );
                    }
                }
            }
            drain_recheck(rname1, fd1);
            for j in 0..NSETS {
                if rname2[j] != 0 {
                    drain_recheck(rname2[j], fd2[j]);
                }
            }

            // Materializar los descriptores OOL en memoria anónima nueva de este proceso.
            let mut ooff = [0u32; 32];
            let mut olen = [0u32; 32];
            // SAFETY: `m.ptr` tiene `q_total >= q_size` bytes.
            let nool = ool_scan(unsafe { slice::from_raw_parts(m.ptr, q_size as usize) }, &mut ooff, &mut olen);
            let mut pos = q_size as usize;
            for i in 0..nool {
                let mut addr: u64 = 0;
                let len = olen[i] as usize;
                if len != 0 {
                    let rounded = (len + 4095) & !4095;
                    // SAFETY: mapeo privado anónimo.
                    let mem = unsafe {
                        mmap(
                            ptr::null_mut(),
                            rounded,
                            PROT_READ | PROT_WRITE,
                            MAP_PRIVATE | MAP_ANONYMOUS,
                            -1,
                            0,
                        )
                    };
                    if mem != MAP_FAILED {
                        // SAFETY: `mem` tiene `rounded >= len` bytes y `m.ptr + pos` tiene `len` bytes.
                        unsafe { ptr::copy_nonoverlapping(m.ptr.add(pos), mem, len) };
                        addr = mem as usize as u64;
                    }
                }
                let off = ooff[i] as usize;
                // SAFETY: `off + 8 <= q_size` (garantizado por `ool_scan`).
                unsafe { ptr::copy_nonoverlapping(addr.to_le_bytes().as_ptr(), m.ptr.add(off), 8) };
                pos += len;
            }
            // SAFETY: `out` y `size` son punteros válidos del llamador.
            unsafe {
                *out = m.into_raw();
                *size = q_size;
            }
            return 0;
        }

        waited = true;
        // SAFETY: `trace_all` y `logf_` son seguros.
        if unsafe { trace_all != 0 } {
            unsafe {
                logf_(
                    c"    mach_msg: <%d> espera mensaje en 0x%x (plazo %d ms)\n".as_ptr(),
                    pid_actual(),
                    name,
                    timeout_ms,
                );
            }
        }
        // SAFETY: `shm->lk` está tomado; `candado::esperar` lo suelta y lo retoma.
        let r = unsafe { candado::esperar(sport_cv_atomic(s, p_idx), &*addr_of!((*s).lk), dl.as_ref()) };
        if r == ETIMEDOUT {
            unlock(s);
            return MACH_RCV_TIMED_OUT;
        }
    }
}

// ---------------------------------------------------------------- syslog y puertos especiales

unsafe extern "C" fn syslog_thread(arg: *mut c_void) -> *mut c_void {
    let s = arg as isize as c_int;
    let mut buf = [0u8; 4096];
    let mut out = [0u8; 4096];
    loop {
        // SAFETY: `s` es un socket abierto y `buf` escribible.
        let n = unsafe { recv(s, buf.as_mut_ptr().cast(), buf.len() - 1, 0) };
        if n <= 0 {
            if errno_linux() == EINTR {
                continue;
            }
            break;
        }
        extraer_syslog_imprimible(&buf[..n as usize], &mut out);
        // SAFETY: `out` termina en NUL.
        unsafe { logf_(c"    [syslog] %s\n".as_ptr(), out.as_ptr()) };
    }
    ptr::null_mut()
}

#[no_mangle]
pub extern "C" fn start_syslog_listener() {
    // SAFETY: `tahoe_root` se fija antes de iniciar los módulos.
    let root = unsafe { tahoe_root };
    if root.is_null() {
        return;
    }
    // SAFETY: `root` es una cadena C válida.
    let rb = unsafe { CStr::from_ptr(root) }.to_bytes();
    let mut path = [0u8; 4300];
    copiar_cstr(&mut path, &[rb, b"/private/var/run/syslog"]);
    // SAFETY: `path` termina en NUL.
    unsafe { unlink(path.as_ptr().cast()) };
    // SAFETY: `socket` estándar.
    let s = unsafe { socket(AF_UNIX, SOCK_DGRAM | SOCK_CLOEXEC, 0) };
    if s < 0 {
        return;
    }
    let mut a = SockAddrUn {
        sun_family: AF_UNIX as u16,
        sun_path: [0; 108],
    };
    copiar_cstr(&mut a.sun_path, &[cstr_bytes(&path)]);
    // SAFETY: `s` y `a` válidos.
    if unsafe { bind(s, (&a as *const SockAddrUn).cast(), mem::size_of::<SockAddrUn>() as u32) } < 0 {
        // SAFETY: cierra `s`.
        unsafe { close(s) };
        return;
    }
    // SAFETY: `path` termina en NUL.
    unsafe { chmod(path.as_ptr().cast(), 0o666) };
    let mut th: usize = 0;
    // SAFETY: `syslog_thread` acepta el descriptor codificado en `arg`.
    if unsafe { pthread_create(&mut th, ptr::null(), syslog_thread, s as isize as *mut c_void) } == 0
    {
        // SAFETY: hilo creado arriba.
        unsafe { pthread_detach(th) };
    }
}

fn ensure_sp_init(st: &mut SpecialState) {
    if st.inited {
        return;
    }
    st.inited = true;
    for i in 0..8 {
        let mut key = [0u8; 16];
        let mut d = [0u8; 20];
        copiar_cstr(&mut key, &[b"TAHOE_SP", formatear_u64_dec(i as u64, &mut d)]);
        // SAFETY: `key` termina en NUL.
        let v = unsafe { getenv(key.as_ptr().cast()) };
        if !v.is_null() {
            // SAFETY: `getenv` devuelve cadena C válida.
            let bs = unsafe { CStr::from_ptr(v) }.to_bytes();
            let mut val: u64 = 0;
            for &b in bs {
                if !b.is_ascii_digit() {
                    break;
                }
                val = val.wrapping_mul(10).wrapping_add(u64::from(b - b'0'));
            }
            st.special[i] = val as u32;
        }
    }
}

fn ensure_reg_init(st: &mut RegState) {
    if st.inited {
        return;
    }
    st.inited = true;
    // SAFETY: cadena literal NUL-terminada.
    let v = unsafe { getenv(c"TAHOE_REG".as_ptr()) };
    if !v.is_null() {
        // SAFETY: `getenv` devuelve cadena C válida.
        let bs = unsafe { CStr::from_ptr(v) }.to_bytes();
        if let Some(arr) = parsear_tahoe_reg(bs) {
            st.local = arr;
            st.known = true;
        }
    }
}

#[no_mangle]
pub extern "C" fn osvariant_status_get() -> u64 {
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let v = unsafe { addr_of!((*s).osvariant_status).read() };
    unlock(s);
    v
}

#[no_mangle]
pub extern "C" fn osvariant_status_set(v: u64) -> c_int {
    if pid_actual() != 1 {
        return -1;
    }
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let ok = unsafe {
        let p = addr_of_mut!((*s).osvariant_status);
        let cur = p.read();
        if cur == 0 {
            p.write(v);
            true
        } else {
            false
        }
    };
    unlock(s);
    if ok { 0 } else { -1 }
}

#[no_mangle]
pub unsafe extern "C" fn registered_ports_set(p: *const u32, n: c_int) {
    let local = {
        let mut st = REG_PORTS.bloquear();
        ensure_reg_init(&mut st);
        for i in 0..3 {
            st.local[i] = if !p.is_null() && (i as c_int) < n {
                // SAFETY: `p` tiene al menos `n` elementos según el llamador.
                unsafe { p.add(i).read() }
            } else {
                0
            };
        }
        st.known = true;
        st.local
    };
    if pid_actual() == 1 {
        let s = lock();
        // SAFETY: `shm->lk` está tomado.
        unsafe {
            for i in 0..3 {
                addr_of_mut!((*s).special).cast::<u32>().add(i).write(local[i]);
            }
        }
        unlock(s);
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    bootstrap: launchd registra 0x%x 0x%x 0x%x\n".as_ptr(),
                local[0],
                local[1],
                local[2],
            );
        }
    }
}

fn registered_port(i: usize) -> u32 {
    {
        let mut st = REG_PORTS.bloquear();
        ensure_reg_init(&mut st);
        if st.known && st.local[i] != 0 {
            return st.local[i];
        }
    }
    let s = lock();
    // SAFETY: `shm->lk` está tomado y `i < 8`.
    let v = unsafe { addr_of!((*s).special).cast::<u32>().add(i).read() };
    unlock(s);
    v
}

#[no_mangle]
pub unsafe extern "C" fn ports_inherit_env(out: *mut [c_char; 40], max: c_int) -> c_int {
    if out.is_null() || max <= 0 {
        return 0;
    }
    let sp_arr = {
        let mut st = SPECIAL_PORTS.bloquear();
        ensure_sp_init(&mut st);
        st.special
    };
    let (reg_known, reg_local) = {
        let mut st = REG_PORTS.bloquear();
        ensure_reg_init(&mut st);
        (st.known, st.local)
    };
    // SAFETY: `out` apunta a `max` arreglos de 40 bytes escribibles.
    let slice_out = unsafe { slice::from_raw_parts_mut(out.cast::<[u8; 40]>(), max as usize) };
    formatear_herencia_puertos(&sp_arr, reg_known, &reg_local, slice_out) as c_int
}

#[no_mangle]
pub extern "C" fn special_port_get(which: c_int) -> u32 {
    if !(0..8).contains(&which) {
        return 0;
    }
    let sp_val = {
        let mut st = SPECIAL_PORTS.bloquear();
        ensure_sp_init(&mut st);
        st.special[which as usize]
    };
    let r = if which == 4 && sp_val == 0 {
        registered_port(0)
    } else {
        sp_val
    };
    if which == 4 && pid_actual() != 1 && (r == 0 || port_exists(r) == 0) {
        if !BOOTSTRAP_DICHO.swap(true, Ordering::AcqRel) {
            let reg_known = REG_PORTS.bloquear().known;
            let sptr = SHM_PTR.load(Ordering::Acquire);
            let shm_sp0 = if !sptr.is_null() {
                // SAFETY: lectura diagnóstica de `special[0]`.
                unsafe { addr_of!((*sptr).special).cast::<u32>().read() }
            } else {
                0
            };
            // SAFETY: formatos literales.
            unsafe {
                logf_(
                    c"    bootstrap <%d>: %s 0x%x (propio=0x%x registrado=%s, launchd registró 0x%x)\n"
                        .as_ptr(),
                    pid_actual(),
                    if r != 0 { c"puerto muerto".as_ptr() } else { c"nulo".as_ptr() },
                    r,
                    sp_val,
                    if reg_known { c"heredado".as_ptr() } else { c"de la región".as_ptr() },
                    shm_sp0,
                );
            }
        }
    }
    r
}

#[no_mangle]
pub extern "C" fn special_port_set(which: c_int, name: u32) {
    if !(0..8).contains(&which) {
        return;
    }
    let mut st = SPECIAL_PORTS.bloquear();
    ensure_sp_init(&mut st);
    st.special[which as usize] = name;
}

// ---------------------------------------------------------------- operaciones de puertos y guardas

#[no_mangle]
pub extern "C" fn port_drain_idle(name: u32) -> c_int {
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let (gone, fd, cnt) = unsafe {
        match find_locked(s, name) {
            Some(idx) => {
                let p = sport_read(s, idx);
                (0, LOCAL_SOCK[idx].load(Ordering::Acquire), p.count)
            }
            None => (1, -1, 0),
        }
    };
    unlock(s);
    if cnt == 0 {
        drain_recheck(name, fd);
    }
    gone
}

#[no_mangle]
pub extern "C" fn port_get_context(name: u32) -> u64 {
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let r = unsafe { find_locked(s, name).map_or(0, |i| sport_read(s, i).ctx) };
    unlock(s);
    r
}

fn guard_transition(
    name: u32,
    op: u32,
    old: u64,
    nw: u64,
    strict: c_int,
) -> (c_int, u64, c_int) {
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let (err, old_ctx, was_guarded) = unsafe {
        let idx_opt = find_locked(s, name);
        let snap = idx_opt.map_or_else(Sport::default, |i| sport_read(s, i));
        let r = mach_puerto::guard(snap, op, old, nw, strict);
        if r.error == 0 {
            if let Some(idx) = idx_opt {
                let pp = sport_ptr(s, idx);
                addr_of_mut!((*pp).ctx).write(r.port.ctx);
                addr_of_mut!((*pp).guarded).write(r.port.guarded);
                addr_of_mut!((*pp).strict_guard).write(r.port.strict_guard);
            }
        }
        (r.error, snap.ctx, c_int::from(snap.guarded))
    };
    unlock(s);
    (err, old_ctx, was_guarded)
}

#[no_mangle]
pub extern "C" fn port_set_context(name: u32, v: u64) -> c_int {
    let (r, _, _) = guard_transition(name, 4, 0, v, 0);
    if r == 4 {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    guarda: <%d> mach_port_set_context(0x%x) sobre guarda estricta\n".as_ptr(),
                pid_actual(),
                name,
            );
        }
    }
    r
}

#[no_mangle]
pub extern "C" fn port_assert_guard(name: u32, guard: u64) -> c_int {
    guard_transition(name, 0, guard, 0, 0).0
}

#[no_mangle]
pub unsafe extern "C" fn port_get_refs(name: u32, right: u32, refs: *mut u32) -> c_int {
    if !refs.is_null() {
        // SAFETY: `refs` es válido según el contrato C.
        unsafe { *refs = 0 };
    }
    let s = lock();
    let me = pid_actual();
    // SAFETY: `shm->lk` está tomado.
    let (kr, val) = unsafe {
        let p_opt = find_locked(s, name).map(|i| sport_read(s, i));
        let next_name = addr_of!((*s).next_name).read();
        let mut so_cnt = 0u32;
        if p_opt.is_some() && right == 2 {
            for i in 0..MAXSO {
                let o = addr_of!((*s).so).cast::<Sonce>().add(i).read();
                if o.port == name && o.holder == me {
                    so_cnt += 1;
                }
            }
        }
        port_get_refs_calc(p_opt, name, right, me, next_name, so_cnt)
    };
    unlock(s);
    if !refs.is_null() {
        // SAFETY: `refs` es válido según el contrato C.
        unsafe { *refs = val };
    }
    kr
}

#[no_mangle]
pub extern "C" fn port_swap_guard(name: u32, old: u64, nw: u64) -> c_int {
    guard_transition(name, 1, old, nw, 0).0
}

#[no_mangle]
pub extern "C" fn port_guard(name: u32, guard: u64, strict: c_int) -> c_int {
    let (r, old, _) = guard_transition(name, 2, guard, 0, strict);
    if r != 0 {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    guarda: <%d> mach_port_guard(0x%x, 0x%lx) falla %d (contexto 0x%lx)\n"
                    .as_ptr(),
                pid_actual(),
                name,
                guard as c_ulong,
                r,
                old as c_ulong,
            );
        }
    }
    r
}

#[no_mangle]
pub extern "C" fn port_unguard(name: u32, guard: u64) -> c_int {
    let (r, old, gd) = guard_transition(name, 3, guard, 0, 0);
    if r != 0 {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    guarda: <%d> mach_port_unguard(0x%x, 0x%lx) falla %d (contexto 0x%lx, guardado %d)\n"
                    .as_ptr(),
                pid_actual(),
                name,
                guard as c_ulong,
                r,
                old as c_ulong,
                gd,
            );
        }
    }
    r
}

#[no_mangle]
pub extern "C" fn port_dump_queues() {
    let me = pid_actual();
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    unsafe {
        let hw = (addr_of!((*s).hiwater).read() as usize).min(MAXPORTS);
        for i in 0..hw {
            let q = sport_read(s, i);
            if q.used == 0 || q.rpid != me || (q.count == 0 && q.is_set == 0) {
                continue;
            }
            if q.is_set != 0 {
                logf_(
                    c"    PUERTOS <%d>: conjunto 0x%x cuenta=%u cv=%u\n".as_ptr(),
                    me,
                    q.name,
                    q.count,
                    q.cv,
                );
            } else {
                let mut sets = [0u8; 160];
                let mut o = 0usize;
                for &sn in &q.sets {
                    if sn == 0 || o + 12 >= sets.len() {
                        break;
                    }
                    let mut hbuf = [0u8; 16];
                    let hs = formatear_u64_hex(u64::from(sn), &mut hbuf);
                    sets[o..o + 3].copy_from_slice(b" 0x");
                    o += 3;
                    sets[o..o + hs.len()].copy_from_slice(hs);
                    o += hs.len();
                }
                sets[o] = 0;
                logf_(
                    c"    PUERTOS <%d>: 0x%x con %u mensajes, en conjuntos:%s\n".as_ptr(),
                    me,
                    q.name,
                    q.count,
                    if o != 0 { sets.as_ptr().cast() } else { c" ninguno".as_ptr() },
                );
            }
        }
    }
    unlock(s);
}

#[no_mangle]
pub unsafe extern "C" fn port_list_owned(
    names: *mut u32,
    types: *mut u32,
    max: c_int,
) -> c_int {
    if max <= 0 || names.is_null() || types.is_null() {
        return 0;
    }
    let me = pid_actual();
    let mut n = 0usize;
    let s = lock();
    // SAFETY: `shm->lk` está tomado; `names`/`types` tienen capacidad `max`.
    unsafe {
        let hw = (addr_of!((*s).hiwater).read() as usize).min(MAXPORTS);
        for i in 0..hw {
            if n >= max as usize {
                break;
            }
            let p = sport_read(s, i);
            if p.used == 0 || p.rpid != me {
                continue;
            }
            names.add(n).write(p.name);
            types
                .add(n)
                .write(if p.is_set != 0 { 1u32 << 19 } else { (1u32 << 17) | (1u32 << 16) });
            n += 1;
        }
    }
    unlock(s);
    n as c_int
}

#[no_mangle]
pub extern "C" fn port_rpid(name: u32) -> c_int {
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let r = unsafe { find_locked(s, name).map_or(-1, |i| sport_read(s, i).rpid) };
    unlock(s);
    r
}

fn owns(name: u32) -> bool {
    let me = pid_actual();
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let r = unsafe { find_locked(s, name).is_some_and(|i| sport_read(s, i).owner == me) };
    unlock(s);
    r
}

fn no_es_mio(que: *const c_char, name: u32) {
    if NO_ES_MIO_COUNT.load(Ordering::Relaxed) >= 20 {
        return;
    }
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let (exists, o, r) = unsafe {
        match find_locked(s, name) {
            Some(i) => {
                let p = sport_read(s, i);
                (true, p.owner, p.rpid)
            }
            None => (false, -1, -1),
        }
    };
    unlock(s);
    if o == pid_actual() {
        return;
    }
    if NO_ES_MIO_COUNT.fetch_add(1, Ordering::Relaxed) >= 20 {
        return;
    }
    // SAFETY: formato literal con cadenas C válidas.
    unsafe {
        logf_(
            c"    %s 0x%x ignorado: <%d> no es su dueño (dueño %d, recibe %d%s)\n".as_ptr(),
            que,
            name,
            pid_actual(),
            o,
            r,
            if exists { c"".as_ptr() } else { c", no existe".as_ptr() },
        );
    }
}

#[no_mangle]
pub extern "C" fn port_move_receive(name: u32) {
    let me = pid_actual();
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    unsafe {
        if let Some(idx) = find_locked(s, name) {
            let pp = sport_ptr(s, idx);
            addr_of_mut!((*pp).owner).write(me);
            addr_of_mut!((*pp).rpid).write(me);
        }
    }
    unlock(s);
}

#[no_mangle]
pub extern "C" fn port_release_send_once(name: u32) -> c_int {
    let mut notas = NotaCola::nueva();
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let had = unsafe { so_take_locked(s, name, pid_actual()) };
    if had {
        notas.agregar(name, 71, 0);
    }
    unlock(s);
    notas.vaciar();
    c_int::from(had)
}

#[no_mangle]
pub unsafe extern "C" fn port_get_attributes(
    name: u32,
    flavor: c_int,
    out: *mut u32,
    cnt: *mut u32,
) -> c_int {
    if out.is_null() || cnt.is_null() {
        return 4;
    }
    // SAFETY: `cnt` válido según el contrato C.
    let cap = unsafe { *cnt };
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let res = unsafe {
        let Some(idx) = find_locked(s, name) else {
            unlock(s);
            return KERN_INVALID_RIGHT;
        };
        let p = sport_read(s, idx);
        let mut so = 0u32;
        if flavor == 2 || flavor == 7 {
            for i in 0..MAXSO {
                if addr_of!((*s).so).cast::<Sonce>().add(i).read().port == name {
                    so += 1;
                }
            }
        }
        let mut tmp = [0u32; 17];
        let r = port_pack_attributes(p, flavor, cap, so, &mut tmp);
        (r, tmp)
    };
    unlock(s);
    match res.0 {
        Ok(need) => {
            // SAFETY: `cap >= need`, por lo que `out` tiene al menos `need` palabras `u32`.
            unsafe {
                ptr::copy_nonoverlapping(res.1.as_ptr(), out, need as usize);
                *cnt = need;
            }
            KERN_OK
        }
        Err(e) => e,
    }
}

#[no_mangle]
pub unsafe extern "C" fn port_set_attributes(
    name: u32,
    flavor: c_int,
    inp: *const u32,
    cnt: u32,
) -> c_int {
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let found = unsafe {
        if let Some(idx) = find_locked(s, name) {
            if flavor == 1 && cnt >= 1 && !inp.is_null() {
                let ql = mach_cola::qlimit(inp.read());
                addr_of_mut!((*sport_ptr(s, idx)).qlimit).write(ql);
            }
            true
        } else {
            false
        }
    };
    unlock(s);
    if found { KERN_OK } else { KERN_INVALID_RIGHT }
}

#[no_mangle]
pub unsafe extern "C" fn port_request_notification(
    name: u32,
    variant: c_int,
    sync: u32,
    notify: u32,
    previous: *mut u32,
) -> c_int {
    let mut notas = NotaCola::nueva();
    let me = pid_actual();
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let err = unsafe {
        let p_idx_opt = find_locked(s, name);
        let p_snap = p_idx_opt.map_or_else(Sport::default, |i| sport_read(s, i));
        let mut ko = name == 0x103;
        if variant == 66 && !ko {
            for i in 0..MAXKOBJ {
                if addr_of!((*s).kobjs).cast::<Skobj>().add(i).read().name == name {
                    ko = true;
                    break;
                }
            }
        }
        let is_sp = variant == 66;
        let cap = if is_sp { MAXSP } else { MAXDN };
        let tbl_base = if is_sp {
            addr_of_mut!((*s).sp).cast::<Dnreq>()
        } else {
            addr_of_mut!((*s).dn).cast::<Dnreq>()
        };
        let mut mine: Option<usize> = None;
        let mut free_slot: Option<usize> = None;
        if variant == 66 || variant == 72 {
            for i in 0..cap {
                let cur = tbl_base.add(i).read();
                if mine.is_none() && cur.port == name && cur.pid == me {
                    mine = Some(i);
                }
                if free_slot.is_none() && cur.port == 0 {
                    free_slot = Some(i);
                }
            }
        }
        let old = mine.map_or_else(Dnreq::default, |i| tbl_base.add(i).read());
        let next_name = addr_of!((*s).next_name).read();
        let r = mach_notificacion::request(
            p_snap,
            old,
            name,
            variant,
            sync,
            notify,
            me,
            next_name,
            u32::from(ko),
            u32::from(mine.is_some() || free_slot.is_some()),
        );
        if !previous.is_null() {
            *previous = r.previous;
        }
        if r.remove != 0 {
            if let Some(i) = mine {
                addr_of_mut!((*tbl_base.add(i)).port).write(0);
            }
        }
        if r.store != 0 {
            // Conserva el orden anterior: reemplazo libera antes de buscar el primer hueco.
            for i in 0..cap {
                let slot = tbl_base.add(i);
                if addr_of!((*slot).port).read() == 0 {
                    slot.write(r.entry);
                    if !is_sp {
                        let dn_hw_ptr = addr_of_mut!((*s).dn_hw);
                        if (i as u32) >= dn_hw_ptr.read() {
                            dn_hw_ptr.write((i + 1) as u32);
                        }
                    }
                    break;
                }
            }
        }
        if let Some(idx) = p_idx_opt {
            let pp = sport_ptr(s, idx);
            addr_of_mut!((*pp).pdreq).write(r.port.pdreq);
            addr_of_mut!((*pp).nsreq).write(r.port.nsreq);
            addr_of_mut!((*pp).nsmscount).write(r.port.nsmscount);
            addr_of_mut!((*pp).spn).write(r.port.spn);
        }
        notas.agregar(r.note.dest, r.note.id, r.note.arg);
        if r.full != 0 {
            logf_(
                c"    %s: tabla llena\n".as_ptr(),
                if is_sp { c"send-possible".as_ptr() } else { c"dead-name".as_ptr() },
            );
        }
        if variant == 70 && p_idx_opt.is_some() && msg_trace() != 0 {
            let h = sh_count_holders_locked(s, name);
            logf_(
                c"    no-senders <%d>: pedido para 0x%x sync=%u aviso=0x%x usuarios anotados=%d dueño=%d\n"
                    .as_ptr(),
                me,
                name,
                sync,
                notify,
                h,
                p_snap.owner,
            );
        }
        if variant == 66 && p_idx_opt.is_none() && !ko {
            logf_(
                c"    send-possible <%d>: 0x%x no existe -> DEAD_NAME\n".as_ptr(),
                me,
                name,
            );
        }
        r.error
    };
    unlock(s);
    notas.vaciar();
    err
}

// ---------------------------------------------------------------- rmap, kobj, execwatch y vfswatch

#[no_mangle]
pub unsafe extern "C" fn rmap_add(
    pid: i32,
    path: *const c_char,
    off: u64,
    len: u64,
    prot: c_int,
    align: u64,
) -> u64 {
    let pb = if path.is_null() {
        &[][..]
    } else {
        // SAFETY: `path` es una cadena C válida si no es nula.
        unsafe { CStr::from_ptr(path) }.to_bytes()
    };
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let r = unsafe {
        let rn = addr_of!((*s).rmap_next).read();
        let mut res = 0u64;
        if let Some((a, next_rn)) = rmap_reservar(rn, len, align) {
            for i in 0..MAXRMAP {
                let ep = addr_of_mut!((*s).rmaps).cast::<Srmap>().add(i);
                if addr_of!((*ep).pid).read() == 0 {
                    let mut entry = Srmap {
                        pid,
                        prot,
                        addr: a,
                        len,
                        off,
                        path: [0; 96],
                    };
                    copiar_cstr(&mut entry.path, &[pb]);
                    ep.write(entry);
                    addr_of_mut!((*s).rmap_next).write(next_rn);
                    res = a;
                    break;
                }
            }
        }
        res
    };
    unlock(s);
    if r == 0 {
        // SAFETY: formato literal.
        unsafe { logf_(c"    rmap: sin hueco para 0x%lx bytes\n".as_ptr(), len as c_ulong) };
    }
    r
}

#[no_mangle]
pub extern "C" fn rmap_fault(addr: u64) -> c_int {
    if !(RMAP_BASE..RMAP_BASE + RMAP_SIZE).contains(&addr) || SHM_PTR.load(Ordering::Acquire).is_null()
    {
        return 0;
    }
    let me = pid_actual();
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let found = unsafe {
        let mut e = Srmap::default();
        for i in 0..MAXRMAP {
            let q = addr_of!((*s).rmaps).cast::<Srmap>().add(i).read();
            if q.pid == me && addr >= q.addr && addr < q.addr.saturating_add(q.len) {
                e = q;
                break;
            }
        }
        e
    };
    unlock(s);
    if found.pid == 0 {
        return 0;
    }
    // SAFETY: `found.path` está NUL-terminado.
    let fd = unsafe { open(found.path.as_ptr().cast(), O_RDWR | O_CLOEXEC) };
    if fd < 0 {
        return 0;
    }
    // SAFETY: `MAP_FIXED` en el rango `RMAP_BASE` reservado para esta tarea.
    let p = unsafe {
        mmap(
            found.addr as usize as *mut u8,
            found.len as usize,
            found.prot & 7,
            MAP_SHARED | MAP_FIXED,
            fd,
            found.off as i64,
        )
    };
    // SAFETY: cierra `fd`.
    unsafe { close(fd) };
    c_int::from(p != MAP_FAILED)
}

unsafe fn kobj_reclaim_locked(s: *mut Shm) -> c_int {
    let mut freed = 0;
    for i in 0..MAXKOBJ {
        // SAFETY: `i < MAXKOBJ` y `shm->lk` está tomado.
        let kp = unsafe { addr_of_mut!((*s).kobjs).cast::<Skobj>().add(i) };
        let k = unsafe { kp.read() };
        let ty = c_int::from(k.kind);
        if k.name == 0 || (ty != KO_TASK && ty != KO_TASK_NAME && ty != KO_THREAD && ty != KO_FILEPORT)
        {
            continue;
        }
        let hp = crate::cs_ffi::proc_host_pid(k.pid.abs());
        if hp <= 0 {
            unsafe { addr_of_mut!((*kp).name).write(0) };
            freed += 1;
            continue;
        }
        let mut db = [0u8; 20];
        let ps = formatear_u64_dec(hp as u64, &mut db);
        let mut path = [0u8; 48];
        copiar_cstr(&mut path, &[b"/proc/", ps]);
        // SAFETY: `path` termina en NUL.
        if unsafe { access(path.as_ptr().cast(), 0) } != 0 {
            unsafe { addr_of_mut!((*kp).name).write(0) };
            freed += 1;
        }
    }
    freed
}

unsafe fn kobj_dump_locked(s: *mut Shm) {
    if DUMPED_KOBJ_FULL.swap(true, Ordering::AcqRel) {
        return;
    }
    let mut n = [0i32; 8];
    let mut muertos = [0i32; 8];
    for i in 0..MAXKOBJ {
        // SAFETY: `i < MAXKOBJ` y `shm->lk` está tomado.
        let k = unsafe { addr_of!((*s).kobjs).cast::<Skobj>().add(i).read() };
        if k.name == 0 {
            continue;
        }
        let t = if (k.kind as usize) < 8 { k.kind as usize } else { 0 };
        n[t] += 1;
        if muerto(k.pid) {
            muertos[t] += 1;
        }
    }
    // SAFETY: formatos literales.
    unsafe {
        logf_(c"    kobj: tabla llena; por tipo (total/de procesos muertos):".as_ptr());
        for t in 0..8 {
            if n[t] != 0 {
                logf_(c" %d:%d/%d".as_ptr(), t as c_int, n[t], muertos[t]);
            }
        }
        logf_(c"\n".as_ptr());
    }
}

#[no_mangle]
pub extern "C" fn kobj_make(kind: c_int, pid: i32) -> u32 {
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let r = unsafe {
        let mut found = 0u32;
        for i in 0..MAXKOBJ {
            let k = addr_of!((*s).kobjs).cast::<Skobj>().add(i).read();
            if k.name != 0 && c_int::from(k.kind) == kind && k.pid == pid {
                found = k.name;
                break;
            }
        }
        if found == 0 {
            let nn_ptr = addr_of_mut!((*s).next_name);
            let nm = nn_ptr.read();
            nn_ptr.write(nm.wrapping_add(PORT_NAME_STEP));
            let mut put = false;
            for pass in 0..2 {
                if pass == 1 && kobj_reclaim_locked(s) == 0 {
                    break;
                }
                for i in 0..MAXKOBJ {
                    let kp = addr_of_mut!((*s).kobjs).cast::<Skobj>().add(i);
                    if addr_of!((*kp).name).read() == 0 {
                        kp.write(Skobj {
                            name: nm,
                            kind: kind as u16,
                            pid,
                        });
                        put = true;
                        break;
                    }
                }
                if put {
                    break;
                }
            }
            if !put {
                logf_(c"    kobj: tabla llena\n".as_ptr());
                kobj_dump_locked(s);
            }
            found = nm;
        }
        found
    };
    unlock(s);
    r
}

#[no_mangle]
pub extern "C" fn kobj_new(kind: c_int, pid: i32) -> u32 {
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let r = unsafe {
        let mut res = 0u32;
        for pass in 0..2 {
            if pass == 1 && kobj_reclaim_locked(s) == 0 {
                break;
            }
            for i in 0..MAXKOBJ {
                let kp = addr_of_mut!((*s).kobjs).cast::<Skobj>().add(i);
                if addr_of!((*kp).name).read() == 0 {
                    let nn_ptr = addr_of_mut!((*s).next_name);
                    res = nn_ptr.read();
                    nn_ptr.write(res.wrapping_add(PORT_NAME_STEP));
                    kp.write(Skobj {
                        name: res,
                        kind: kind as u16,
                        pid,
                    });
                    break;
                }
            }
            if res != 0 {
                break;
            }
        }
        if res == 0 {
            kobj_dump_locked(s);
        }
        res
    };
    unlock(s);
    if r == 0 {
        // SAFETY: formato literal.
        unsafe { logf_(c"    kobj: tabla llena\n".as_ptr()) };
    }
    r
}

#[no_mangle]
pub extern "C" fn kobj_release_thread(name: u32) {
    if name == 0 || name == 0x103 {
        return;
    }
    let mut ty: c_int = 0;
    let mut tid: i32 = 0;
    // SAFETY: `ty` y `tid` son punteros válidos.
    if unsafe { kobj_lookup(name, &mut ty, &mut tid) } != 0 && ty == KO_THREAD {
        kobj_free(name);
    }
}

#[no_mangle]
pub extern "C" fn kobj_free(name: u32) {
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    unsafe {
        for i in 0..MAXKOBJ {
            let kp = addr_of_mut!((*s).kobjs).cast::<Skobj>().add(i);
            if addr_of!((*kp).name).read() == name {
                addr_of_mut!((*kp).name).write(0);
                break;
            }
        }
    }
    unlock(s);
}

#[no_mangle]
pub unsafe extern "C" fn kobj_lookup(name: u32, kind: *mut c_int, pid: *mut i32) -> c_int {
    if name == 0x103 {
        if !kind.is_null() {
            // SAFETY: `kind` válido según el contrato C.
            unsafe { *kind = KO_TASK };
        }
        if !pid.is_null() {
            // SAFETY: `pid` válido según el contrato C.
            unsafe { *pid = pid_actual() };
        }
        return 1;
    }
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let found = unsafe {
        let mut res = None;
        for i in 0..MAXKOBJ {
            let k = addr_of!((*s).kobjs).cast::<Skobj>().add(i).read();
            if k.name == name {
                res = Some((c_int::from(k.kind), k.pid));
                break;
            }
        }
        res
    };
    unlock(s);
    if let Some((ty, p)) = found {
        if !kind.is_null() {
            // SAFETY: `kind` válido según el contrato C.
            unsafe { *kind = ty };
        }
        if !pid.is_null() {
            // SAFETY: `pid` válido según el contrato C.
            unsafe { *pid = p };
        }
        1
    } else {
        0
    }
}

#[no_mangle]
pub extern "C" fn execwatch_add(target: i32) -> u32 {
    let port = port_create(0);
    if port == 0 {
        return 0;
    }
    let me = pid_actual();
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let slot = unsafe {
        let mut sl = None;
        for i in 0..MAXEXECW {
            if addr_of!((*s).execw).cast::<Sexecw>().add(i).read().port == 0 {
                sl = Some(i);
                break;
            }
        }
        if sl.is_none() {
            for i in 0..MAXEXECW {
                let w = addr_of!((*s).execw).cast::<Sexecw>().add(i).read().watcher;
                if muerto(w) {
                    sl = Some(i);
                    break;
                }
            }
        }
        if let Some(i) = sl {
            addr_of_mut!((*s).execw)
                .cast::<Sexecw>()
                .add(i)
                .write(Sexecw {
                    target,
                    watcher: me,
                    port,
                });
        }
        sl
    };
    unlock(s);

    if slot.is_none() {
        // SAFETY: formato literal.
        unsafe { logf_(c"    NOTE_EXEC: tabla llena\n".as_ptr()) };
        if !DUMPED_EXECW_FULL.swap(true, Ordering::AcqRel) {
            let mut w = [0i32; 16];
            let mut cnt = [0i32; 16];
            let mut vivos = [0i32; 16];
            let mut nw = 0usize;
            let s2 = lock();
            // SAFETY: `shm->lk` está tomado.
            unsafe {
                for i in 0..MAXEXECW {
                    let e = addr_of!((*s2).execw).cast::<Sexecw>().add(i).read();
                    if e.port == 0 {
                        continue;
                    }
                    let mut k = 0usize;
                    while k < nw && w[k] != e.watcher {
                        k += 1;
                    }
                    if k == nw && nw < 16 {
                        w[nw] = e.watcher;
                        nw += 1;
                    }
                    if k == 16 {
                        continue;
                    }
                    cnt[k] += 1;
                    if e.target < 0 || !muerto(e.target) {
                        vivos[k] += 1;
                    }
                }
            }
            unlock(s2);
            // SAFETY: formatos literales.
            unsafe {
                logf_(c"    NOTE_EXEC: por vigilante (entradas/vigilados vivos):".as_ptr());
                for k in 0..nw {
                    logf_(c" %d:%d/%d".as_ptr(), w[k], cnt[k], vivos[k]);
                }
                logf_(c"\n".as_ptr());
            }
        }
    }
    port
}

#[no_mangle]
pub extern "C" fn execwatch_del(port: u32) {
    let mut notas = NotaCola::nueva();
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    unsafe {
        for i in 0..MAXEXECW {
            let ep = addr_of_mut!((*s).execw).cast::<Sexecw>().add(i);
            if addr_of!((*ep).port).read() == port {
                addr_of_mut!((*ep).port).write(0);
                break;
            }
        }
        if let Some(idx) = find_locked(s, port) {
            destroy_locked(s, idx, &mut notas);
        }
    }
    unlock(s);
    notas.vaciar();
}

#[no_mangle]
pub extern "C" fn vfswatch_add() -> u32 {
    execwatch_add(VFSWATCH_TARGET)
}

#[no_mangle]
pub extern "C" fn vfs_event_signal(vq: u32) {
    let mut ports = [0u32; MAXEXECW];
    let mut n = 0usize;
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    unsafe {
        for i in 0..MAXEXECW {
            let e = addr_of!((*s).execw).cast::<Sexecw>().add(i).read();
            if e.port != 0 && e.target == VFSWATCH_TARGET {
                ports[n] = e.port;
                n += 1;
            }
        }
    }
    unlock(s);
    for &p in &ports[..n] {
        let m = vfs_event_msg(p, vq);
        let _ = port_send_k(p, m.as_ptr(), 24, 1);
    }
}

#[no_mangle]
pub extern "C" fn execwatch_notify() {
    let me = pid_actual();
    let mut ports = [0u32; MAXEXECW];
    let mut n = 0usize;
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    unsafe {
        for i in 0..MAXEXECW {
            let e = addr_of!((*s).execw).cast::<Sexecw>().add(i).read();
            if e.port != 0 && e.target == me {
                ports[n] = e.port;
                n += 1;
            }
        }
    }
    unlock(s);
    for &p in &ports[..n] {
        let m = vfs_event_msg(p, 0);
        let _ = port_send_k(p, m.as_ptr(), 24, 1);
    }
}

// ---------------------------------------------------------------- trampas Mach y mk_timer

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_allocate(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (right, out_addr) = unsafe { ((*c).a[1], (*c).a[2]) };
    if right != 1 && right != 3 {
        return KERN_INVALID_VALUE as c_long;
    }
    let n = port_create(c_int::from(right == 3));
    if n == 0 {
        return KERN_RESOURCE_SHORTAGE as c_long;
    }
    if escribir_u32(out_addr, n).is_ok() {
        KERN_OK as c_long
    } else {
        KERN_INVALID_VALUE as c_long
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_construct(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (opt_addr, ctx_val, out_addr) = unsafe { ((*c).a[1], (*c).a[2], (*c).a[3]) };
    let mut flags = 0u32;
    if opt_addr != 0 {
        if let Ok(v) = leer_u32(opt_addr) {
            flags = v;
        }
    }
    let n = port_create(0);
    if n == 0 {
        return KERN_RESOURCE_SHORTAGE as c_long;
    }
    if flags & 0x1 != 0 {
        port_guard(n, ctx_val, c_int::from(flags & 0x20 != 0));
    } else {
        port_set_context(n, ctx_val);
    }
    if flags & 0x400 != 0 {
        let s = lock();
        // SAFETY: `shm->lk` está tomado.
        unsafe {
            if let Some(idx) = find_locked(s, n) {
                let pp = sport_ptr(s, idx);
                addr_of_mut!((*pp).svc).write(1);
                addr_of_mut!((*pp).svc_ctx).write(if flags & 0x1 != 0 { ctx_val } else { 0 });
            }
        }
        unlock(s);
    }
    if flags & 0x10 != 0 {
        let mut notas = NotaCola::nueva();
        let s = lock();
        // SAFETY: `shm->lk` está tomado.
        unsafe {
            sr_transition_locked(s, n, pid_actual(), 1, 0, 0, c"t_construct".as_ptr(), &mut notas);
        }
        unlock(s);
        notas.vaciar();
    }
    if flags & 0x2 != 0 {
        let ql = leer_u32(opt_addr.wrapping_add(4)).unwrap_or(0);
        let s = lock();
        // SAFETY: `shm->lk` está tomado.
        unsafe {
            if let Some(idx) = find_locked(s, n) {
                addr_of_mut!((*sport_ptr(s, idx)).qlimit).write(mach_cola::qlimit(ql));
            }
        }
        unlock(s);
    }
    if mach_trace() {
        let mut o = [0u8; 24];
        if opt_addr != 0 {
            let _ = leer_invitado(opt_addr, &mut o);
        }
        let u = |k: usize| u32::from_ne_bytes([o[k], o[k + 1], o[k + 2], o[k + 3]]);
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    MT pid=%d.%ld construct 0x%x contexto=0x%lx flags=0x%x opt=%x %x %x %x\n"
                    .as_ptr(),
                pid_actual(),
                tid_actual(),
                n,
                ctx_val as c_ulong,
                u(0),
                u(8),
                u(12),
                u(16),
                u(20),
            );
        }
    }
    // SAFETY: lectura de bandera global `trace_all`.
    if unsafe { trace_all != 0 } {
        let mut o = [0u8; 24];
        if opt_addr != 0 {
            let _ = leer_invitado(opt_addr, &mut o);
        }
        let u = |k: usize| u32::from_ne_bytes([o[k], o[k + 1], o[k + 2], o[k + 3]]);
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    construct 0x%x: flags=0x%x qlimit=%u opt2=0x%x opt3=0x%x contexto=0x%lx\n"
                    .as_ptr(),
                n,
                u(0),
                u(4),
                u(8),
                u(12),
                ctx_val as c_ulong,
            );
        }
    }
    if escribir_u32(out_addr, n).is_ok() {
        KERN_OK as c_long
    } else {
        KERN_INVALID_VALUE as c_long
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_destruct(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (name, uc) = unsafe { ((*c).a[1] as u32, (*c).uc) };
    // SAFETY: funciones de diagnóstico C.
    if unsafe { diag_target() != 0 } {
        unsafe {
            logf_(c"    destruct 0x%x (hilo %ld):\n".as_ptr(), name, tid_actual());
            diag_stack(uc, c"traza".as_ptr());
        }
    }
    if owns(name) {
        destroy_port(name);
    } else {
        no_es_mio(c"destruct".as_ptr(), name);
    }
    KERN_OK as c_long
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_deallocate(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let name = unsafe { (*c).a[1] as u32 };
    port_release_send_once(name);
    kobj_release_thread(name);
    port_me_release(name, -1);
    port_send_release(name, -1);
    KERN_OK as c_long
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_mod_refs(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (name, right, delta, uc) = unsafe { ((*c).a[1] as u32, (*c).a[2], (*c).a[3] as i32, (*c).uc) };
    if right == 2 && delta < 0 {
        port_release_send_once(name);
    }
    if right == 0 && delta != 0 {
        port_me_release(name, delta);
        port_send_release(name, delta);
    }
    if right == 1 && delta < 0 && !owns(name) {
        no_es_mio(c"mod_refs RECEIVE".as_ptr(), name);
    } else if right == 1 && delta < 0 {
        // SAFETY: diagnóstico C.
        if unsafe { diag_target() != 0 } {
            unsafe {
                logf_(c"    mod_refs RECEIVE -1 0x%x (hilo %ld):\n".as_ptr(), name, tid_actual());
                diag_stack(uc, c"traza".as_ptr());
            }
        }
        destroy_port(name);
    }
    KERN_OK as c_long
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_insert_right(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (nm, poly, disp) = unsafe { ((*c).a[1] as u32, (*c).a[2] as u32, (*c).a[3] as u32) };
    if nm != poly || (disp != 19 && disp != 20) {
        return KERN_OK as c_long;
    }
    let mut notas = NotaCola::nueva();
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    unsafe {
        sr_transition_locked(
            s,
            nm,
            pid_actual(),
            1,
            i32::from(disp == 19),
            0,
            c"t_insert_right".as_ptr(),
            &mut notas,
        );
    }
    unlock(s);
    notas.vaciar();
    KERN_OK as c_long
}

fn member_transition(member: u32, target: u32, op: u32, has_target: bool) -> c_long {
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let err = unsafe {
        let mut refs: [Option<usize>; 34] = [None; 34];
        refs[0] = find_locked(s, member);
        let mut b = Batch {
            ports: [Sport::default(); 34],
            len: 1,
            target: 0,
            error: 0,
        };
        b.ports[0] = refs[0].map_or_else(Sport::default, |i| sport_read(s, i));
        for j in 0..=NSETS {
            let nm = if j == NSETS { target } else { b.ports[0].sets[j] };
            if nm == 0 && j != NSETS {
                continue;
            }
            if j == NSETS && !has_target {
                b.target = b.len;
                continue;
            }
            let p_idx = find_locked(s, nm);
            let mut i = 0usize;
            while i < b.len as usize && refs[i] != p_idx {
                i += 1;
            }
            if i == b.len as usize {
                refs[i] = p_idx;
                b.ports[i] = p_idx.map_or_else(Sport::default, |idx| sport_read(s, idx));
                b.len += 1;
            }
            if j == NSETS {
                b.target = i as u32;
            }
        }
        b = mach_puerto::membership(b, op);
        if b.error == 0 {
            for i in 0..b.len as usize {
                if let Some(idx) = refs[i] {
                    let pp = sport_ptr(s, idx);
                    addr_of_mut!((*pp).sets).write(b.ports[i].sets);
                    addr_of_mut!((*pp).count).write(b.ports[i].count);
                }
            }
        }
        if b.error != 0 && op == 0 {
            logf_(
                c"    insert_member <%d>: 0x%x en 0x%x -> %d\n".as_ptr(),
                pid_actual(),
                member,
                target,
                b.error,
            );
        }
        b.error
    };
    unlock(s);
    err as c_long
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_insert_member(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (m, t) = unsafe { ((*c).a[1] as u32, (*c).a[2] as u32) };
    member_transition(m, t, 0, true)
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_move_member(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (m, raw_t) = unsafe { ((*c).a[1] as u32, (*c).a[2]) };
    member_transition(m, raw_t as u32, 1, raw_t != 0)
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_extract_member(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (m, t) = unsafe { ((*c).a[1] as u32, (*c).a[2] as u32) };
    member_transition(m, t, 2, true)
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_type(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (name, out_addr) = unsafe { ((*c).a[1] as u32, (*c).a[2]) };
    let s = lock();
    // SAFETY: `shm->lk` está tomado.
    let mut t = unsafe { port_type_bits(find_locked(s, name).map(|i| sport_read(s, i)), name) };
    unlock(s);
    if t == 0 {
        let mut ktype: c_int = 0;
        let mut kpid: i32 = 0;
        // SAFETY: `ktype` y `kpid` son válidos.
        if unsafe { kobj_lookup(name, &mut ktype, &mut kpid) } != 0 {
            let dead = (ktype == KO_TASK || ktype == KO_TASK_NAME) && muerto(kpid);
            t = kobj_type_bits(ktype, dead);
        }
    }
    if t == 0 {
        return KERN_INVALID_NAME as c_long;
    }
    if escribir_u32(out_addr, t).is_ok() {
        KERN_OK as c_long
    } else {
        KERN_INVALID_VALUE as c_long
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_thread_switch(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (opt, ms) = unsafe { ((*c).a[1] as u32, (*c).a[2] as u32) };
    if (opt == 2 || opt == 4) && ms != 0 {
        let ts = Timespec {
            tv_sec: i64::from(ms / 1000),
            tv_nsec: i64::from(ms % 1000) * 1_000_000,
        };
        // SAFETY: `ts` válido.
        unsafe { nanosleep(&ts, ptr::null_mut()) };
    } else {
        // SAFETY: `sched_yield` no tiene precondiciones.
        unsafe { sched_yield() };
    }
    0
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_reply_port(_c: *mut Ctx) -> c_long {
    port_create(0) as c_long
}

fn special_reply_key() -> u32 {
    if SPECIAL_REPLY_KEY_READY.load(Ordering::Acquire) {
        return SPECIAL_REPLY_KEY.load(Ordering::Acquire);
    }
    let _g = SPECIAL_REPLY_INIT.bloquear();
    if SPECIAL_REPLY_KEY_READY.load(Ordering::Acquire) {
        return SPECIAL_REPLY_KEY.load(Ordering::Acquire);
    }
    let mut key: u32 = 0;
    // SAFETY: `key` es escribible y sin destructor.
    unsafe { pthread_key_create(&mut key, None) };
    SPECIAL_REPLY_KEY.store(key, Ordering::Release);
    SPECIAL_REPLY_KEY_READY.store(true, Ordering::Release);
    key
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_special_reply_port(_c: *mut Ctx) -> c_long {
    let key = special_reply_key();
    // SAFETY: `key` creada por `pthread_key_create`.
    let mut p = unsafe { pthread_getspecific(key) as usize as u32 };
    if p == 0 || port_exists(p) == 0 {
        p = port_create(0);
        // SAFETY: almacena el nombre de puerto (u32) como valor específico del hilo.
        unsafe { pthread_setspecific(key, p as usize as *const c_void) };
    }
    p as c_long
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_activity_id(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (count, out_addr) = unsafe { ((*c).a[1], (*c).a[2]) };
    let n = if count != 0 { count } else { 1 };
    let id = ACTIVITY_NEXT.fetch_add(n, Ordering::SeqCst) | ((pid_actual() as u64) << 40);
    if escribir_u64(out_addr, id).is_ok() {
        KERN_OK as c_long
    } else {
        KERN_INVALID_VALUE as c_long
    }
}

unsafe extern "C" fn mk_timer_thread(arg: *mut c_void) -> *mut c_void {
    let idx = arg as usize;
    let (name, tfd) = {
        let tbl = TIMERS.bloquear();
        (tbl[idx].name, tbl[idx].tfd)
    };
    let mut n: u64 = 0;
    loop {
        // SAFETY: `tfd` es un timerfd válido y `n` tiene 8 bytes.
        let r = unsafe { read(tfd, (&mut n as *mut u64).cast::<u8>(), 8) };
        if r != 8 {
            if errno_linux() == EINTR {
                continue;
            }
            break;
        }
        let msg = mk_timer_msg(name);
        // SAFETY: `msg` tiene 48 bytes válidos.
        unsafe { port_send(name, msg.as_ptr(), 48) };
    }
    ptr::null_mut()
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_mk_create(_c: *mut Ctx) -> c_long {
    let mut tbl = TIMERS.bloquear();
    let Some(idx) = tbl.iter().position(|t| !t.live) else {
        return 0;
    };
    let name = port_create(0);
    // SAFETY: `timerfd_create` y `fd_hi` estándar.
    let tfd = unsafe { fd_hi(timerfd_create(CLOCK_MONOTONIC, TFD_CLOEXEC)) };
    tbl[idx] = MkTimer {
        name,
        tfd,
        live: true,
    };
    let mut th: usize = 0;
    // SAFETY: pasamos el índice `idx` como valor en `arg`.
    if unsafe { pthread_create(&mut th, ptr::null(), mk_timer_thread, idx as *mut c_void) } == 0 {
        // SAFETY: hilo creado arriba.
        unsafe { pthread_detach(th) };
    }
    name as c_long
}

fn mk_arm_impl(name: u32, exp: u64) -> c_long {
    let tfd = {
        let tbl = TIMERS.bloquear();
        tbl.iter().find(|t| t.live && t.name == name).map(|t| t.tfd)
    };
    let Some(tfd) = tfd else {
        return KERN_INVALID_NAME as c_long;
    };
    let mut it = ITimerSpec {
        it_interval: Timespec { tv_sec: 0, tv_nsec: 0 },
        it_value: Timespec {
            tv_sec: (exp / 1_000_000_000) as i64,
            tv_nsec: (exp % 1_000_000_000) as i64,
        },
    };
    if it.it_value.tv_sec == 0 && it.it_value.tv_nsec == 0 {
        it.it_value.tv_nsec = 1;
    }
    // SAFETY: `tfd` y `it` válidos.
    unsafe { timerfd_settime(tfd, TFD_TIMER_ABSTIME, &it, ptr::null_mut()) };
    KERN_OK as c_long
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_mk_arm(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (name, exp) = unsafe { ((*c).a[0] as u32, (*c).a[1]) };
    mk_arm_impl(name, exp)
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_mk_arm_leeway(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (name, exp) = unsafe { ((*c).a[0] as u32, (*c).a[2]) };
    mk_arm_impl(name, exp)
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_mk_cancel(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (name, out_addr) = unsafe { ((*c).a[0] as u32, (*c).a[1]) };
    let tfd = {
        let tbl = TIMERS.bloquear();
        tbl.iter().find(|t| t.live && t.name == name).map(|t| t.tfd)
    };
    let Some(tfd) = tfd else {
        return KERN_INVALID_NAME as c_long;
    };
    let off = ITimerSpec {
        it_interval: Timespec { tv_sec: 0, tv_nsec: 0 },
        it_value: Timespec { tv_sec: 0, tv_nsec: 0 },
    };
    let mut cur = MaybeUninit::<ITimerSpec>::zeroed();
    // SAFETY: `tfd`, `off` y `cur` válidos.
    unsafe { timerfd_settime(tfd, 0, &off, cur.as_mut_ptr()) };
    // SAFETY: `cur` inicializado en cero / rellenado por `timerfd_settime`.
    let cur = unsafe { cur.assume_init() };
    let res = if cur.it_value.tv_sec != 0 {
        (cur.it_value.tv_sec as u64)
            .wrapping_mul(1_000_000_000)
            .wrapping_add(cur.it_value.tv_nsec as u64)
    } else {
        cur.it_value.tv_nsec as u64
    };
    if out_addr != 0 {
        let _ = escribir_u64(out_addr, res);
    }
    KERN_OK as c_long
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_mk_destroy(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let name = unsafe { (*c).a[0] as u32 };
    let found = {
        let mut tbl = TIMERS.bloquear();
        if let Some(t) = tbl.iter_mut().find(|t| t.live && t.name == name) {
            t.live = false;
            Some((t.tfd, t.name))
        } else {
            None
        }
    };
    let Some((tfd, nm)) = found else {
        return KERN_INVALID_NAME as c_long;
    };
    // SAFETY: cierra `tfd`.
    unsafe { close(tfd) };
    destroy_port(nm);
    KERN_OK as c_long
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_voucher_create(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let out_addr = unsafe { (*c).a[3] };
    let n = alloc_port();
    if escribir_u32(out_addr, n).is_ok() {
        KERN_OK as c_long
    } else {
        KERN_INVALID_VALUE as c_long
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_guard(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (nm, g, st) = unsafe { ((*c).a[1] as u32, (*c).a[2], (*c).a[3] as c_int) };
    port_guard(nm, g, st) as c_long
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_unguard(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (nm, g) = unsafe { ((*c).a[1] as u32, (*c).a[2]) };
    port_unguard(nm, g) as c_long
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_get_attributes(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (nm, fl, out_addr, cnt_addr) = unsafe { ((*c).a[1] as u32, (*c).a[2] as c_int, (*c).a[3], (*c).a[4]) };
    let Ok(mut cnt) = leer_u32(cnt_addr) else {
        return KERN_INVALID_VALUE as c_long;
    };
    if cnt > 17 {
        cnt = 17;
    }
    let mut out = [0u32; 17];
    // SAFETY: `out` tiene 17 palabras y `cnt <= 17`.
    let r = unsafe { port_get_attributes(nm, fl, out.as_mut_ptr(), &mut cnt) };
    if r != 0 {
        return r as c_long;
    }
    // SAFETY: `cnt <= 17`; reinterpretamos `out[..cnt]` como bytes para `escribir_invitado`.
    let bytes = unsafe { slice::from_raw_parts(out.as_ptr().cast::<u8>(), (cnt as usize) * 4) };
    if escribir_invitado(out_addr, bytes).is_err() || escribir_u32(cnt_addr, cnt).is_err() {
        return KERN_INVALID_VALUE as c_long;
    }
    KERN_OK as c_long
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_task_name_for_pid(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (pid, out_addr) = unsafe { ((*c).a[1] as i32, (*c).a[2]) };
    // SAFETY: señal 0 consulta existencia del proceso.
    if pid <= 0 || unsafe { kill(pid, 0) } != 0 {
        return 5;
    }
    let n = if pid == pid_actual() {
        0x103
    } else {
        kobj_make(KO_TASK_NAME, pid)
    };
    if escribir_u32(out_addr, n).is_ok() {
        KERN_OK as c_long
    } else {
        KERN_INVALID_VALUE as c_long
    }
}

fn task_port_for_pid(pid: i32, out_addr: u64) -> c_long {
    // SAFETY: señal 0 consulta existencia del proceso.
    if pid <= 0 || unsafe { kill(pid, 0) } != 0 {
        return 5;
    }
    // SAFETY: `geteuid` no tiene precondiciones.
    let my_euid = unsafe { geteuid() };
    if my_euid != 0 {
        let mut d = [0u8; 128];
        let mut eu = u32::MAX;
        // SAFETY: `d` es escribible de 128 bytes.
        if unsafe { proc_dir(pid, d.as_mut_ptr().cast(), d.len()) } == 0 {
            let mut p = [0u8; 160];
            copiar_cstr(&mut p, &[cstr_bytes(&d), b"/status"]);
            // SAFETY: `p` termina en NUL.
            let fd = unsafe { open(p.as_ptr().cast(), O_RDONLY | O_CLOEXEC) };
            if fd >= 0 {
                let mut buf = [0u8; 2048];
                // SAFETY: `fd` abierto y `buf` escribible.
                let n = unsafe { read(fd, buf.as_mut_ptr(), buf.len()) };
                // SAFETY: cierra `fd`.
                unsafe { close(fd) };
                if n > 0 {
                    if let Some(v) = parsear_proc_status_euid(&buf[..n as usize]) {
                        eu = v;
                    }
                }
            }
        }
        if eu != my_euid {
            return 5;
        }
    }
    let n = if pid == pid_actual() {
        0x103
    } else {
        kobj_make(KO_TASK, pid)
    };
    if escribir_u32(out_addr, n).is_ok() {
        KERN_OK as c_long
    } else {
        KERN_INVALID_VALUE as c_long
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_task_for_pid(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (pid, out_addr) = unsafe { ((*c).a[1] as i32, (*c).a[2]) };
    task_port_for_pid(pid, out_addr)
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_task_read_for_pid(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (pid, out_addr) = unsafe { ((*c).a[1] as i32, (*c).a[2]) };
    task_port_for_pid(pid, out_addr)
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_pid_for_task(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (task, out_addr) = unsafe { ((*c).a[0] as u32, (*c).a[1]) };
    let mut ty: c_int = 0;
    let mut pid: i32 = 0;
    // SAFETY: `ty` y `pid` son válidos.
    if unsafe { kobj_lookup(task, &mut ty, &mut pid) } == 0
        || (ty != KO_TASK && ty != KO_TASK_NAME)
    {
        return 5;
    }
    if escribir_u32(out_addr, pid as u32).is_ok() {
        KERN_OK as c_long
    } else {
        KERN_INVALID_VALUE as c_long
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_request_notification(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (nm, var, sync, notify, pa) = unsafe {
        (
            (*c).a[1] as u32,
            (*c).a[2] as c_int,
            (*c).a[3] as u32,
            (*c).a[4] as u32,
            ctx_arg(c, 6),
        )
    };
    let mut prev: u32 = 0;
    // SAFETY: `prev` es un puntero válido.
    let r = unsafe { port_request_notification(nm, var, sync, notify, &mut prev) };
    if pa != 0 {
        let _ = escribir_u32(pa, prev);
    }
    r as c_long
}

/// Registra todas las trampas Mach y la syscall BSD `task_read_for_pid` (539) del subsistema de puertos.
#[no_mangle]
pub extern "C" fn emu_port_init() {
    // SAFETY: `reg_mach` y `reg_bsd` registran manejadores durante el arranque de `tahoe-run`.
    unsafe {
        reg_mach(42, t_unguard);
        reg_mach(77, t_request_notification);
        reg_mach(41, t_guard);
        reg_mach(40, t_get_attributes);
        reg_mach(44, t_task_name_for_pid);
        reg_mach(45, t_task_for_pid);
        reg_mach(46, t_pid_for_task);
        reg_bsd(539, bsd_task_read_for_pid);
        reg_mach(70, t_voucher_create);
        reg_mach(91, t_mk_create);
        reg_mach(92, t_mk_destroy);
        reg_mach(93, t_mk_arm);
        reg_mach(94, t_mk_cancel);
        reg_mach(95, t_mk_arm_leeway);
        reg_mach(43, t_activity_id);
        reg_mach(16, t_allocate);
        reg_mach(23, t_extract_member);
        reg_mach(24, t_construct);
        reg_mach(25, t_destruct);
        reg_mach(19, t_mod_refs);
        reg_mach(18, t_deallocate);
        reg_mach(21, t_insert_right);
        reg_mach(22, t_insert_member);
        reg_mach(20, t_move_member);
        reg_mach(26, t_reply_port);
        reg_mach(61, t_thread_switch);
        reg_mach(50, t_special_reply_port);
        reg_mach(76, t_type);
    }
}
