//! Frontera FFI de `kqueue`/`kevent` y workloops (reemplazo completo de `emu_kqueue.c`).
//!
//! Implementa `kqueue` (362), `guarded_kqueue_np` (443), `kevent` (363), `kevent64` (369),
//! `kevent_qos` (374), `kevent_id` (375) y `kqueue_workloop_ctl` (530) sobre `epoll`, `timerfd`,
//! `eventfd`, `pidfd` y puertos Mach, además de exportar las utilidades de workloop que invoca
//! `proc_ffi.rs` (`kq_workloop_fd`, `kq_workloop_try_free`, `kq_drain`, `kq_apply_changes`) y
//! `emu_kqueue_init`.
//!
//! Orden de cerrojos preservado de forma estricta (igual que en `emu_kqueue.c`):
//! `WLT_LOCK` -> `KQ_LOCK` / `WLS_LOCK`. Todos los cerrojos usan [`Cerrojo`] y esperas futex
//! de [`super::candado`] (inmunes a `fork` directo sin pasar por glibc).
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void};
use core::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use core::{mem, ptr};

use super::candado::{Timespec, avisar};
use super::errno::a_darwin;
use super::kqueue::{
    EV_ADD, EV_CLEAR, EV_DELETE, EV_DISABLE, EV_DISPATCH, EV_DISPATCH2, EV_ENABLE, EV_EOF, EV_ERROR,
    EV_ONESHOT, EV_RECEIPT, EVFILT_FS, EVFILT_MACHPORT, EVFILT_PROC, EVFILT_READ, EVFILT_SIGNAL,
    EVFILT_TIMER, EVFILT_USER, EVFILT_WORKLOOP, EVFILT_WRITE, Kev, NOTE_EXEC, NOTE_EXIT,
    NOTE_EXITSTATUS, NOTE_FFLAGSMASK, NOTE_TRIGGER, NOTE_WL_COMMANDS_MASK, NOTE_WL_IGNORE_ESTALE,
    NOTE_WL_SYNC_WAIT, NOTE_WL_SYNC_WAKE, NOTE_WL_THREAD_REQUEST, NOTE_WL_UPDATES_MASK,
    WQ_KQID_WORKQ, WorkloopCtlOp, aplicar_user_fflags, darwin_a_linux_senal_k, decodificar_plazo_ts,
    estado_salida_proc, flags_entrega_limpias, kev_in, kev_out, kev_size, knote_coincide,
    timer_es_realtime, timer_especificacion, validar_workloop_ctl, wl_debounce_stale,
};
use super::runtime_ffi::{
    Cerrojo, Ctx, D_EEXIST, D_EFAULT, D_EINPROGRESS, D_EINTR, D_EINVAL, D_ENOENT, D_ENOMEM, D_ESRCH,
    D_ESTALE, __errno_location, ctx_arg, err_darwin, escribir_invitado, escribir_u64, fd_hi, getpid,
    leer_invitado, leer_u64, logf_, mach_trace, reg_bsd, trace_all, wl_trace_on,
};

// Constantes Linux x86_64 verificadas mediante `_Static_assert` en Colab.
const EPOLL_CLOEXEC: c_int = 0x80000;
const EPOLL_CTL_ADD: c_int = 1;
const EPOLL_CTL_DEL: c_int = 2;
const EPOLL_CTL_MOD: c_int = 3;
const EPOLLIN: u32 = 0x0000_0001;
const EPOLLOUT: u32 = 0x0000_0004;
const EPOLLERR: u32 = 0x0000_0008;
const EPOLLHUP: u32 = 0x0000_0010;
const EPOLLRDHUP: u32 = 0x0000_2000;
const EPOLLET: u32 = 0x8000_0000;

const EFD_NONBLOCK: c_int = 0x800;
const EFD_CLOEXEC: c_int = 0x80000;
const TFD_NONBLOCK: c_int = 0x800;
const TFD_CLOEXEC: c_int = 0x80000;
const TFD_TIMER_ABSTIME: c_int = 1;
const CLOCK_REALTIME: c_int = 0;
const CLOCK_MONOTONIC: c_int = 1;
const FIONREAD: c_ulong = 0x541b;
const POLLIN: i16 = 0x0001;

const P_PID: c_uint = 1;
const WNOHANG: c_int = 1;
const WEXITED: c_int = 4;
const WNOWAIT: c_int = 0x0100_0000;

const SA_RESTART: usize = 0x1000_0000;
const SA_ONSTACK: usize = 0x0800_0000;
const SA_RESTORER: usize = 0x0400_0000;

const SYS_POLL: c_long = 7;
const SYS_RT_SIGACTION: c_long = 13;
const SYS_GETTID: c_long = 186;
const SYS_PIDFD_OPEN: c_long = 434;

const LINUX_EPERM: c_int = 1;
const LINUX_ENOENT: c_int = 2;
const LINUX_EINTR: c_int = 4;
const LINUX_EEXIST: c_int = 17;

// Códigos de `mach_msg` (`tahoe.h`)
const MACH_RCV_INVALID_NAME: c_long = 0x1000_4002;
const MACH_RCV_TIMED_OUT: c_long = 0x1000_4003;
const MACH_RCV_TOO_LARGE: c_long = 0x1000_4004;
const MACH_RCV_PORT_DIED: c_long = 0x1000_4009;

/// Espejo exacto de `struct epoll_event` en Linux x86_64 (`__attribute__((__packed__))`, 12 bytes).
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct EpollEvent {
    events: u32,
    data: u64,
}

/// Espejo de `struct itimerspec` de Linux x86_64 (32 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
struct Itimerspec {
    it_interval: Timespec,
    it_value: Timespec,
}

/// Espejo de `struct pollfd` (8 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

/// Cabecera de `siginfo_t` de Linux x86_64 (128 bytes) para `waitid(P_PID, ...)`.
#[repr(C)]
#[derive(Clone, Copy)]
struct SiginfoWaitid {
    si_signo: i32,
    si_errno: i32,
    si_code: i32,
    _pad: i32,
    si_pid: i32,
    si_uid: u32,
    si_status: i32,
    _rest: [u8; 100],
}

/// Layout de `kernel_sigaction` para `SYS_rt_sigaction` en Linux x86_64.
#[repr(C)]
struct KernelSigaction {
    h: *const c_void,
    flags: usize,
    restorer: *const c_void,
    mask: u64,
}

const _: () = {
    assert!(mem::size_of::<EpollEvent>() == 12);
    assert!(mem::offset_of!(EpollEvent, data) == 4);
    assert!(mem::size_of::<Itimerspec>() == 32);
    assert!(mem::size_of::<SiginfoWaitid>() == 128);
    assert!(mem::offset_of!(SiginfoWaitid, si_code) == 8);
    assert!(mem::offset_of!(SiginfoWaitid, si_pid) == 16);
    assert!(mem::offset_of!(SiginfoWaitid, si_status) == 24);
};

extern "C" {
    fn wq_request_workloop(kqid: u64, req72: *const c_void);
    fn wq_cancel_workloop(kqid: u64);
    fn wq_note_workloop(kqid: u64);
    fn wq_arm_workloop(kqid: u64);

    fn tahoe_selector_get() -> c_char;
    fn tahoe_selector_set(v: c_char);
    fn tahoe_restorer_addr() -> *mut c_void;

    fn port_eventfd(name: u32) -> c_int;
    fn port_exists(name: u32) -> c_int;
    fn port_drain_idle(name: u32) -> c_int;
    fn port_receive(
        name: u32,
        timeout_ms: c_int,
        out: *mut *mut u8,
        size: *mut u32,
        sender: *mut u32,
        limit: u32,
        large: c_int,
    ) -> c_int;
    fn mach_rx_message(
        rcv_name: u32,
        timeout_ms: c_int,
        options: u64,
        buf: u64,
        cap: u32,
        total: *mut u32,
    ) -> c_long;
    fn execwatch_add(target: i32) -> u32;
    fn execwatch_del(port: u32);
    fn vfswatch_add() -> u32;

    fn epoll_create1(flags: c_int) -> c_int;
    fn epoll_ctl(epfd: c_int, op: c_int, fd: c_int, event: *mut EpollEvent) -> c_int;
    fn epoll_wait(epfd: c_int, events: *mut EpollEvent, maxevents: c_int, timeout: c_int) -> c_int;
    fn eventfd(initval: c_uint, flags: c_int) -> c_int;
    fn timerfd_create(clockid: c_int, flags: c_int) -> c_int;
    fn timerfd_settime(
        fd: c_int,
        flags: c_int,
        new_value: *const Itimerspec,
        old_value: *mut Itimerspec,
    ) -> c_int;
    fn waitid(idtype: c_uint, id: c_uint, infop: *mut SiginfoWaitid, options: c_int) -> c_int;
    fn ioctl(fd: c_int, req: c_ulong, ...) -> c_int;
    fn read(fd: c_int, buf: *mut u8, n: usize) -> isize;
    fn write(fd: c_int, buf: *const u8, n: usize) -> isize;
    fn close(fd: c_int) -> c_int;
    fn calloc(nmemb: usize, size: usize) -> *mut c_void;
    fn realloc(p: *mut c_void, size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    fn syscall(n: c_long, ...) -> c_long;
}

fn errno_linux() -> c_int {
    // SAFETY: `__errno_location` devuelve un puntero válido al errno del hilo actual.
    unsafe { *__errno_location() }
}

// ---- Señales (`EVFILT_SIGNAL`): eventfd por knote, alimentado desde el manejador del anfitrión ----

const SIG_MAX_FDS: usize = 16;

// Matriz de descriptores leída sin candado desde el manejador de señales (`sig_forward`).
static SIG_FDS: [[AtomicI32; SIG_MAX_FDS]; 65] = [const { [const { AtomicI32::new(0) }; SIG_MAX_FDS] }; 65];
static SIG_INSTALLED: Cerrojo<[bool; 65]> = Cerrojo::nuevo([false; 65]);

/// Reenvía una señal de Linux a los eventfds activos de `EVFILT_SIGNAL` (seguro en manejadores
/// asíncronos de señal; sin bloqueos). Llamado tanto desde `sig_forward` como desde el colector
/// de señales de `proc_ffi` para evitar pisarse en `rt_sigaction`.
#[no_mangle]
pub extern "C" fn kq_signal_notify(sig: c_int) {
    if (0..65).contains(&sig) {
        let one = 1u64.to_ne_bytes();
        for slot in &SIG_FDS[sig as usize] {
            let f = slot.load(Ordering::Relaxed);
            if f > 0 {
                // SAFETY: `write` es async-signal-safe y `one` tiene 8 bytes válidos.
                let _ = unsafe { write(f, one.as_ptr(), 8) };
            }
        }
    }
}

/// Manejador de señales de Linux para `EVFILT_SIGNAL`.
///
/// Puede ejecutarse mientras corre código de macOS (con el filtro SUD activo): habilita
/// temporalmente las syscalls del anfitrión y restaura `errno` y el selector antes de volver
/// por `tahoe_restorer`.
extern "C" fn sig_forward(sig: c_int) {
    // SAFETY: `tahoe_selector_get`/`set` manipulan el byte TLS del hilo actual.
    let prev = unsafe { tahoe_selector_get() };
    unsafe { tahoe_selector_set(0) };
    // SAFETY: `__errno_location` es válido por hilo y seguro en manejador de señales.
    let err_ptr = unsafe { __errno_location() };
    let saved_errno = unsafe { *err_ptr };
    kq_signal_notify(sig);
    // SAFETY: restauramos el `errno` original y el selector SUD antes de volver al invitado.
    unsafe {
        *err_ptr = saved_errno;
        tahoe_selector_set(prev);
    }
}

extern "C" {
    fn emu_signal_has_guest_handler(linux_sig: c_int) -> c_int;
}

fn signal_source(ls: c_int) -> c_int {
    // SAFETY: `eventfd` y `fd_hi` no dereferencian punteros.
    let fd = unsafe { fd_hi(eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC)) };
    if fd < 0 {
        return -1;
    }
    let mut inst = SIG_INSTALLED.bloquear();
    let mut ok = false;
    for slot in &SIG_FDS[ls as usize] {
        if slot.load(Ordering::Relaxed) <= 0 {
            slot.store(fd, Ordering::Release);
            ok = true;
            break;
        }
    }
    // Si el invitado ya instaló un manejador con `sigaction`, ese colector ya llama a
    // `kq_signal_notify(ls)`: no sobrescribir `rt_sigaction`.
    let already_guest = unsafe { emu_signal_has_guest_handler(ls) } != 0;
    if ok && !inst[ls as usize] && !already_guest {
        inst[ls as usize] = true;
        // SAFETY: `tahoe_restorer_addr` devuelve la dirección estática de `tahoe_restorer`,
        // y `ks` es una estructura `KernelSigaction` válida para `SYS_rt_sigaction` (sigset de 8 B).
        unsafe {
            let ks = KernelSigaction {
                h: sig_forward as *const c_void,
                flags: SA_RESTART | SA_ONSTACK | SA_RESTORER,
                restorer: tahoe_restorer_addr(),
                mask: !0u64,
            };
            syscall(SYS_RT_SIGACTION, ls as c_long, &ks as *const KernelSigaction, ptr::null::<c_void>(), 8usize);
        }
    }
    drop(inst);
    if !ok {
        // SAFETY: `fd` fue creado arriba y no quedó registrado en `SIG_FDS`.
        unsafe { close(fd) };
        return -1;
    }
    fd
}

fn signal_release(fd: c_int) {
    let _inst = SIG_INSTALLED.bloquear();
    for fila in &SIG_FDS {
        for slot in fila {
            if slot.load(Ordering::Relaxed) == fd {
                slot.store(0, Ordering::Release);
            }
        }
    }
    drop(_inst);
    // SAFETY: `fd` es propiedad exclusiva del knote que se elimina.
    unsafe { close(fd) };
}

// ---- Almacén dinámico `no_std` de ranuras para knotes y esperas síncronas ----

struct Pool<T> {
    ptr: *mut Option<T>,
    len: usize,
    cap: usize,
}

// SAFETY: `Pool<T>` posee exclusivamente su búfer en el heap y solo se accede bajo `Cerrojo`.
unsafe impl<T: Send> Send for Pool<T> {}

impl<T> Pool<T> {
    const fn vacio() -> Self {
        Self { ptr: ptr::null_mut(), len: 0, cap: 0 }
    }

    fn as_slice(&self) -> &[Option<T>] {
        if self.len == 0 {
            &[]
        } else {
            // SAFETY: `self.ptr` tiene al menos `self.len` elementos `Option<T>` inicializados.
            unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
        }
    }

    fn as_mut_slice(&mut self) -> &mut [Option<T>] {
        if self.len == 0 {
            &mut []
        } else {
            // SAFETY: acceso exclusivo `&mut self` sobre `self.len` elementos inicializados.
            unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) }
        }
    }

    fn insertar(&mut self, val: T) -> Option<usize> {
        for (i, slot) in self.as_mut_slice().iter_mut().enumerate() {
            if slot.is_none() {
                *slot = Some(val);
                return Some(i);
            }
        }
        if self.len == self.cap {
            let new_cap = if self.cap == 0 { 64 } else { self.cap.checked_mul(2)? };
            let bytes = new_cap.checked_mul(mem::size_of::<Option<T>>())?;
            // SAFETY: `self.ptr` es nulo o proviene de `calloc`/`realloc`; `bytes > 0`.
            let np = if self.ptr.is_null() {
                unsafe { calloc(new_cap, mem::size_of::<Option<T>>()) }
            } else {
                unsafe { realloc(self.ptr.cast(), bytes) }
            }
            .cast::<Option<T>>();
            if np.is_null() {
                return None;
            }
            self.ptr = np;
            self.cap = new_cap;
        }
        let idx = self.len;
        // SAFETY: `idx < self.cap`, escribimos un `Option<T>` inicializado antes de incrementar `len`.
        unsafe { ptr::write(self.ptr.add(idx), Some(val)) };
        self.len += 1;
        Some(idx)
    }
}

// ---- Knotes ----

#[derive(Clone, Copy)]
struct Knote {
    k: Kev,
    kq: c_int,
    fd: c_int,
    enabled: bool,
    owns_fd: bool,
    deferdel: bool,
    fake_fd: c_int,
    tclock: c_int,
    xfd: c_int,
    xport: u32,
}

static KQ_LOCK: Cerrojo<Pool<Knote>> = Cerrojo::nuevo(Pool::vacio());
static WORKQ_KQ: AtomicI32 = AtomicI32::new(-1);

fn knote_want(n: &Knote) -> u32 {
    match n.k.filter {
        EVFILT_WRITE => EPOLLOUT,
        EVFILT_READ => EPOLLIN | EPOLLRDHUP,
        EVFILT_WORKLOOP => 0,
        _ => EPOLLIN,
    }
}

fn find_knote(pool: &Pool<Knote>, kq: c_int, ident: u64, filter: i16, flags: u16, udata: u64) -> Option<usize> {
    for (i, slot) in pool.as_slice().iter().enumerate() {
        if let Some(n) = slot {
            if knote_coincide(n.kq, n.k.ident, n.k.filter, n.k.udata, kq, ident, filter, flags, udata) {
                return Some(i);
            }
        }
    }
    None
}

fn sync_fd(pool: &Pool<Knote>, kq: c_int, fd: c_int) {
    if kq < 0 || fd < 0 {
        return;
    }
    let mut ev = 0u32;
    let mut any = false;
    let mut all_clear = true;
    for slot in pool.as_slice() {
        let Some(n) = slot else { continue };
        if n.kq != kq || n.fd != fd || !n.enabled {
            continue;
        }
        let w = knote_want(n);
        if w == 0 {
            continue;
        }
        ev |= w;
        any = true;
        if !((n.k.filter == EVFILT_READ || n.k.filter == EVFILT_WRITE) && (n.k.flags & EV_CLEAR) != 0) {
            all_clear = false;
        }
    }
    if !any {
        // SAFETY: `EPOLL_CTL_DEL` acepta puntero de evento nulo en Linux >= 2.6.9.
        unsafe { epoll_ctl(kq, EPOLL_CTL_DEL, fd, ptr::null_mut()) };
        return;
    }
    let mut e = EpollEvent {
        events: ev | if all_clear { EPOLLET } else { 0 },
        data: (fd as u32) as u64,
    };
    // SAFETY: `e` es un `EpollEvent` válido y alineado a 1 (`repr(C, packed)`).
    if unsafe { epoll_ctl(kq, EPOLL_CTL_MOD, fd, &mut e) } != 0 && errno_linux() == LINUX_ENOENT {
        // SAFETY: `e` sigue siendo válido para `EPOLL_CTL_ADD`.
        unsafe { epoll_ctl(kq, EPOLL_CTL_ADD, fd, &mut e) };
    }
}

fn drop_knote(pool: &mut Pool<Knote>, idx: usize) {
    let Some(dead) = pool.as_mut_slice()[idx].take() else {
        return;
    };
    if dead.fake_fd > 0 {
        // SAFETY: `dead.fake_fd` pertenece exclusivamente a este knote.
        unsafe {
            epoll_ctl(dead.kq, EPOLL_CTL_DEL, dead.fake_fd, ptr::null_mut());
            close(dead.fake_fd);
        }
    }
    if dead.xport != 0 {
        // SAFETY: `dead.xport` fue registrado con `execwatch_add`/`vfswatch_add`.
        unsafe { execwatch_del(dead.xport) };
        if dead.xfd > 0 {
            // SAFETY: `dead.xfd` es un pidfd propiedad de este knote.
            unsafe { close(dead.xfd) };
        }
    }
    if dead.fd >= 0 {
        if dead.owns_fd {
            // SAFETY: `dead.fd` pertenece exclusivamente a este knote.
            unsafe { epoll_ctl(dead.kq, EPOLL_CTL_DEL, dead.fd, ptr::null_mut()) };
            if dead.k.filter == EVFILT_SIGNAL {
                signal_release(dead.fd);
            } else {
                // SAFETY: `dead.fd` es un timerfd/eventfd/pidfd/epoll propio.
                unsafe { close(dead.fd) };
            }
        } else {
            sync_fd(pool, dead.kq, dead.fd);
        }
    }
}

fn knote_set_enabled(pool: &mut Pool<Knote>, idx: usize, en: bool) {
    let (was, filter, ident, kq, old_fd) = {
        let Some(n) = pool.as_slice()[idx] else { return };
        (n.enabled, n.k.filter, n.k.ident, n.kq, n.fd)
    };
    if was == en {
        return;
    }
    if let Some(n) = pool.as_mut_slice()[idx].as_mut() {
        n.enabled = en;
    }
    if en && filter == EVFILT_MACHPORT {
        // SAFETY: `port_eventfd` consulta el socket de aviso actual del puerto.
        let pfd = unsafe { port_eventfd(ident as u32) };
        if pfd >= 0 && pfd != old_fd {
            if let Some(n) = pool.as_mut_slice()[idx].as_mut() {
                n.fd = pfd;
            }
            sync_fd(pool, kq, old_fd);
        }
    }
    let cur_fd = pool.as_slice()[idx].map_or(-1, |n| n.fd);
    sync_fd(pool, kq, cur_fd);
}

fn proc_exec_pending(xport: u32) -> bool {
    let mut m: *mut u8 = ptr::null_mut();
    let mut sz = 0u32;
    let mut snd = [0u32; 5];
    // SAFETY: `port_receive` escribe un búfer asignado con `malloc` en `m` cuando devuelve 0.
    if unsafe { port_receive(xport, 0, &mut m, &mut sz, snd.as_mut_ptr(), 0, 0) } != 0 {
        return false;
    }
    // SAFETY: `m` proviene de `port_receive` (`malloc`) y se libera una sola vez.
    unsafe { free(m.cast()) };
    true
}

fn proc_exited(xfd: c_int) -> bool {
    let mut pf = PollFd { fd: xfd, events: POLLIN, revents: 0 };
    // SAFETY: `SYS_poll` lee y actualiza `pf` (1 descriptor, plazo 0 ms).
    unsafe { syscall(SYS_POLL, &mut pf as *mut PollFd, 1usize, 0i32) == 1 }
}

fn timer_arm(fd: c_int, k: &Kev) {
    let mut junk = [0u8; 8];
    // SAFETY: `fd` es un timerfd no bloqueante y `junk` tiene 8 bytes escribibles.
    while unsafe { read(fd, junk.as_mut_ptr(), 8) } == 8 {}
    let (sec, nsec, abs, periodico) = timer_especificacion(k.fflags, k.flags, k.data);
    let tv = Timespec { tv_sec: sec, tv_nsec: nsec };
    let it = Itimerspec {
        it_interval: if periodico { tv } else { Timespec { tv_sec: 0, tv_nsec: 0 } },
        it_value: tv,
    };
    // SAFETY: `fd` es un timerfd válido y `it` es un `Itimerspec` válido.
    unsafe {
        timerfd_settime(
            fd,
            if abs { TFD_TIMER_ABSTIME } else { 0 },
            &it,
            ptr::null_mut(),
        );
    }
}

fn workq_kq_get() -> c_int {
    let cur = WORKQ_KQ.load(Ordering::Acquire);
    if cur >= 0 {
        return cur;
    }
    // SAFETY: crea un epoll con `EPOLL_CLOEXEC` en la banda alta `fd_hi`.
    let fd = unsafe { fd_hi(epoll_create1(EPOLL_CLOEXEC)) };
    if fd < 0 {
        return -1;
    }
    match WORKQ_KQ.compare_exchange(-1, fd, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => fd,
        Err(prev) => {
            // SAFETY: otro hilo ganó la carrera; cerramos el descriptor sobrante.
            unsafe { close(fd) };
            prev
        }
    }
}

fn kq_for(guest: c_int) -> c_int {
    if guest != -1 { guest } else { workq_kq_get() }
}

// ---- `EVFILT_WORKLOOP`: espera síncrona (`dispatch_sync`) ----

#[derive(Clone, Copy)]
struct Wlsync {
    kq: c_int,
    ident: u64,
    sfflags: u32,
    waiting: u32,
    dead: bool,
}

static WLS_LOCK: Cerrojo<Pool<Wlsync>> = Cerrojo::nuevo(Pool::vacio());
static WLS_CV: AtomicU32 = AtomicU32::new(0);

fn wl_debounce(c: &mut Kev) -> c_long {
    if c.ext[1] == 0 {
        return 0;
    }
    let Ok(v) = leer_u64(c.ext[1]) else {
        return D_EFAULT;
    };
    let want = c.ext[3];
    c.ext[3] = v;
    if wl_debounce_stale(v, c.ext[2], want) { D_ESTALE } else { 0 }
}

fn wl_sync_change(kq: c_int, c: &mut Kev) -> c_long {
    let mut pool = WLS_LOCK.bloquear();
    let found = pool
        .as_slice()
        .iter()
        .position(|s| matches!(s, Some(w) if w.kq == kq && w.ident == c.ident && !w.dead));
    let e = wl_debounce(c);
    if e == D_ESTALE && (c.fflags & NOTE_WL_IGNORE_ESTALE) != 0 {
        return 0;
    }
    if e != 0 {
        return e;
    }
    if (c.flags & EV_DELETE) != 0 {
        let Some(idx) = found else {
            return D_ENOENT;
        };
        let mut wake = false;
        if let Some(w) = pool.as_mut_slice()[idx].as_mut() {
            w.dead = true;
            w.sfflags |= NOTE_WL_SYNC_WAKE;
            wake = true;
            if w.waiting == 0 {
                pool.as_mut_slice()[idx] = None;
            }
        }
        if wake {
            avisar(&WLS_CV);
        }
        return 0;
    }
    let idx = if let Some(i) = found {
        if let Some(w) = pool.as_mut_slice()[i].as_mut() {
            w.sfflags = (w.sfflags & !NOTE_WL_UPDATES_MASK) | c.fflags;
        }
        i
    } else {
        let Some(i) = pool.insertar(Wlsync {
            kq,
            ident: c.ident,
            sfflags: c.fflags,
            waiting: 0,
            dead: false,
        }) else {
            return D_ENOMEM;
        };
        i
    };
    if (c.fflags & NOTE_WL_SYNC_WAKE) != 0 {
        avisar(&WLS_CV);
    }
    if (c.fflags & NOTE_WL_COMMANDS_MASK) == NOTE_WL_SYNC_WAIT {
        if let Some(w) = pool.as_mut_slice()[idx].as_mut() {
            w.waiting += 1;
        }
        loop {
            let listo = match pool.as_slice()[idx] {
                Some(w) => (w.sfflags & NOTE_WL_SYNC_WAKE) != 0 || w.dead,
                None => true,
            };
            if listo {
                break;
            }
            pool.esperar(&WLS_CV);
        }
        let borrar = if let Some(w) = pool.as_mut_slice()[idx].as_mut() {
            w.waiting = w.waiting.saturating_sub(1);
            w.dead && w.waiting == 0
        } else {
            false
        };
        if borrar {
            pool.as_mut_slice()[idx] = None;
        }
    }
    0
}

// ---- Aplicación de cambios sobre `KQ_LOCK` ----

fn apply(pool: &mut Pool<Knote>, kq: c_int, c: &mut Kev) -> c_long {
    // SAFETY: `trace_all` es una bandera global de solo lectura tras el arranque.
    let tr = unsafe { trace_all != 0 } || mach_trace();
    if tr && c.filter == EVFILT_MACHPORT {
        // SAFETY: formato literal con tipos exactos.
        unsafe {
            logf_(
                c"    kevent: <%d> cambio MACHPORT 0x%lx flags=0x%x fflags=0x%x kq=%d\n".as_ptr(),
                getpid(),
                c.ident as c_ulong,
                c.flags as c_uint,
                c.fflags,
                kq,
            );
        }
    }
    if tr && c.filter == EVFILT_TIMER {
        // SAFETY: formato literal con tipos exactos.
        unsafe {
            logf_(
                c"    kevent: <%d> cambio TIMER 0x%lx flags=0x%x fflags=0x%x data=%ld kq=%d\n".as_ptr(),
                getpid(),
                c.ident as c_ulong,
                c.flags as c_uint,
                c.fflags,
                c.data as c_long,
                kq,
            );
        }
    }

    let found = find_knote(pool, kq, c.ident, c.filter, c.flags, c.udata);
    if c.filter == EVFILT_WORKLOOP && (c.fflags & NOTE_WL_THREAD_REQUEST) != 0 && (c.flags & EV_DELETE) != 0 {
        let mut cc = *c;
        let de = wl_debounce(&mut cc);
        if de != 0 {
            if de == D_ESTALE && (c.fflags & NOTE_WL_IGNORE_ESTALE) != 0 {
                return 0;
            }
            c.ext[3] = cc.ext[3];
            return de;
        }
        // SAFETY: cancela la petición de hilo del workloop en `proc_ffi.rs`.
        unsafe { wq_cancel_workloop(c.ident) };
        if let Some(i) = found {
            drop_knote(pool, i);
        }
        return 0;
    }

    if (c.flags & EV_DELETE) != 0 {
        let Some(idx) = found else {
            return D_ENOENT;
        };
        let defer = pool.as_slice()[idx]
            .is_some_and(|n| (c.flags & EV_ENABLE) == 0 && (n.k.flags & EV_DISPATCH2) == EV_DISPATCH2 && !n.enabled);
        if defer {
            if let Some(n) = pool.as_mut_slice()[idx].as_mut() {
                n.deferdel = true;
            }
            return D_EINPROGRESS;
        }
        drop_knote(pool, idx);
        return 0;
    }

    let idx = if let Some(idx) = found {
        let is_defer = pool.as_slice()[idx].is_some_and(|n| n.deferdel);
        if is_defer {
            let fake = pool.as_slice()[idx].map_or(0, |n| n.fake_fd);
            if (c.flags & EV_ENABLE) != 0 && fake <= 0 {
                // SAFETY: `eventfd` y `epoll_ctl` sobre descriptor recién creado.
                let ffd = unsafe { fd_hi(eventfd(1, EFD_NONBLOCK | EFD_CLOEXEC)) };
                if let Some(n) = pool.as_mut_slice()[idx].as_mut() {
                    n.fake_fd = ffd;
                }
                if ffd > 0 {
                    let mut e = EpollEvent { events: EPOLLIN, data: (ffd as u32) as u64 };
                    // SAFETY: `e` es un `EpollEvent` válido.
                    unsafe { epoll_ctl(kq, EPOLL_CTL_ADD, ffd, &mut e) };
                }
            }
            return 0;
        }

        if tr && c.filter == EVFILT_MACHPORT {
            let en_antes = pool.as_slice()[idx].map_or(0, |n| c_int::from(n.enabled));
            // SAFETY: formato literal con tipos coincidentes.
            unsafe {
                logf_(
                    c"    kevent: actualiza MACHPORT 0x%lx flags=0x%x fflags=0x%x (activo antes=%d)\n".as_ptr(),
                    c.ident as c_ulong,
                    c.flags as c_uint,
                    c.fflags,
                    en_antes,
                );
            }
        }
        if let Some(n) = pool.as_mut_slice()[idx].as_mut() {
            n.k.udata = c.udata;
        }
        if (c.flags & EV_ADD) != 0 {
            let mut old_timer_fd: Option<c_int> = None;
            let mut cur_timer_fd: Option<c_int> = None;
            if let Some(n) = pool.as_mut_slice()[idx].as_mut() {
                let keep = n.k.flags & EV_EOF;
                if c.filter != EVFILT_USER {
                    n.k.fflags = c.fflags;
                }
                n.k.data = c.data;
                n.k.qos = c.qos;
                n.k.ext = c.ext;
                n.k.flags = (c.flags & !(EV_ADD | EV_DELETE | EV_RECEIPT)) | keep;
                if c.filter == EVFILT_TIMER && n.fd >= 0 {
                    let want_clk = if timer_es_realtime(c.fflags) { CLOCK_REALTIME } else { CLOCK_MONOTONIC };
                    if want_clk != n.tclock {
                        // SAFETY: crea un nuevo `timerfd` en el nuevo reloj.
                        let nf = unsafe { fd_hi(timerfd_create(want_clk, TFD_NONBLOCK | TFD_CLOEXEC)) };
                        if nf >= 0 {
                            old_timer_fd = Some(n.fd);
                            n.fd = nf;
                            n.tclock = want_clk;
                        }
                    }
                    cur_timer_fd = Some(n.fd);
                }
            }
            if let Some(old) = old_timer_fd {
                sync_fd(pool, kq, old);
                // SAFETY: `old` era el `timerfd` anterior propiedad exclusiva del knote.
                unsafe { close(old) };
            }
            if let Some(tfd) = cur_timer_fd {
                timer_arm(tfd, c);
            }
            if (c.flags & EV_DISABLE) == 0 {
                knote_set_enabled(pool, idx, true);
            }
        }
        if c.filter == EVFILT_WORKLOOP && (c.fflags & NOTE_WL_THREAD_REQUEST) != 0 && (c.flags & EV_DELETE) == 0 {
            let mut cc = *c;
            let de = wl_debounce(&mut cc);
            if de != 0 {
                if de == D_ESTALE && (c.fflags & NOTE_WL_IGNORE_ESTALE) != 0 {
                    return 0;
                }
                c.ext[3] = cc.ext[3];
                return de;
            }
            let mut r = [0u8; 72];
            kev_out(2, c, &mut r);
            // SAFETY: `r` contiene los 72 bytes de `kevent_qos_s` para `wq_request_workloop`.
            unsafe { wq_request_workloop(c.ident, r.as_ptr().cast()) };
        }
        idx
    } else {
        if (c.flags & EV_ADD) == 0 {
            return D_ENOENT;
        }
        let kn = Knote {
            k: *c,
            kq,
            fd: -1,
            enabled: true,
            owns_fd: false,
            deferdel: false,
            fake_fd: 0,
            tclock: 0,
            xfd: 0,
            xport: 0,
        };
        let Some(idx) = pool.insertar(kn) else {
            return D_ENOMEM;
        };
        match c.filter {
            EVFILT_READ | EVFILT_WRITE => {
                let fd = c.ident as c_int;
                let mut probe = EpollEvent { events: EPOLLIN, data: (fd as u32) as u64 };
                // SAFETY: prueba si el descriptor `fd` es admitido por `epoll`.
                let pr = unsafe { epoll_ctl(kq, EPOLL_CTL_ADD, fd, &mut probe) };
                if pr != 0 && errno_linux() == LINUX_EPERM {
                    // Archivo normal o directorio: `epoll` no los admite; un `eventfd(1)` los marca siempre listos.
                    // SAFETY: `eventfd` y `fd_hi` no dereferencian punteros.
                    let efd = unsafe { fd_hi(eventfd(1, EFD_NONBLOCK | EFD_CLOEXEC)) };
                    if let Some(n) = pool.as_mut_slice()[idx].as_mut() {
                        n.fd = efd;
                        n.owns_fd = true;
                    }
                } else if pr != 0 && errno_linux() != LINUX_EEXIST {
                    let e = c_long::from(a_darwin(errno_linux()));
                    drop_knote(pool, idx);
                    return e;
                } else if let Some(n) = pool.as_mut_slice()[idx].as_mut() {
                    n.fd = fd;
                }
            }
            EVFILT_TIMER => {
                let clk = if timer_es_realtime(c.fflags) { CLOCK_REALTIME } else { CLOCK_MONOTONIC };
                // SAFETY: crea un `timerfd` propio para este knote.
                let tfd = unsafe { fd_hi(timerfd_create(clk, TFD_NONBLOCK | TFD_CLOEXEC)) };
                if let Some(n) = pool.as_mut_slice()[idx].as_mut() {
                    n.fd = tfd;
                    n.tclock = clk;
                    n.owns_fd = true;
                }
                if tfd >= 0 {
                    timer_arm(tfd, c);
                }
            }
            EVFILT_USER => {
                // SAFETY: crea un `eventfd` propio para el estado pegajoso de `EVFILT_USER`.
                let efd = unsafe { fd_hi(eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC)) };
                if let Some(n) = pool.as_mut_slice()[idx].as_mut() {
                    n.fd = efd;
                    n.owns_fd = true;
                    n.k.fflags &= NOTE_FFLAGSMASK;
                }
            }
            EVFILT_PROC => {
                // SAFETY: `SYS_pidfd_open(pid, 0)` no recibe punteros.
                let pfd = unsafe { fd_hi(syscall(SYS_PIDFD_OPEN, c.ident as c_int, 0i32) as c_int) };
                if pfd < 0 {
                    let e = c_long::from(a_darwin(errno_linux()));
                    drop_knote(pool, idx);
                    return if e == D_ENOENT { D_ESRCH } else { e };
                }
                if let Some(n) = pool.as_mut_slice()[idx].as_mut() {
                    n.fd = pfd;
                    n.owns_fd = true;
                }
                if (c.fflags & NOTE_EXEC) != 0 {
                    // SAFETY: registra vigilancia de `exec` y compone un `epoll` interno con `pfd` y el socket del puerto.
                    let xp = unsafe { execwatch_add(c.ident as i32) };
                    let sock = if xp != 0 { unsafe { port_eventfd(xp) } } else { -1 };
                    let ep = if sock >= 0 {
                        unsafe { fd_hi(epoll_create1(EPOLL_CLOEXEC)) }
                    } else {
                        -1
                    };
                    if ep >= 0 {
                        let mut e1 = EpollEvent { events: EPOLLIN, data: 0 };
                        let mut e2 = EpollEvent { events: EPOLLIN, data: 1 };
                        // SAFETY: `ep`, `pfd` y `sock` son descriptores válidos y `e1`/`e2` están inicializados.
                        unsafe {
                            epoll_ctl(ep, EPOLL_CTL_ADD, pfd, &mut e1);
                            epoll_ctl(ep, EPOLL_CTL_ADD, sock, &mut e2);
                        }
                        if let Some(n) = pool.as_mut_slice()[idx].as_mut() {
                            n.xfd = pfd;
                            n.fd = ep;
                            n.xport = xp;
                        }
                    } else if xp != 0 {
                        // SAFETY: libera el vigilante que no pudo conectarse al `epoll`.
                        unsafe { execwatch_del(xp) };
                    }
                }
            }
            EVFILT_FS => {
                // SAFETY: obtiene un puerto vigilante de eventos VFS.
                let xp = unsafe { vfswatch_add() };
                let sock = if xp != 0 { unsafe { port_eventfd(xp) } } else { -1 };
                if sock < 0 {
                    if xp != 0 {
                        // SAFETY: libera el puerto vigilante recién creado.
                        unsafe { execwatch_del(xp) };
                    }
                    drop_knote(pool, idx);
                    return D_ENOMEM;
                }
                if let Some(n) = pool.as_mut_slice()[idx].as_mut() {
                    n.fd = sock;
                    n.xport = xp;
                    n.xfd = -1;
                }
            }
            EVFILT_SIGNAL => {
                let ls = darwin_a_linux_senal_k(c.ident as i32);
                if ls <= 0 || ls >= 65 {
                    drop_knote(pool, idx);
                    return D_EINVAL;
                }
                let sfd = signal_source(ls);
                if let Some(n) = pool.as_mut_slice()[idx].as_mut() {
                    n.fd = sfd;
                    n.owns_fd = sfd >= 0;
                }
            }
            EVFILT_MACHPORT => {
                // SAFETY: consulta el descriptor de aviso del puerto Mach.
                let pfd = unsafe { port_eventfd(c.ident as u32) };
                if pfd < 0 {
                    // SAFETY: formato literal con `c_ulong`.
                    unsafe {
                        logf_(
                            c"    kevent: EVFILT_MACHPORT 0x%lx: puerto desconocido o de otro proceso\n".as_ptr(),
                            c.ident as c_ulong,
                        );
                    }
                    drop_knote(pool, idx);
                    // SAFETY: `port_exists` solo consulta la tabla compartida.
                    return if unsafe { port_exists(c.ident as u32) != 0 } {
                        D_ENOMEM
                    } else {
                        D_ENOENT
                    };
                }
                if let Some(n) = pool.as_mut_slice()[idx].as_mut() {
                    n.fd = pfd;
                }
                if tr {
                    // SAFETY: formato literal con tipos exactos.
                    unsafe {
                        logf_(
                            c"    kevent: EVFILT_MACHPORT puerto=0x%lx flags=0x%x fflags=0x%x udata=0x%lx kq=%d\n".as_ptr(),
                            c.ident as c_ulong,
                            c.flags as c_uint,
                            c.fflags,
                            c.udata as c_ulong,
                            kq,
                        );
                    }
                }
            }
            EVFILT_WORKLOOP => {
                if (c.fflags & NOTE_WL_THREAD_REQUEST) != 0 {
                    let mut cc = *c;
                    let de = wl_debounce(&mut cc);
                    if de != 0 {
                        drop_knote(pool, idx);
                        if de == D_ESTALE && (c.fflags & NOTE_WL_IGNORE_ESTALE) != 0 {
                            return 0;
                        }
                        c.ext[3] = cc.ext[3];
                        return de;
                    }
                    let mut r = [0u8; 72];
                    kev_out(2, c, &mut r);
                    // SAFETY: `r` contiene el evento `kevent_qos_s` de 72 bytes.
                    unsafe { wq_request_workloop(c.ident, r.as_ptr().cast()) };
                }
            }
            _ => {
                // SAFETY: formato literal con tipos exactos.
                unsafe {
                    logf_(
                        c"    kevent: filtro %d (ident=0x%lx flags=0x%x fflags=0x%x data=%ld ext=%lx,%lx,%lx,%lx) registrado sin efecto\n".as_ptr(),
                        c.filter as c_int,
                        c.ident as c_ulong,
                        c.flags as c_uint,
                        c.fflags,
                        c.data as c_long,
                        c.ext[0] as c_ulong,
                        c.ext[1] as c_ulong,
                        c.ext[2] as c_ulong,
                        c.ext[3] as c_ulong,
                    );
                }
            }
        }
        if (c.flags & EV_DISABLE) != 0 {
            if let Some(n) = pool.as_mut_slice()[idx].as_mut() {
                n.enabled = false;
            }
        }
        let nfd = pool.as_slice()[idx].map_or(-1, |n| n.fd);
        sync_fd(pool, kq, nfd);
        idx
    };

    if (c.flags & EV_DISABLE) != 0 {
        knote_set_enabled(pool, idx, false);
    }
    if (c.flags & EV_ENABLE) != 0 {
        knote_set_enabled(pool, idx, true);
    }
    if c.filter == EVFILT_USER {
        let efd = if let Some(n) = pool.as_mut_slice()[idx].as_mut() {
            n.k.fflags = aplicar_user_fflags(n.k.fflags, c.fflags);
            n.fd
        } else {
            -1
        };
        // El disparo de `EVFILT_USER` se anota siempre (aunque esté deshabilitado) en el `eventfd`,
        // para que al reactivarlo (`EV_ENABLE`) entregue el evento pendiente, igual que en XNU.
        if (c.fflags & NOTE_TRIGGER) != 0 && efd >= 0 {
            let one = 1u64.to_ne_bytes();
            // SAFETY: `efd` es un `eventfd` válido y `one` tiene 8 bytes legibles.
            let _ = unsafe { write(efd, one.as_ptr(), 8) };
        }
    }
    0
}

// ---- Núcleo común `do_kevent` ----

#[derive(Clone, Copy)]
struct OpcionesKevent {
    dout: u64,
    davail: u64,
    no_poll: bool,
}

#[allow(clippy::too_many_arguments)]
fn do_kevent(
    guest_kq: c_int,
    layout: usize,
    chg: u64,
    nchg: c_long,
    evp: u64,
    nev: c_long,
    mut timeout_ms: c_int,
    mut opts: OpcionesKevent,
) -> c_long {
    if timeout_ms == -2 {
        return -D_EINVAL;
    }
    if timeout_ms == -3 {
        return -D_EFAULT;
    }
    let kq = kq_for(guest_kq);
    let sz = kev_size(layout);
    let mut raw = [0u8; 72];
    let mut nout: c_long = 0;

    for i in 0..nchg {
        let addr = chg.wrapping_add((i as u64).wrapping_mul(sz as u64));
        if leer_invitado(addr, &mut raw[..sz]).is_err() {
            return -D_EFAULT;
        }
        let mut k = kev_in(layout, &raw[..sz]);
        if k.filter == EVFILT_WORKLOOP && wl_trace_on() {
            let cur = if k.ext[1] != 0 { leer_u64(k.ext[1]).unwrap_or(0) } else { 0 };
            // SAFETY: `getpid` y `SYS_gettid` no toman punteros; formato literal con tipos exactos.
            unsafe {
                logf_(
                    c"    WL <%d:%ld> kq=%d ident=0x%lx flags=0x%x fflags=0x%x máscara=0x%lx valor=0x%lx actual=0x%lx\n".as_ptr(),
                    getpid(),
                    syscall(SYS_GETTID),
                    kq,
                    k.ident as c_ulong,
                    k.flags as c_uint,
                    k.fflags,
                    k.ext[2] as c_ulong,
                    k.ext[3] as c_ulong,
                    cur as c_ulong,
                );
            }
        }
        let e = if k.filter == EVFILT_WORKLOOP && (k.fflags & (NOTE_WL_SYNC_WAIT | NOTE_WL_SYNC_WAKE)) != 0 {
            wl_sync_change(kq, &mut k)
        } else {
            let mut pool = KQ_LOCK.bloquear();
            apply(&mut pool, kq, &mut k)
        };
        if e != 0 || (k.flags & EV_RECEIPT) != 0 {
            if nout < nev {
                k.flags |= EV_ERROR;
                k.data = e;
                kev_out(layout, &k, &mut raw);
                let dst = evp.wrapping_add((nout as u64).wrapping_mul(sz as u64));
                if escribir_invitado(dst, &raw[..sz]).is_err() {
                    return -D_EFAULT;
                }
                nout += 1;
            } else if e != 0 {
                return -e;
            }
        }
    }

    if nout >= nev || opts.no_poll {
        return nout;
    }

    let mut es = [EpollEvent { events: 0, data: 0 }; 32];
    let rem = (nev - nout).min(32) as c_int;
    if nout != 0 {
        timeout_ms = 0;
    }
    // SAFETY: `es` tiene espacio para `rem <= 32` eventos `EpollEvent`.
    let r = unsafe { epoll_wait(kq, es.as_mut_ptr(), rem, timeout_ms) };
    if r < 0 {
        return if errno_linux() == LINUX_EINTR { -D_EINTR } else { err_darwin() };
    }

    // SAFETY: `trace_all` es una bandera global de solo lectura tras el arranque.
    let tr = unsafe { trace_all != 0 } || mach_trace();
    let mut pool = KQ_LOCK.bloquear();
    for ev in &es[..r as usize] {
        if nout >= nev {
            break;
        }
        let fd = (ev.data as u32) as c_int;
        let evs = ev.events;
        let len = pool.len;
        for idx in 0..len {
            if nout >= nev {
                break;
            }
            let Some(n) = pool.as_slice()[idx] else {
                continue;
            };
            if n.kq == kq && n.fake_fd > 0 && n.fake_fd == fd {
                let mut k = n.k;
                k.flags = EV_DISPATCH2 | EV_ONESHOT | EV_DELETE;
                k.fflags = 0;
                k.data = 0;
                kev_out(layout, &k, &mut raw);
                let dst = evp.wrapping_add((nout as u64).wrapping_mul(sz as u64));
                if escribir_invitado(dst, &raw[..sz]).is_err() {
                    return -D_EFAULT;
                }
                nout += 1;
                drop_knote(&mut pool, idx);
                continue;
            }
            if n.kq != kq || n.fd != fd || !n.enabled {
                continue;
            }
            if n.k.filter == EVFILT_READ && (evs & (EPOLLIN | EPOLLRDHUP | EPOLLHUP | EPOLLERR)) == 0 {
                continue;
            }
            if n.k.filter == EVFILT_WRITE && (evs & (EPOLLOUT | EPOLLHUP | EPOLLERR)) == 0 {
                continue;
            }
            if tr && n.k.filter == EVFILT_MACHPORT {
                // SAFETY: formato literal con tipos exactos.
                unsafe {
                    logf_(
                        c"    kevent: epoll avisa del puerto 0x%lx (dout=%d) udata=0x%lx kq=%d flags=0x%x\n".as_ptr(),
                        n.k.ident as c_ulong,
                        c_int::from(opts.dout != 0),
                        n.k.udata as c_ulong,
                        kq,
                        n.k.flags as c_uint,
                    );
                }
            }
            let mut k = n.k;
            k.flags = flags_entrega_limpias(k.flags);
            k.data = 1;
            let mut force_oneshot = false;

            match n.k.filter {
                EVFILT_READ => {
                    let mut avail: c_int = 0;
                    if !n.owns_fd {
                        // SAFETY: `ioctl(FIONREAD)` escribe un `c_int` en `avail`.
                        unsafe { ioctl(n.fd, FIONREAD, &mut avail) };
                    } else {
                        avail = 1;
                    }
                    k.data = i64::from(avail);
                    if (evs & (EPOLLHUP | EPOLLRDHUP)) != 0 {
                        k.flags |= EV_EOF;
                    }
                }
                EVFILT_WRITE => {
                    if (evs & EPOLLHUP) != 0 {
                        k.flags |= EV_EOF;
                    }
                }
                EVFILT_MACHPORT => {
                    if (n.k.fflags & 2) != 0 && opts.dout != 0 && opts.davail != 0 {
                        let mut avail = leer_u64(opts.davail).unwrap_or(0);
                        let mut total = 0u32;
                        let rr = if avail != 0 {
                            // SAFETY: `mach_rx_message` usa `safe_write` para el búfer invitado `opts.dout`.
                            unsafe {
                                mach_rx_message(
                                    n.k.ident as u32,
                                    0,
                                    u64::from(n.k.fflags),
                                    opts.dout,
                                    avail as u32,
                                    &mut total,
                                )
                            }
                        } else {
                            MACH_RCV_TOO_LARGE
                        };
                        if rr == MACH_RCV_TIMED_OUT || rr == MACH_RCV_INVALID_NAME || rr == MACH_RCV_PORT_DIED {
                            // SAFETY: drena el aviso sobrante si el puerto ya no tiene mensajes.
                            if unsafe { port_drain_idle(n.k.ident as u32) != 0 } {
                                let old = n.fd;
                                if let Some(nm) = pool.as_mut_slice()[idx].as_mut() {
                                    nm.fd = -1;
                                }
                                sync_fd(&pool, n.kq, old);
                            }
                            continue;
                        }
                        if rr != 0 {
                            if tr || (rr & 0xffff_c000) != 0x1000_4000 {
                                // SAFETY: formato literal con tipos coincidentes.
                                unsafe {
                                    logf_(
                                        c"    kevent: recepción directa en 0x%lx devolvió 0x%lx\n".as_ptr(),
                                        n.k.ident as c_ulong,
                                        rr as c_ulong,
                                    );
                                }
                            }
                            k.fflags = rr as u32;
                            k.ext[0] = 0;
                            k.ext[2] = 0;
                            k.ext[3] = 0;
                            if rr == MACH_RCV_TOO_LARGE {
                                k.ext[1] = u64::from(total);
                                k.data = n.k.ident as i64;
                            } else {
                                k.ext[1] = 0;
                            }
                        } else {
                            k.fflags = 0;
                            k.ext = [opts.dout, u64::from(total), 0, 0];
                            let paso = u64::from((total + 15) & !15u32);
                            opts.dout = opts.dout.wrapping_add(paso);
                            avail = avail.wrapping_sub(paso);
                            let _ = escribir_u64(opts.davail, avail);
                        }
                    } else {
                        k.fflags = 0;
                        k.ext = [0; 4];
                    }
                }
                EVFILT_FS => {
                    let mut m: *mut u8 = ptr::null_mut();
                    let mut msz = 0u32;
                    let mut snd = [0u32; 5];
                    // SAFETY: `port_receive` entrega un mensaje asignado con `malloc` al devolver 0.
                    if unsafe { port_receive(n.xport, 0, &mut m, &mut msz, snd.as_mut_ptr(), 0, 0) } != 0 {
                        continue;
                    }
                    let vq = if msz >= 24 && !m.is_null() {
                        // SAFETY: `msz >= 24` garantiza que los bytes `20..24` son legibles.
                        let b = unsafe { core::slice::from_raw_parts(m.add(20), 4) };
                        u32::from_ne_bytes([b[0], b[1], b[2], b[3]])
                    } else {
                        0
                    };
                    // SAFETY: `m` fue asignado por `port_receive` y se libera una sola vez.
                    unsafe { free(m.cast()) };
                    k.fflags = vq;
                    k.data = 0;
                }
                EVFILT_PROC if n.xport != 0 && proc_exec_pending(n.xport) => {
                    k.fflags = NOTE_EXEC;
                    k.data = 0;
                }
                EVFILT_PROC => {
                    if n.xport != 0 && !proc_exited(n.xfd) {
                        continue;
                    }
                    let mut si = SiginfoWaitid {
                        si_signo: 0,
                        si_errno: 0,
                        si_code: 0,
                        _pad: 0,
                        si_pid: 0,
                        si_uid: 0,
                        si_status: 0,
                        _rest: [0; 100],
                    };
                    let mut st = 0i32;
                    // SAFETY: `si` es un `siginfo_t` válido de 128 bytes.
                    if unsafe { waitid(P_PID, n.k.ident as c_uint, &mut si, WEXITED | WNOHANG | WNOWAIT) } == 0
                        && si.si_pid != 0
                    {
                        st = estado_salida_proc(si.si_code, si.si_status);
                    }
                    k.fflags = (n.k.fflags & NOTE_EXIT) | (n.k.fflags & NOTE_EXITSTATUS);
                    k.data = if (n.k.fflags & NOTE_EXITSTATUS) != 0 { i64::from(st) } else { 0 };
                    k.flags |= EV_EOF | EV_ONESHOT;
                    force_oneshot = true;
                }
                EVFILT_SIGNAL => {
                    let mut buf = [0u8; 8];
                    // SAFETY: `n.fd` es un `eventfd` no bloqueante y `buf` tiene 8 bytes.
                    if unsafe { read(n.fd, buf.as_mut_ptr(), 8) } != 8 {
                        continue;
                    }
                    k.data = u64::from_ne_bytes(buf) as i64;
                    k.fflags = 0;
                }
                EVFILT_TIMER | EVFILT_USER => {
                    let mut buf = [0u8; 8];
                    // SAFETY: `n.fd` es un `timerfd`/`eventfd` no bloqueante y `buf` tiene 8 bytes.
                    if unsafe { read(n.fd, buf.as_mut_ptr(), 8) } != 8 {
                        continue;
                    }
                    k.data = u64::from_ne_bytes(buf) as i64;
                }
                _ => {}
            }

            if force_oneshot {
                if let Some(nm) = pool.as_mut_slice()[idx].as_mut() {
                    nm.k.flags |= EV_ONESHOT;
                }
            }
            kev_out(layout, &k, &mut raw);
            let dst = evp.wrapping_add((nout as u64).wrapping_mul(sz as u64));
            if escribir_invitado(dst, &raw[..sz]).is_err() {
                return -D_EFAULT;
            }
            nout += 1;

            let n_flags = pool.as_slice()[idx].map_or(0, |nm| nm.k.flags);
            let n_defer = pool.as_slice()[idx].is_some_and(|nm| nm.deferdel);
            if (n_flags & EV_ONESHOT) != 0 {
                if (n_flags & EV_DISPATCH2) == EV_DISPATCH2 && !n_defer {
                    if let Some(nm) = pool.as_mut_slice()[idx].as_mut() {
                        nm.deferdel = true;
                    }
                    knote_set_enabled(&mut pool, idx, false);
                } else {
                    drop_knote(&mut pool, idx);
                }
            } else if (n_flags & EV_DISPATCH) != 0 {
                knote_set_enabled(&mut pool, idx, false);
            }
        }
    }
    nout
}

fn ts_ms(p: u64) -> c_int {
    if p == 0 {
        return -1;
    }
    let mut raw = [0u8; 16];
    if leer_invitado(p, &mut raw).is_err() {
        return -3;
    }
    let sec = i64::from_ne_bytes([raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7]]);
    let nsec = i64::from_ne_bytes([raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15]]);
    match decodificar_plazo_ts(sec, nsec) {
        Ok(ms) => ms,
        Err(e) => e,
    }
}

// ---- Tabla de workloops (`kevent_id` / `kqueue_workloop_ctl`) ----

const MAX_WORKLOOPS: usize = 1024;

#[derive(Clone, Copy)]
struct WorkloopSlot {
    id: u64,
    kq: c_int,
    refs: c_int,
}

const WL_VACIO: WorkloopSlot = WorkloopSlot { id: 0, kq: 0, refs: 0 };
static WLT_LOCK: Cerrojo<[WorkloopSlot; MAX_WORKLOOPS]> = Cerrojo::nuevo([WL_VACIO; MAX_WORKLOOPS]);

fn wl_slot_locked(tab: &mut [WorkloopSlot; MAX_WORKLOOPS], id: u64, create: bool) -> Option<usize> {
    let mut libre: Option<usize> = None;
    for (i, s) in tab.iter().enumerate() {
        if s.kq > 0 && s.id == id {
            return Some(i);
        }
        if s.kq <= 0 && libre.is_none() {
            libre = Some(i);
        }
    }
    if !create {
        return None;
    }
    let i = libre?;
    // SAFETY: crea un `epoll` en la banda alta de descriptores internos.
    let fd = unsafe { fd_hi(epoll_create1(EPOLL_CLOEXEC)) };
    if fd < 0 {
        return None;
    }
    tab[i] = WorkloopSlot { id, kq: fd, refs: 0 };
    Some(i)
}

fn wl_take(id: u64) -> c_int {
    if id == WQ_KQID_WORKQ {
        return workq_kq_get();
    }
    let mut tab = WLT_LOCK.bloquear();
    if let Some(i) = wl_slot_locked(&mut tab, id, true) {
        tab[i].refs += 1;
        tab[i].kq
    } else {
        -1
    }
}

fn wl_put(id: u64) {
    if id == WQ_KQID_WORKQ {
        return;
    }
    let mut tab = WLT_LOCK.bloquear();
    if let Some(i) = wl_slot_locked(&mut tab, id, false) {
        if tab[i].refs > 0 {
            tab[i].refs -= 1;
        }
    }
}

fn kq_workloop_exists(id: u64) -> bool {
    let mut tab = WLT_LOCK.bloquear();
    wl_slot_locked(&mut tab, id, false).is_some()
}

/// Devuelve (creándolo si no existe) el descriptor `epoll` del workloop `id`.
// SAFETY: símbolo único que coincide con `extern int kq_workloop_fd(uint64_t)` en `proc_ffi.rs`.
#[unsafe(no_mangle)]
pub extern "C" fn kq_workloop_fd(id: u64) -> c_int {
    if id == WQ_KQID_WORKQ {
        return workq_kq_get();
    }
    let mut tab = WLT_LOCK.bloquear();
    wl_slot_locked(&mut tab, id, true).map_or(-1, |i| tab[i].kq)
}

/// Libera el workloop `id` si no tiene referencias activas, knotes ni esperas síncronas.
/// Devuelve `1` si ya no existe y `0` si sigue ocupado.
// SAFETY: símbolo único que coincide con `extern int kq_workloop_try_free(uint64_t)` en `proc_ffi.rs`.
#[unsafe(no_mangle)]
pub extern "C" fn kq_workloop_try_free(id: u64) -> c_int {
    if id == WQ_KQID_WORKQ {
        return 0;
    }
    let mut tab = WLT_LOCK.bloquear();
    let Some(i) = wl_slot_locked(&mut tab, id, false) else {
        return 1;
    };
    let fd = tab[i].kq;
    let mut busy = tab[i].refs > 0;
    if !busy {
        let pool = KQ_LOCK.bloquear();
        busy = pool.as_slice().iter().any(|s| matches!(s, Some(n) if n.kq == fd));
    }
    if !busy {
        let wls = WLS_LOCK.bloquear();
        busy = wls.as_slice().iter().any(|s| matches!(s, Some(w) if w.kq == fd && !w.dead));
    }
    if !busy {
        // SAFETY: `fd` no tiene referencias, knotes ni esperas; se cierra una única vez.
        unsafe { close(fd) };
        tab[i] = WL_VACIO;
    }
    c_int::from(!busy)
}

/// Recoge sin bloquear los eventos pendientes de un workloop (`kevent_qos_s`, 72 bytes).
// SAFETY: símbolo único que coincide con `extern long kq_drain(...)` en `proc_ffi.rs`.
#[unsafe(no_mangle)]
pub extern "C" fn kq_drain(id: u64, evp: u64, max: c_int, dout: u64, davail: u64) -> c_long {
    let kq = wl_take(id);
    let r = if kq < 0 {
        0
    } else {
        do_kevent(kq, 2, 0, 0, evp, c_long::from(max), 0, OpcionesKevent { dout, davail, no_poll: false })
    };
    if kq >= 0 {
        wl_put(id);
    }
    r
}

/// Aplica una lista de cambios sin recoger eventos (retorno de hilo de workloop).
// SAFETY: símbolo único que coincide con `extern long kq_apply_changes(...)` en `proc_ffi.rs`.
#[unsafe(no_mangle)]
pub extern "C" fn kq_apply_changes(layout: c_int, chg: u64, n: c_long, workloop: u64) -> c_long {
    let opts = OpcionesKevent { dout: 0, davail: 0, no_poll: true };
    let lay = layout.clamp(0, 2) as usize;
    if workloop == 0 {
        return do_kevent(workq_kq_get(), lay, chg, n, 0, 0, 0, opts);
    }
    let kq = wl_take(workloop);
    let r = if kq < 0 {
        -D_ENOMEM
    } else {
        do_kevent(kq, lay, chg, n, 0, 0, 0, opts)
    };
    if kq >= 0 {
        wl_put(workloop);
    }
    r
}

// ---- Manejadores de syscalls BSD ----

/// # Safety
/// `_c` es un puntero válido a `struct ctx` entregado por el despachador de syscalls.
unsafe extern "C" fn bsd_kqueue(_c: *mut Ctx) -> c_long {
    // SAFETY: `epoll_create1(0)` crea un nuevo descriptor para el invitado.
    let fd = unsafe { epoll_create1(0) };
    if fd < 0 { err_darwin() } else { c_long::from(fd) }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx` entregado por el despachador de syscalls.
unsafe extern "C" fn bsd_kevent(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es un puntero válido a `struct ctx` entregado por el despachador.
    let a = unsafe { (*c).a };
    do_kevent(
        a[0] as c_int,
        0,
        a[1],
        c_long::from(a[2] as c_int),
        a[3],
        c_long::from(a[4] as c_int),
        ts_ms(a[5]),
        OpcionesKevent { dout: 0, davail: 0, no_poll: false },
    )
}

/// # Safety
/// `c` es un puntero válido a `struct ctx` entregado por el despachador de syscalls.
unsafe extern "C" fn bsd_kevent64(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es un puntero válido a `struct ctx`; `ctx_arg(c, 6)` lee el 7.º argumento.
    let (a, to) = unsafe { ((*c).a, ctx_arg(c, 6)) };
    do_kevent(
        a[0] as c_int,
        1,
        a[1],
        c_long::from(a[2] as c_int),
        a[3],
        c_long::from(a[4] as c_int),
        ts_ms(to),
        OpcionesKevent { dout: 0, davail: 0, no_poll: false },
    )
}

/// # Safety
/// `c` es un puntero válido a `struct ctx` entregado por el despachador de syscalls.
unsafe extern "C" fn bsd_kevent_qos(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es un puntero válido a `struct ctx`; `ctx_arg(c, 6/7)` lee argumentos de pila.
    let (a, davail, flags) = unsafe { ((*c).a, ctx_arg(c, 6), ctx_arg(c, 7)) };
    let r = do_kevent(
        a[0] as c_int,
        2,
        a[1],
        c_long::from(a[2] as c_int),
        a[3],
        c_long::from(a[4] as c_int),
        if (flags & 1) != 0 { 0 } else { -1 },
        OpcionesKevent { dout: a[5], davail, no_poll: (flags & 2) != 0 },
    );
    if (a[0] as c_int) == -1 {
        // SAFETY: arma el vigilante de la cola de trabajo en `proc_ffi.rs`.
        unsafe { wq_arm_workloop(WQ_KQID_WORKQ) };
    }
    r
}

/// # Safety
/// `c` es un puntero válido a `struct ctx` entregado por el despachador de syscalls.
unsafe extern "C" fn bsd_kevent_id(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es un puntero válido a `struct ctx`.
    let (a, davail, flags) = unsafe { ((*c).a, ctx_arg(c, 6), ctx_arg(c, 7)) };
    let kq = wl_take(a[0]);
    if kq < 0 {
        return -D_ENOMEM;
    }
    // SAFETY: notifica a `proc_ffi.rs` que el workloop está en uso.
    unsafe { wq_note_workloop(a[0]) };
    let r = do_kevent(
        kq,
        2,
        a[1],
        c_long::from(a[2] as c_int),
        a[3],
        c_long::from(a[4] as c_int),
        if (flags & 1) != 0 { 0 } else { -1 },
        OpcionesKevent { dout: a[5], davail, no_poll: (flags & 2) != 0 },
    );
    wl_put(a[0]);
    // SAFETY: rearma el vigilante del workloop en `proc_ffi.rs`.
    unsafe { wq_arm_workloop(a[0]) };
    r
}

/// # Safety
/// `c` es un puntero válido a `struct ctx` entregado por el despachador de syscalls.
unsafe extern "C" fn bsd_kqueue_workloop_ctl(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es un puntero válido a `struct ctx`.
    let (cmd, addr, sz) = unsafe { ((*c).a[0], (*c).a[2], (*c).a[3]) };
    if sz < 4 {
        return -D_EINVAL;
    }
    let mut raw = [0u8; 36];
    let n = (sz as usize).min(raw.len());
    if leer_invitado(addr, &mut raw[..n]).is_err() {
        return -D_EFAULT;
    }
    match validar_workloop_ctl(cmd, &raw, sz) {
        Err(e) => -e,
        Ok(WorkloopCtlOp::Create(id)) => {
            if kq_workloop_exists(id) {
                return -D_EEXIST;
            }
            if wl_take(id) < 0 { -D_ENOMEM } else { 0 }
        }
        Ok(WorkloopCtlOp::Destroy(id)) => {
            if !kq_workloop_exists(id) {
                return -D_ENOENT;
            }
            wl_put(id);
            0
        }
    }
}

/// Registra las 7 syscalls BSD de `kqueue`/`kevent` y workloops.
// SAFETY: símbolo único que coincide con `void emu_kqueue_init(void)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn emu_kqueue_init() {
    // SAFETY: registro inicial en la tabla de syscalls BSD antes de ejecutar código invitado.
    unsafe {
        reg_bsd(530, bsd_kqueue_workloop_ctl);
        reg_bsd(375, bsd_kevent_id);
        reg_bsd(443, bsd_kqueue);
        reg_bsd(362, bsd_kqueue);
        reg_bsd(363, bsd_kevent);
        reg_bsd(369, bsd_kevent64);
        reg_bsd(374, bsd_kevent_qos);
    }
}
