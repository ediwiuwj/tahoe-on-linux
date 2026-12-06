//! Adaptador FFI del subsistema de procesos, hilos, señales, `posix_spawn`/`execve`, colas de
//! trabajo (`workqueue`/`workloop`), `ulock` y diagnóstico (reemplazo de `emu_proc.c`).
//!
//! Toda la lógica pura de límites (`rlimit`), temporizadores (`itimerval`), opciones `wait4`,
//! `#!`, comprobación `x86_64` en Mach-O, prioridades QoS, señales y acciones `posix_spawn` vive en
//! [`super::proc`], [`super::senales`], [`super::marco_senal`], [`super::entrega_senal`],
//! [`super::marcos_activos`] y [`super::spawn`].
//!
//! Este módulo mantiene únicamente la frontera con Linux (`ucontext_t`, `siginfo_t`, `fork`,
//! `execve`, `posix_spawn`, `pthread_create`, `__sigsetjmp`/`siglongjmp`, `futex`,
//! `process_vm_writev`, `arch_prctl`), sin formar referencias Rust sobre direcciones del invitado.
#![deny(unsafe_op_in_unsafe_fn)]

use core::arch::asm;
use core::ffi::{CStr, c_char, c_int, c_long, c_uint, c_ulong, c_void};
use core::mem::{self, MaybeUninit};
use core::ptr;
use core::slice;
use core::sync::atomic::{AtomicBool, AtomicI8, AtomicU32, AtomicU64, Ordering};

use super::candado::{self, Timespec};
use super::entrega_senal::{self, Maquina, MarcoBytes, PrefijoFp};
use super::marco_senal::Ucontext64;
use super::marcos_activos::{self, Rangos};
use super::proc::{
    PP_EVENT_MANAGER, WQ_EVENT_MANAGER, WQ_OVERCOMMIT, en_lista_stubs, es_llamada_plausible,
    itimerval_a_darwin, itimerval_desde_darwin, linux_rlimit, macho_tiene_x86_64, names_match_bytes,
    normalizar_prioridad, parsear_meminfo_porcentaje, parsear_shebang, prio_from_kev, prio_from_pp,
    ptrace_permitido, rlimit_a_darwin, rlimit_desde_darwin, sanear_nombre_shm,
    wait4_opciones_a_linux, wq_flags_inicio,
};
use super::runtime_ffi::{
    Cerrojo, Ctx, D_EAGAIN, D_EFAULT, D_EINTR, D_EINVAL, D_ENOENT, D_ENOMEM, D_ENOSYS, D_ENOTSUP,
    D_ENOTTY, D_EPERM, D_ETIMEDOUT, FD_INTERNAL_BASE, KO_AUDIT_SESSION, KO_THREAD,
    __errno_location, access, alloc_port, err_darwin, escribir_invitado, escribir_u32,
    escribir_u64, getpid, kobj_lookup, leer_invitado, leer_u32, leer_u64, logf_, mach_trace,
    reg_bsd, safe_read, safe_string, trace_all, wl_trace_on,
};
use super::senales;
use super::spawn::{self, Accion as SpawnAccion, BytesAccion};

// Constantes Linux x86_64 verificadas mediante `_Static_assert` en Colab.
const O_RDONLY: c_int = 0;
const O_DIRECTORY: c_int = 0o200000;
const O_CLOEXEC: c_int = 0o2000000;
const AT_FDCWD: c_int = -100;
const F_GETFD: c_int = 1;
const F_SETFD: c_int = 2;
const FD_CLOEXEC: c_int = 1;
const W_OK: c_int = 2;
const X_OK: c_int = 1;
const F_OK: c_int = 0;

const PROT_READ: c_int = 1;
const PROT_WRITE: c_int = 2;
const PROT_EXEC: c_int = 4;
const MAP_PRIVATE: c_int = 0x02;
const MAP_ANONYMOUS: c_int = 0x20;
const MAP_FAILED: *mut u8 = usize::MAX as *mut u8;

const AF_INET6: c_int = 10;
const EACCES: c_int = 13;
const EPERM: c_int = 1;
const EINTR: c_int = 4;
const EAGAIN: c_int = 11;
const ETIMEDOUT: c_int = 110;
const EINVAL: c_int = 22;

const CLOCK_REALTIME: c_int = 0;
const CLOCK_MONOTONIC: c_int = 1;
const FUTEX_WAIT_PRIVATE: c_int = 128;
const FUTEX_WAKE_PRIVATE: c_int = 129;

const POSIX_SPAWN_SETPGROUP: i16 = 0x02;
const POSIX_SPAWN_SETSIGDEF: i16 = 0x04;
const POSIX_SPAWN_SETSID: i16 = 0x80;
const PTHREAD_CREATE_DETACHED: c_int = 1;

const POLLIN: i16 = 0x001;

const SIGTRAP: c_int = 5;
const SIGABRT: c_int = 6;
const SIGSEGV: c_int = 11;
const SIGRTMIN_LINUX: c_int = 34;

const SI_USER: c_int = 0;
const SI_TKILL: c_int = -6;
const SI_KERNEL: c_int = 0x80;

const SA_NOCLDSTOP_LINUX: c_ulong = 0x1;
const SA_NOCLDWAIT_LINUX: c_ulong = 0x2;

const SYS_RT_SIGACTION: c_long = 13;
const SYS_RT_SIGPROCMASK: c_long = 14;
const SYS_SOCKET: c_long = 41;
const SYS_CONNECT: c_long = 42;
const SYS_FORK: c_long = 57;
const SYS_EXIT: c_long = 60;
const SYS_WAIT4: c_long = 61;
const SYS_KILL: c_long = 62;
const SYS_SETPGID: c_long = 109;
const SYS_SETSID: c_long = 112;
const SYS_GETPGID: c_long = 121;
const SYS_GETSID: c_long = 124;
const SYS_RT_SIGTIMEDWAIT: c_long = 128;
const SYS_RT_SIGSUSPEND: c_long = 130;
const SYS_PRCTL: c_long = 157;
const SYS_ARCH_PRCTL: c_long = 158;
const SYS_GETTID: c_long = 186;
const SYS_FUTEX: c_long = 202;
const SYS_GETDENTS64: c_long = 217;
const SYS_TGKILL: c_long = 234;
const SYS_OPENAT: c_long = 257;
const SYS_PROCESS_VM_WRITEV: c_long = 311;
const SYS_GETRANDOM: c_long = 318;

// Desplazamientos exactos de `ucontext_t` en Linux x86_64 (verificados con `_Static_assert`).
const UC_GREGS_OFF: usize = 40;
const UC_FPREGS_OFF: usize = 224;
const UC_SIGMASK_OFF: usize = 296;
const UC_SIGMASK_LEN: usize = 128;

// Índices de `gregset_t` en Linux x86_64 (`sys/ucontext.h`).
const REG_R8: usize = 0;
const REG_R9: usize = 1;
const REG_R10: usize = 2;
const REG_R11: usize = 3;
const REG_R12: usize = 4;
const REG_R13: usize = 5;
const REG_R14: usize = 6;
const REG_R15: usize = 7;
const REG_RDI: usize = 8;
const REG_RSI: usize = 9;
const REG_RBP: usize = 10;
const REG_RBX: usize = 11;
const REG_RDX: usize = 12;
const REG_RAX: usize = 13;
const REG_RCX: usize = 14;
const REG_RSP: usize = 15;
const REG_RIP: usize = 16;
const REG_EFL: usize = 17;

const SIGNAL_REGS: [usize; 18] = [
    REG_RAX, REG_RBX, REG_RCX, REG_RDX, REG_RDI, REG_RSI, REG_RBP, REG_RSP, REG_R8, REG_R9,
    REG_R10, REG_R11, REG_R12, REG_R13, REG_R14, REG_R15, REG_RIP, REG_EFL,
];

const SIGNAL_FRAMES_MAX: usize = 8;
const SIGNAL_XSTATE_MAX: usize = 64 * 1024;
const SIGNAL_SUPPORTED_BITS: u32 = senales::mask_senales_atrapables();
// Banderas SA_* de Darwin soportadas: ONSTACK(0x1), RESTART(0x2), RESETHAND(0x4),
// NOCLDSTOP(0x8), NODEFER(0x10), NOCLDWAIT(0x20), SIGINFO(0x40), USERTRAMP(0x100),
// 64REGSET(0x200), VALIDATE_SIGRETURN_FROM_SIGTRAMP(0x400).
const SIGNAL_SUPPORTED_FLAGS: u32 = 0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x20 | 0x40 | 0x100 | 0x200 | 0x400;
const SIGNAL_EXTERNAL_VALID: u64 = 1u64 << 63;
const SIGNAL_EXTERNAL_KERNEL_FLAG: u64 = 1u64 << 62;
const SIGNAL_EXTERNAL_KERNEL: u64 = SIGNAL_EXTERNAL_VALID | SIGNAL_EXTERNAL_KERNEL_FLAG;

const UC_SET_ALT_STACK: u32 = 0x4000_0000;
const UC_RESET_ALT_STACK: u32 = 0x8000_0000;

const WQ_STACK: usize = 1 << 20;
const WQ_DATA_SIZE: usize = 32768;
const WQ_MAX_HILOS: i32 = 128;
const WQ_IDLE_MS: u64 = 4000;

const PSFA_OPEN: i32 = 0;
const PSFA_CLOSE: i32 = 1;
const PSFA_DUP2: i32 = 2;
const PSFA_INHERIT: i32 = 3;
const PSFA_CHDIR: i32 = 5;
const PSFA_FCHDIR: i32 = 6;
const PSFA_SIZE: u64 = 1040;

const MAX_BRK: usize = 32;

/// Desplazamiento del TSD de la cola dispatch actual (leído desde `emu_mach.c`).
#[no_mangle]
pub static mut dispatch_queue_offset: u64 = 0;

static THREAD_START_FN: AtomicU64 = AtomicU64::new(0);
static WQTHREAD_FN: AtomicU64 = AtomicU64::new(0);
static PTHREAD_SIZE: AtomicU64 = AtomicU64::new(0);
static TSD_OFFSET: AtomicU32 = AtomicU32::new(0);
static MACH_THREAD_SELF_OFFSET: AtomicU32 = AtomicU32::new(0);
static WORK_INTERVAL_NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[repr(C)]
#[derive(Clone, Copy)]
struct LinuxRLimit {
    rlim_cur: u64,
    rlim_max: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LinuxTimeval {
    tv_sec: i64,
    tv_usec: i64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LinuxITimerVal {
    it_interval: LinuxTimeval,
    it_value: LinuxTimeval,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LinuxRUsage {
    ru_utime: LinuxTimeval,
    ru_stime: LinuxTimeval,
    ru_maxrss: c_long,
    rest: [c_long; 13],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct IoVec {
    iov_base: *mut c_void,
    iov_len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct SigJmpBuf([u8; 200]);

#[repr(C, align(8))]
struct PosixSpawnFileActions([u8; 80]);

#[repr(C, align(8))]
struct PosixSpawnAttr([u8; 336]);

#[repr(C, align(8))]
struct PthreadAttr {
    datos: [u64; 7],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SockAddrUn {
    fam: u16,
    path: [u8; 108],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct KernelSigAction {
    handler: *const c_void,
    flags: c_ulong,
    restorer: *const c_void,
    mask: c_ulong,
}

const _: () = {
    assert!(mem::size_of::<LinuxRLimit>() == 16);
    assert!(mem::size_of::<LinuxITimerVal>() == 32);
    assert!(mem::size_of::<LinuxRUsage>() == 144);
    assert!(mem::size_of::<SigJmpBuf>() == 200);
    assert!(mem::size_of::<PosixSpawnFileActions>() == 80);
    assert!(mem::size_of::<PosixSpawnAttr>() == 336);
    assert!(mem::size_of::<PthreadAttr>() == 56);
    assert!(mem::size_of::<PollFd>() == 8);
};

extern "C" {
    static tahoe_root: *const c_char;
    static g_cache_path: *const c_char;
    static g_dyld_path: *const c_char;
    static g_self_exe: *const c_char;
    static environ: *const *const c_char;

    fn darwin_errno(e: c_int) -> c_int;
    fn darwin_open_flags(df: c_int) -> c_int;
    fn tahoe_metal_path(guest: *const c_char, out: *mut c_char, cap: usize) -> c_int;
    fn tahoe_host_passthrough(p: *const c_char) -> c_int;
    fn tahoe_dev_alias(p: *const c_char, buf: *mut c_char, cap: usize) -> *const c_char;
    fn port_exists(name: u32) -> c_int;
    fn port_dump_queues();
    fn ports_forked_child();
    fn fileport_forked_child();
    fn memfd_reopen();
    fn reenable_dispatch();
    fn thread_reg_forked_child();
    fn execwatch_notify();
    fn ports_inherit_env(out: *mut [c_char; 40], max: c_int) -> c_int;
    fn cred_euid() -> u32;
    fn cred_env(out: *mut c_char, cap: usize);
    fn cred_spawn_session(asid: u32);
    fn emu_signal_ruid(c: *mut Ctx) -> u32;
    fn tahoe_selector_get() -> c_char;
    fn tahoe_selector_set(v: c_char);
    fn tahoe_ts_ptr_get() -> *mut c_void;
    fn tahoe_ts_ptr_set(p: *mut c_void);
    fn tahoe_restorer_addr() -> *mut c_void;
    fn tahoe_g_thread_port_get() -> u32;
    fn tahoe_t_cur_get() -> *mut Ctx;
    fn tahoe_t_cur_set(p: *mut Ctx);
    fn tahoe_g_watch_set(v: c_int);
    fn tahoe_g_watch_get() -> c_int;
    fn tahoe_sigaction(sig: c_int, h: extern "C" fn(c_int, *mut c_void, *mut c_void)) -> c_int;
    fn tahoe_guest_sigaction(
        sig: c_int,
        h: extern "C" fn(c_int, *mut c_void, *mut c_void),
        disp: c_int,
        extra_flags: c_ulong,
    ) -> c_int;
    fn kq_signal_notify(sig: c_int);
    fn enter_guest_thread(
        entry: u64,
        stack: u64,
        a0: u64,
        a1: u64,
        a2: u64,
        a3: u64,
        a4: u64,
        a5: u64,
    ) -> !;
    fn guest_thread_done();
    fn kq_workloop_fd(kqid: u64) -> c_int;
    fn kq_workloop_try_free(kqid: u64) -> c_int;
    fn kq_drain(kqid: u64, out: u64, max: c_int, data: u64, avail: u64) -> c_long;
    fn kq_apply_changes(layout: c_int, chg: u64, n: c_long, workloop: u64) -> c_long;

    fn syscall(n: c_long, ...) -> c_long;
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn read(fd: c_int, buf: *mut u8, n: usize) -> isize;
    fn pread(fd: c_int, buf: *mut c_void, n: usize, off: i64) -> isize;
    fn close(fd: c_int) -> c_int;
    fn unlink(path: *const c_char) -> c_int;
    fn dup2(oldfd: c_int, newfd: c_int) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn chdir(path: *const c_char) -> c_int;
    fn fchdir(fd: c_int) -> c_int;
    fn pipe(fds: *mut c_int) -> c_int;
    fn getppid() -> c_int;
    fn getpgrp() -> c_int;
    fn setpgid(pid: c_int, pgid: c_int) -> c_int;
    fn umask(m: c_uint) -> c_uint;
    fn getrlimit(res: c_int, rl: *mut LinuxRLimit) -> c_int;
    fn setrlimit(res: c_int, rl: *const LinuxRLimit) -> c_int;
    fn getrusage(who: c_int, ru: *mut LinuxRUsage) -> c_int;
    fn getitimer(which: c_int, v: *mut LinuxITimerVal) -> c_int;
    fn setitimer(which: c_int, nv: *const LinuxITimerVal, ov: *mut LinuxITimerVal) -> c_int;
    fn setpriority(which: c_int, who: c_uint, prio: c_int) -> c_int;
    fn getpriority(which: c_int, who: c_uint) -> c_int;
    fn _exit(code: c_int) -> !;
    fn mmap(addr: *mut u8, len: usize, prot: c_int, flags: c_int, fd: c_int, off: i64) -> *mut u8;
    fn munmap(addr: *mut c_void, len: usize) -> c_int;
    fn mprotect(addr: *mut c_void, len: usize, prot: c_int) -> c_int;
    fn nanosleep(req: *const Timespec, rem: *mut Timespec) -> c_int;
    fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
    fn getenv(name: *const c_char) -> *const c_char;
    fn unsetenv(name: *const c_char) -> c_int;
    fn strerror(e: c_int) -> *const c_char;
    fn malloc(sz: usize) -> *mut c_void;
    fn calloc(nmemb: usize, sz: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    fn execve(path: *const c_char, argv: *const *const c_char, envp: *const *const c_char) -> c_int;
    fn backtrace(buf: *mut *mut c_void, size: c_int) -> c_int;
    fn pthread_attr_init(at: *mut PthreadAttr) -> c_int;
    fn pthread_attr_destroy(at: *mut PthreadAttr) -> c_int;
    fn pthread_attr_setdetachstate(at: *mut PthreadAttr, state: c_int) -> c_int;
    fn pthread_attr_setstacksize(at: *mut PthreadAttr, sz: usize) -> c_int;
    fn pthread_create(
        th: *mut usize,
        at: *const PthreadAttr,
        start: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
        arg: *mut c_void,
    ) -> c_int;
    fn pthread_key_create(key: *mut u32, dtor: Option<extern "C" fn(*mut c_void)>) -> c_int;
    fn pthread_getspecific(key: u32) -> *mut c_void;
    fn pthread_setspecific(key: u32, val: *const c_void) -> c_int;
    fn siglongjmp(env: *mut SigJmpBuf, val: c_int) -> !;
    fn posix_spawn_file_actions_init(fa: *mut PosixSpawnFileActions) -> c_int;
    fn posix_spawn_file_actions_destroy(fa: *mut PosixSpawnFileActions) -> c_int;
    fn posix_spawn_file_actions_addopen(
        fa: *mut PosixSpawnFileActions,
        fd: c_int,
        path: *const c_char,
        oflag: c_int,
        mode: c_uint,
    ) -> c_int;
    fn posix_spawn_file_actions_addclose(fa: *mut PosixSpawnFileActions, fd: c_int) -> c_int;
    fn posix_spawn_file_actions_adddup2(
        fa: *mut PosixSpawnFileActions,
        fd: c_int,
        newfd: c_int,
    ) -> c_int;
    fn posix_spawn_file_actions_addchdir_np(
        fa: *mut PosixSpawnFileActions,
        path: *const c_char,
    ) -> c_int;
    fn posix_spawn_file_actions_addfchdir_np(fa: *mut PosixSpawnFileActions, fd: c_int) -> c_int;
    fn posix_spawnattr_init(at: *mut PosixSpawnAttr) -> c_int;
    fn posix_spawnattr_destroy(at: *mut PosixSpawnAttr) -> c_int;
    fn posix_spawnattr_setflags(at: *mut PosixSpawnAttr, flags: i16) -> c_int;
    fn posix_spawnattr_setpgroup(at: *mut PosixSpawnAttr, pg: c_int) -> c_int;
    fn posix_spawnattr_setsigdefault(at: *mut PosixSpawnAttr, sigdefault: *const c_void) -> c_int;
    fn posix_spawn(
        pid: *mut c_int,
        path: *const c_char,
        fa: *const PosixSpawnFileActions,
        at: *const PosixSpawnAttr,
        argv: *const *const c_char,
        envp: *const *const c_char,
    ) -> c_int;
    fn posix_spawnp(
        pid: *mut c_int,
        file: *const c_char,
        fa: *const PosixSpawnFileActions,
        at: *const PosixSpawnAttr,
        argv: *const *const c_char,
        envp: *const *const c_char,
    ) -> c_int;
}

/// Invoca `__sigsetjmp(buf, 1)` directamente en el marco de pila activo (igual que `signaljumpprobe.rs`).
macro_rules! llamar_sigsetjmp {
    ($buf:expr) => {{
        let r: c_int;
        let ptr_buf: *mut SigJmpBuf = $buf;
        // SAFETY: `ptr_buf` apunta a un `SigJmpBuf` válido con vida superior al `siglongjmp`.
        unsafe {
            asm!(
                "call __sigsetjmp",
                in("rdi") ptr_buf,
                in("esi") 1i32,
                lateout("eax") r,
                clobber_abi("C"),
            );
        }
        r
    }};
}

fn errno_linux() -> c_int {
    // SAFETY: `__errno_location` devuelve un puntero válido al errno del hilo actual.
    unsafe { *__errno_location() }
}

fn set_errno_linux(v: c_int) {
    // SAFETY: `__errno_location` devuelve un puntero válido al errno del hilo actual.
    unsafe { *__errno_location() = v };
}

fn pid_actual() -> i32 {
    // SAFETY: `getpid` no tiene precondiciones.
    unsafe { getpid() as i32 }
}

fn tid_actual() -> c_long {
    // SAFETY: `SYS_gettid` no recibe argumentos.
    unsafe { syscall(SYS_GETTID) }
}

fn cstr_bytes(buf: &[u8]) -> &[u8] {
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    &buf[..n]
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

fn parsear_u64_hex(s: &[u8]) -> u64 {
    let mut i = 0;
    while i < s.len() && (s[i] == b' ' || s[i] == b'\t') {
        i += 1;
    }
    if i + 2 <= s.len() && s[i] == b'0' && (s[i + 1] == b'x' || s[i + 1] == b'X') {
        i += 2;
    }
    let mut v = 0u64;
    while i < s.len() {
        let d = match s[i] {
            b'0'..=b'9' => (s[i] - b'0') as u64,
            b'a'..=b'f' => (s[i] - b'a' + 10) as u64,
            b'A'..=b'F' => (s[i] - b'A' + 10) as u64,
            _ => break,
        };
        v = v.wrapping_mul(16).wrapping_add(d);
        i += 1;
    }
    v
}

fn parsear_i64_dec(s: &[u8]) -> Option<i64> {
    if s.is_empty() {
        return None;
    }
    let mut v: i64 = 0;
    for &b in s {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add(i64::from(b - b'0'))?;
    }
    Some(v)
}

fn dup_cstr_malloc(b: &[u8]) -> *mut c_char {
    // SAFETY: reserva `b.len() + 1` bytes en el montón de C.
    let p = unsafe { malloc(b.len() + 1) }.cast::<u8>();
    if p.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: `p` tiene `b.len() + 1` bytes escribibles.
    unsafe {
        ptr::copy_nonoverlapping(b.as_ptr(), p, b.len());
        *p.add(b.len()) = 0;
    }
    p.cast()
}

// ---------------------------------------------------------------- estado por hilo (pthread_key)

#[repr(C, align(64))]
struct SignalFramePrivate {
    uctx: u64,
    mc: u64,
    token: u64,
    inicio: u64,
    fin: u64,
    host_mask: [u8; UC_SIGMASK_LEN],
    maquina: Maquina,
    fp_len: u32,
    fp: [u8; SIGNAL_XSTATE_MAX],
}

struct ThreadState {
    signal_generation: u64,
    signal_pending: u32,
    pthread_mask: u32,
    temp_mask_saved: Option<u32>,
    alt_sp: u64,
    alt_size: u64,
    alt_flags: i32,
    signal_depth: usize,
    signal_registered: bool,
    signal_frames: *mut SignalFramePrivate,
    signal_scratch: *mut SignalFramePrivate,
    guest_abort: bool,
    thr_exit: SigJmpBuf,
    wq_park: SigJmpBuf,
    thr_exit_ok: bool,
    wq_park_ok: bool,
    wq_terminated: bool,
    my_workloop: u64,
    wq_data: *mut u8,
    kp_cache: u32,
    brk_step: i32,
    cancel_disabled: bool,
    cancel_pending: bool,
}

static THREAD_KEY_READY: AtomicBool = AtomicBool::new(false);
static THREAD_KEY: AtomicU32 = AtomicU32::new(0);
static THREAD_KEY_INIT: Cerrojo<()> = Cerrojo::nuevo(());

fn thread_key() -> u32 {
    if THREAD_KEY_READY.load(Ordering::Acquire) {
        return THREAD_KEY.load(Ordering::Acquire);
    }
    let _g = THREAD_KEY_INIT.bloquear();
    if THREAD_KEY_READY.load(Ordering::Acquire) {
        return THREAD_KEY.load(Ordering::Acquire);
    }
    let mut k = 0u32;
    // SAFETY: `k` es escribible y sin destructor.
    unsafe { pthread_key_create(&mut k, None) };
    THREAD_KEY.store(k, Ordering::Release);
    THREAD_KEY_READY.store(true, Ordering::Release);
    k
}

fn thread_state() -> &'static mut ThreadState {
    let k = thread_key();
    // SAFETY: `k` fue creada por `pthread_key_create`.
    let p = unsafe { pthread_getspecific(k) }.cast::<ThreadState>();
    if !p.is_null() {
        // SAFETY: cada hilo posee en exclusiva su `ThreadState` mientras viva.
        return unsafe { &mut *p };
    }
    // SAFETY: reserva cero-inicializada para este hilo.
    let mem = unsafe { calloc(1, mem::size_of::<ThreadState>()) }.cast::<ThreadState>();
    // SAFETY: recién reservada y exclusiva de este hilo.
    unsafe {
        (*mem).alt_flags = 4; // SS_DISABLE
        (*mem).brk_step = -1;
        pthread_setspecific(k, mem.cast());
        tahoe_ts_ptr_set(mem.cast());
        &mut *mem
    }
}

fn thread_state_opt() -> Option<&'static mut ThreadState> {
    if !THREAD_KEY_READY.load(Ordering::Acquire) {
        return None;
    }
    let k = THREAD_KEY.load(Ordering::Acquire);
    // SAFETY: `k` creada previamente.
    let p = unsafe { pthread_getspecific(k) }.cast::<ThreadState>();
    if p.is_null() {
        None
    } else {
        // SAFETY: propiedad exclusiva del hilo actual.
        Some(unsafe { &mut *p })
    }
}

// ---------------------------------------------------------------- señales y tabla sigaction

#[derive(Clone, Copy, Default)]
struct SignalAction {
    handler: u64,
    tramp: u64,
    mask: u32,
    flags: u32,
}

static SIGTAB: Cerrojo<[SignalAction; 32]> = Cerrojo::nuevo([SignalAction {
    handler: 0,
    tramp: 0,
    mask: 0,
    flags: 0,
}; 32]);
// Espejo atómico sin candado de `SIGTAB` para lectura async-signal-safe desde
// `signal_collect_guest` (actualizado siempre bajo `SIGTAB`).
static SIG_HANDLER: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];
static SIG_TRAMP: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];
static SIG_MASK_FLAGS: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];
static SIGNAL_SECRET: AtomicU64 = AtomicU64::new(0);
static SIGNAL_THREADS: AtomicU32 = AtomicU32::new(0);
// Cola atómica por señal Darwin (1..=31) para señales externas que llegan mientras el hilo
// estaba dentro de una syscall del anfitrión o con la señal enmascarada.
static SIGNAL_EXTERNAL: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];
static SIGWAIT_MASK: AtomicU32 = AtomicU32::new(0);
static SIGWAIT_TID: AtomicU32 = AtomicU32::new(0);

fn sigtab_publish(s: usize, act: SignalAction) {
    if s < 32 {
        SIG_TRAMP[s].store(act.tramp, Ordering::Relaxed);
        SIG_MASK_FLAGS[s].store(
            u64::from(act.mask) | (u64::from(act.flags) << 32),
            Ordering::Relaxed,
        );
        SIG_HANDLER[s].store(act.handler, Ordering::Release);
    }
}

fn signal_action_atomic(s: usize) -> SignalAction {
    if s >= 32 {
        return SignalAction::default();
    }
    let handler = SIG_HANDLER[s].load(Ordering::Acquire);
    let tramp = SIG_TRAMP[s].load(Ordering::Relaxed);
    let mf = SIG_MASK_FLAGS[s].load(Ordering::Relaxed);
    SignalAction {
        handler,
        tramp,
        mask: mf as u32,
        flags: (mf >> 32) as u32,
    }
}

#[no_mangle]
pub extern "C" fn darwin_sig_to_linux(s: c_int) -> c_int {
    senales::nucleo_senal_linux(s)
}

/// Indica a `kqueue_ffi` si el invitado ya instaló un manejador con `sigaction` para `linux_sig`.
#[no_mangle]
pub extern "C" fn emu_signal_has_guest_handler(linux_sig: c_int) -> c_int {
    let d = senales::senal_a_darwin(linux_sig);
    if !senales::es_senal_atrapable(d) {
        return 0;
    }
    c_int::from(SIG_HANDLER[d as usize].load(Ordering::Acquire) > 1)
}

/// Colector async-signal-safe de todas las señales atrapables del invitado (`SIGHUP`, `SIGINT`,
/// `SIGQUIT`, `SIGPIPE`, `SIGALRM`, `SIGTERM`, `SIGTSTP`, `SIGCONT`, `SIGCHLD`, `SIGTTIN`,
/// `SIGTTOU`, `SIGWINCH`, `SIGUSR1`, `SIGUSR2`, etc.).
///
/// - Si la señal interrumpió directamente código invitado (`prev_sel == 1`, incluso en un bucle
///   de CPU puro sin syscalls) y no está enmascarada, construye el marco Darwin directamente
///   sobre `uc` y salta a `_sigtramp` al volver por `tahoe_restorer`.
/// - Si interrumpió una syscall del anfitrión (`prev_sel == 0`) o estaba enmascarada, la registra
///   en `SIGNAL_EXTERNAL[darwin_sig]` (o en `ts.signal_pending` si fue `SI_TKILL`) para que el
///   epílogo de `on_sigsys` la entregue con la semántica exacta de `EINTR`/`SA_RESTART`.
extern "C" fn signal_collect_guest(sig: c_int, si: *mut c_void, uc: *mut c_void) {
    // SAFETY: manipula el byte TLS del hilo actual y lee `errno` de forma async-signal-safe.
    let (prev_sel, err_ptr, saved_errno) = unsafe {
        let p = tahoe_selector_get();
        tahoe_selector_set(0);
        let ep = __errno_location();
        (p, ep, *ep)
    };
    // SAFETY: `kq_signal_notify` es lock-free y seguro en manejadores de señal.
    unsafe { kq_signal_notify(sig) };

    let d = senales::senal_a_darwin(sig);
    if senales::es_senal_atrapable(d) && !si.is_null() {
        // SAFETY: en Linux x86_64 `siginfo_t` tiene `si_code` en +8, `si_pid` en +16 y `si_uid` en +20.
        let (si_code, si_pid, si_uid) = unsafe {
            let base = si.cast::<u8>();
            (
                base.add(8).cast::<c_int>().read(),
                base.add(16).cast::<c_int>().read(),
                base.add(20).cast::<u32>().read(),
            )
        };
        let is_user_info = si_code == SI_USER
            || si_code == SI_TKILL
            || (d == 20 && (1..=6).contains(&si_code));
        let value = if is_user_info && si_code != SI_KERNEL {
            SIGNAL_EXTERNAL_VALID
                | ((u64::from((si_pid as u32) & 0x3fff_ffff)) << 32)
                | u64::from(si_uid)
        } else {
            SIGNAL_EXTERNAL_KERNEL
        };
        let bit = 1u32 << (d - 1);
        let action = signal_action_atomic(d as usize);

        let mut delivered = false;
        if prev_sel != 0 && !uc.is_null() && action.handler > 1 {
            // SAFETY: `tahoe_ts_ptr_get` lee el campo `.tbss` del hilo sin llamar a glibc;
            // `uc_gregs_ptr` lee `RIP` del contexto interrumpido.
            let (ts_raw, rip, restorer_start) = unsafe {
                (
                    tahoe_ts_ptr_get().cast::<ThreadState>(),
                    uc_gregs_ptr(uc).add(REG_RIP).read(),
                    tahoe_restorer_addr() as usize as u64,
                )
            };
            let in_restorer = rip >= restorer_start && rip < restorer_start.wrapping_add(16);
            if !ts_raw.is_null() && !in_restorer {
                // SAFETY: propiedad exclusiva del hilo actual (no reentrante porque `ks.mask`
                // bloquea las señales atrapables durante `signal_collect_guest`).
                let ts = unsafe { &mut *ts_raw };
                if (ts.pthread_mask & bit) == 0
                    && !ts.signal_frames.is_null()
                    && !ts.signal_scratch.is_null()
                    && signal_deliver_uc(uc, ts, d, bit, value, None) == 0
                {
                    delivered = true;
                }
            }
        }
        if !delivered && action.handler > 1 {
            if si_code == SI_TKILL {
                // SAFETY: `tahoe_ts_ptr_get` lee `.tbss` del hilo actual sin candados.
                let ts_raw = unsafe { tahoe_ts_ptr_get().cast::<ThreadState>() };
                if !ts_raw.is_null() {
                    // SAFETY: propiedad exclusiva del hilo actual.
                    unsafe { (*ts_raw).signal_pending |= bit };
                } else {
                    let _ = SIGNAL_EXTERNAL[d as usize].compare_exchange(
                        0,
                        value,
                        Ordering::SeqCst,
                        Ordering::Relaxed,
                    );
                }
            } else {
                let _ = SIGNAL_EXTERNAL[d as usize].compare_exchange(
                    0,
                    value,
                    Ordering::SeqCst,
                    Ordering::Relaxed,
                );
            }
        }
    }

    // SAFETY: restaura `errno` y el selector SUD original antes de volver por `tahoe_restorer`.
    unsafe {
        *err_ptr = saved_errno;
        tahoe_selector_set(prev_sel);
    }
}

#[no_mangle]
pub extern "C" fn emu_signal_thread_enter() {
    let ts = thread_state();
    // SAFETY: publica `ts` en `.tbss` para acceso lock-free desde `signal_collect_guest`.
    unsafe { tahoe_ts_ptr_set((ts as *mut ThreadState).cast()) };
    let _ = ensure_signal_buffers(ts);
    if !ts.signal_registered {
        ts.signal_registered = true;
        SIGNAL_THREADS.fetch_add(1, Ordering::SeqCst);
    }
}

#[no_mangle]
pub extern "C" fn emu_signal_thread_done() {
    let Some(ts) = thread_state_opt() else {
        return;
    };
    // SAFETY: limpia el puntero `.tbss` antes de liberar los búferes del hilo.
    unsafe { tahoe_ts_ptr_set(ptr::null_mut()) };
    if ts.signal_registered {
        ts.signal_registered = false;
        let prev = SIGNAL_THREADS.fetch_sub(1, Ordering::SeqCst);
        if prev <= 1 {
            for slot in &SIGNAL_EXTERNAL {
                slot.store(0, Ordering::SeqCst);
            }
        }
    }
    ts.signal_pending = 0;
    ts.temp_mask_saved = None;
    ts.signal_depth = 0;
    ts.alt_sp = 0;
    ts.alt_size = 0;
    ts.alt_flags = 4;
    ts.pthread_mask = 0;
    if !ts.signal_frames.is_null() {
        // SAFETY: reservado con `mmap` en `ensure_signal_buffers`.
        unsafe {
            munmap(
                ts.signal_frames.cast(),
                mem::size_of::<SignalFramePrivate>() * SIGNAL_FRAMES_MAX,
            );
        }
        ts.signal_frames = ptr::null_mut();
    }
    if !ts.signal_scratch.is_null() {
        // SAFETY: reservado con `mmap` en `ensure_signal_buffers`.
        unsafe {
            munmap(
                ts.signal_scratch.cast(),
                mem::size_of::<SignalFramePrivate>(),
            );
        }
        ts.signal_scratch = ptr::null_mut();
    }
    if !ts.wq_data.is_null() {
        // SAFETY: reservado con `mmap` en `wq_run_job`.
        unsafe { munmap(ts.wq_data.cast(), WQ_DATA_SIZE + 4096) };
        ts.wq_data = ptr::null_mut();
    }
}

unsafe fn uc_gregs_ptr(uc: *mut c_void) -> *mut u64 {
    // SAFETY: `uc` es un `ucontext_t*` válido y `uc_mcontext.gregs` empieza en el offset 40.
    unsafe { uc.cast::<u8>().add(UC_GREGS_OFF).cast::<u64>() }
}

unsafe fn uc_fpregs_addr(uc: *mut c_void) -> u64 {
    // SAFETY: `uc` es un `ucontext_t*` válido y `uc_mcontext.fpregs` está en el offset 224.
    unsafe { uc.cast::<u8>().add(UC_FPREGS_OFF).cast::<u64>().read() }
}

unsafe fn uc_sigmask_ptr(uc: *mut c_void) -> *mut u8 {
    // SAFETY: `uc` es un `ucontext_t*` válido y `uc_sigmask` está en el offset 296 (128 bytes).
    unsafe { uc.cast::<u8>().add(UC_SIGMASK_OFF) }
}

fn signal_fp_read(uc: *mut c_void, out: Option<&mut [u8; SIGNAL_XSTATE_MAX]>) -> Result<u32, c_long> {
    // SAFETY: `uc` válido del manejador SIGSYS.
    let addr = unsafe { uc_fpregs_addr(uc) };
    if addr == 0 {
        return Err(-D_EFAULT);
    }
    let mut prefix = [0u8; 512];
    leer_invitado(addr, &mut prefix)?;
    let n = entrega_senal::nucleo_senal_xstate_largo(PrefijoFp { bytes: prefix });
    if n == 0 || (n as usize) > SIGNAL_XSTATE_MAX {
        return Err(-D_ENOTSUP);
    }
    if let Some(buf) = out {
        leer_invitado(addr, &mut buf[..n as usize])?;
    }
    if n > 512 {
        let magic = leer_u32(addr + u64::from(n) - 4)?;
        if magic != 0x4650_5845 {
            return Err(-D_EINVAL);
        }
    }
    Ok(n)
}

fn signal_stack_write(addr: u64, src: &[u8]) -> isize {
    let local = IoVec {
        iov_base: src.as_ptr() as *mut c_void,
        iov_len: src.len(),
    };
    let remote = IoVec {
        iov_base: addr as usize as *mut c_void,
        iov_len: src.len(),
    };
    // SAFETY: `process_vm_writev` respeta `PROT_WRITE` sobre la pila del invitado sin dereferenciar `addr`.
    unsafe {
        syscall(
            SYS_PROCESS_VM_WRITEV,
            pid_actual() as c_long,
            &local as *const IoVec,
            1usize,
            &remote as *const IoVec,
            1usize,
            0usize,
        ) as isize
    }
}

fn ensure_signal_buffers(ts: &mut ThreadState) -> bool {
    if ts.signal_frames.is_null() {
        let len = mem::size_of::<SignalFramePrivate>() * SIGNAL_FRAMES_MAX;
        // SAFETY: mapeo anónimo privado para la tabla privada de marcos de señal del hilo.
        let p = unsafe { mmap(ptr::null_mut(), len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0) };
        if p == MAP_FAILED {
            return false;
        }
        ts.signal_frames = p.cast();
    }
    if ts.signal_scratch.is_null() {
        let len = mem::size_of::<SignalFramePrivate>();
        // SAFETY: mapeo anónimo privado para el marco temporal de construcción.
        let p = unsafe { mmap(ptr::null_mut(), len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0) };
        if p == MAP_FAILED {
            return false;
        }
        ts.signal_scratch = p.cast();
    }
    true
}

fn signal_external_bits() -> u32 {
    let mut bits = 0u32;
    for s in 1..32i32 {
        if senales::es_senal_atrapable(s)
            && SIGNAL_EXTERNAL[s as usize].load(Ordering::Acquire) != 0
        {
            bits |= 1u32 << (s - 1);
        }
    }
    bits
}

fn signal_pending_ready(ts: &ThreadState, mask: u32) -> u32 {
    (ts.signal_pending | signal_external_bits()) & SIGNAL_SUPPORTED_BITS & !mask
}

/// Construye el marco de señal Darwin en la pila del invitado (o en la pila alterna si aplica
/// `SA_ONSTACK`) y redirige `uc` hacia `_sigtramp`. Seguro tanto desde `on_sigsys` como desde
/// `signal_collect_guest` (cuando `ts` ya tiene `signal_frames`/`signal_scratch` reservados).
fn signal_deliver_uc(
    uc: *mut c_void,
    ts: &mut ThreadState,
    signo: i32,
    bit: u32,
    external: u64,
    ctx_for_ruid: Option<*mut Ctx>,
) -> c_long {
    let action = signal_action_atomic(signo as usize);
    if action.handler == 1 {
        if external == 0 {
            ts.signal_pending &= !bit;
        }
        return 0;
    }
    let secret = SIGNAL_SECRET.load(Ordering::Acquire);
    if action.handler <= 1
        || action.tramp == 0
        || (action.flags & !SIGNAL_SUPPORTED_FLAGS) != 0
        || secret == 0
    {
        return -D_ENOTSUP;
    }
    // SAFETY: `uc` es válido (de `on_sigsys` o `signal_collect_guest`).
    let g = unsafe { uc_gregs_ptr(uc) };
    // SAFETY: `REG_RSP < 23`.
    let rsp = unsafe { g.add(REG_RSP).read() };

    let use_alt = (action.flags & 0x1) != 0 // SA_ONSTACK
        && (ts.alt_flags & 4) == 0          // !SS_DISABLE
        && (ts.alt_flags & 1) == 0          // !SS_ONSTACK
        && ts.alt_sp != 0
        && ts.alt_size >= 2048;

    let (sp, frame_top) = if use_alt {
        match entrega_senal::reservar_pila_alterna(ts.alt_sp, ts.alt_size, 56 + 104 + 712) {
            Ok(pair) => pair,
            Err(_) => return -D_EFAULT,
        }
    } else {
        let s = entrega_senal::nucleo_senal_pila(rsp, 56 + 104 + 712);
        if s == 0 || rsp >= 0x0000_8000_0000_0000 {
            return -D_EFAULT;
        }
        (s, rsp - 128)
    };
    if sp == 0 || frame_top >= 0x0000_8000_0000_0000 {
        return -D_EFAULT;
    }

    let mut rangos = Rangos { extremos: [0; 16] };
    for i in 0..ts.signal_depth {
        // SAFETY: `ts.signal_depth > 0` implica `ts.signal_frames` inicializado y `i < SIGNAL_FRAMES_MAX`.
        let fr = unsafe { &*ts.signal_frames.add(i) };
        rangos.extremos[i * 2] = fr.inicio;
        rangos.extremos[i * 2 + 1] = fr.fin;
    }
    let keep_u32 = marcos_activos::conservar(rangos, ts.signal_depth as u32, sp, frame_top);
    if keep_u32 == u32::MAX {
        return -D_EINVAL;
    }
    let keep = keep_u32 as usize;
    if keep >= SIGNAL_FRAMES_MAX {
        return -D_EAGAIN;
    }
    if ts.signal_frames.is_null() || ts.signal_scratch.is_null() {
        if ctx_for_ruid.is_none() || !ensure_signal_buffers(ts) {
            return -D_ENOMEM;
        }
    }
    // SAFETY: `signal_scratch` está garantizado no nulo.
    let f = unsafe { &mut *ts.signal_scratch };
    f.inicio = sp;
    f.fin = frame_top;
    let fp_len = match signal_fp_read(uc, Some(&mut f.fp)) {
        Ok(n) => n,
        Err(e) => return e,
    };
    f.fp_len = fp_len;
    // SAFETY: `uc_sigmask_ptr` apunta a 128 bytes legibles.
    unsafe { ptr::copy_nonoverlapping(uc_sigmask_ptr(uc), f.host_mask.as_mut_ptr(), UC_SIGMASK_LEN) };

    for (i, &reg_idx) in SIGNAL_REGS.iter().enumerate() {
        // SAFETY: `reg_idx < 18`.
        f.maquina.regs[i] = unsafe { g.add(reg_idx).read() };
    }
    f.maquina.regs[18] = 0x2b; // XNU USER64_CS
    f.maquina.regs[19] = 0;
    f.maquina.regs[20] = 0;

    let mut prefix = [0u8; 512];
    prefix.copy_from_slice(&f.fp[..512]);
    let bv = if f.fp_len > 512 {
        u64::from_le_bytes([
            f.fp[512], f.fp[513], f.fp[514], f.fp[515], f.fp[516], f.fp[517], f.fp[518], f.fp[519],
        ])
    } else {
        3
    };
    f.maquina.fp = entrega_senal::nucleo_senal_fp_inicial(PrefijoFp { bytes: prefix }, bv).bytes;

    f.uctx = frame_top - 56;
    let sip = f.uctx - 104;
    f.mc = sip - 712;
    if ts.signal_generation == u64::MAX {
        return -D_ENOTSUP;
    }
    ts.signal_generation += 1;
    f.token = f.uctx ^ secret ^ ts.signal_generation;

    // Si venimos de `sigsuspend`/`pselect`, el `ucontext` guarda la máscara ORIGINAL previa a la
    // espera para que `sigreturn` la restaure al volver del manejador.
    let saved_mask = ts.temp_mask_saved.take().unwrap_or(ts.pthread_mask);
    let old_onstack = i32::from((ts.alt_flags & 1) != 0);
    let uc_meta = Ucontext64 {
        onstack: old_onstack,
        sigmask: saved_mask,
        stack_sp: if use_alt { ts.alt_sp } else { sp },
        stack_size: if use_alt { ts.alt_size } else { 0 },
        stack_flags: if use_alt { 1 } else { ts.alt_flags & 1 },
        stack_relleno: 0,
        link: 0,
        mcsize: 712,
        mcontext: f.mc,
    };
    let bytes = entrega_senal::nucleo_senal_codificar(uc_meta, f.maquina);

    let mut info = [0u8; 104];
    let is_kernel = (external & SIGNAL_EXTERNAL_KERNEL_FLAG) != 0;
    let code: i32 = if is_kernel {
        0
    } else if signo == 20 {
        1 // CLD_EXITED
    } else {
        0x10001 // SI_USER de Darwin
    };
    let pid: i32 = if is_kernel {
        0
    } else if external != 0 {
        ((external >> 32) & 0x3fff_ffff) as i32
    } else {
        pid_actual()
    };
    let uid: u32 = if is_kernel {
        0
    } else if external != 0 {
        external as u32
    } else if let Some(c) = ctx_for_ruid {
        // SAFETY: `c` es válido cuando se llama desde `on_sigsys`.
        unsafe { emu_signal_ruid(c) }
    } else {
        // SAFETY: `cred_euid` no requiere contexto.
        unsafe { cred_euid() }
    };
    // SAFETY: `REG_RIP < 18`.
    let rip = unsafe { g.add(REG_RIP).read() };
    info[0..4].copy_from_slice(&signo.to_le_bytes());
    info[8..12].copy_from_slice(&code.to_le_bytes());
    info[12..16].copy_from_slice(&pid.to_le_bytes());
    info[16..20].copy_from_slice(&uid.to_le_bytes());
    info[24..32].copy_from_slice(&rip.to_le_bytes());
    info[48..56].copy_from_slice(&rsp.to_le_bytes());

    let ret_bytes = 0u64.to_le_bytes();
    if signal_stack_write(f.uctx, &bytes.uc) != 56
        || signal_stack_write(f.mc, &bytes.mc) != 712
        || signal_stack_write(sip, &info) != 104
        || signal_stack_write(sp, &ret_bytes) != 8
    {
        if keep < ts.signal_depth {
            for i in keep..ts.signal_depth {
                // SAFETY: `i < SIGNAL_FRAMES_MAX`.
                unsafe { (*ts.signal_frames.add(i)).token = 0 };
            }
            ts.signal_depth = keep;
            // SAFETY: formato literal y `_exit`.
            unsafe {
                logf_(c"    marco de señal solapado: escritura parcial, terminación controlada\n".as_ptr());
                _exit(128 + SIGSEGV);
            }
        }
        return -D_EFAULT;
    }

    for i in keep..ts.signal_depth {
        // SAFETY: `i < SIGNAL_FRAMES_MAX`.
        unsafe { (*ts.signal_frames.add(i)).token = 0 };
    }
    // SAFETY: `keep < SIGNAL_FRAMES_MAX`; copia `signal_scratch` al slot `keep`.
    unsafe { ptr::copy_nonoverlapping(ts.signal_scratch, ts.signal_frames.add(keep), 1) };
    ts.signal_depth = keep + 1;

    if external == 0 {
        ts.signal_pending &= !bit;
    }
    if use_alt {
        ts.alt_flags |= 1;
    }
    // SA_NODEFER (0x10): si no está activo, se bloquea la propia señal durante el manejador.
    let self_block = if (action.flags & 0x10) != 0 { 0 } else { bit };
    ts.pthread_mask |= action.mask | self_block;
    ts.pthread_mask &= !((1u32 << 8) | (1u32 << 16));

    // SA_RESETHAND (0x4): restablecer a SIG_DFL al entregar.
    if (action.flags & 0x4) != 0 {
        sigtab_publish(signo as usize, SignalAction::default());
        let ls = darwin_sig_to_linux(signo);
        if ls > 0 {
            // SAFETY: restablece a SIG_DFL en Linux sin bloquear candados.
            unsafe {
                let _ = tahoe_guest_sigaction(ls, signal_collect_guest, 0, 0);
            }
        }
    }

    // SAFETY: modifica los registros de retorno de `ucontext_t` del marco actual.
    unsafe {
        g.add(REG_RIP).write(action.tramp);
        g.add(REG_RSP).write(sp);
        g.add(REG_RDI).write(action.handler);
        g.add(REG_RSI).write(if action.flags & 0x40 != 0 { 30 } else { 1 });
        g.add(REG_RDX).write(signo as u64);
        g.add(REG_RCX).write(sip);
        g.add(REG_R8).write(f.uctx);
        g.add(REG_R9).write(f.token);
        let efl = g.add(REG_EFL).read();
        g.add(REG_EFL).write(efl & !(0x100 | 0x400 | 0x10000));
    }
    0
}

/// Instala temporalmente una máscara Darwin (usado por `pselect`) guardando la original para
/// restaurarla tras `select`/epílogo. Devuelve 1 si ya hay una señal entregable pendiente.
#[no_mangle]
pub extern "C" fn emu_signal_temp_mask_enter(mask: u32) -> c_int {
    let ts = thread_state();
    let saved = ts.pthread_mask;
    let clean = mask & !((1u32 << 8) | (1u32 << 16));
    ts.temp_mask_saved = Some(saved);
    ts.pthread_mask = clean;
    c_int::from(signal_pending_ready(ts, clean) != 0)
}

/// Decide qué hacer cuando una syscall BSD devolvió `-D_EINTR`:
/// - Devuelve `1` si la syscall debe reiniciarse (retrocediendo `RIP -= 2` antes del epílogo):
///   ocurre si la señal pendiente elegible tiene `SA_RESTART` y la syscall es reiniciable, o si
///   no hay ninguna señal invitada desbloqueada pendiente en una syscall reiniciable.
/// - Devuelve `0` si la syscall debe retornar `-EINTR` al invitado.
#[no_mangle]
pub unsafe extern "C" fn emu_signal_eintr_action(_c: *mut Ctx, bsd_num: u32) -> c_int {
    if !senales::es_syscall_reiniciable(bsd_num) {
        return 0;
    }
    let ts = thread_state();
    let ready = signal_pending_ready(ts, ts.pthread_mask);
    let Some(signo) = entrega_senal::elegir_senal(ready, 0, SIGNAL_SUPPORTED_BITS) else {
        // Interrupción espuria o por señal enmascarada: reintentar la syscall reiniciable.
        return 1;
    };
    let act = signal_action_atomic(signo as usize);
    c_int::from(act.handler > 1 && (act.flags & 0x2) != 0)
}

#[no_mangle]
pub unsafe extern "C" fn emu_signal_epilogue(c: *mut Ctx) -> c_long {
    let ts = thread_state();
    let mut ready = signal_pending_ready(ts, ts.pthread_mask);
    if ready == 0 {
        if let Some(saved) = ts.temp_mask_saved.take() {
            ts.pthread_mask = saved;
        }
        return 0;
    }
    // SAFETY: `c` y `(*c).uc` son válidos.
    let (nr, a0, a1, rax, efl, uc) = unsafe {
        let g = uc_gregs_ptr((*c).uc);
        (
            (*c).nr,
            (*c).a[0],
            (*c).a[1],
            g.add(REG_RAX).read(),
            g.add(REG_EFL).read(),
            (*c).uc,
        )
    };
    let is_kill = nr == ((2u64 << 24) | 37)
        && (a0 as i32) == pid_actual()
        && senales::es_senal_atrapable(a1 as i32)
        && rax == 0
        && (efl & 1) == 0;
    if is_kill {
        let s = a1 as i32;
        ready &= 1u32 << (s - 1);
        if ready == 0 {
            if let Some(saved) = ts.temp_mask_saved.take() {
                ts.pthread_mask = saved;
            }
            return 0;
        }
    }
    let Some(signo) = entrega_senal::elegir_senal(ready, 0, SIGNAL_SUPPORTED_BITS) else {
        if let Some(saved) = ts.temp_mask_saved.take() {
            ts.pthread_mask = saved;
        }
        return 0;
    };
    let bit = 1u32 << (signo - 1);
    let ext_val = SIGNAL_EXTERNAL[signo as usize].load(Ordering::SeqCst);
    let external = if (ts.signal_pending & bit) != 0 {
        0
    } else {
        ext_val
    };
    let err = signal_deliver_uc(uc, ts, signo, bit, external, Some(c));
    if err == 0 && external != 0 {
        let _ = SIGNAL_EXTERNAL[signo as usize].compare_exchange(
            external,
            0,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
    }
    if err != 0 && is_kill {
        ts.signal_pending &= !bit;
    }
    err
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_sigaction(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (s, new_addr, old_addr) = unsafe { ((*c).a[0] as i32, (*c).a[1], (*c).a[2]) };
    if s <= 0 || s >= 32 || s == 9 || s == 17 {
        return -D_EINVAL;
    }
    let mut tab = SIGTAB.bloquear();
    if old_addr != 0 {
        let cur = signal_action_atomic(s as usize);
        let mut old = [0u8; 16];
        old[0..8].copy_from_slice(&cur.handler.to_le_bytes());
        old[8..12].copy_from_slice(&cur.mask.to_le_bytes());
        old[12..16].copy_from_slice(&(cur.flags & 0x7f).to_le_bytes());
        if escribir_invitado(old_addr, &old).is_err() {
            return -D_EFAULT;
        }
    }
    if new_addr != 0 {
        let mut nw = [0u8; 24];
        if leer_invitado(new_addr, &mut nw).is_err() {
            return -D_EFAULT;
        }
        let next = SignalAction {
            handler: u64::from_le_bytes([nw[0], nw[1], nw[2], nw[3], nw[4], nw[5], nw[6], nw[7]]),
            tramp: u64::from_le_bytes([
                nw[8], nw[9], nw[10], nw[11], nw[12], nw[13], nw[14], nw[15],
            ]),
            mask: u32::from_le_bytes([nw[16], nw[17], nw[18], nw[19]]),
            flags: u32::from_le_bytes([nw[20], nw[21], nw[22], nw[23]]),
        };
        if senales::es_senal_atrapable(s) {
            if next.handler > 1
                && (next.tramp == 0 || (next.flags & !SIGNAL_SUPPORTED_FLAGS) != 0)
            {
                return -D_ENOTSUP;
            }
            if next.handler > 1 {
                let ts = thread_state();
                let _ = ensure_signal_buffers(ts);
            }
            let ls = darwin_sig_to_linux(s);
            if ls > 0 {
                let disp = if next.handler <= 1 {
                    next.handler as c_int
                } else {
                    2
                };
                let mut extra: c_ulong = 0;
                if s == 20 {
                    if (next.flags & 0x08) != 0 {
                        extra |= SA_NOCLDSTOP_LINUX;
                    }
                    if (next.flags & 0x20) != 0 {
                        extra |= SA_NOCLDWAIT_LINUX;
                    }
                }
                if s == 6 && disp == 0 {
                    // Conservar `on_sigabrt` como diagnóstico para `SIGABRT` en `SIG_DFL`.
                    // SAFETY: `on_sigabrt` es estático.
                    unsafe {
                        let _ = tahoe_sigaction(SIGABRT, on_sigabrt);
                    }
                } else {
                    // SAFETY: instala `SIG_DFL`, `SIG_IGN` o `signal_collect_guest` en Linux.
                    if unsafe { tahoe_guest_sigaction(ls, signal_collect_guest, disp, extra) } < 0 {
                        return err_darwin();
                    }
                }
            }
            if next.handler <= 1 {
                SIGNAL_EXTERNAL[s as usize].store(0, Ordering::SeqCst);
            }
        }
        tab[s as usize] = next;
        sigtab_publish(s as usize, next);
    }
    0
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_sigaltstack(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (new_addr, old_addr) = unsafe { ((*c).a[0], (*c).a[1]) };
    let ts = thread_state();
    if old_addr != 0 {
        let mut old = [0u8; 24];
        old[0..8].copy_from_slice(&ts.alt_sp.to_le_bytes());
        old[8..16].copy_from_slice(&ts.alt_size.to_le_bytes());
        old[16..20].copy_from_slice(&ts.alt_flags.to_le_bytes());
        if escribir_invitado(old_addr, &old).is_err() {
            return -D_EFAULT;
        }
    }
    if new_addr != 0 {
        let mut nw = [0u8; 24];
        if leer_invitado(new_addr, &mut nw).is_err() {
            return -D_EFAULT;
        }
        ts.alt_sp = u64::from_le_bytes([nw[0], nw[1], nw[2], nw[3], nw[4], nw[5], nw[6], nw[7]]);
        ts.alt_size = u64::from_le_bytes([
            nw[8], nw[9], nw[10], nw[11], nw[12], nw[13], nw[14], nw[15],
        ]);
        ts.alt_flags = i32::from_le_bytes([nw[16], nw[17], nw[18], nw[19]]);
    }
    0
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_sigreturn(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (uctx_arg, style, token_arg, uc) =
        unsafe { ((*c).a[0], (*c).a[1] as u32, (*c).a[2], (*c).uc) };
    let ts = thread_state();
    if style == UC_SET_ALT_STACK {
        ts.alt_flags |= 1;
        return 0;
    }
    if style == UC_RESET_ALT_STACK {
        ts.alt_flags &= !1;
        return 0;
    }
    if style != 30 || ts.signal_depth == 0 || ts.signal_frames.is_null() {
        return -D_EINVAL;
    }
    let mut return_index = None;
    for i in (0..ts.signal_depth).rev() {
        // SAFETY: `i < ts.signal_depth <= SIGNAL_FRAMES_MAX`.
        let fr = unsafe { &*ts.signal_frames.add(i) };
        if uctx_arg == fr.uctx && token_arg == fr.token {
            return_index = Some(i);
            break;
        }
    }
    let Some(ridx) = return_index else {
        return -D_EINVAL;
    };
    // SAFETY: `ridx < SIGNAL_FRAMES_MAX`.
    let f = unsafe { &mut *ts.signal_frames.add(ridx) };
    let mut bytes = MarcoBytes {
        uc: [0; 56],
        mc: [0; 712],
    };
    if leer_invitado(f.uctx, &mut bytes.uc).is_err() || leer_invitado(f.mc, &mut bytes.mc).is_err()
    {
        return -D_EFAULT;
    }
    let restored = entrega_senal::nucleo_senal_decodificar(bytes, f.maquina, f.mc);
    if restored.error != 0 {
        return -(restored.error as c_long);
    }
    let current_len = match signal_fp_read(uc, None) {
        Ok(n) => n,
        Err(e) => return e,
    };
    if current_len != f.fp_len {
        return -D_ENOTSUP;
    }
    f.fp[..512].copy_from_slice(&restored.maquina.fp);
    if f.fp_len > 512 {
        let mut bv = u64::from_le_bytes([
            f.fp[512], f.fp[513], f.fp[514], f.fp[515], f.fp[516], f.fp[517], f.fp[518], f.fp[519],
        ]);
        bv |= 3;
        f.fp[512..520].copy_from_slice(&bv.to_le_bytes());
    }
    // SAFETY: `uc` válido; escribimos `f.fp_len` bytes al `fpregs` del SIGSYS actual.
    let fp_addr = unsafe { uc_fpregs_addr(uc) };
    if escribir_invitado(fp_addr, &f.fp[..f.fp_len as usize]).is_err() {
        return -D_EFAULT;
    }
    // SAFETY: restaura registros generales y `uc_sigmask` en el `ucontext_t` del SIGSYS actual.
    unsafe {
        let g = uc_gregs_ptr(uc);
        for (i, &reg_idx) in SIGNAL_REGS.iter().enumerate() {
            g.add(reg_idx).write(restored.maquina.regs[i]);
        }
        ptr::copy_nonoverlapping(f.host_mask.as_ptr(), uc_sigmask_ptr(uc), UC_SIGMASK_LEN);
        (*c).context_restored = 1;
    }
    ts.pthread_mask = restored.mascara;
    ts.alt_flags = (ts.alt_flags & !1) | restored.onstack;
    for i in ridx..ts.signal_depth {
        // SAFETY: `i < SIGNAL_FRAMES_MAX`.
        unsafe { (*ts.signal_frames.add(i)).token = 0 };
    }
    ts.signal_depth = ridx;
    0
}

#[no_mangle]
pub unsafe extern "C" fn emu_signal_mask(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (how, set_addr, old_addr) = unsafe { ((*c).a[0], (*c).a[1], (*c).a[2]) };
    let ts = thread_state();
    let old = ts.pthread_mask;
    let set = if set_addr != 0 {
        match leer_u32(set_addr) {
            Ok(v) => v,
            Err(e) => return e,
        }
    } else {
        0
    };
    let packed = entrega_senal::nucleo_senal_mascara(old, set, how, u32::from(set_addr != 0));
    let err = (packed >> 32) as c_long;
    if err != 0 {
        return -err;
    }
    let next = packed as u32;
    if old_addr != 0 && escribir_u32(old_addr, old).is_err() {
        return -D_EFAULT;
    }
    ts.pthread_mask = next;
    0
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_pthread_sigmask(c: *mut Ctx) -> c_long {
    // SAFETY: delega con el mismo `c`.
    unsafe { emu_signal_mask(c) }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_sigpending(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let out_addr = unsafe { (*c).a[0] };
    let ts = thread_state();
    let z = ts.signal_pending | signal_external_bits();
    if escribir_u32(out_addr, z).is_ok() {
        0
    } else {
        -D_EFAULT
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_kill(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (target, s, uc) = unsafe { ((*c).a[0] as i32, (*c).a[1] as i32, (*c).uc) };
    if s == 0 {
        // SAFETY: syscall `kill(target, 0)` solo valida permisos/existencia.
        let r = unsafe { syscall(SYS_KILL, target as c_long, 0 as c_long) };
        return if r < 0 { err_darwin() } else { 0 };
    }
    if !(1..32).contains(&s) {
        return -D_EINVAL;
    }
    let ls = darwin_sig_to_linux(s);
    if ls < 0 {
        return -D_EINVAL;
    }
    let action = signal_action_atomic(s as usize);
    let me = pid_actual();
    if target == me {
        // Si otro hilo (p. ej. hilo principal de BIND `dig`/`nslookup`) espera esta señal en
        // `sigwait`, dirigirla por `tgkill` a ese hilo donde está bloqueada en Linux.
        let sw_tid = SIGWAIT_TID.load(Ordering::Acquire);
        if sw_tid != 0 && (SIGWAIT_MASK.load(Ordering::Acquire) & (1u32 << (s - 1))) != 0 && ls > 0 {
            // SAFETY: `tgkill` despierta directamente al hilo en `rt_sigtimedwait` sin matar el proceso.
            let r = unsafe { syscall(SYS_TGKILL, me as c_long, sw_tid as c_long, ls as c_long) };
            return if r < 0 { err_darwin() } else { 0 };
        }
        if action.handler == 1 {
            return 0;
        }
        if action.handler > 1 {
            if !senales::es_senal_atrapable(s)
                || SIGNAL_SECRET.load(Ordering::Acquire) == 0
                || action.tramp == 0
                || (action.flags & !SIGNAL_SUPPORTED_FLAGS) != 0
            {
                return -D_ENOTSUP;
            }
            if let Err(e) = signal_fp_read(uc, None) {
                return e;
            }
            thread_state().signal_pending |= 1u32 << (s - 1);
            return 0;
        }
        // Señales solo-Darwin (SIGEMT=7, SIGINFO=29) en SIG_DFL: SIGINFO se ignora en XNU.
        if ls == 0 {
            return 0;
        }
    }
    if ls == 0 {
        return 0;
    }
    // SAFETY: `SYS_kill` estándar (cubre procesos individuales y grupos `0`, `-1`, `-pg`; si
    // alcanza al propio proceso con manejador instalado, `signal_collect_guest` la recoge).
    let r = unsafe { syscall(SYS_KILL, target as c_long, ls as c_long) };
    if target != me && matches!(s, 1 | 2 | 3 | 6 | 9 | 15) {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    kill: <%d> envía la señal %d a %d%s\n".as_ptr(),
                me,
                s,
                target,
                if r < 0 { c" (falló)".as_ptr() } else { c"".as_ptr() },
            );
        }
    }
    if r < 0 { err_darwin() } else { 0 }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_pthread_kill(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (target_port, s, uc) = unsafe { ((*c).a[0] as u32, (*c).a[1] as i32, (*c).uc) };
    if s == 0 {
        return 0;
    }
    if s <= 0 || s >= 32 {
        return -D_EINVAL;
    }
    let action = signal_action_atomic(s as usize);
    if action.handler == 1 {
        return 0;
    }
    // Resolver el TID destino: puerto propio o 0 -> hilo actual; otro -> `KO_THREAD`.
    // SAFETY: `tahoe_g_thread_port_get` lee el puerto del hilo actual.
    let self_port = unsafe { tahoe_g_thread_port_get() };
    let self_tid = tid_actual();
    let target_tid = if target_port == 0 || target_port == self_port {
        self_tid
    } else {
        let mut kt: c_int = 0;
        let mut tid: i32 = 0;
        // SAFETY: `kobj_lookup` escribe en `kt` y `tid`.
        if unsafe { kobj_lookup(target_port, &mut kt, &mut tid) } != 0 && kt == KO_THREAD && tid > 0
        {
            c_long::from(tid)
        } else {
            self_tid
        }
    };
    if action.handler > 1 {
        if !senales::es_senal_atrapable(s)
            || SIGNAL_SECRET.load(Ordering::Acquire) == 0
            || action.tramp == 0
            || (action.flags & !SIGNAL_SUPPORTED_FLAGS) != 0
        {
            return -D_ENOTSUP;
        }
        if target_tid == self_tid {
            if let Err(e) = signal_fp_read(uc, None) {
                return e;
            }
            thread_state().signal_pending |= 1u32 << (s - 1);
            return 0;
        }
        let ls = darwin_sig_to_linux(s);
        if ls <= 0 {
            return -D_EINVAL;
        }
        // SAFETY: `SYS_tgkill` dirige la señal al hilo Linux destino (`signal_collect_guest`).
        let r = unsafe { syscall(SYS_TGKILL, pid_actual() as c_long, target_tid, ls as c_long) };
        return if r < 0 { err_darwin() } else { 0 };
    }
    if s == 6 {
        thread_state().guest_abort = true;
        // SAFETY: `uc` válido.
        unsafe { diag_crash(uc) };
        // SAFETY: `PR_SET_DUMPABLE = 4` desactiva core dumps del anfitrión para `abort()` invitado.
        unsafe { syscall(SYS_PRCTL, 4 as c_long, 0 as c_long, 0 as c_long, 0 as c_long, 0 as c_long) };
    }
    let ls = darwin_sig_to_linux(s);
    if ls <= 0 {
        return if ls == 0 { 0 } else { -D_EINVAL };
    }
    // SAFETY: `SYS_tgkill` al hilo destino.
    let r = unsafe { syscall(SYS_TGKILL, pid_actual() as c_long, target_tid, ls as c_long) };
    if r < 0 { err_darwin() } else { 0 }
}

// ---------------------------------------------------------------- diagnóstico y breakpoints

fn leer_archivo_chico(path: *const c_char, dst: &mut [u8]) -> usize {
    // SAFETY: `path` termina en NUL.
    let fd = unsafe { open(path, O_RDONLY | O_CLOEXEC) };
    if fd < 0 {
        return 0;
    }
    // SAFETY: `fd` abierto y `dst` escribible.
    let n = unsafe { read(fd, dst.as_mut_ptr(), dst.len()) };
    // SAFETY: cierra `fd`.
    unsafe { close(fd) };
    if n > 0 { n as usize } else { 0 }
}

fn names_match(file: *const c_char) -> bool {
    let mut nm = [0u8; 256];
    let n1 = leer_archivo_chico(file, &mut nm);
    if n1 == 0 {
        return false;
    }
    let mut cl = [0u8; 1024];
    let n2 = leer_archivo_chico(c"/proc/self/cmdline".as_ptr(), &mut cl);
    names_match_bytes(&nm[..n1], &cl[..n2])
}

#[no_mangle]
pub unsafe extern "C" fn trace_file_on(file: *const c_char) -> c_int {
    if file.is_null() {
        return 0;
    }
    // SAFETY: `file` es una cadena C válida.
    let fd = unsafe { open(file, O_RDONLY | O_CLOEXEC) };
    if fd < 0 {
        return 0;
    }
    let mut probe = [0u8; 1];
    // SAFETY: lee 1 byte para comprobar si está vacío.
    let n = unsafe { read(fd, probe.as_mut_ptr(), 1) };
    // SAFETY: cierra `fd`.
    unsafe { close(fd) };
    if n == 0 {
        1
    } else {
        c_int::from(names_match(file))
    }
}

static DIAG_TARGET_CACHE: AtomicI8 = AtomicI8::new(-1);
static MSG_TRACE_CACHE: AtomicI8 = AtomicI8::new(-1);
static DIAG_ALL_CACHE: AtomicI8 = AtomicI8::new(-1);

#[no_mangle]
pub extern "C" fn diag_target() -> c_int {
    let v = DIAG_TARGET_CACHE.load(Ordering::Relaxed);
    if v >= 0 {
        return c_int::from(v);
    }
    let w = i8::from(names_match(c"/dev/shm/tahoe-stacks".as_ptr()));
    DIAG_TARGET_CACHE.store(w, Ordering::Relaxed);
    c_int::from(w)
}

#[no_mangle]
pub extern "C" fn msg_trace() -> c_int {
    let v = MSG_TRACE_CACHE.load(Ordering::Relaxed);
    if v >= 0 {
        return c_int::from(v);
    }
    let w = i8::from(names_match(c"/dev/shm/tahoe-msg-trace".as_ptr()));
    MSG_TRACE_CACHE.store(w, Ordering::Relaxed);
    c_int::from(w)
}

#[no_mangle]
pub extern "C" fn diag_all() -> c_int {
    let v = DIAG_ALL_CACHE.load(Ordering::Relaxed);
    if v >= 0 {
        return c_int::from(v);
    }
    // SAFETY: cadena literal NUL-terminada.
    let on = unsafe { access(c"/dev/shm/tahoe-stacks-all".as_ptr(), F_OK) == 0 };
    let w = i8::from(on);
    DIAG_ALL_CACHE.store(w, Ordering::Relaxed);
    c_int::from(w)
}

fn crash_messages() {
    const CACHE: u64 = 0x7ff8_0000_0000;
    let io = leer_u32(CACHE + 0x1c0).unwrap_or(0);
    let mut ic = leer_u32(CACHE + 0x1c4).unwrap_or(0);
    if ic > 10000 {
        ic = 0;
    }
    for i in 0..=ic {
        let (mh, pathoff) = if i == ic {
            (0x1_0000_0000u64, 0u32)
        } else {
            let Ok(h) = leer_u64(CACHE + u64::from(io) + u64::from(i) * 32) else {
                continue;
            };
            let Ok(po) = leer_u32(CACHE + u64::from(io) + u64::from(i) * 32 + 24) else {
                continue;
            };
            (h, po)
        };
        let mut hdr = [0u8; 32];
        if leer_invitado(mh, &mut hdr).is_err() {
            continue;
        }
        let magic = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        if magic != 0xfeed_facf {
            continue;
        }
        let ncmds = u32::from_le_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]);
        let mut lc = mh + 32;
        for _ in 0..ncmds.min(128) {
            let mut cmd = [0u8; 8];
            if leer_invitado(lc, &mut cmd).is_err() {
                break;
            }
            let ctype = u32::from_le_bytes([cmd[0], cmd[1], cmd[2], cmd[3]]);
            let csize = u32::from_le_bytes([cmd[4], cmd[5], cmd[6], cmd[7]]);
            if csize < 8 {
                break;
            }
            if ctype == 0x19 {
                let nsect = leer_u32(lc + 64).unwrap_or(0);
                for s in 0..nsect.min(64) {
                    let so = lc + 72 + u64::from(s) * 80;
                    let mut sname = [0u8; 16];
                    if leer_invitado(so, &mut sname).is_err() {
                        continue;
                    }
                    if cstr_bytes(&sname) != b"__crash_info" {
                        continue;
                    }
                    let addr = leer_u64(so + 32).unwrap_or(0);
                    let m1 = leer_u64(addr + 8).unwrap_or(0);
                    let m2 = leer_u64(addr + 32).unwrap_or(0);
                    let mut t1 = [0u8; 300];
                    let mut t2 = [0u8; 300];
                    if m1 != 0 {
                        // SAFETY: `t1` es escribible.
                        let _ = unsafe { safe_string(m1, t1.as_mut_ptr().cast(), t1.len()) };
                    }
                    if m2 != 0 {
                        // SAFETY: `t2` es escribible.
                        let _ = unsafe { safe_string(m2, t2.as_mut_ptr().cast(), t2.len()) };
                    }
                    if t1[0] != 0 || t2[0] != 0 {
                        let mut path = [0u8; 160];
                        if pathoff != 0 {
                            // SAFETY: `path` es escribible.
                            let _ = unsafe {
                                safe_string(CACHE + u64::from(pathoff), path.as_mut_ptr().cast(), path.len())
                            };
                        } else {
                            copiar_cstr(&mut path, &[b"ejecutable"]);
                        }
                        let pb = cstr_bytes(&path);
                        let base_off = pb.iter().rposition(|&b| b == b'/').map_or(0, |p| p + 1);
                        // SAFETY: cadenas NUL-terminadas con formato literal.
                        unsafe {
                            logf_(
                                c"    abort <%d>: [%s] \"%s\"%s%s\n".as_ptr(),
                                pid_actual(),
                                path.as_ptr().add(base_off),
                                t1.as_ptr(),
                                if t2[0] != 0 { c" / ".as_ptr() } else { c"".as_ptr() },
                                t2.as_ptr(),
                            );
                        }
                    }
                }
            }
            lc = lc.wrapping_add(u64::from(csize));
        }
    }
}

fn plausible_returns(rsp: u64, max: usize) {
    let mut sk = [0u8; 8192];
    // SAFETY: `safe_read` valida `rsp` y escribe en `sk`.
    let got = unsafe { safe_read(rsp, sk.as_mut_ptr().cast(), sk.len()) };
    if got <= 0 {
        return;
    }
    let words = (got as usize) / 8;
    let mut shown = 0usize;
    for k in 0..words {
        if shown >= max {
            break;
        }
        let a = u64::from_le_bytes([
            sk[k * 8],
            sk[k * 8 + 1],
            sk[k * 8 + 2],
            sk[k * 8 + 3],
            sk[k * 8 + 4],
            sk[k * 8 + 5],
            sk[k * 8 + 6],
            sk[k * 8 + 7],
        ]);
        let mut pre = [0u8; 6];
        if a >= 6 && leer_invitado(a - 6, &mut pre).is_ok() && es_llamada_plausible(a, &pre) {
            // SAFETY: formato literal.
            unsafe { logf_(c" 0x%lx".as_ptr(), a as c_ulong) };
            shown += 1;
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn diag_stack(uc: *mut c_void, what: *const c_char) {
    if uc.is_null() || what.is_null() {
        return;
    }
    // SAFETY: `what` es una cadena C válida.
    if unsafe { CStr::from_ptr(what) }.to_bytes() == b"abort" {
        crash_messages();
    }
    // SAFETY: `uc` es un `ucontext_t*` válido.
    let g = unsafe { uc_gregs_ptr(uc) };
    let reg = |i: usize| -> u64 {
        // SAFETY: `i < 18`.
        unsafe { g.add(i).read() }
    };
    let rip = reg(REG_RIP);
    let rsp = reg(REG_RSP);
    let rbp = reg(REG_RBP);

    let mut sk = [0u8; 16384];
    // SAFETY: `safe_read` valida `rsp`.
    let got = unsafe { safe_read(rsp, sk.as_mut_ptr().cast(), sk.len()) };
    let words = if got > 0 { (got as usize) / 8 } else { 0 };
    // SAFETY: formatos literales.
    unsafe {
        logf_(
            c"    %s <%d>: rip=0x%llx rsp=0x%llx rbp=0x%llx pila:".as_ptr(),
            what,
            pid_actual(),
            rip,
            rsp,
            rbp,
        );
        for k in 0..words.min(14) {
            let v = u64::from_le_bytes([
                sk[k * 8],
                sk[k * 8 + 1],
                sk[k * 8 + 2],
                sk[k * 8 + 3],
                sk[k * 8 + 4],
                sk[k * 8 + 5],
                sk[k * 8 + 6],
                sk[k * 8 + 7],
            ]);
            logf_(c" %lx".as_ptr(), v as c_ulong);
        }
        logf_(
            c"\n    %s <%d>: rax=%llx rbx=%llx rcx=%llx rdx=%llx rsi=%llx rdi=%llx r8=%llx r12=%llx r13=%llx r14=%llx r15=%llx"
                .as_ptr(),
            what,
            pid_actual(),
            reg(REG_RAX),
            reg(REG_RBX),
            reg(REG_RCX),
            reg(REG_RDX),
            reg(REG_RSI),
            reg(REG_RDI),
            reg(REG_R8),
            reg(REG_R12),
            reg(REG_R13),
            reg(REG_R14),
            reg(REG_R15),
        );
        logf_(c"\n    %s <%d>: marcos (rbp):".as_ptr(), what, pid_actual());
    }
    let mut fp = rbp;
    for _ in 0..32 {
        if fp == 0 {
            break;
        }
        let mut fr = [0u8; 16];
        if leer_invitado(fp, &mut fr).is_err() {
            break;
        }
        let next_fp = u64::from_le_bytes([fr[0], fr[1], fr[2], fr[3], fr[4], fr[5], fr[6], fr[7]]);
        let ret = u64::from_le_bytes([
            fr[8], fr[9], fr[10], fr[11], fr[12], fr[13], fr[14], fr[15],
        ]);
        if ret == 0 {
            break;
        }
        // SAFETY: formato literal.
        unsafe { logf_(c" 0x%lx".as_ptr(), ret as c_ulong) };
        if next_fp <= fp {
            break;
        }
        fp = next_fp;
    }
    // SAFETY: formato literal.
    unsafe { logf_(c"\n    %s <%d>: llamadas plausibles:".as_ptr(), what, pid_actual()) };
    let mut shown = 0usize;
    for k in 0..words {
        if shown >= 24 {
            break;
        }
        let a = u64::from_le_bytes([
            sk[k * 8],
            sk[k * 8 + 1],
            sk[k * 8 + 2],
            sk[k * 8 + 3],
            sk[k * 8 + 4],
            sk[k * 8 + 5],
            sk[k * 8 + 6],
            sk[k * 8 + 7],
        ]);
        let mut pre = [0u8; 6];
        if a >= 6 && leer_invitado(a - 6, &mut pre).is_ok() && es_llamada_plausible(a, &pre) {
            // SAFETY: formato literal.
            unsafe { logf_(c" 0x%lx".as_ptr(), a as c_ulong) };
            shown += 1;
        }
    }
    // SAFETY: formato literal.
    unsafe { logf_(c"\n".as_ptr()) };
}

#[no_mangle]
pub unsafe extern "C" fn diag_crash(uc: *mut c_void) {
    // SAFETY: delega con el mismo `uc`.
    unsafe { diag_stack(uc, c"abort".as_ptr()) };
}

extern "C" fn on_dump(_sig: c_int, _si: *mut c_void, v: *mut c_void) {
    // SAFETY: conmuta el selector SUD a ALLOW durante el manejador.
    let sel = unsafe { tahoe_selector_get() };
    unsafe { tahoe_selector_set(0) };

    // SAFETY: lectura de `t_cur` del hilo actual.
    let c = unsafe { tahoe_t_cur_get() };
    let mut rsp = 0u64;
    let mut fp = 0u64;
    let mut uca = 0u64;

    if !c.is_null() {
        if let (Ok(nr), Ok(u)) = (
            leer_u64(c as usize as u64),
            leer_u64((c as usize as u64) + 56),
        ) {
            if u != 0 {
                uca = u;
                let rip = leer_u64(u + (UC_GREGS_OFF + REG_RIP * 8) as u64).unwrap_or(0);
                rsp = leer_u64(u + (UC_GREGS_OFF + REG_RSP * 8) as u64).unwrap_or(0);
                fp = leer_u64(u + (UC_GREGS_OFF + REG_RBP * 8) as u64).unwrap_or(0);
                let a0 = leer_u64((c as usize as u64) + 8).unwrap_or(0);
                let a1 = leer_u64((c as usize as u64) + 16).unwrap_or(0);
                let a2 = leer_u64((c as usize as u64) + 24).unwrap_or(0);
                let clase = nr >> 24;
                let num = nr & 0xff_ffff;
                if clase == 2 && matches!(num, 5 | 398 | 463 | 464) {
                    let mut p = [0u8; 256];
                    let _ = leer_invitado(if num >= 463 { a1 } else { a0 }, &mut p[..255]);
                    // SAFETY: formato literal con `p` NUL-terminado.
                    unsafe {
                        logf_(
                            c"    HILO <%d:%ld> en llamada clase=%lu num=%lu rip=0x%lx \"%s\"\n"
                                .as_ptr(),
                            pid_actual(),
                            tid_actual(),
                            clase as c_ulong,
                            num as c_ulong,
                            rip as c_ulong,
                            p.as_ptr(),
                        );
                    }
                } else if clase == 1 && num == 47 {
                    let a5 = leer_u64((c as usize as u64) + 48).unwrap_or(0);
                    // SAFETY: formato literal.
                    unsafe {
                        logf_(
                            c"    HILO <%d:%ld> en llamada clase=%lu num=%lu rip=0x%lx args=%lx,%lx,%lx recibe en 0x%x\n"
                                .as_ptr(),
                            pid_actual(),
                            tid_actual(),
                            clase as c_ulong,
                            num as c_ulong,
                            rip as c_ulong,
                            a0 as c_ulong,
                            a1 as c_ulong,
                            a2 as c_ulong,
                            (a5 >> 32) as u32,
                        );
                    }
                } else {
                    // SAFETY: formato literal.
                    unsafe {
                        logf_(
                            c"    HILO <%d:%ld> en llamada clase=%lu num=%lu rip=0x%lx args=%lx,%lx,%lx\n"
                                .as_ptr(),
                            pid_actual(),
                            tid_actual(),
                            clase as c_ulong,
                            num as c_ulong,
                            rip as c_ulong,
                            a0 as c_ulong,
                            a1 as c_ulong,
                            a2 as c_ulong,
                        );
                    }
                }
            }
        }
    }
    if uca == 0 && !v.is_null() {
        // SAFETY: `v` es el `ucontext_t*` de la señal.
        unsafe {
            let g = uc_gregs_ptr(v);
            let rip = g.add(REG_RIP).read();
            rsp = g.add(REG_RSP).read();
            if rip >= 0x1_0000_0000 {
                fp = g.add(REG_RBP).read();
            }
            logf_(
                c"    HILO <%d:%ld> ejecutando rip=0x%lx\n".as_ptr(),
                pid_actual(),
                tid_actual(),
                rip as c_ulong,
            );
        }
    }
    if fp != 0 {
        let mut ln = [0u8; 1024];
        let mut pos = 0usize;
        let mut d1 = [0u8; 20];
        let mut d2 = [0u8; 20];
        pos += copiar_cstr(
            &mut ln[pos..],
            &[
                b"    HILO <",
                formatear_u64_dec(pid_actual() as u64, &mut d1),
                b":",
                formatear_u64_dec(tid_actual() as u64, &mut d2),
                b"> marcos (rbp):",
            ],
        );
        for _ in 0..24 {
            if fp == 0 || pos + 24 >= ln.len() {
                break;
            }
            let mut fr = [0u8; 16];
            if leer_invitado(fp, &mut fr).is_err() {
                break;
            }
            let nfp = u64::from_le_bytes([fr[0], fr[1], fr[2], fr[3], fr[4], fr[5], fr[6], fr[7]]);
            let ret = u64::from_le_bytes([
                fr[8], fr[9], fr[10], fr[11], fr[12], fr[13], fr[14], fr[15],
            ]);
            if ret == 0 {
                break;
            }
            let mut hb = [0u8; 16];
            pos += copiar_cstr(&mut ln[pos..], &[b" 0x", formatear_u64_hex(ret, &mut hb)]);
            if nfp <= fp {
                break;
            }
            fp = nfp;
        }
        // SAFETY: `ln` termina en NUL.
        unsafe { logf_(c"%s\n".as_ptr(), ln.as_ptr()) };
    } else if rsp != 0 && uca != 0 {
        plausible_returns(rsp, 16);
        // SAFETY: formato literal.
        unsafe { logf_(c"\n".as_ptr()) };
    }
    // SAFETY: restaura selector SUD.
    unsafe { tahoe_selector_set(sel) };
}

fn senalar_otros_hilos(sig: c_int) {
    let me = tid_actual();
    // SAFETY: cadena literal NUL-terminada.
    let dfd = unsafe { open(c"/proc/self/task".as_ptr(), O_RDONLY | O_DIRECTORY | O_CLOEXEC) };
    if dfd < 0 {
        return;
    }
    let mut buf = [0u8; 4096];
    let pid = pid_actual() as c_long;
    loop {
        // SAFETY: `dfd` válido y `buf` escribible.
        let n = unsafe { syscall(SYS_GETDENTS64, dfd as c_long, buf.as_mut_ptr(), buf.len()) };
        if n <= 0 {
            break;
        }
        let mut pos = 0usize;
        while pos + 19 < n as usize {
            let reclen = u16::from_ne_bytes([buf[pos + 16], buf[pos + 17]]) as usize;
            if reclen < 19 || pos + reclen > n as usize {
                break;
            }
            let nm = cstr_bytes(&buf[pos + 19..pos + reclen]);
            if let Some(t) = parsear_i64_dec(nm) {
                if t > 0 && t != me {
                    // SAFETY: `SYS_tgkill` al hilo hermano.
                    unsafe { syscall(SYS_TGKILL, pid, t as c_long, sig as c_long) };
                }
            }
            pos += reclen;
        }
    }
    // SAFETY: cierra `dfd`.
    unsafe { close(dfd) };
}

extern "C" fn on_dump_all(_sig: c_int, si: *mut c_void, v: *mut c_void) {
    // SAFETY: selector SUD.
    let sel = unsafe { tahoe_selector_get() };
    unsafe {
        tahoe_selector_set(0);
        port_dump_queues();
    }
    senalar_otros_hilos(SIGRTMIN_LINUX + 4);
    // SAFETY: restaura selector.
    unsafe { tahoe_selector_set(sel) };
    on_dump(SIGRTMIN_LINUX + 4, si, v);
}

struct BrkTable {
    addr: [u64; MAX_BRK],
    orig: [u8; MAX_BRK],
    n: usize,
}
static BRK_TAB: Cerrojo<BrkTable> = Cerrojo::nuevo(BrkTable {
    addr: [0; MAX_BRK],
    orig: [0; MAX_BRK],
    n: 0,
});

fn brk_poke(a: u64, v: u8) {
    let pg = (a & !4095u64) as usize as *mut c_void;
    // SAFETY: modifica 1 byte de código invitado para breakpoint de diagnóstico `tahoe-break`.
    unsafe {
        mprotect(pg, 8192, PROT_READ | PROT_WRITE | PROT_EXEC);
        ptr::write_volatile(a as usize as *mut u8, v);
        mprotect(pg, 8192, PROT_READ | PROT_EXEC);
    }
}

extern "C" fn on_sigtrap(_sig: c_int, _si: *mut c_void, v: *mut c_void) {
    // SAFETY: selector SUD.
    let sel = unsafe { tahoe_selector_get() };
    unsafe { tahoe_selector_set(0) };
    if v.is_null() {
        unsafe { tahoe_selector_set(sel) };
        return;
    }
    // SAFETY: `v` es un `ucontext_t*` válido.
    let g = unsafe { uc_gregs_ptr(v) };
    let ts = thread_state();
    if ts.brk_step >= 0 {
        let addr = BRK_TAB.bloquear().addr[ts.brk_step as usize];
        brk_poke(addr, 0xcc);
        ts.brk_step = -1;
        // SAFETY: limpia TF en RFLAGS.
        unsafe { g.add(REG_EFL).write(g.add(REG_EFL).read() & !0x100) };
    } else {
        // SAFETY: lee RIP.
        let at = unsafe { g.add(REG_RIP).read().wrapping_sub(1) };
        let hit = {
            let tab = BRK_TAB.bloquear();
            (0..tab.n).find(|&i| tab.addr[i] == at).map(|i| (i, tab.orig[i]))
        };
        if let Some((idx, orig)) = hit {
            // SAFETY: lee registros de `ucontext_t`.
            unsafe {
                logf_(
                    c"    BRK <%d:%ld> 0x%lx rax=%llx rbx=%llx rcx=%llx rdx=%llx rsi=%llx rdi=%llx r8=%llx r12=%llx r13=%llx r14=%llx r15=%llx\n"
                        .as_ptr(),
                    pid_actual(),
                    tid_actual(),
                    at as c_ulong,
                    g.add(REG_RAX).read(),
                    g.add(REG_RBX).read(),
                    g.add(REG_RCX).read(),
                    g.add(REG_RDX).read(),
                    g.add(REG_RSI).read(),
                    g.add(REG_RDI).read(),
                    g.add(REG_R8).read(),
                    g.add(REG_R12).read(),
                    g.add(REG_R13).read(),
                    g.add(REG_R14).read(),
                    g.add(REG_R15).read(),
                );
            }
            brk_poke(at, orig);
            // SAFETY: retrocede RIP y activa TF para ejecutar la instrucción paso a paso.
            unsafe {
                g.add(REG_RIP).write(at);
                g.add(REG_EFL).write(g.add(REG_EFL).read() | 0x100);
            }
            ts.brk_step = idx as i32;
        }
    }
    // SAFETY: restaura selector SUD.
    unsafe { tahoe_selector_set(sel) };
}

#[no_mangle]
pub extern "C" fn diag_breakpoints() {
    if diag_target() == 0 && !names_match(c"/dev/shm/tahoe-brk-who".as_ptr()) {
        return;
    }
    // SAFETY: registra manejadores de volcado.
    unsafe {
        tahoe_sigaction(SIGRTMIN_LINUX + 4, on_dump);
        tahoe_sigaction(SIGRTMIN_LINUX + 5, on_dump_all);
    }
    let mut buf = [0u8; 2048];
    let n = leer_archivo_chico(c"/dev/shm/tahoe-break".as_ptr(), &mut buf);
    if n == 0 {
        return;
    }
    // SAFETY: abre `/proc/self/mem` para leer el byte original antes de parchear.
    let mf = unsafe { open(c"/proc/self/mem".as_ptr(), O_RDONLY | O_CLOEXEC) };
    if mf < 0 {
        return;
    }
    let mut tab = BRK_TAB.bloquear();
    for line in buf[..n].split(|&b| b == b'\n') {
        if tab.n >= MAX_BRK {
            break;
        }
        let a = parsear_u64_hex(line);
        if a == 0 {
            continue;
        }
        let mut o = 0u8;
        // SAFETY: `mf` abierto y `o` escribible.
        if unsafe { pread(mf, (&mut o as *mut u8).cast(), 1, a as i64) } != 1 {
            continue;
        }
        let i = tab.n;
        tab.addr[i] = a;
        tab.orig[i] = o;
        tab.n += 1;
    }
    let total = tab.n;
    let addrs = tab.addr;
    drop(tab);
    // SAFETY: cierra `mf`.
    unsafe { close(mf) };
    if total == 0 {
        return;
    }
    // SAFETY: instala `SIGTRAP`.
    unsafe { tahoe_sigaction(SIGTRAP, on_sigtrap) };
    for &a in &addrs[..total] {
        brk_poke(a, 0xcc);
    }
    // SAFETY: formato literal.
    unsafe { logf_(c"    BRK <%d>: %d puntos puestos\n".as_ptr(), pid_actual(), total as c_int) };
}

static DUMP_THREADS_DONE: AtomicBool = AtomicBool::new(false);

#[no_mangle]
pub extern "C" fn diag_dump_threads() {
    if diag_target() == 0 || DUMP_THREADS_DONE.swap(true, Ordering::AcqRel) {
        return;
    }
    // SAFETY: instala volcado y vuelca puertos.
    unsafe {
        tahoe_sigaction(SIGRTMIN_LINUX + 4, on_dump);
        port_dump_queues();
    }
    senalar_otros_hilos(SIGRTMIN_LINUX + 4);
    let ts = Timespec {
        tv_sec: 0,
        tv_nsec: 200_000_000,
    };
    // SAFETY: espera 200 ms a que los hilos terminen de volcar.
    unsafe { nanosleep(&ts, ptr::null_mut()) };
}

extern "C" fn on_sigabrt(sig: c_int, si: *mut c_void, v: *mut c_void) {
    // SAFETY: selector SUD a ALLOW.
    unsafe { tahoe_selector_set(0) };
    let guest_ab = thread_state_opt().is_some_and(|t| t.guest_abort);
    if !guest_ab {
        let (si_code, si_pid) = if !si.is_null() {
            // SAFETY: offsets de `siginfo_t` en Linux x86_64.
            unsafe {
                let b = si.cast::<u8>();
                (b.add(8).cast::<c_int>().read(), b.add(16).cast::<c_int>().read())
            }
        } else {
            (0, 0)
        };
        // SAFETY: formato literal y `backtrace` sobre búfer en pila.
        unsafe {
            logf_(
                c"    SIGABRT del anfitrión <%d:%ld> código=%d de pid %d\n".as_ptr(),
                pid_actual(),
                tid_actual(),
                si_code,
                si_pid,
            );
            let mut bt = [ptr::null_mut::<c_void>(); 32];
            let n = backtrace(bt.as_mut_ptr(), 32).max(0) as usize;
            logf_(c"    SIGABRT <%d> pila de tahoe-run:".as_ptr(), pid_actual());
            for &p in &bt[..n] {
                logf_(c" %p".as_ptr(), p);
            }
            logf_(c"\n".as_ptr());
        }
        on_dump(sig, si, v);
    }
    let dfl = KernelSigAction {
        handler: ptr::null(),
        flags: 0,
        restorer: ptr::null(),
        mask: 0,
    };
    // SAFETY: restaura SIG_DFL y reenvía SIGABRT a este hilo.
    unsafe {
        syscall(
            SYS_RT_SIGACTION,
            SIGABRT as c_long,
            &dfl as *const KernelSigAction,
            0usize,
            8usize,
        );
        syscall(SYS_TGKILL, pid_actual() as c_long, tid_actual(), SIGABRT as c_long);
    }
}

// ---------------------------------------------------------------- procesos: identidad, límites, fork, wait4, pipe

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_work_interval_ctl(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (op, arg, len) = unsafe { ((*c).a[0] as u32, (*c).a[2], (*c).a[3]) };
    match op {
        4 => {
            let mut p = [0u8; 16];
            if leer_invitado(arg, &mut p).is_err() {
                return -D_EFAULT;
            }
            let id = WORK_INTERVAL_NEXT_ID.fetch_add(1, Ordering::Relaxed);
            // SAFETY: `alloc_port` seguro.
            let port = unsafe { alloc_port() };
            p[0..8].copy_from_slice(&id.to_le_bytes());
            p[8..12].copy_from_slice(&port.to_le_bytes());
            if escribir_invitado(arg, &p).is_ok() {
                0
            } else {
                -D_EFAULT
            }
        }
        9 => {
            if arg != 0 && len >= 4 {
                let _ = escribir_u32(arg, 0);
            }
            0
        }
        _ => 0,
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_bsdthread_register(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let a = unsafe { (*c).a };
    THREAD_START_FN.store(a[0], Ordering::Release);
    WQTHREAD_FN.store(a[1], Ordering::Release);
    PTHREAD_SIZE.store(a[2], Ordering::Release);
    if a[3] != 0 {
        if let Ok(v) = leer_u32(a[3].wrapping_add(24)) {
            TSD_OFFSET.store(v, Ordering::Release);
        }
        if let Ok(v) = leer_u32(a[3].wrapping_add(32)) {
            MACH_THREAD_SELF_OFFSET.store(v, Ordering::Release);
        }
        // SAFETY: inicialización única de `dispatch_queue_offset` en `bsdthread_register`.
        unsafe { dispatch_queue_offset = a[5] };
        let _ = escribir_u32(a[3].wrapping_add(44), 0x100 | 3);
    }
    // SAFETY: lectura de `trace_all`.
    if unsafe { trace_all != 0 } {
        unsafe {
            logf_(
                c"    bsdthread_register: tsd_offset=0x%x mts_offset=0x%x\n".as_ptr(),
                TSD_OFFSET.load(Ordering::Relaxed),
                MACH_THREAD_SELF_OFFSET.load(Ordering::Relaxed),
            );
            logf_(
                c"    bsdthread_register: start=0x%lx wq=0x%lx pthread_size=0x%lx\n".as_ptr(),
                a[0] as c_ulong,
                a[1] as c_ulong,
                a[2] as c_ulong,
            );
        }
    }
    0x4000_00df
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_gettimeofday(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (tv_addr, tz_addr, abs_addr) = unsafe { ((*c).a[0], (*c).a[1], (*c).a[2]) };
    if tv_addr != 0 {
        let ts = candado::reloj(CLOCK_REALTIME);
        let mut tv = [0u8; 16];
        tv[0..8].copy_from_slice(&ts.tv_sec.to_le_bytes());
        tv[8..16].copy_from_slice(&(ts.tv_nsec / 1000).to_le_bytes());
        if escribir_invitado(tv_addr, &tv).is_err() {
            return -D_EFAULT;
        }
    }
    if tz_addr != 0 {
        let _ = escribir_invitado(tz_addr, &[0u8; 8]);
    }
    if abs_addr != 0 {
        let ts = candado::reloj(CLOCK_MONOTONIC);
        let t = (ts.tv_sec as u64)
            .wrapping_mul(1_000_000_000)
            .wrapping_add(ts.tv_nsec as u64);
        let _ = escribir_u64(abs_addr, t);
    }
    0
}

fn shm_host_name(addr: u64, out: &mut [u8; 400]) -> Result<(), c_long> {
    // SAFETY: fuerza la inicialización de la región de puertos (`TAHOE_PORTS_OWNER`).
    unsafe { port_exists(0) };
    let mut g = [0u8; 256];
    // SAFETY: `safe_string` lee de forma segura la ruta invitada.
    if unsafe { safe_string(addr, g.as_mut_ptr().cast(), g.len()) } != 0 {
        return Err(-D_EFAULT);
    }
    // SAFETY: cadena literal NUL-terminada.
    let env = unsafe { getenv(c"TAHOE_PORTS_OWNER".as_ptr()) };
    let owner = if env.is_null() {
        b"x".as_slice()
    } else {
        // SAFETY: `getenv` devuelve una cadena C válida.
        unsafe { CStr::from_ptr(env) }.to_bytes()
    };
    sanear_nombre_shm(owner, cstr_bytes(&g), out);
    Ok(())
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_shm_open(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (name_addr, oflag, mode) = unsafe { ((*c).a[0], (*c).a[1] as c_int, (*c).a[2] as c_uint) };
    let mut h = [0u8; 400];
    if let Err(e) = shm_host_name(name_addr, &mut h) {
        return e;
    }
    // SAFETY: `h` termina en NUL; `darwin_open_flags` convierte banderas.
    let fd = unsafe { open(h.as_ptr().cast(), darwin_open_flags(oflag) | O_CLOEXEC, mode) };
    // SAFETY: `trace_all`.
    if unsafe { trace_all != 0 } {
        unsafe { logf_(c"    shm_open -> %s = %d\n".as_ptr(), h.as_ptr(), fd) };
    }
    if fd < 0 { err_darwin() } else { fd as c_long }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_shm_unlink(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let name_addr = unsafe { (*c).a[0] };
    let mut h = [0u8; 400];
    if let Err(e) = shm_host_name(name_addr, &mut h) {
        return e;
    }
    // SAFETY: `h` termina en NUL.
    if unsafe { unlink(h.as_ptr().cast()) } != 0 {
        err_darwin()
    } else {
        0
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_ioctl_stub(c: *mut Ctx) -> c_long {
    // SAFETY: `c` y `trace_all`.
    if unsafe { trace_all != 0 } {
        unsafe {
            logf_(
                c"    ioctl(fd=%d, 0x%lx)\n".as_ptr(),
                (*c).a[0] as c_int,
                (*c).a[1] as c_ulong,
            );
        }
    }
    -D_ENOTTY
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_socket_stub(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (mut dom, ty, proto) = unsafe { ((*c).a[0] as c_int, (*c).a[1] as c_int, (*c).a[2] as c_int) };
    if dom == 30 {
        dom = AF_INET6;
    }
    // SAFETY: `SYS_socket` estándar.
    let r = unsafe { syscall(SYS_SOCKET, dom as c_long, ty as c_long, proto as c_long) };
    if r < 0 { err_darwin() } else { r }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_connect_stub(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (fd, sa_addr, len) = unsafe { ((*c).a[0] as c_int, (*c).a[1], (*c).a[2] as u32) };
    let mut sa = [0u8; 128];
    if len < 2 || (len as usize) > sa.len() || leer_invitado(sa_addr, &mut sa[..len as usize]).is_err()
    {
        return -D_EFAULT;
    }
    if sa[1] != 1 {
        return -47; // EAFNOSUPPORT
    }
    let mut un = SockAddrUn {
        fam: 1,
        path: [0; 108],
    };
    let pl = ((len as usize) - 2).min(un.path.len() - 1);
    un.path[..pl].copy_from_slice(&sa[2..2 + pl]);
    // SAFETY: `un` es un `sockaddr_un` válido de `2 + pl + 1` bytes.
    let r = unsafe {
        syscall(
            SYS_CONNECT,
            fd as c_long,
            &un as *const SockAddrUn,
            (2 + pl + 1) as c_long,
        )
    };
    if r < 0 { err_darwin() } else { 0 }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_getppid(_c: *mut Ctx) -> c_long {
    // SAFETY: `getppid` no tiene precondiciones.
    unsafe { getppid() as c_long }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_getpgrp(_c: *mut Ctx) -> c_long {
    // SAFETY: `getpgrp` no tiene precondiciones.
    unsafe { getpgrp() as c_long }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_getpgid(c: *mut Ctx) -> c_long {
    // SAFETY: `c` válido y `SYS_getpgid`.
    let r = unsafe { syscall(SYS_GETPGID, (*c).a[0] as c_int as c_long) };
    if r < 0 { err_darwin() } else { r }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_setpgid(c: *mut Ctx) -> c_long {
    // SAFETY: `c` válido y `SYS_setpgid`.
    let r = unsafe { syscall(SYS_SETPGID, (*c).a[0] as c_int as c_long, (*c).a[1] as c_int as c_long) };
    if r < 0 { err_darwin() } else { 0 }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_getsid(c: *mut Ctx) -> c_long {
    // SAFETY: `c` válido y `SYS_getsid`.
    let r = unsafe { syscall(SYS_GETSID, (*c).a[0] as c_int as c_long) };
    if r < 0 { err_darwin() } else { r }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_setsid(_c: *mut Ctx) -> c_long {
    // SAFETY: `SYS_setsid`.
    let r = unsafe { syscall(SYS_SETSID) };
    if r < 0 { err_darwin() } else { r }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_umask(c: *mut Ctx) -> c_long {
    // SAFETY: `c` válido y `umask`.
    unsafe { umask((*c).a[0] as c_uint) as c_long }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_getrlimit(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (darwin_res, out_addr) = unsafe { ((*c).a[0] as i32, (*c).a[1]) };
    let Some(r) = linux_rlimit(darwin_res) else {
        return -D_EINVAL;
    };
    let mut rl = LinuxRLimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `rl` es escribible.
    if unsafe { getrlimit(r, &mut rl) } != 0 {
        return err_darwin();
    }
    let out = rlimit_a_darwin(rl.rlim_cur, rl.rlim_max, darwin_res);
    let mut bytes = [0u8; 16];
    bytes[0..8].copy_from_slice(&out[0].to_le_bytes());
    bytes[8..16].copy_from_slice(&out[1].to_le_bytes());
    if escribir_invitado(out_addr, &bytes).is_ok() {
        0
    } else {
        -D_EFAULT
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_setrlimit(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (darwin_res, in_addr) = unsafe { ((*c).a[0] as i32, (*c).a[1]) };
    let Some(r) = linux_rlimit(darwin_res) else {
        return -D_EINVAL;
    };
    let mut raw = [0u8; 16];
    if leer_invitado(in_addr, &mut raw).is_err() {
        return -D_EINVAL;
    }
    let cur = u64::from_le_bytes([
        raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
    ]);
    let max = u64::from_le_bytes([
        raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15],
    ]);
    let Some((lc, lm)) = rlimit_desde_darwin(cur, max, r) else {
        return 0;
    };
    let rl = LinuxRLimit {
        rlim_cur: lc,
        rlim_max: lm,
    };
    // SAFETY: `rl` válido.
    if unsafe { setrlimit(r, &rl) } == 0 {
        0
    } else {
        err_darwin()
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_setitimer(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (which, new_addr, old_addr) = unsafe { ((*c).a[0] as c_int, (*c).a[1], (*c).a[2]) };
    if !(0..=2).contains(&which) {
        return -D_EINVAL;
    }
    let mut nv = LinuxITimerVal {
        it_interval: LinuxTimeval {
            tv_sec: 0,
            tv_usec: 0,
        },
        it_value: LinuxTimeval {
            tv_sec: 0,
            tv_usec: 0,
        },
    };
    if new_addr != 0 {
        let mut b = [0u8; 32];
        if leer_invitado(new_addr, &mut b).is_err() {
            return -D_EFAULT;
        }
        let (s0, u0, s1, u1) = itimerval_desde_darwin(&b);
        nv.it_interval = LinuxTimeval {
            tv_sec: s0,
            tv_usec: u0,
        };
        nv.it_value = LinuxTimeval {
            tv_sec: s1,
            tv_usec: u1,
        };
    }
    let mut ov = MaybeUninit::<LinuxITimerVal>::zeroed();
    // SAFETY: `nv` y `ov` válidos.
    if unsafe { setitimer(which, &nv, ov.as_mut_ptr()) } != 0 {
        return -D_EINVAL;
    }
    if old_addr != 0 {
        // SAFETY: inicializado por `setitimer`.
        let ov = unsafe { ov.assume_init() };
        let b = itimerval_a_darwin(
            ov.it_interval.tv_sec,
            ov.it_interval.tv_usec,
            ov.it_value.tv_sec,
            ov.it_value.tv_usec,
        );
        if escribir_invitado(old_addr, &b).is_err() {
            return -D_EFAULT;
        }
    }
    0
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_getitimer(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (which, out_addr) = unsafe { ((*c).a[0] as c_int, (*c).a[1]) };
    if !(0..=2).contains(&which) {
        return -D_EINVAL;
    }
    let mut v = MaybeUninit::<LinuxITimerVal>::zeroed();
    // SAFETY: `v` escribible.
    if unsafe { getitimer(which, v.as_mut_ptr()) } != 0 {
        return -D_EINVAL;
    }
    // SAFETY: inicializado por `getitimer`.
    let v = unsafe { v.assume_init() };
    let b = itimerval_a_darwin(
        v.it_interval.tv_sec,
        v.it_interval.tv_usec,
        v.it_value.tv_sec,
        v.it_value.tv_usec,
    );
    if escribir_invitado(out_addr, &b).is_ok() {
        0
    } else {
        -D_EFAULT
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_getrusage(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (who, out_addr) = unsafe { ((*c).a[0] as c_int, (*c).a[1]) };
    if who != 0 && who != -1 {
        return -D_EINVAL;
    }
    let mut ru = MaybeUninit::<LinuxRUsage>::zeroed();
    // SAFETY: `RUSAGE_SELF = 0`, `RUSAGE_CHILDREN = -1`, `ru` escribible.
    if unsafe { getrusage(who, ru.as_mut_ptr()) } != 0 {
        return err_darwin();
    }
    // SAFETY: inicializado por `getrusage`.
    let mut ru = unsafe { ru.assume_init() };
    ru.ru_maxrss = ru.ru_maxrss.saturating_mul(1024);
    // SAFETY: `LinuxRUsage` es POD de 144 bytes sin padding sin inicializar (`zeroed`).
    let bytes = unsafe { slice::from_raw_parts((&ru as *const LinuxRUsage).cast::<u8>(), 144) };
    if escribir_invitado(out_addr, bytes).is_ok() {
        0
    } else {
        -D_EFAULT
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_memorystatus_get_level(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let out_addr = unsafe { (*c).a[0] };
    let mut buf = [0u8; 4096];
    let n = leer_archivo_chico(c"/proc/meminfo".as_ptr(), &mut buf);
    let lvl = parsear_meminfo_porcentaje(&buf[..n]);
    if escribir_u32(out_addr, lvl as u32).is_ok() {
        0
    } else {
        -D_EFAULT
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_fork(c: *mut Ctx) -> c_long {
    let guard = SIGTAB.bloquear();
    // SAFETY: `SYS_fork` directo manteniendo la interceptación SUD.
    let p = unsafe { syscall(SYS_FORK) };
    let fork_errno = errno_linux();
    if p == 0 {
        mem::forget(guard);
        // SAFETY: único hilo vivo tras `fork` en el hijo; reinicia todos los cerrojos locales.
        unsafe {
            SIGTAB.reiniciar_tras_fork();
            WL_STATE.reiniciar_tras_fork();
            WQ_POOL.reiniciar_tras_fork();
            UWAIT.reiniciar_tras_fork();
            THREAD_KEY_INIT.reiniciar_tras_fork();
        }
    } else {
        drop(guard);
    }
    if p < 0 {
        // SAFETY: `darwin_errno` es puro.
        return -(unsafe { darwin_errno(fork_errno) } as c_long);
    }
    if p == 0 {
        SIGNAL_THREADS.store(1, Ordering::SeqCst);
        let ts = thread_state();
        // SAFETY: publica el puntero `ThreadState` en `.tbss` del hijo tras `fork`.
        unsafe { tahoe_ts_ptr_set((ts as *mut ThreadState).cast()) };
        ts.signal_registered = true;
        ts.signal_pending = 0;
        ts.temp_mask_saved = None;
        for slot in &SIGNAL_EXTERNAL {
            slot.store(0, Ordering::SeqCst);
        }
        // SAFETY: reinicia descriptores/estado del hijo tras `fork`.
        unsafe {
            memfd_reopen();
            ports_forked_child();
            fileport_forked_child();
            reenable_dispatch();
            thread_reg_forked_child();
        }
    }
    // SAFETY: `c` es válido.
    unsafe {
        (*c).has_ret2 = 1;
        (*c).ret2 = u64::from(p == 0);
        if p == 0 { getppid() as c_long } else { p }
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_wait4(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (pid, st_addr, opt, ru_addr) =
        unsafe { ((*c).a[0] as c_int, (*c).a[1], (*c).a[2] as i32, (*c).a[3]) };
    let lopt = wait4_opciones_a_linux(opt);
    let mut st: c_int = 0;
    let mut ru = MaybeUninit::<LinuxRUsage>::zeroed();
    let rup = if ru_addr != 0 {
        ru.as_mut_ptr()
    } else {
        ptr::null_mut()
    };
    // SAFETY: `SYS_wait4` con punteros válidos.
    let r = unsafe { syscall(SYS_WAIT4, pid as c_long, &mut st as *mut c_int, lopt as c_long, rup) };
    if r < 0 {
        return err_darwin();
    }
    if r > 0 && (st & 0x7f) != 0 && (st & 0x7f) != 0x7f {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    fin <%ld> por la señal %d de Linux (lo recoge %d)\n".as_ptr(),
                r,
                st & 0x7f,
                pid_actual(),
            );
        }
    }
    if st_addr != 0 && r > 0 {
        let ds = senales::nucleo_wait_estado(st);
        if escribir_u32(st_addr, ds as u32).is_err() {
            return -D_EFAULT;
        }
    }
    if ru_addr != 0 && r > 0 {
        // SAFETY: inicializado por `SYS_wait4`.
        let mut ruv = unsafe { ru.assume_init() };
        ruv.ru_maxrss = ruv.ru_maxrss.saturating_mul(1024);
        // SAFETY: `LinuxRUsage` de 144 bytes.
        let bytes =
            unsafe { slice::from_raw_parts((&ruv as *const LinuxRUsage).cast::<u8>(), 144) };
        if escribir_invitado(ru_addr, bytes).is_err() {
            return -D_EFAULT;
        }
    }
    r
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_pipe(c: *mut Ctx) -> c_long {
    let mut fds = [0 as c_int; 2];
    // SAFETY: `fds` escribible.
    if unsafe { pipe(fds.as_mut_ptr()) } != 0 {
        return err_darwin();
    }
    // SAFETY: `c` es válido.
    unsafe {
        (*c).has_ret2 = 1;
        (*c).ret2 = fds[1] as u64;
    }
    fds[0] as c_long
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_getpeername_stub(_c: *mut Ctx) -> c_long {
    -38 // ENOTSOCK
}

// ---------------------------------------------------------------- execve y posix_spawn

fn host_path(guest: &[u8], out: &mut [u8]) {
    let skip = super::fs2::tahoe_resolve_skip(guest);
    let g = &guest[skip..];
    let mut gc = [0u8; 4096];
    copiar_cstr(&mut gc, &[g]);
    // SAFETY: `gc` termina en NUL y `out` tiene `out.len()` bytes.
    if unsafe { tahoe_metal_path(gc.as_ptr().cast(), out.as_mut_ptr().cast(), out.len()) } != 0 {
        return;
    }
    // SAFETY: `tahoe_root` es fijo desde el arranque.
    let root = unsafe { tahoe_root };
    if !root.is_null()
        && g.first() == Some(&b'/')
        && unsafe { tahoe_host_passthrough(gc.as_ptr().cast()) } == 0
    {
        // SAFETY: `root` es cadena C válida.
        let rb = unsafe { CStr::from_ptr(root) }.to_bytes();
        copiar_cstr(out, &[rb, g]);
        return;
    }
    copiar_cstr(out, &[g]);
}

fn psfa_host(guest: &[u8], out: &mut [u8]) {
    if guest == b"/dev/console" {
        // SAFETY: cadena literal NUL-terminada.
        let p: &[u8] = if unsafe { access(c"/dev/shm/tahoe-console".as_ptr(), W_OK) == 0 } {
            b"/dev/shm/tahoe-console"
        } else {
            b"/dev/null"
        };
        copiar_cstr(out, &[p]);
        return;
    }
    let mut tmp = [0u8; 1100];
    host_path(guest, &mut tmp);
    let mut al = [0u8; 64];
    // SAFETY: `tmp` termina en NUL y `al` es escribible.
    let res = unsafe { tahoe_dev_alias(tmp.as_ptr().cast(), al.as_mut_ptr().cast(), al.len()) };
    // SAFETY: `res` apunta a cadena C válida (`tmp` o `al`).
    let rb = unsafe { CStr::from_ptr(res) }.to_bytes();
    copiar_cstr(out, &[rb]);
}

struct SpawnConfig {
    fa: [SpawnAccion; 32],
    fa_n: usize,
    cloexec_default: bool,
    setpgroup: bool,
    pgroup: i32,
    setsigdef: bool,
    sigdefault: u32,
    setsigmask: bool,
    sigmask: u32,
    setsid: bool,
    special_env: [[u8; 32]; 8],
    special_n: usize,
}

impl SpawnConfig {
    fn vacio() -> Self {
        Self {
            fa: core::array::from_fn(|_| SpawnAccion {
                tipo: 0,
                fd: 0,
                argumento: 0,
                oflag: 0,
                modo: 0,
                ruta: [0; 1024],
            }),
            fa_n: 0,
            cloexec_default: false,
            setpgroup: false,
            pgroup: 0,
            setsigdef: false,
            sigdefault: 0,
            setsigmask: false,
            sigmask: 0,
            setsid: false,
            special_env: [[0; 32]; 8],
            special_n: 0,
        }
    }
}

fn read_file_actions(addr: u64, size: u64, cfg: &mut SpawnConfig) -> c_long {
    cfg.fa_n = 0;
    if addr == 0 {
        return if size != 0 { -D_EFAULT } else { 0 };
    }
    if size < 8 || addr > u64::MAX - size {
        return -D_EINVAL;
    }
    let mut hdr = [0u8; 8];
    if leer_invitado(addr, &mut hdr).is_err() {
        return -D_EFAULT;
    }
    let cap = i32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let cnt = i32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    let hdr_res = spawn::cabecera(cap, cnt, size, 32);
    let hdr_err = (hdr_res >> 32) as c_long;
    if hdr_err != 0 {
        return -hdr_err;
    }
    let n = (hdr_res & 0xffff_ffff) as usize;
    for i in 0..n {
        let mut raw = [0u8; 1040];
        if leer_invitado(addr + 8 + (i as u64) * PSFA_SIZE, &mut raw).is_err() {
            return -D_EFAULT;
        }
        let dec = spawn::leer(BytesAccion { bytes: raw });
        if dec.error != 0 {
            return -(dec.error as c_long);
        }
        cfg.fa[i] = dec.accion;
    }
    cfg.fa_n = n;
    0
}

fn for_each_open_fd(mut f: impl FnMut(c_int) -> Result<(), c_int>) -> Result<(), c_int> {
    // SAFETY: abre `/proc/self/fd`.
    let dfd = unsafe { open(c"/proc/self/fd".as_ptr(), O_RDONLY | O_DIRECTORY | O_CLOEXEC) };
    if dfd < 0 {
        return Err(errno_linux());
    }
    let mut buf = [0u8; 4096];
    let mut err: Result<(), c_int> = Ok(());
    loop {
        // SAFETY: `dfd` abierto y `buf` escribible.
        let n = unsafe { syscall(SYS_GETDENTS64, dfd as c_long, buf.as_mut_ptr(), buf.len()) };
        if n < 0 {
            err = Err(errno_linux());
            break;
        }
        if n == 0 {
            break;
        }
        let mut pos = 0usize;
        while pos + 19 < n as usize {
            let reclen = u16::from_ne_bytes([buf[pos + 16], buf[pos + 17]]) as usize;
            if reclen < 19 || pos + reclen > n as usize {
                break;
            }
            let nm = cstr_bytes(&buf[pos + 19..pos + reclen]);
            if nm.first() != Some(&b'.') {
                if let Some(v) = parsear_i64_dec(nm) {
                    if v >= 0 && v < i64::from(FD_INTERNAL_BASE) && (v as c_int) != dfd {
                        if let Err(e) = f(v as c_int) {
                            err = Err(e);
                            break;
                        }
                    }
                }
            }
            pos += reclen;
        }
        if err.is_err() {
            break;
        }
    }
    // SAFETY: cierra `dfd`.
    let ce = unsafe { close(dfd) };
    if err.is_ok() && ce != 0 {
        err = Err(errno_linux());
    }
    err
}

fn psfa_build(cfg: &SpawnConfig, fa: &mut PosixSpawnFileActions) -> c_long {
    // SAFETY: inicializa `posix_spawn_file_actions_t`.
    let mut pe = unsafe { posix_spawn_file_actions_init(fa) };
    if pe != 0 {
        return -(unsafe { darwin_errno(pe) } as c_long);
    }
    let mut plan = spawn::plan_nuevo();
    let mut cerrados = [0 as c_int; 32];
    let mut ncerrados = 0usize;

    for i in 0..cfg.fa_n {
        let f = &cfg.fa[i];
        let mut hp = [0u8; 1100];
        let path_b = cstr_bytes(&f.ruta);
        pe = match f.tipo {
            PSFA_OPEN => {
                psfa_host(path_b, &mut hp);
                // SAFETY: `fa` inicializado y `hp` NUL-terminado.
                let e = unsafe {
                    posix_spawn_file_actions_addopen(
                        fa,
                        f.fd,
                        hp.as_ptr().cast(),
                        darwin_open_flags(f.oflag),
                        u32::from(f.modo),
                    )
                };
                plan = spawn::plan_agregar(plan, f.fd);
                e
            }
            PSFA_CLOSE => {
                // SAFETY: `fa` inicializado.
                let e = unsafe { posix_spawn_file_actions_addclose(fa, f.fd) };
                if ncerrados < cerrados.len() {
                    cerrados[ncerrados] = f.fd;
                    ncerrados += 1;
                }
                e
            }
            PSFA_DUP2 => {
                // SAFETY: `fa` inicializado.
                let e = unsafe { posix_spawn_file_actions_adddup2(fa, f.fd, f.argumento) };
                plan = spawn::plan_agregar(plan, f.argumento);
                e
            }
            PSFA_INHERIT => {
                // SAFETY: `fa` inicializado.
                let e = unsafe { posix_spawn_file_actions_adddup2(fa, f.fd, f.fd) };
                plan = spawn::plan_agregar(plan, f.fd);
                e
            }
            PSFA_CHDIR => {
                psfa_host(path_b, &mut hp);
                // SAFETY: `fa` inicializado y `hp` NUL-terminado.
                unsafe { posix_spawn_file_actions_addchdir_np(fa, hp.as_ptr().cast()) }
            }
            PSFA_FCHDIR => {
                // SAFETY: `fa` inicializado.
                unsafe { posix_spawn_file_actions_addfchdir_np(fa, f.fd) }
            }
            _ => EINVAL,
        };
        if pe == 0 && plan.error != 0 {
            pe = plan.error;
        }
        if pe != 0 {
            // SAFETY: libera `fa` en error.
            unsafe { posix_spawn_file_actions_destroy(fa) };
            return -(unsafe { darwin_errno(pe) } as c_long);
        }
    }

    if cfg.cloexec_default {
        let res = for_each_open_fd(|fd| {
            if cerrados[..ncerrados].contains(&fd) || spawn::plan_contiene(plan, fd) != 0 {
                return Ok(());
            }
            // SAFETY: `fa` inicializado.
            let e = unsafe { posix_spawn_file_actions_addclose(fa, fd) };
            if e != 0 { Err(e) } else { Ok(()) }
        });
        if let Err(e) = res {
            // SAFETY: libera `fa` en error.
            unsafe { posix_spawn_file_actions_destroy(fa) };
            return -(unsafe { darwin_errno(e) } as c_long);
        }
    }
    0
}

fn psfa_apply_here(cfg: &SpawnConfig) -> c_long {
    let mut plan = spawn::plan_nuevo();
    for i in 0..cfg.fa_n {
        let f = &cfg.fa[i];
        let mut hp = [0u8; 1100];
        let path_b = cstr_bytes(&f.ruta);
        let mut target: Option<c_int> = None;
        match f.tipo {
            PSFA_OPEN => {
                psfa_host(path_b, &mut hp);
                // SAFETY: `SYS_openat` con `hp` NUL-terminado.
                let n = unsafe {
                    syscall(
                        SYS_OPENAT,
                        AT_FDCWD as c_long,
                        hp.as_ptr(),
                        (darwin_open_flags(f.oflag) & !O_CLOEXEC) as c_long,
                        u32::from(f.modo) as c_long,
                    ) as c_int
                };
                if n < 0 {
                    return err_darwin();
                }
                if n != f.fd {
                    // SAFETY: `dup2` + `close`.
                    let r = unsafe { dup2(n, f.fd) };
                    let saved = errno_linux();
                    unsafe { close(n) };
                    if r < 0 {
                        return -(unsafe { darwin_errno(saved) } as c_long);
                    }
                }
                target = Some(f.fd);
            }
            PSFA_CLOSE => {
                // SAFETY: `close`.
                if unsafe { close(f.fd) } != 0 {
                    return err_darwin();
                }
            }
            PSFA_DUP2 => {
                // SAFETY: `dup2`.
                if unsafe { dup2(f.fd, f.argumento) } < 0 {
                    return err_darwin();
                }
                target = Some(f.argumento);
            }
            PSFA_INHERIT => {
                // SAFETY: `fcntl(F_GETFD / F_SETFD)`.
                let fl = unsafe { fcntl(f.fd, F_GETFD) };
                if fl < 0 || unsafe { fcntl(f.fd, F_SETFD, fl & !FD_CLOEXEC) } < 0 {
                    return err_darwin();
                }
                target = Some(f.fd);
            }
            PSFA_CHDIR => {
                psfa_host(path_b, &mut hp);
                // SAFETY: `chdir` con `hp` NUL-terminado.
                if unsafe { chdir(hp.as_ptr().cast()) } != 0 {
                    return err_darwin();
                }
            }
            PSFA_FCHDIR => {
                // SAFETY: `fchdir`.
                if unsafe { fchdir(f.fd) } != 0 {
                    return err_darwin();
                }
            }
            _ => return -D_EINVAL,
        }
        if let Some(t) = target {
            plan = spawn::plan_agregar(plan, t);
            if plan.error != 0 {
                return -(plan.error as c_long);
            }
        }
    }
    if cfg.cloexec_default {
        let res = for_each_open_fd(|fd| {
            if spawn::plan_contiene(plan, fd) != 0 {
                return Ok(());
            }
            // SAFETY: marca `FD_CLOEXEC`.
            let fl = unsafe { fcntl(fd, F_GETFD) };
            if fl < 0 {
                return Err(errno_linux());
            }
            if unsafe { fcntl(fd, F_SETFD, fl | FD_CLOEXEC) } < 0 {
                return Err(errno_linux());
            }
            Ok(())
        });
        if let Err(e) = res {
            // SAFETY: `darwin_errno` traduce el errno Linux de `for_each_open_fd`.
            return -(unsafe { darwin_errno(e) } as c_long);
        }
    }
    0
}

fn read_strv(addr: u64, max: usize) -> (*mut *mut c_char, usize) {
    // SAFETY: reserva array de `max + 1` punteros inicializado a nulo.
    let v = unsafe { calloc(max + 1, mem::size_of::<*mut c_char>()) }.cast::<*mut c_char>();
    if v.is_null() {
        return (ptr::null_mut(), 0);
    }
    let mut n = 0usize;
    let tmp = unsafe { malloc(131072) };
    if tmp.is_null() {
        return (v, 0);
    }
    while addr != 0 && n < max {
        let Ok(p) = leer_u64(addr.wrapping_add((8 * n) as u64)) else {
            break;
        };
        if p == 0 {
            break;
        }
        // SAFETY: `tmp` tiene 131072 bytes escribibles.
        if unsafe { safe_string(p, tmp.cast(), 131072) } != 0 {
            break;
        }
        // SAFETY: `tmp` fue NUL-terminada por `safe_string`.
        let bs = unsafe { CStr::from_ptr(tmp.cast()) }.to_bytes();
        // SAFETY: `n < max`.
        unsafe { v.add(n).write(dup_cstr_malloc(bs)) };
        n += 1;
    }
    // SAFETY: libera `tmp`.
    unsafe { free(tmp.cast()) };
    (v, n)
}

fn free_strv(v: *mut *mut c_char, n: usize) {
    if v.is_null() {
        return;
    }
    for i in 0..n {
        // SAFETY: cada entrada fue creada con `dup_cstr_malloc`.
        let p = unsafe { v.add(i).read() };
        if !p.is_null() {
            unsafe { free(p.cast()) };
        }
    }
    // SAFETY: `v` provino de `calloc`.
    unsafe { free(v.cast()) };
}

fn env_var_alloc(name: &[u8], val: &[u8]) -> *mut c_char {
    let total = name.len() + 1 + val.len();
    // SAFETY: reserva `total + 1` bytes.
    let p = unsafe { malloc(total + 1) }.cast::<u8>();
    if p.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: escribe `name=val\0`.
    unsafe {
        ptr::copy_nonoverlapping(name.as_ptr(), p, name.len());
        *p.add(name.len()) = b'=';
        ptr::copy_nonoverlapping(val.as_ptr(), p.add(name.len() + 1), val.len());
        *p.add(total) = 0;
    }
    p.cast()
}

fn exec_common(
    pathp: u64,
    argvp: u64,
    envp: u64,
    spawn: bool,
    pidout: Option<&mut c_int>,
    cfg: &SpawnConfig,
) -> c_long {
    let mut gpath = [0u8; 4096];
    // SAFETY: `safe_string` lee de forma segura la ruta invitada.
    if unsafe { safe_string(pathp, gpath.as_mut_ptr().cast(), gpath.len()) } != 0 {
        return -D_EFAULT;
    }
    let (mut av, mut ac) = read_strv(argvp, 4096);
    let (ev, ec) = read_strv(envp, 4096);
    if av.is_null() || ev.is_null() {
        free_strv(av, ac);
        free_strv(ev, ec);
        return -D_ENOMEM;
    }
    if ac == 0 {
        // SAFETY: `av` tiene al menos 1 ranura.
        unsafe { av.write(dup_cstr_malloc(cstr_bytes(&gpath))) };
        ac = 1;
    }

    let mut hpath = [0u8; 4200];
    for _depth in 0..4 {
        host_path(cstr_bytes(&gpath), &mut hpath);
        // SAFETY: `hpath` termina en NUL.
        if unsafe { access(hpath.as_ptr().cast(), X_OK) } != 0 {
            let e = err_darwin();
            free_strv(av, ac);
            free_strv(ev, ec);
            return e;
        }
        // SAFETY: `hpath` termina en NUL.
        let fd = unsafe { open(hpath.as_ptr().cast(), O_RDONLY) };
        if fd < 0 {
            let e = err_darwin();
            free_strv(av, ac);
            free_strv(ev, ec);
            return e;
        }
        let mut head = [0u8; 256];
        // SAFETY: `fd` abierto y `head` escribible.
        let hn = unsafe { read(fd, head.as_mut_ptr(), head.len() - 1) };
        // SAFETY: cierra `fd`.
        unsafe { close(fd) };
        let hlen = if hn > 0 { hn as usize } else { 0 };
        if let Some((interp, arg_opt)) = parsear_shebang(&head[..hlen]) {
            // SAFETY: reserva nuevo vector `nv`.
            let nv = unsafe { calloc(ac + 4, mem::size_of::<*mut c_char>()) }.cast::<*mut c_char>();
            if nv.is_null() {
                free_strv(av, ac);
                free_strv(ev, ec);
                return -D_ENOMEM;
            }
            let mut k = 0usize;
            // SAFETY: escribe los nuevos argumentos en `nv`.
            unsafe {
                nv.add(k).write(dup_cstr_malloc(interp));
                k += 1;
                if let Some(a) = arg_opt {
                    nv.add(k).write(dup_cstr_malloc(a));
                    k += 1;
                }
                nv.add(k).write(dup_cstr_malloc(cstr_bytes(&gpath)));
                k += 1;
                for i in 1..ac {
                    nv.add(k).write(av.add(i).read());
                    av.add(i).write(ptr::null_mut());
                    k += 1;
                }
            }
            free_strv(av, ac);
            av = nv;
            ac = k;
            copiar_cstr(&mut gpath, &[interp]);
            continue;
        }
        if !macho_tiene_x86_64(&head[..hlen]) {
            // SAFETY: formato literal con `gpath` NUL-terminado.
            unsafe {
                logf_(c"    exec \"%s\": sin parte x86_64 -> EBADARCH\n".as_ptr(), gpath.as_ptr());
            }
            free_strv(av, ac);
            free_strv(ev, ec);
            return -86; // EBADARCH
        }
        break;
    }

    // TAHOE_STUB_EXEC
    // SAFETY: cadena literal NUL-terminada.
    let stubs_ptr = unsafe { getenv(c"TAHOE_STUB_EXEC".as_ptr()) };
    if !stubs_ptr.is_null() {
        // SAFETY: cadena C válida.
        let stubs = unsafe { CStr::from_ptr(stubs_ptr) }.to_bytes();
        if en_lista_stubs(cstr_bytes(&gpath), stubs) {
            // SAFETY: formato literal.
            unsafe {
                logf_(
                    c"    exec \"%s\" sustituido por un proceso que sale con 0\n".as_ptr(),
                    gpath.as_ptr(),
                );
            }
            free_strv(av, ac);
            free_strv(ev, ec);
            if spawn {
                let targv: [*const c_char; 2] = [c"true".as_ptr(), ptr::null()];
                let pid_ptr = pidout.map_or(ptr::null_mut(), |p| p as *mut c_int);
                // SAFETY: `posix_spawnp("true")` con `environ`.
                let pe = unsafe {
                    posix_spawnp(
                        pid_ptr,
                        c"true".as_ptr(),
                        ptr::null(),
                        ptr::null(),
                        targv.as_ptr(),
                        environ,
                    )
                };
                return if pe != 0 {
                    // SAFETY: `darwin_errno` traduce el errno Linux de `posix_spawnp`.
                    -(unsafe { darwin_errno(pe) } as c_long)
                } else {
                    0
                };
            }
            // SAFETY: termina con 0.
            unsafe { _exit(0) };
        }
    }

    // Construir nargv: [g_self_exe, g_cache_path, g_dyld_path, hpath, av[1..ac], NULL]
    // SAFETY: reserva `ac + 5` punteros.
    let nargv = unsafe { calloc(ac + 5, mem::size_of::<*const c_char>()) }.cast::<*const c_char>();
    // Construir nenv: ev[0..ec] + hasta 36 variables Tahoe + NULL
    let nenv =
        unsafe { calloc(ec + 40, mem::size_of::<*const c_char>()) }.cast::<*const c_char>();
    let mut owned_env = [ptr::null_mut::<c_char>(); 40];
    let mut n_owned = 0usize;

    if nargv.is_null() || nenv.is_null() {
        if !nargv.is_null() {
            // SAFETY: `nargv` provino de `calloc`.
            unsafe { free(nargv.cast()) };
        }
        if !nenv.is_null() {
            // SAFETY: `nenv` provino de `calloc`.
            unsafe { free(nenv.cast()) };
        }
        free_strv(av, ac);
        free_strv(ev, ec);
        return -D_ENOMEM;
    }

    // SAFETY: escribe `nargv` dentro de la capacidad `ac + 5`.
    unsafe {
        nargv.add(0).write(g_self_exe);
        nargv.add(1).write(g_cache_path);
        nargv.add(2).write(g_dyld_path);
        nargv.add(3).write(hpath.as_ptr().cast());
        for i in 1..ac {
            nargv.add(3 + i).write(av.add(i).read().cast_const());
        }
    }

    let mut e = 0usize;
    for i in 0..ec {
        // SAFETY: las `ec` entradas copiadas del invitado son cadenas NUL-terminadas.
        let entrada = unsafe { ev.add(i).read() };
        // El invitado no decide qué proceso es responsable de borrar la región.
        // Una reserva fallida en `read_strv` puede dejar una entrada nula.
        // SAFETY: toda entrada no nula es una cadena propia NUL-terminada.
        if entrada.is_null()
            || unsafe { CStr::from_ptr(entrada) }
                .to_bytes()
                .starts_with(b"TAHOE_PORTS_CREATOR_PID=")
        {
            continue;
        }
        // SAFETY: `e < ec + 40`.
        unsafe { nenv.add(e).write(entrada.cast_const()) };
        e += 1;
    }

    let mut push_owned = |ptr_c: *mut c_char| {
        if !ptr_c.is_null() && n_owned < owned_env.len() {
            owned_env[n_owned] = ptr_c;
            n_owned += 1;
            // SAFETY: `e < ec + 40`.
            unsafe { nenv.add(e).write(ptr_c.cast_const()) };
            e += 1;
        }
    };

    // SAFETY: `tahoe_root` fijo desde el arranque.
    let root = unsafe { tahoe_root };
    if !root.is_null() {
        let rb = unsafe { CStr::from_ptr(root) }.to_bytes();
        push_owned(env_var_alloc(b"TAHOE_ROOT", rb));
    }
    // SAFETY: `av[0]` existe (`ac >= 1`).
    let av0 = unsafe { CStr::from_ptr(av.read()) }.to_bytes();
    push_owned(env_var_alloc(b"TAHOE_ARGV0", av0));

    const PROPAGAR: [&[u8]; 12] = [
        b"TAHOE_PORTS",
        b"TAHOE_PORTS_OWNER",
        b"TAHOE_LOGFILE",
        b"TAHOE_CACHE_DIR",
        b"TAHOE_OSK_FILE",
        b"TAHOE_SMBIOS_FILE",
        b"TAHOE_BOOTARGS",
        b"TAHOE_GPU",
        b"TAHOE_METAL",
        b"TAHOE_GPU_SOCK",
        b"TAHOE_LINUX_ROOT",
        b"TAHOE_VOLFILE",
    ];
    for key in PROPAGAR {
        let mut kc = [0u8; 32];
        copiar_cstr(&mut kc, &[key]);
        // SAFETY: `kc` termina en NUL.
        let v = unsafe { getenv(kc.as_ptr().cast()) };
        if !v.is_null() {
            // SAFETY: cadena C válida.
            let vb = unsafe { CStr::from_ptr(v) }.to_bytes();
            push_owned(env_var_alloc(key, vb));
        }
    }
    // `execve` conserva el PID. Si reemplaza al creador, el nuevo ejecutable
    // hereda la limpieza de la región incluso con un entorno explícito vacío.
    // `posix_spawn` crea otro proceso, así que no le cedemos esa responsabilidad.
    if !spawn {
        // SAFETY: nombre fijo NUL-terminado; un resultado no nulo es una cadena C.
        let v = unsafe { getenv(c"TAHOE_PORTS_CREATOR_PID".as_ptr()) };
        if !v.is_null() {
            // SAFETY: se lee y copia la cadena antes de modificar el entorno.
            let vb = unsafe { CStr::from_ptr(v) }.to_bytes();
            push_owned(env_var_alloc(b"TAHOE_PORTS_CREATOR_PID", vb));
        }
    }
    let mut b7 = [0u8; 300];
    // SAFETY: `cred_env` rellena `b7` terminado en NUL.
    unsafe { cred_env(b7.as_mut_ptr().cast(), b7.len()) };
    push_owned(dup_cstr_malloc(cstr_bytes(&b7)));

    // Propagar la máscara de señales virtual a través de `execve`/`posix_spawn` (POSIX exige que
    // `exec` conserve la máscara y `POSIX_SPAWN_SETSIGMASK` la fije explícitamente).
    let child_sigmask = if cfg.setsigmask {
        cfg.sigmask
    } else {
        thread_state().pthread_mask
    };
    if child_sigmask != 0 {
        let mut sm_buf = [0u8; 20];
        let sm_dec = formatear_u64_dec(u64::from(child_sigmask), &mut sm_buf);
        push_owned(env_var_alloc(b"TAHOE_SIGMASK", sm_dec));
    }

    for i in 0..cfg.special_n {
        push_owned(dup_cstr_malloc(cstr_bytes(&cfg.special_env[i])));
    }
    let mut inh = [[0 as c_char; 40]; 9];
    // SAFETY: `inh` tiene 9 entradas de 40 bytes.
    let ni = unsafe { ports_inherit_env(inh.as_mut_ptr(), 9) }.clamp(0, 9) as usize;
    for slot in &inh[..ni] {
        // SAFETY: `ports_inherit_env` escribe cadenas NUL-terminadas.
        let bs = unsafe { CStr::from_ptr(slot.as_ptr()) }.to_bytes();
        push_owned(dup_cstr_malloc(bs));
    }
    drop(push_owned);

    // SAFETY: cadenas literales NUL-terminadas dentro de `nenv`.
    if unsafe { !getenv(c"TAHOE_FD2LOG".as_ptr()).is_null() } {
        unsafe { nenv.add(e).write(c"TAHOE_FD2LOG=1".as_ptr()) };
        e += 1;
    }
    if unsafe { !getenv(c"TAHOE_DEBUG_NOREBOOT".as_ptr()).is_null() } {
        unsafe { nenv.add(e).write(c"TAHOE_DEBUG_NOREBOOT=1".as_ptr()) };
        e += 1;
    }
    // SAFETY: lectura de `trace_all` y escritura dentro de `nenv`.
    if unsafe { trace_all != 0 } {
        unsafe { nenv.add(e).write(c"TAHOE_TRACE=1".as_ptr()) };
        e += 1;
    }
    // SAFETY: terminador nulo.
    unsafe { nenv.add(e).write(ptr::null()) };

    // SAFETY: `trace_all`.
    if unsafe { trace_all != 0 } {
        unsafe { logf_(c"    execve(\"%s\") -> relanzando tahoe-run\n".as_ptr(), gpath.as_ptr()) };
    }

    let res = if spawn {
        let mut fa = PosixSpawnFileActions([0; 80]);
        let pe = psfa_build(cfg, &mut fa);
        if pe != 0 {
            pe
        } else {
            let mut at = PosixSpawnAttr([0; 336]);
            // SAFETY: inicializa `posix_spawnattr_t`.
            let mut host_err = unsafe { posix_spawnattr_init(&mut at) };
            let mut lflags: i16 = 0;
            if cfg.setpgroup {
                lflags |= POSIX_SPAWN_SETPGROUP;
            }
            if cfg.setsigdef {
                lflags |= POSIX_SPAWN_SETSIGDEF;
            }
            if cfg.setsid {
                lflags |= POSIX_SPAWN_SETSID;
            }
            if host_err == 0 && lflags != 0 {
                // SAFETY: `at` inicializado.
                host_err = unsafe { posix_spawnattr_setflags(&mut at, lflags) };
            }
            if host_err == 0 && cfg.setpgroup {
                // SAFETY: `at` inicializado.
                host_err = unsafe { posix_spawnattr_setpgroup(&mut at, cfg.pgroup) };
            }
            if host_err == 0 && cfg.setsigdef {
                let mut lset = [0u64; 16]; // sigset_t de glibc (128 bytes)
                lset[0] = senales::darwin_mask_a_linux(cfg.sigdefault);
                // SAFETY: `at` inicializado y `lset` tiene 128 bytes legibles.
                host_err = unsafe { posix_spawnattr_setsigdefault(&mut at, lset.as_ptr().cast()) };
            }
            if host_err == 0 {
                let pid_ptr = pidout.map_or(ptr::null_mut(), |p| p as *mut c_int);
                // SAFETY: `g_self_exe`, `fa`, `at`, `nargv` y `nenv` son válidos.
                host_err = unsafe { posix_spawn(pid_ptr, g_self_exe, &fa, &at, nargv, nenv) };
            }
            // SAFETY: destruye `at` y `fa`.
            unsafe {
                posix_spawnattr_destroy(&mut at);
                posix_spawn_file_actions_destroy(&mut fa);
            }
            if host_err != 0 {
                -(unsafe { darwin_errno(host_err) } as c_long)
            } else {
                0
            }
        }
    } else {
        let mut action_err = 0;
        if cfg.fa_n != 0 || cfg.cloexec_default {
            action_err = psfa_apply_here(cfg);
        }
        if action_err != 0 {
            action_err
        } else {
            if cfg.setsid {
                // SAFETY: `SYS_setsid` crea nueva sesión antes de `execve`.
                unsafe { syscall(SYS_SETSID) };
            }
            if cfg.setpgroup {
                // SAFETY: fija el grupo de procesos antes de `execve`.
                unsafe { setpgid(0, cfg.pgroup) };
            }
            if cfg.setsigdef {
                for d in 1..32i32 {
                    if (cfg.sigdefault & (1u32 << (d - 1))) != 0 && senales::es_senal_atrapable(d) {
                        let ls = darwin_sig_to_linux(d);
                        if ls > 0 {
                            // SAFETY: restablece a `SIG_DFL` (0) en Linux antes de `execve`.
                            unsafe {
                                let _ = tahoe_guest_sigaction(ls, signal_collect_guest, 0, 0);
                            }
                        }
                    }
                }
            }
            // El PID no cambia en `exec`. Sin esto, `task_info` seguiría
            // devolviendo la dirección de dyld de la imagen anterior.
            let yo = pid_actual();
            crate::port_ffi::dyld_info_olvidar(yo);
            // SAFETY: avisa a vigilantes `NOTE_EXEC` y ejecuta `execve`.
            unsafe {
                execwatch_notify();
                execve(g_self_exe, nargv, nenv);
            }
            // `execve` falló y volvió. La entrada ya estaba borrada: hay que
            // volver a publicarla, la imagen sigue siendo la de este proceso.
            let (addr, size) = crate::main_ffi::dyld_all_image_info_get();
            if addr != 0 {
                crate::port_ffi::dyld_info_publicar(yo, addr, size);
            }
            err_darwin()
        }
    };

    for &p in &owned_env[..n_owned] {
        // SAFETY: cada entrada fue creada con `malloc`.
        unsafe { free(p.cast()) };
    }
    // SAFETY: libera vectores temporales.
    unsafe {
        free(nargv.cast());
        free(nenv.cast());
    }
    free_strv(av, ac);
    free_strv(ev, ec);
    res
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_execve(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (p, a, e) = unsafe { ((*c).a[0], (*c).a[1], (*c).a[2]) };
    let cfg = SpawnConfig::vacio();
    exec_common(p, a, e, false, None, &cfg)
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_posix_spawn(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (pid_addr, path_addr, ad_addr, argv_addr, envp_addr) =
        unsafe { ((*c).a[0], (*c).a[1], (*c).a[2], (*c).a[3], (*c).a[4]) };
    let mut ad = [0u64; 6];
    let mut psa_flags: u16 = 0;
    let mut psa_sigdefault: u32 = 0;
    let mut psa_sigmask: u32 = 0;
    let mut psa_pgroup: i32 = 0;
    if ad_addr != 0 {
        let mut raw = [0u8; 48];
        if leer_invitado(ad_addr, &mut raw).is_ok() {
            for i in 0..6 {
                ad[i] = u64::from_le_bytes([
                    raw[i * 8],
                    raw[i * 8 + 1],
                    raw[i * 8 + 2],
                    raw[i * 8 + 3],
                    raw[i * 8 + 4],
                    raw[i * 8 + 5],
                    raw[i * 8 + 6],
                    raw[i * 8 + 7],
                ]);
            }
        }
        if ad[1] != 0 {
            let mut fb = [0u8; 2];
            if leer_invitado(ad[1], &mut fb).is_ok() {
                psa_flags = u16::from_le_bytes(fb);
            }
            if let Ok(sd) = leer_u32(ad[1].wrapping_add(4)) {
                psa_sigdefault = sd;
            }
            if let Ok(sm) = leer_u32(ad[1].wrapping_add(8)) {
                psa_sigmask = sm;
            }
            if let Ok(pg) = leer_u32(ad[1].wrapping_add(12)) {
                psa_pgroup = pg as i32;
            }
        }
    }

    let mut cfg = SpawnConfig::vacio();
    let fa_err = read_file_actions(ad[3], ad[2], &mut cfg);
    if fa_err != 0 {
        // SAFETY: limpia sesión de auditoría de spawn.
        unsafe { cred_spawn_session(0) };
        return fa_err;
    }

    let mut gp = [0u8; 256];
    gp[0] = b'?';
    // SAFETY: `gp` escribible.
    let _ = unsafe { safe_string(path_addr, gp.as_mut_ptr().cast(), gp.len()) };

    if ad[5] != 0 && ad[4] >= 8 {
        let mut hdr = [0u8; 8];
        if leer_invitado(ad[5], &mut hdr).is_ok() {
            let cnt = i32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]).clamp(0, 8) as usize;
            for i in 0..cnt {
                let mut raw = [0u8; 24];
                if leer_invitado(ad[5].wrapping_add(8 + (i as u64) * 24), &mut raw).is_err() {
                    break;
                }
                let act0 = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
                let act2 = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
                let act5 = u32::from_le_bytes([raw[20], raw[21], raw[22], raw[23]]);
                if act0 == 1 && cfg.special_n < 8 {
                    let mut d1 = [0u8; 20];
                    let mut d2 = [0u8; 20];
                    copiar_cstr(
                        &mut cfg.special_env[cfg.special_n],
                        &[
                            b"TAHOE_SP",
                            formatear_u64_dec(u64::from(act5), &mut d1),
                            b"=",
                            formatear_u64_dec(u64::from(act2), &mut d2),
                        ],
                    );
                    cfg.special_n += 1;
                }
                if act0 == 2 {
                    let mut kt: c_int = 0;
                    let mut asid: i32 = 0;
                    // SAFETY: `kt` y `asid` válidos.
                    if unsafe { kobj_lookup(act2, &mut kt, &mut asid) } != 0
                        && kt == KO_AUDIT_SESSION
                    {
                        unsafe { cred_spawn_session(asid as u32) };
                    }
                }
                // SAFETY: formato literal.
                unsafe {
                    logf_(
                        c"    posix_spawn: acción de puerto tipo=%u which=%u puerto=0x%x\n".as_ptr(),
                        act0,
                        act5,
                        act2,
                    );
                }
            }
        }
    }

    // SAFETY: formato literal.
    unsafe {
        logf_(
            c"    posix_spawn <%d>(\"%s\") attr_flags=0x%x ad=%lx,%lx,%lx,%lx,%lx,%lx\n".as_ptr(),
            pid_actual(),
            gp.as_ptr(),
            u32::from(psa_flags),
            ad[0] as c_ulong,
            ad[1] as c_ulong,
            ad[2] as c_ulong,
            ad[3] as c_ulong,
            ad[4] as c_ulong,
            ad[5] as c_ulong,
        );
    }

    cfg.cloexec_default = (psa_flags & 0x4000) != 0;
    cfg.setpgroup = (psa_flags & 0x2) != 0;
    cfg.pgroup = psa_pgroup;
    cfg.setsigdef = (psa_flags & 0x4) != 0;
    cfg.sigdefault = psa_sigdefault;
    cfg.setsigmask = (psa_flags & 0x8) != 0;
    cfg.sigmask = psa_sigmask & !((1u32 << 8) | (1u32 << 16));
    cfg.setsid = (psa_flags & 0x400) != 0;

    if (psa_flags & 0x40) != 0 {
        let r0 = exec_common(path_addr, argv_addr, envp_addr, false, None, &cfg);
        // SAFETY: limpia sesión de auditoría de spawn.
        unsafe { cred_spawn_session(0) };
        return r0;
    }

    let mut pid: c_int = 0;
    let r = exec_common(path_addr, argv_addr, envp_addr, true, Some(&mut pid), &cfg);
    // SAFETY: limpia sesión de auditoría de spawn.
    unsafe { cred_spawn_session(0) };
    if r == 0 && pid_addr != 0 {
        let _ = escribir_u32(pid_addr, pid as u32);
    }
    r
}

// ---------------------------------------------------------------- prioridades, hilos y workqueues

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_setpriority(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (which, who, prio) = unsafe { ((*c).a[0] as c_int, (*c).a[1] as c_uint, (*c).a[2] as i32) };
    if which > 2 {
        return 0;
    }
    if which < 0 {
        return -D_EINVAL;
    }
    let p = normalizar_prioridad(prio);
    // SAFETY: `setpriority` estándar.
    if unsafe { setpriority(which, who, p) } == 0 {
        return 0;
    }
    let e = errno_linux();
    // SAFETY: `cred_euid` seguro.
    if (e == EACCES || e == EPERM) && unsafe { cred_euid() } == 0 {
        return 0;
    }
    err_darwin()
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_getpriority(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (which, who) = unsafe { ((*c).a[0] as c_int, (*c).a[1] as c_uint) };
    if which > 2 {
        return 0;
    }
    if which < 0 {
        return -D_EINVAL;
    }
    set_errno_linux(0);
    // SAFETY: `getpriority` estándar.
    let v = unsafe { getpriority(which, who) };
    if v == -1 && errno_linux() != 0 {
        return err_darwin();
    }
    // SAFETY: `c` es válido.
    unsafe { (*c).raw_ret = 1 };
    v as c_long
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_bsdthread_ctl(c: *mut Ctx) -> c_long {
    // SAFETY: `c` y `trace_all`.
    if unsafe { trace_all != 0 } {
        unsafe {
            logf_(
                c"    bsdthread_ctl(cmd=0x%lx, 0x%lx) -> sin efecto\n".as_ptr(),
                (*c).a[0] as c_ulong,
                (*c).a[1] as c_ulong,
            );
        }
    }
    0
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NewThread {
    pthread: u64,
    func: u64,
    arg: u64,
    stack: u64,
    flags: u64,
    kport: u32,
    signal_mask: u32,
}

unsafe extern "C" fn thread_main(p: *mut c_void) -> *mut c_void {
    // SAFETY: `p` provino de `malloc(sizeof(NewThread))` en `bsd_bsdthread_create`.
    let t = unsafe { p.cast::<NewThread>().read() };
    unsafe { free(p) };
    let ts = thread_state();
    ts.pthread_mask = t.signal_mask;

    let mut wb = [0u8; 64];
    let wn = leer_archivo_chico(c"/dev/shm/tahoe-watch-func".as_ptr(), &mut wb);
    let watch_fn = if wn > 0 { parsear_u64_hex(&wb[..wn]) } else { 0 };
    // SAFETY: actualiza `g_watch` del hilo actual.
    unsafe { tahoe_g_watch_set(c_int::from(watch_fn != 0 && watch_fn == t.func)) };

    let mut flags = t.flags & !0x2000_0000;
    let kport = t.kport;
    if mach_trace() {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    THR <%d:%ld> puerto de hilo 0x%x func=0x%lx\n".as_ptr(),
                pid_actual(),
                tid_actual(),
                kport,
                t.func as c_ulong,
            );
        }
    }
    let tsd = TSD_OFFSET.load(Ordering::Acquire);
    if tsd != 0 {
        // SAFETY: `ARCH_SET_GS = 0x1001` establece la base GS del hilo invitado en su TSD.
        unsafe { syscall(SYS_ARCH_PRCTL, 0x1001 as c_long, t.pthread.wrapping_add(u64::from(tsd))) };
        flags |= 0x1000_0000;
    }
    if llamar_sigsetjmp!(&mut ts.thr_exit as *mut SigJmpBuf) == 0 {
        ts.thr_exit_ok = true;
        // SAFETY: salta al punto de entrada de libpthread en el espacio invitado.
        unsafe {
            enter_guest_thread(
                THREAD_START_FN.load(Ordering::Acquire),
                t.stack,
                t.pthread,
                u64::from(kport),
                t.func,
                t.arg,
                t.stack,
                flags,
            );
        }
    }
    // SAFETY: limpia recursos del hilo antes de finalizar el pthread de Linux.
    unsafe { guest_thread_done() };
    ptr::null_mut()
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_bsdthread_create(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let a = unsafe { (*c).a };
    // SAFETY: reserva `NewThread`.
    let t = unsafe { malloc(mem::size_of::<NewThread>()) }.cast::<NewThread>();
    if t.is_null() {
        return -D_ENOMEM;
    }
    // SAFETY: `alloc_port` seguro.
    let kport = unsafe { alloc_port() };
    let nt = NewThread {
        pthread: a[3],
        func: a[0],
        arg: a[1],
        stack: a[2],
        flags: a[4],
        kport,
        signal_mask: thread_state().pthread_mask,
    };
    // SAFETY: `t` recién reservado.
    unsafe { t.write(nt) };
    let mts = MACH_THREAD_SELF_OFFSET.load(Ordering::Acquire);
    let tsd = TSD_OFFSET.load(Ordering::Acquire);
    if mts != 0 {
        let _ = escribir_u32(nt.pthread.wrapping_add(u64::from(tsd)).wrapping_add(u64::from(mts)), kport);
    }
    let mut at = PthreadAttr { datos: [0; 7] };
    let mut th: usize = 0;
    // SAFETY: crea hilo detached con pila de 1 MiB.
    let e = unsafe {
        pthread_attr_init(&mut at);
        pthread_attr_setdetachstate(&mut at, PTHREAD_CREATE_DETACHED);
        pthread_attr_setstacksize(&mut at, 1 << 20);
        let r = pthread_create(&mut th, &at, thread_main, t.cast());
        pthread_attr_destroy(&mut at);
        r
    };
    if e != 0 {
        // SAFETY: libera `t` si `pthread_create` falló.
        unsafe { free(t.cast()) };
        return -D_EAGAIN;
    }
    if mach_trace() {
        let mut w = [0u8; 64];
        let _ = leer_invitado(a[1], &mut w);
        let u = |k: usize| {
            u64::from_le_bytes([
                w[k], w[k + 1], w[k + 2], w[k + 3], w[k + 4], w[k + 5], w[k + 6], w[k + 7],
            ])
        };
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    THR <%d> crea hilo func=0x%lx arg=0x%lx [%lx %lx %lx %lx]\n".as_ptr(),
                pid_actual(),
                a[0] as c_ulong,
                a[1] as c_ulong,
                u(0) as c_ulong,
                u(8) as c_ulong,
                u(16) as c_ulong,
                u(24) as c_ulong,
            );
        }
    }
    // SAFETY: `trace_all`.
    if unsafe { trace_all != 0 } {
        unsafe {
            logf_(
                c"    bsdthread_create: pthread=0x%lx stack=0x%lx flags=0x%lx\n".as_ptr(),
                a[3] as c_ulong,
                a[2] as c_ulong,
                a[4] as c_ulong,
            );
        }
    }
    a[3] as c_long
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_bsdthread_terminate(c: *mut Ctx) -> c_long {
    if mach_trace() {
        // SAFETY: formato literal.
        unsafe { logf_(c"    THR <%d> termina hilo\n".as_ptr(), pid_actual()) };
    }
    let ts = thread_state();
    if ts.wq_park_ok {
        ts.wq_terminated = true;
        // SAFETY: `wq_park` fue capturado en `wq_run_job` en un marco activo de este hilo.
        unsafe { siglongjmp(&mut ts.wq_park, 1) };
    }
    // SAFETY: `c` es válido; libera la pila invitada indicada.
    let (saddr, fsize) = unsafe { ((*c).a[0], (*c).a[1]) };
    if saddr != 0 && fsize != 0 {
        // SAFETY: rango de pila proporcionado por libpthread.
        unsafe { munmap(saddr as usize as *mut c_void, fsize as usize) };
    }
    if ts.thr_exit_ok {
        // SAFETY: `thr_exit` fue capturado en `thread_main` en un marco activo de este hilo.
        unsafe { siglongjmp(&mut ts.thr_exit, 1) };
    }
    // SAFETY: termina solo este hilo Linux.
    unsafe { syscall(SYS_EXIT, 0 as c_long) };
    0
}

// ---------------------------------------------------------------- workqueue y workloops

#[repr(C)]
struct WqJob {
    kqid: u64,
    workloop: bool,
    has_req: bool,
    npre: usize,
    prio: u32,
    req: [u8; 72],
    pre: [u8; 16 * 72],
    pdata: *mut u8,
    next: *mut WqJob,
}

#[repr(C)]
struct WlStateNode {
    kqid: u64,
    running: bool,
    pending: bool,
    watching: bool,
    has_req: bool,
    owned: bool,
    gen: u32,
    req: [u8; 72],
    next: *mut WlStateNode,
}

struct WlGlobal {
    head: *mut WlStateNode,
    owner_started: bool,
}
// SAFETY: `WlGlobal` solo se accede bajo `WL_STATE: Cerrojo<WlGlobal>`.
unsafe impl Send for WlGlobal {}

struct WqPoolGlobal {
    head: *mut WqJob,
    tail: *mut *mut WqJob,
    live: i32,
    idle: i32,
    nq: i32,
    max_hilos: i32,
    last_log_sec: i64,
}
// SAFETY: `WqPoolGlobal` solo se accede bajo `WQ_POOL: Cerrojo<WqPoolGlobal>`.
unsafe impl Send for WqPoolGlobal {}

static WL_STATE: Cerrojo<WlGlobal> = Cerrojo::nuevo(WlGlobal {
    head: ptr::null_mut(),
    owner_started: false,
});
static WL_CV: AtomicU32 = AtomicU32::new(0);
static WL_OWNER_CV: AtomicU32 = AtomicU32::new(0);

static WQ_POOL: Cerrojo<WqPoolGlobal> = Cerrojo::nuevo(WqPoolGlobal {
    head: ptr::null_mut(),
    tail: ptr::null_mut(),
    live: 0,
    idle: 0,
    nq: 0,
    max_hilos: 0,
    last_log_sec: 0,
});
static WQ_POOL_CV: AtomicU32 = AtomicU32::new(0);

fn req_still_valid(req: &[u8; 72]) -> bool {
    let ext1 = u64::from_le_bytes([
        req[48], req[49], req[50], req[51], req[52], req[53], req[54], req[55],
    ]);
    let ext2 = u64::from_le_bytes([
        req[56], req[57], req[58], req[59], req[60], req[61], req[62], req[63],
    ]);
    let ext3 = u64::from_le_bytes([
        req[64], req[65], req[66], req[67], req[68], req[69], req[70], req[71],
    ]);
    if ext1 == 0 || ext2 == 0 {
        return true;
    }
    let Ok(cur) = leer_u64(ext1) else {
        return true;
    };
    (cur & ext2) == (ext3 & ext2)
}

fn req_owner(req: &[u8; 72]) -> u32 {
    let ff = u32::from_le_bytes([req[24], req[25], req[26], req[27]]);
    if ff & 0x80 == 0 {
        return 0;
    }
    let ext1 = u64::from_le_bytes([
        req[48], req[49], req[50], req[51], req[52], req[53], req[54], req[55],
    ]);
    if ext1 == 0 {
        return 0;
    }
    let Ok(cur) = leer_u64(ext1) else {
        return 0;
    };
    (cur as u32) & !3u32
}

fn wl_trace(que: *const c_char, kqid: u64, req: Option<&[u8; 72]>) {
    if !wl_trace_on() {
        return;
    }
    let (ext1, ext2, ext3) = match req {
        Some(r) => (
            u64::from_le_bytes([r[48], r[49], r[50], r[51], r[52], r[53], r[54], r[55]]),
            u64::from_le_bytes([r[56], r[57], r[58], r[59], r[60], r[61], r[62], r[63]]),
            u64::from_le_bytes([r[64], r[65], r[66], r[67], r[68], r[69], r[70], r[71]]),
        ),
        None => (0, 0, 0),
    };
    let cur = if ext1 != 0 {
        leer_u64(ext1).unwrap_or(0)
    } else {
        0
    };
    // SAFETY: formato literal con `que` literal C.
    unsafe {
        logf_(
            c"    WLQ <%d:%ld> %s kqid=0x%lx máscara=0x%lx valor=0x%lx actual=0x%lx\n".as_ptr(),
            pid_actual(),
            tid_actual(),
            que,
            kqid as c_ulong,
            ext2 as c_ulong,
            ext3 as c_ulong,
            cur as c_ulong,
        );
    }
}

unsafe fn wl_find(head: *mut WlStateNode, kqid: u64) -> *mut WlStateNode {
    let mut w = head;
    while !w.is_null() {
        // SAFETY: nodos de la lista enlazada válidos bajo `WL_STATE`.
        if unsafe { (*w).kqid } == kqid {
            return w;
        }
        w = unsafe { (*w).next };
    }
    ptr::null_mut()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WlDeliver {
    Ready,
    Owned,
    Withdrawn,
}

fn wl_req_deliver(kqid: u64, out_req: &mut [u8; 72]) -> WlDeliver {
    let g = WL_STATE.bloquear();
    // SAFETY: `WL_STATE` tomado.
    let w = unsafe { wl_find(g.head, kqid) };
    if w.is_null() {
        return WlDeliver::Withdrawn;
    }
    // SAFETY: `w` válido bajo `WL_STATE`.
    let (has, req_copy) = unsafe { ((*w).has_req, (*w).req) };
    drop(g);
    if !has || !req_still_valid(&req_copy) {
        return WlDeliver::Withdrawn;
    }
    if req_owner(&req_copy) != 0 {
        return WlDeliver::Owned;
    }
    *out_req = req_copy;
    WlDeliver::Ready
}

unsafe extern "C" fn wl_owner_poll(_p: *mut c_void) -> *mut c_void {
    let mut g = WL_STATE.bloquear();
    loop {
        let mut any = false;
        let mut spawn_info: Option<(u64, [u8; 72])> = None;
        let mut w = g.head;
        while !w.is_null() {
            // SAFETY: nodos válidos bajo `WL_STATE`.
            let node = unsafe { &mut *w };
            if !node.owned {
                w = node.next;
                continue;
            }
            if !node.pending || node.running || !req_still_valid(&node.req) {
                node.owned = false;
                candado::avisar(&WL_CV);
                w = node.next;
                continue;
            }
            if req_owner(&node.req) != 0 {
                any = true;
                w = node.next;
                continue;
            }
            node.owned = false;
            node.pending = false;
            node.running = true;
            spawn_info = Some((node.kqid, node.req));
            any = true;
            break;
        }
        if let Some((kq, copy)) = spawn_info {
            drop(g);
            wl_trace(c"propietario libre: lanza".as_ptr(), kq, Some(&copy));
            wq_spawn(kq, true, Some(&copy));
            g = WL_STATE.bloquear();
            continue;
        }
        if any {
            let dl = candado::sumar_ns(candado::reloj(CLOCK_MONOTONIC), 2_000_000);
            let _ = g.esperar_hasta(&WL_OWNER_CV, &dl);
        } else {
            g.esperar(&WL_OWNER_CV);
        }
    }
}

fn wl_defer_owned_locked(g: &mut WlGlobal, w: *mut WlStateNode) {
    // SAFETY: `w` válido bajo `WL_STATE`.
    unsafe {
        (*w).owned = true;
        (*w).pending = true;
        (*w).running = false;
    }
    if !g.owner_started {
        g.owner_started = true;
        let mut at = PthreadAttr { datos: [0; 7] };
        let mut th: usize = 0;
        // SAFETY: lanza hilo vigilante de propietario.
        let e = unsafe {
            pthread_attr_init(&mut at);
            pthread_attr_setdetachstate(&mut at, PTHREAD_CREATE_DETACHED);
            let r = pthread_create(&mut th, &at, wl_owner_poll, ptr::null_mut());
            pthread_attr_destroy(&mut at);
            r
        };
        if e != 0 {
            g.owner_started = false;
        }
    }
    candado::avisar(&WL_OWNER_CV);
}

fn wq_run_job(jp: &WqJob, base: *mut u8, psize: usize, first: bool, exit_thread: bool) {
    let mut kqid = jp.kqid;
    let mut workloop = jp.workloop;
    let has_req = jp.has_req;
    let req = jp.req;
    let self_addr = (base as usize as u64) + (WQ_STACK as u64);
    if first {
        // SAFETY: `base` fue mapeado con tamaño `WQ_STACK + psize`.
        unsafe { ptr::write_bytes(base.add(WQ_STACK - 0x3000), 0, 0x3000 + psize) };
    }
    let kqid_slot = self_addr - 0x2000;
    let events = kqid_slot + 8;
    let tsd = TSD_OFFSET.load(Ordering::Acquire);
    if tsd != 0 {
        // SAFETY: `ARCH_SET_GS = 0x1001`.
        unsafe { syscall(SYS_ARCH_PRCTL, 0x1001 as c_long, self_addr.wrapping_add(u64::from(tsd))) };
    }
    let ts = thread_state();
    let mut nev: i64 = 0;
    ts.my_workloop = if workloop { kqid } else { 0 };
    if exit_thread {
        workloop = false;
        nev = -1;
    }
    let flags = wq_flags_inicio(jp.prio, tsd != 0, first, workloop, kqid);
    if workloop {
        // SAFETY: `kqid_slot` y `events` están dentro de la pila recién mapeada (`base`).
        unsafe {
            (kqid_slot as usize as *mut u64).write(kqid);
            if has_req {
                ptr::copy_nonoverlapping(req.as_ptr(), events as usize as *mut u8, 72);
                nev = 1;
            }
            if jp.npre != 0 {
                ptr::copy_nonoverlapping(
                    jp.pre.as_ptr(),
                    (events as usize + (nev as usize) * 72) as *mut u8,
                    jp.npre * 72,
                );
                nev += jp.npre as i64;
            } else {
                if ts.wq_data.is_null() {
                    ts.wq_data = mmap(
                        ptr::null_mut(),
                        WQ_DATA_SIZE + 4096,
                        PROT_READ | PROT_WRITE,
                        MAP_PRIVATE | MAP_ANONYMOUS,
                        -1,
                        0,
                    );
                }
                if !ts.wq_data.is_null() && ts.wq_data != MAP_FAILED {
                    let avail = ts.wq_data.add(WQ_DATA_SIZE).cast::<u64>();
                    avail.write(WQ_DATA_SIZE as u64);
                    let d = kq_drain(
                        kqid,
                        events + (nev as u64) * 72,
                        (16 - nev) as c_int,
                        ts.wq_data as usize as u64,
                        avail as usize as u64,
                    );
                    if d > 0 {
                        nev += d as i64;
                    }
                }
            }
        }
    }
    if workloop && has_req && kqid != u64::MAX {
        let mut live_req = [0u8; 72];
        match wl_req_deliver(kqid, &mut live_req) {
            WlDeliver::Ready => {
                // SAFETY: `events` dentro de `base`.
                unsafe { ptr::copy_nonoverlapping(live_req.as_ptr(), events as usize as *mut u8, 72) };
            }
            WlDeliver::Owned => {
                wl_trace(
                    c"entrega: cola con propietario en vuelo, difiere".as_ptr(),
                    kqid,
                    Some(&req),
                );
                if nev <= 1 {
                    let mut g = WL_STATE.bloquear();
                    // SAFETY: `WL_STATE` tomado.
                    let w = unsafe { wl_find(g.head, kqid) };
                    if !w.is_null() {
                        wl_defer_owned_locked(&mut g, w);
                    }
                    candado::avisar(&WL_CV);
                    drop(g);
                    ts.my_workloop = 0;
                    return;
                }
                // SAFETY: desplaza los `nev - 1` eventos kqueue restantes y deja pendiente la petición.
                unsafe {
                    ptr::copy(
                        (events + 72) as usize as *const u8,
                        events as usize as *mut u8,
                        ((nev - 1) as usize) * 72,
                    );
                }
                nev -= 1;
                let g = WL_STATE.bloquear();
                // SAFETY: `WL_STATE` tomado.
                let w = unsafe { wl_find(g.head, kqid) };
                if !w.is_null() {
                    unsafe { (*w).pending = true };
                }
            }
            WlDeliver::Withdrawn => {
                wl_trace(
                    c"entrega: retirada o caducada, sin petición".as_ptr(),
                    kqid,
                    Some(&req),
                );
                if nev > 1 {
                    // SAFETY: desplaza los `nev - 1` eventos restantes sobre `events`.
                    unsafe {
                        ptr::copy(
                            (events + 72) as usize as *const u8,
                            events as usize as *mut u8,
                            ((nev - 1) as usize) * 72,
                        );
                    }
                }
                nev -= 1;
                if nev == 0 {
                    ts.my_workloop = 0;
                    wl_finished(kqid);
                    return;
                }
            }
        }
    }
    // SAFETY: `trace_all`.
    if unsafe { trace_all != 0 } {
        unsafe {
            logf_(
                c"    wqthread: %s kqid=0x%lx pthread=0x%lx flags=0x%lx\n".as_ptr(),
                if workloop { c"workloop".as_ptr() } else { c"worker".as_ptr() },
                kqid as c_ulong,
                self_addr as c_ulong,
                flags as c_ulong,
            );
        }
    }
    if llamar_sigsetjmp!(&mut ts.wq_park as *mut SigJmpBuf) == 0 {
        ts.wq_park_ok = true;
        if ts.kp_cache == 0 {
            // SAFETY: `alloc_port`.
            ts.kp_cache = unsafe { alloc_port() };
        }
        let kp = ts.kp_cache;
        if wl_trace_on() {
            let kind = if workloop {
                if kqid == u64::MAX {
                    c"kq-cola".as_ptr()
                } else {
                    c"workloop".as_ptr()
                }
            } else {
                c"trabajador".as_ptr()
            };
            // SAFETY: formato literal.
            unsafe {
                logf_(
                    c"    THR <%d:%ld> hilo de cola puerto 0x%x %s kqid=0x%lx eventos=%d\n".as_ptr(),
                    pid_actual(),
                    tid_actual(),
                    kp,
                    kind,
                    kqid as c_ulong,
                    nev as c_int,
                );
            }
        }
        // SAFETY: entra en `wqthread` del invitado.
        unsafe {
            enter_guest_thread(
                WQTHREAD_FN.load(Ordering::Acquire),
                self_addr - 0x3000,
                self_addr,
                u64::from(kp),
                base as usize as u64,
                if workloop { events } else { 0 },
                flags,
                nev as u64,
            );
        }
    }
    let _ = &mut kqid;
    ts.wq_park_ok = false;
    // SAFETY: salió con `siglongjmp`, no hay syscall activa.
    unsafe { tahoe_t_cur_set(ptr::null_mut()) };
    if wl_trace_on() {
        // SAFETY: formato literal.
        unsafe { logf_(c"    THR <%d:%ld> fin del trabajo\n".as_ptr(), pid_actual(), tid_actual()) };
    }
}

unsafe extern "C" fn wq_main(p: *mut c_void) -> *mut c_void {
    let mut job = p.cast::<WqJob>();
    let ps = PTHREAD_SIZE.load(Ordering::Acquire) as usize;
    let psize = if ps != 0 { ps } else { 0x2000 };
    // SAFETY: reserva la pila del hilo workqueue + espacio `pthread_t`.
    let base = unsafe {
        mmap(
            ptr::null_mut(),
            WQ_STACK + psize,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if base == MAP_FAILED {
        // SAFETY: libera `job` inicial.
        unsafe { free(job.cast()) };
        WQ_POOL.bloquear().live -= 1;
        return ptr::null_mut();
    }
    let mut first_use = true;
    loop {
        // SAFETY: `job` válido.
        let job_ref = unsafe { &*job };
        wq_run_job(job_ref, base, psize, first_use, false);
        first_use = false;
        // SAFETY: libera datos pre-drenados y el descriptor `job`.
        unsafe {
            if !(*job).pdata.is_null() {
                munmap((*job).pdata.cast(), WQ_DATA_SIZE + 4096);
            }
            free(job.cast());
        }
        if thread_state().wq_terminated {
            WQ_POOL.bloquear().live -= 1;
            // SAFETY: limpia hilo y desmapea pila.
            unsafe {
                guest_thread_done();
                munmap(base.cast(), WQ_STACK + psize);
            }
            return ptr::null_mut();
        }
        let next_job = {
            let mut g = WQ_POOL.bloquear();
            let dl = candado::sumar_ns(candado::reloj(CLOCK_MONOTONIC), WQ_IDLE_MS * 1_000_000);
            loop {
                if !g.head.is_null() {
                    let j = g.head;
                    // SAFETY: `j` válido en cola bajo `WQ_POOL`.
                    g.head = unsafe { (*j).next };
                    if g.head.is_null() {
                        g.tail = ptr::null_mut();
                    }
                    g.nq -= 1;
                    break Some(j);
                }
                g.idle += 1;
                let r = g.esperar_hasta(&WQ_POOL_CV, &dl);
                g.idle -= 1;
                if !g.head.is_null() {
                    continue;
                }
                if r == candado::ETIMEDOUT {
                    g.live -= 1;
                    break None;
                }
            }
        };
        match next_job {
            Some(j) => job = j,
            None => break,
        }
    }
    let bye = WqJob {
        kqid: 0,
        workloop: false,
        has_req: false,
        npre: 0,
        prio: 0,
        req: [0; 72],
        pre: [0; 16 * 72],
        pdata: ptr::null_mut(),
        next: ptr::null_mut(),
    };
    wq_run_job(&bye, base, psize, false, true);
    // SAFETY: limpia hilo y desmapea pila.
    unsafe {
        guest_thread_done();
        munmap(base.cast(), WQ_STACK + psize);
    }
    ptr::null_mut()
}

fn wq_spawn_job(j: *mut WqJob) {
    let mut g = WQ_POOL.bloquear();
    if g.max_hilos == 0 {
        // SAFETY: cadena literal NUL-terminada.
        let e = unsafe { getenv(c"TAHOE_WQ_MAX".as_ptr()) };
        let parsed = if !e.is_null() {
            // SAFETY: cadena C válida.
            parsear_i64_dec(unsafe { CStr::from_ptr(e) }.to_bytes()).unwrap_or(0) as i32
        } else {
            0
        };
        g.max_hilos = if parsed > 0 { parsed } else { WQ_MAX_HILOS };
    }
    if g.nq < g.idle || g.live >= g.max_hilos {
        if g.nq >= g.idle {
            let now = candado::reloj(CLOCK_MONOTONIC).tv_sec;
            if now != g.last_log_sec {
                g.last_log_sec = now;
                // SAFETY: formato literal.
                unsafe {
                    logf_(
                        c"    hilos de cola: %d en uso (máximo), la petición espera\n".as_ptr(),
                        g.live,
                    );
                }
            }
        }
        // SAFETY: inserta `j` al final de la cola bajo `WQ_POOL`.
        unsafe {
            (*j).next = ptr::null_mut();
            if g.head.is_null() {
                g.head = j;
                g.tail = &mut (*j).next;
            } else {
                (*g.tail) = j;
                g.tail = &mut (*j).next;
            }
        }
        g.nq += 1;
        candado::avisar(&WQ_POOL_CV);
        return;
    }
    g.live += 1;
    drop(g);
    let mut at = PthreadAttr { datos: [0; 7] };
    let mut th: usize = 0;
    // SAFETY: lanza hilo trabajador detached con pila de 1 MiB.
    let e = unsafe {
        pthread_attr_init(&mut at);
        pthread_attr_setdetachstate(&mut at, PTHREAD_CREATE_DETACHED);
        pthread_attr_setstacksize(&mut at, 1 << 20);
        let r = pthread_create(&mut th, &at, wq_main, j.cast());
        pthread_attr_destroy(&mut at);
        r
    };
    if e != 0 {
        // SAFETY: libera `j` si `pthread_create` falló.
        unsafe {
            if !(*j).pdata.is_null() {
                munmap((*j).pdata.cast(), WQ_DATA_SIZE + 4096);
            }
            free(j.cast());
        }
        WQ_POOL.bloquear().live -= 1;
    }
}

fn wq_spawn(kqid: u64, workloop: bool, req: Option<&[u8; 72]>) {
    // SAFETY: reserva un `WqJob` en cero.
    let j = unsafe { calloc(1, mem::size_of::<WqJob>()) }.cast::<WqJob>();
    if j.is_null() {
        return;
    }
    // SAFETY: `j` recién reservado.
    unsafe {
        (*j).kqid = kqid;
        (*j).workloop = workloop;
        if let Some(r) = req {
            (*j).has_req = true;
            (*j).req = *r;
            (*j).prio = prio_from_kev(r);
        }
        if kqid == u64::MAX && ((*j).prio & WQ_EVENT_MANAGER) == 0 {
            (*j).prio = ((*j).prio & 0xff) | WQ_OVERCOMMIT;
        }
    }
    wq_spawn_job(j);
}

#[no_mangle]
pub unsafe extern "C" fn wq_request_workloop(kqid: u64, req: *const c_void) {
    if req.is_null() {
        return;
    }
    let mut copy = [0u8; 72];
    // SAFETY: `req` apunta a 72 bytes (`kevent_qos_s`) según el contrato con `kqueue_ffi.rs`.
    unsafe { ptr::copy_nonoverlapping(req.cast::<u8>(), copy.as_mut_ptr(), 72) };

    let mut g = WL_STATE.bloquear();
    // SAFETY: lista protegida por `WL_STATE`.
    let mut w = unsafe { wl_find(g.head, kqid) };
    if w.is_null() {
        // SAFETY: reserva nodo `WlStateNode`.
        w = unsafe { calloc(1, mem::size_of::<WlStateNode>()) }.cast::<WlStateNode>();
        if w.is_null() {
            return;
        }
        unsafe {
            (*w).kqid = kqid;
            (*w).next = g.head;
        }
        g.head = w;
    }
    // SAFETY: `w` válido bajo `WL_STATE`.
    let start = unsafe {
        let s = !(*w).running;
        (*w).req = copy;
        (*w).has_req = true;
        s
    };
    if start && req_owner(&copy) != 0 {
        wl_defer_owned_locked(&mut g, w);
        drop(g);
        wl_trace(
            c"petición: cola con propietario, espera".as_ptr(),
            kqid,
            Some(&copy),
        );
        return;
    }
    // SAFETY: `w` válido bajo `WL_STATE`.
    unsafe {
        if start {
            (*w).running = true;
        } else {
            (*w).pending = true;
        }
    }
    drop(g);
    wl_trace(
        if start {
            c"petición: lanza".as_ptr()
        } else {
            c"petición: pendiente".as_ptr()
        },
        kqid,
        Some(&copy),
    );
    if start {
        wq_spawn(kqid, true, Some(&copy));
    }
}

#[no_mangle]
pub extern "C" fn wq_cancel_workloop(kqid: u64) {
    let g = WL_STATE.bloquear();
    // SAFETY: lista protegida por `WL_STATE`.
    unsafe {
        let w = wl_find(g.head, kqid);
        if !w.is_null() {
            (*w).pending = false;
            (*w).has_req = false;
            if (*w).owned {
                (*w).owned = false;
                candado::avisar(&WL_CV);
                candado::avisar(&WL_OWNER_CV);
            }
        }
    }
    drop(g);
    wl_trace(c"petición retirada".as_ptr(), kqid, None);
}

fn wl_finished(kqid: u64) {
    let mut g = WL_STATE.bloquear();
    // SAFETY: lista protegida por `WL_STATE`.
    let w = unsafe { wl_find(g.head, kqid) };
    if w.is_null() {
        candado::avisar(&WL_CV);
        drop(g);
        wl_arm(kqid);
        return;
    }
    // SAFETY: `w` válido bajo `WL_STATE`.
    let (pending, copy) = unsafe { ((*w).pending, (*w).req) };
    let again = pending && req_still_valid(&copy);
    if again && req_owner(&copy) != 0 {
        wl_defer_owned_locked(&mut g, w);
        candado::avisar(&WL_CV);
        drop(g);
        wl_trace(c"fin: cola con propietario, espera".as_ptr(), kqid, Some(&copy));
        wl_arm(kqid);
        return;
    }
    // SAFETY: `w` válido bajo `WL_STATE`.
    unsafe {
        (*w).pending = false;
        (*w).running = again;
    }
    candado::avisar(&WL_CV);
    candado::avisar(&WL_OWNER_CV);
    drop(g);
    wl_trace(
        if again {
            c"fin: relanza pendiente".as_ptr()
        } else {
            c"fin: libre".as_ptr()
        },
        kqid,
        Some(&copy),
    );
    if again {
        wq_spawn(kqid, true, Some(&copy));
    } else {
        wl_arm(kqid);
    }
}

unsafe extern "C" fn wl_watch(p: *mut c_void) -> *mut c_void {
    let kqid = p as usize as u64;
    // SAFETY: consulta el fd epoll del workloop.
    let mut fd = unsafe { kq_workloop_fd(kqid) };
    let w = {
        let g = WL_STATE.bloquear();
        // SAFETY: `WL_STATE` tomado.
        unsafe { wl_find(g.head, kqid) }
    };
    if mach_trace() {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    wl_watch <%d> kqid=0x%lx fd=%d inicia (w=%p)\n".as_ptr(),
                pid_actual(),
                kqid as c_ulong,
                fd,
                w.cast::<c_void>(),
            );
        }
    }
    if w.is_null() || fd < 0 {
        return ptr::null_mut();
    }
    let mut fails = 0u32;
    let mut dumped = false;
    loop {
        {
            let mut g = WL_STATE.bloquear();
            // SAFETY: `w` permanece vivo hasta que este mismo vigilante lo libere.
            while unsafe { (*w).running || (*w).owned } {
                g.esperar(&WL_CV);
            }
        }
        let mut pf = PollFd {
            fd,
            events: POLLIN,
            revents: 0,
        };
        // SAFETY: `pf` válido.
        let pr = unsafe { poll(&mut pf, 1, if kqid == u64::MAX { -1 } else { 2000 }) };
        if pr < 0 {
            if errno_linux() == EINTR {
                continue;
            }
            // SAFETY: formato literal.
            unsafe {
                logf_(
                    c"    wl_watch <%d>: poll falló: %s\n".as_ptr(),
                    pid_actual(),
                    strerror(errno_linux()),
                );
            }
            break;
        }
        if pr == 0 {
            let (idle, gen) = {
                let _g = WL_STATE.bloquear();
                // SAFETY: `w` válido bajo `WL_STATE`.
                unsafe { (!(*w).running && !(*w).owned && !(*w).pending, (*w).gen) }
            };
            // SAFETY: `kq_workloop_try_free` seguro.
            if !idle || unsafe { kq_workloop_try_free(kqid) } == 0 {
                continue;
            }
            let mut g = WL_STATE.bloquear();
            // SAFETY: `w` válido bajo `WL_STATE`.
            let liberar = unsafe { !(*w).running && !(*w).owned && !(*w).pending && (*w).gen == gen };
            if liberar {
                // SAFETY: desvincula `w` de `g.head` y lo libera.
                unsafe {
                    let mut pp: *mut *mut WlStateNode = &mut g.head;
                    while !(*pp).is_null() {
                        if *pp == w {
                            *pp = (*w).next;
                            break;
                        }
                        pp = &mut (**pp).next;
                    }
                }
                drop(g);
                if mach_trace() {
                    // SAFETY: formato literal.
                    unsafe {
                        logf_(
                            c"    wl_watch <%d> kqid=0x%lx liberado\n".as_ptr(),
                            pid_actual(),
                            kqid as c_ulong,
                        );
                    }
                }
                // SAFETY: `w` desvinculado y reservado con `calloc`.
                unsafe { free(w.cast()) };
                return ptr::null_mut();
            }
            drop(g);
            // SAFETY: reobtiene el fd epoll si se reactivó entretanto.
            fd = unsafe { kq_workloop_fd(kqid) };
            if fd < 0 {
                break;
            }
            continue;
        }
        if (pf.revents & POLLIN) == 0 {
            continue;
        }
        {
            let _g = WL_STATE.bloquear();
            // SAFETY: `w` válido bajo `WL_STATE`.
            unsafe {
                if (*w).running || (*w).owned {
                    continue;
                }
                (*w).running = true;
            }
        }
        // SAFETY: reserva `WqJob` y búfer `data`.
        let j = unsafe { calloc(1, mem::size_of::<WqJob>()) }.cast::<WqJob>();
        let data = unsafe {
            mmap(
                ptr::null_mut(),
                WQ_DATA_SIZE + 4096,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        let mut d: c_long = 0;
        if !j.is_null() && data != MAP_FAILED {
            // SAFETY: `data` tiene `WQ_DATA_SIZE + 4096` bytes y `(*j).pre` tiene `16 * 72`.
            unsafe {
                let avail = data.add(WQ_DATA_SIZE).cast::<u64>();
                avail.write(WQ_DATA_SIZE as u64);
                d = kq_drain(
                    kqid,
                    (*j).pre.as_mut_ptr() as usize as u64,
                    16,
                    data as usize as u64,
                    avail as usize as u64,
                );
            }
        }
        if d > 0 && !j.is_null() {
            // SAFETY: `j` válido y `d <= 16`.
            unsafe {
                (*j).kqid = kqid;
                (*j).workloop = true;
                (*j).npre = d as usize;
                (*j).pdata = data;
                let prio = {
                    let _g = WL_STATE.bloquear();
                    if (*w).has_req {
                        prio_from_kev(&(*w).req)
                    } else {
                        let mut first72 = [0u8; 72];
                        ptr::copy_nonoverlapping(
                            ptr::addr_of!((*j).pre).cast::<u8>(),
                            first72.as_mut_ptr(),
                            72,
                        );
                        prio_from_kev(&first72)
                    }
                };
                (*j).prio = prio;
                if kqid == u64::MAX {
                    let mut mgr = false;
                    for i in 0..(*j).npre {
                        let mut ev72 = [0u8; 72];
                        ptr::copy_nonoverlapping(
                            ptr::addr_of!((*j).pre).cast::<u8>().add(i * 72),
                            ev72.as_mut_ptr(),
                            72,
                        );
                        if (prio_from_kev(&ev72) & WQ_EVENT_MANAGER) != 0 {
                            mgr = true;
                            break;
                        }
                    }
                    (*j).prio = if mgr {
                        WQ_EVENT_MANAGER
                    } else {
                        ((*j).prio & 0xff) | WQ_OVERCOMMIT
                    };
                }
            }
            wq_spawn_job(j);
            continue;
        }
        // SAFETY: libera `j` y `data` tras aviso falso.
        unsafe {
            if !j.is_null() {
                free(j.cast());
            }
            if data != MAP_FAILED {
                munmap(data.cast(), WQ_DATA_SIZE + 4096);
            }
        }
        fails = fails.saturating_add(1);
        if fails == 2000 && !dumped && mach_trace() {
            dumped = true;
            // SAFETY: formato literal.
            unsafe {
                logf_(
                    c"    wl_watch <%d> epoll %d: 2000 avisos sin eventos\n".as_ptr(),
                    pid_actual(),
                    fd,
                );
            }
        }
        let mut g = WL_STATE.bloquear();
        // SAFETY: `w` válido bajo `WL_STATE`.
        let (pending, copy) = unsafe { ((*w).pending, (*w).req) };
        let again = pending && req_still_valid(&copy);
        if again && req_owner(&copy) != 0 {
            wl_defer_owned_locked(&mut g, w);
            continue;
        }
        // SAFETY: `w` válido bajo `WL_STATE`.
        unsafe {
            (*w).pending = false;
            (*w).running = again;
        }
        drop(g);
        if again {
            wq_spawn(kqid, true, Some(&copy));
        }
    }
    ptr::null_mut()
}

fn wl_arm(kqid: u64) {
    let mut g = WL_STATE.bloquear();
    // SAFETY: lista protegida por `WL_STATE`.
    let mut w = unsafe { wl_find(g.head, kqid) };
    if w.is_null() {
        // SAFETY: reserva nodo `WlStateNode`.
        w = unsafe { calloc(1, mem::size_of::<WlStateNode>()) }.cast::<WlStateNode>();
        if w.is_null() {
            return;
        }
        unsafe {
            (*w).kqid = kqid;
            (*w).next = g.head;
        }
        g.head = w;
    }
    // SAFETY: `w` válido bajo `WL_STATE`.
    let (start, running) = unsafe {
        let s = !(*w).watching;
        if s {
            (*w).watching = true;
        }
        (*w).gen = (*w).gen.wrapping_add(1);
        (s, (*w).running)
    };
    if mach_trace() {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    wl_arm <%d> kqid=0x%lx start=%d running=%d\n".as_ptr(),
                pid_actual(),
                kqid as c_ulong,
                c_int::from(start),
                c_int::from(running),
            );
        }
    }
    candado::avisar(&WL_CV);
    candado::avisar(&WL_OWNER_CV);
    drop(g);
    if !start {
        return;
    }
    let mut at = PthreadAttr { datos: [0; 7] };
    let mut th: usize = 0;
    // SAFETY: lanza hilo vigilante con pila de 2 MiB.
    let e = unsafe {
        pthread_attr_init(&mut at);
        pthread_attr_setdetachstate(&mut at, PTHREAD_CREATE_DETACHED);
        pthread_attr_setstacksize(&mut at, 1 << 21);
        let r = pthread_create(&mut th, &at, wl_watch, kqid as usize as *mut c_void);
        pthread_attr_destroy(&mut at);
        r
    };
    if e != 0 {
        let _g = WL_STATE.bloquear();
        // SAFETY: `w` sigue en lista.
        unsafe { (*w).watching = false };
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_workq_open(_c: *mut Ctx) -> c_long {
    0
}

#[no_mangle]
pub extern "C" fn wq_note_workloop(_kqid: u64) {}

#[no_mangle]
pub extern "C" fn wq_arm_workloop(kqid: u64) {
    wl_arm(kqid);
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_workq_kernreturn(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (op, a1, a2, a3) = unsafe { ((*c).a[0], (*c).a[1], (*c).a[2], (*c).a[3]) };
    // SAFETY: `trace_all`.
    if unsafe { trace_all != 0 } {
        unsafe {
            logf_(
                c"    workq_kernreturn(op=0x%lx, 0x%lx, %ld, 0x%lx)\n".as_ptr(),
                op as c_ulong,
                a1 as c_ulong,
                a2 as c_long,
                a3 as c_ulong,
            );
        }
    }
    match op {
        0x400 | 0x10 | 0x200 | 0x80 => 0,
        0x20 | 0x30 => {
            let n = (a2 as i32).clamp(0, 8);
            let prio = prio_from_pp((a3 as u32) & !PP_EVENT_MANAGER, op == 0x30);
            for _ in 0..n {
                // SAFETY: reserva `WqJob` en cero.
                let j = unsafe { calloc(1, mem::size_of::<WqJob>()) }.cast::<WqJob>();
                if j.is_null() {
                    break;
                }
                unsafe { (*j).prio = prio };
                wq_spawn_job(j);
            }
            0
        }
        0x100 | 0x40 | 0x04 => {
            let ts = thread_state();
            let nev = a2 as i32;
            if (op == 0x100 || op == 0x40) && nev > 0 {
                // SAFETY: delega cambios al módulo kqueue.
                unsafe { kq_apply_changes(2, a1, nev as c_long, ts.my_workloop) };
            }
            if (op == 0x100 || op == 0x40) && ts.my_workloop != 0 {
                wl_finished(ts.my_workloop);
            }
            if ts.wq_park_ok {
                // SAFETY: `wq_park` fue capturado en `wq_run_job` en el marco activo de este hilo.
                unsafe { siglongjmp(&mut ts.wq_park, 1) };
            }
            // SAFETY: termina solo este hilo Linux.
            unsafe { syscall(SYS_EXIT, 0 as c_long) };
            0
        }
        _ => 0,
    }
}

// ---------------------------------------------------------------- ulock, ptrace y stubs menores

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_noop(_c: *mut Ctx) -> c_long {
    0
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_sigsuspend(c: *mut Ctx) -> c_long {
    // XNU: `int sigsuspend(sigset_t mask)` recibe la máscara de 32 bits por valor en `a[0]`.
    // SAFETY: `c` es válido.
    let tmp_mask = (unsafe { (*c).a[0] } as u32) & !((1u32 << 8) | (1u32 << 16));
    let ts = thread_state();
    let saved = ts.pthread_mask;
    ts.pthread_mask = tmp_mask;
    ts.temp_mask_saved = Some(saved);

    let catchable_linux = senales::linux_mask_atrapables();
    loop {
        let mut old_lmask: u64 = 0;
        // SAFETY: `SYS_rt_sigprocmask` (SIG_BLOCK = 0, sigsetsize = 8) cierra la ventana de carrera
        // entre comprobar pendientes y dormir en `SYS_rt_sigsuspend`.
        unsafe {
            syscall(
                SYS_RT_SIGPROCMASK,
                0 as c_long,
                &catchable_linux as *const u64,
                &mut old_lmask as *mut u64,
                8usize,
            );
        }
        if signal_pending_ready(ts, tmp_mask) != 0 {
            // SAFETY: restaura la máscara Linux antes de devolver `-EINTR` al epílogo.
            unsafe {
                syscall(
                    SYS_RT_SIGPROCMASK,
                    2 as c_long,
                    &old_lmask as *const u64,
                    ptr::null_mut::<c_void>(),
                    8usize,
                );
            }
            break;
        }
        let wait_lmask: u64 = old_lmask & !catchable_linux;
        // SAFETY: `SYS_rt_sigsuspend` desbloquea atómicamente las señales atrapables y duerme
        // hasta la llegada de una señal Linux.
        unsafe {
            syscall(SYS_RT_SIGSUSPEND, &wait_lmask as *const u64, 8usize);
            syscall(
                SYS_RT_SIGPROCMASK,
                2 as c_long,
                &old_lmask as *const u64,
                ptr::null_mut::<c_void>(),
                8usize,
            );
        }
        if signal_pending_ready(ts, tmp_mask) != 0 {
            break;
        }
    }
    -D_EINTR
}

fn tomar_senal_pendiente(ts: &mut ThreadState, want: u32) -> Option<i32> {
    let local = ts.signal_pending & want;
    if local != 0 {
        let bit = local.trailing_zeros();
        ts.signal_pending &= !(1u32 << bit);
        return Some((bit + 1) as i32);
    }
    let ext = signal_external_bits() & want;
    if ext != 0 {
        let bit = ext.trailing_zeros();
        let s = (bit + 1) as usize;
        if s < SIGNAL_EXTERNAL.len() && SIGNAL_EXTERNAL[s].swap(0, Ordering::AcqRel) != 0 {
            return Some(s as i32);
        }
    }
    None
}

/// BSD 330 (`__sigwait`) y 422 (`__sigwait_nocancel`): espera síncronamente una señal en `*set`
/// y devuelve el número de señal Darwin en `*sig`.
///
/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_sigwait(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (set_ptr, sig_ptr) = unsafe { ((*c).a[0], (*c).a[1]) };
    if set_ptr == 0 {
        return -D_EINVAL;
    }
    let mut set_bytes = [0u8; 4];
    if leer_invitado(set_ptr, &mut set_bytes).is_err() {
        return -D_EFAULT;
    }
    let want = u32::from_le_bytes(set_bytes) & !((1u32 << 8) | (1u32 << 16));
    let ts = thread_state();
    if let Some(dsig) = tomar_senal_pendiente(ts, want) {
        if sig_ptr != 0 && escribir_invitado(sig_ptr, &dsig.to_le_bytes()).is_err() {
            return -D_EFAULT;
        }
        return 0;
    }
    let lwant = senales::darwin_mask_a_linux(want);
    let mut old_lmask: u64 = 0;
    // SAFETY: bloquea `lwant` en Linux antes de `rt_sigtimedwait` para recibir tanto `SIG_DFL`
    // como señales atrapadas sin carrera con el manejador.
    unsafe {
        syscall(
            SYS_RT_SIGPROCMASK,
            0 as c_long,
            &lwant as *const u64,
            &mut old_lmask as *mut u64,
            8usize,
        );
    }
    if let Some(dsig) = tomar_senal_pendiente(ts, want) {
        unsafe {
            syscall(
                SYS_RT_SIGPROCMASK,
                2 as c_long,
                &old_lmask as *const u64,
                ptr::null_mut::<c_void>(),
                8usize,
            );
        }
        if sig_ptr != 0 && escribir_invitado(sig_ptr, &dsig.to_le_bytes()).is_err() {
            return -D_EFAULT;
        }
        return 0;
    }
    // SAFETY: `rt_sigtimedwait` espera hasta recibir una señal en `lwant` o ser interrumpido.
    let my_tid = tid_actual().max(0) as u32;
    SIGWAIT_MASK.store(want, Ordering::Release);
    SIGWAIT_TID.store(my_tid, Ordering::Release);
    let r = unsafe {
        syscall(
            SYS_RT_SIGTIMEDWAIT,
            &lwant as *const u64,
            ptr::null_mut::<c_void>(),
            ptr::null::<c_void>(),
            8usize,
        )
    };
    SIGWAIT_TID.store(0, Ordering::Release);
    SIGWAIT_MASK.store(0, Ordering::Release);
    let saved_errno = if r < 0 { errno_linux() } else { 0 };
    // SAFETY: restaura la máscara Linux previa.
    unsafe {
        syscall(
            SYS_RT_SIGPROCMASK,
            2 as c_long,
            &old_lmask as *const u64,
            ptr::null_mut::<c_void>(),
            8usize,
        );
    }
    if r > 0 {
        let dsig = senales::senal_a_darwin(r as i32);
        let dsig = if dsig > 0 { dsig } else { r as i32 };
        if sig_ptr != 0 && escribir_invitado(sig_ptr, &dsig.to_le_bytes()).is_err() {
            return -D_EFAULT;
        }
        return 0;
    }
    if let Some(dsig) = tomar_senal_pendiente(ts, want) {
        if sig_ptr != 0 && escribir_invitado(sig_ptr, &dsig.to_le_bytes()).is_err() {
            return -D_EFAULT;
        }
        return 0;
    }
    if saved_errno != 0 {
        // SAFETY: `darwin_errno` es una conversión pura FFI.
        -c_long::from(unsafe { darwin_errno(saved_errno) })
    } else {
        -D_EINTR
    }
}

/// BSD 333 (`__pthread_canceled`): consulta o modifica el estado de cancelación del hilo actual.
///
/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_pthread_canceled(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let action = unsafe { (*c).a[0] as i32 };
    let ts = thread_state();
    match action {
        0 => {
            if ts.cancel_pending && !ts.cancel_disabled {
                -D_EINTR
            } else {
                0
            }
        }
        1 => {
            ts.cancel_disabled = false;
            0
        }
        2 => {
            ts.cancel_disabled = true;
            0
        }
        _ => -D_EINVAL,
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_map_with_linking_stub(_c: *mut Ctx) -> c_long {
    -D_ENOSYS
}

struct UwaitNode {
    addr: usize,
    n: i32,
    next: *mut UwaitNode,
}

struct UwaitTable([*mut UwaitNode; 1024]);
// SAFETY: solo se accede bajo `UWAIT: Cerrojo<UwaitTable>`.
unsafe impl Send for UwaitTable {}

static UWAIT: Cerrojo<UwaitTable> = Cerrojo::nuevo(UwaitTable([ptr::null_mut(); 1024]));

fn uwait_enter(a: usize) {
    let mut tbl = UWAIT.bloquear();
    let idx = (a >> 2) & 1023;
    let mut w = tbl.0[idx];
    while !w.is_null() {
        // SAFETY: nodos válidos bajo `UWAIT`.
        unsafe {
            if (*w).addr == a {
                (*w).n += 1;
                return;
            }
            w = (*w).next;
        }
    }
    // SAFETY: reserva nodo `UwaitNode`.
    let nw = unsafe { calloc(1, mem::size_of::<UwaitNode>()) }.cast::<UwaitNode>();
    if !nw.is_null() {
        unsafe {
            (*nw).addr = a;
            (*nw).n = 1;
            (*nw).next = tbl.0[idx];
        }
        tbl.0[idx] = nw;
    }
}

fn uwait_leave(a: usize) -> i32 {
    let mut tbl = UWAIT.bloquear();
    let idx = (a >> 2) & 1023;
    let mut pp: *mut *mut UwaitNode = &mut tbl.0[idx];
    // SAFETY: lista protegida por `UWAIT`.
    unsafe {
        while !(*pp).is_null() && (**pp).addr != a {
            pp = &mut (**pp).next;
        }
        if (*pp).is_null() {
            return 0;
        }
        let node = *pp;
        (*node).n -= 1;
        let left = (*node).n;
        if left <= 0 {
            *pp = (*node).next;
            free(node.cast());
            0
        } else {
            left
        }
    }
}

fn ulock_wait_impl(c: *mut Ctx, timeout_ns: u64) -> c_long {
    // SAFETY: `c` es válido.
    let (op, addr, expect, uc) = unsafe { ((*c).a[0], (*c).a[1], (*c).a[2] as u32, (*c).uc) };
    let ts = Timespec {
        tv_sec: (timeout_ns / 1_000_000_000) as i64,
        tv_nsec: (timeout_ns % 1_000_000_000) as i64,
    };
    let tp = if timeout_ns != 0 {
        &ts as *const Timespec
    } else {
        ptr::null()
    };
    if (op & 0x0100_0000) != 0 {
        // SAFETY: `c` es válido (`ULF_NO_ERRNO`).
        unsafe { (*c).raw_ret = 1 };
    }
    if mach_trace() && diag_target() != 0 && (timeout_ns == 0 || tid_actual() == pid_actual() as c_long)
    {
        // SAFETY: `diag_stack` y `logf_` seguros.
        unsafe {
            logf_(
                c"    ULW <%d:%ld> %p esperado=0x%x plazo=%lu op=0x%lx\n".as_ptr(),
                pid_actual(),
                tid_actual(),
                addr as usize as *const c_void,
                expect,
                timeout_ns as c_ulong,
                op as c_ulong,
            );
            diag_stack(uc, c"espera".as_ptr());
        }
    }
    // SAFETY: `trace_all`.
    if unsafe { trace_all != 0 } {
        unsafe {
            logf_(
                c"    ulock_wait(op=0x%lx, %p, esperado=0x%x, plazo=%luns)\n".as_ptr(),
                op as c_ulong,
                addr as usize as *const c_void,
                expect,
                timeout_ns as c_ulong,
            );
        }
    }
    uwait_enter(addr as usize);
    // SAFETY: `SYS_futex(FUTEX_WAIT_PRIVATE)` valida la dirección en el kernel Linux sin crear
    // referencias Rust sobre memoria invitada.
    let r = unsafe {
        syscall(
            SYS_FUTEX,
            addr as usize,
            FUTEX_WAIT_PRIVATE as c_long,
            expect as c_long,
            tp,
            0usize,
            0 as c_long,
        )
    };
    let e = errno_linux();
    let others = uwait_leave(addr as usize) as c_long;
    if r == 0 {
        return others;
    }
    match e {
        EAGAIN => others,
        ETIMEDOUT => -D_ETIMEDOUT,
        EINTR => -D_EINTR,
        // SAFETY: `darwin_errno` traduce el errno Linux de `futex`.
        _ => -(unsafe { darwin_errno(e) } as c_long),
    }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_ulock_wait(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let us = unsafe { (*c).a[3] as u32 };
    ulock_wait_impl(c, u64::from(us) * 1000)
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_ulock_wait2(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let ns = unsafe { (*c).a[3] };
    ulock_wait_impl(c, ns)
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_ulock_wake(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let (op, addr) = unsafe { ((*c).a[0], (*c).a[1]) };
    // SAFETY: consulta `g_watch`.
    if unsafe { tahoe_g_watch_get() != 0 } {
        unsafe {
            logf_(
                c"    WATCH ulock_wake op=0x%lx %p\n".as_ptr(),
                op as c_ulong,
                addr as usize as *const c_void,
            );
        }
    }
    if (op & 0x0100_0000) != 0 {
        // SAFETY: `c` es válido (`ULF_NO_ERRNO`).
        unsafe { (*c).raw_ret = 1 };
    }
    let wake_n: c_long = if (op & 0x100) != 0 { 0x7fff_ffff } else { 1 };
    // SAFETY: `SYS_futex(FUTEX_WAKE_PRIVATE)` sobre dirección invitada sin crear referencias Rust.
    let n = unsafe {
        syscall(
            SYS_FUTEX,
            addr as usize,
            FUTEX_WAKE_PRIVATE as c_long,
            wake_n,
            0usize,
            0usize,
            0 as c_long,
        )
    };
    if n > 0 { 0 } else { -D_ENOENT }
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn bsd_ptrace(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    let req = unsafe { (*c).a[0] as i32 };
    if ptrace_permitido(req) { 0 } else { -D_EPERM }
}

/// Inicializa el secreto de señales, el manejador `SIGABRT` y registra las 46 syscalls BSD de `emu_proc`.
#[no_mangle]
pub extern "C" fn emu_proc_init() {
    let mut secret_bytes = [0u8; 8];
    let mut have = 0usize;
    while have < 8 {
        // SAFETY: `SYS_getrandom` antes de activar SUD sobre búfer propio `secret_bytes`.
        let n = unsafe {
            syscall(
                SYS_GETRANDOM,
                secret_bytes.as_mut_ptr().add(have),
                8 - have,
                0 as c_long,
            )
        };
        if n < 0 && errno_linux() == EINTR {
            continue;
        }
        if n <= 0 {
            secret_bytes = [0; 8];
            break;
        }
        have += n as usize;
    }
    SIGNAL_SECRET.store(u64::from_ne_bytes(secret_bytes), Ordering::Release);
    emu_signal_thread_enter();
    // Heredar máscara virtual propagada por `execve` / `posix_spawn(POSIX_SPAWN_SETSIGMASK)`.
    // SAFETY: `getenv`/`unsetenv` con literal NUL-terminado durante el arranque monohilo.
    unsafe {
        let sm = getenv(c"TAHOE_SIGMASK".as_ptr());
        if !sm.is_null() {
            if let Some(v) = parsear_i64_dec(CStr::from_ptr(sm).to_bytes()) {
                thread_state().pthread_mask = (v as u32) & !((1u32 << 8) | (1u32 << 16));
            }
            unsetenv(c"TAHOE_SIGMASK".as_ptr());
        }
    }
    // Heredar disposiciones `SIG_IGN` de Linux en `SIGTAB` (POSIX: `exec` preserva `SIG_IGN`).
    {
        let mut tab = SIGTAB.bloquear();
        for d in 1..32i32 {
            if !senales::es_senal_atrapable(d) {
                continue;
            }
            let ls = darwin_sig_to_linux(d);
            if ls <= 0 {
                continue;
            }
            let mut old = KernelSigAction {
                handler: ptr::null(),
                flags: 0,
                restorer: ptr::null(),
                mask: 0,
            };
            // SAFETY: consulta la disposición actual en Linux (`sigsetsize = 8`).
            let rc = unsafe {
                syscall(
                    SYS_RT_SIGACTION,
                    ls as c_long,
                    ptr::null::<c_void>(),
                    &mut old as *mut KernelSigAction,
                    8usize,
                )
            };
            if rc == 0 && (old.handler as usize) == 1 {
                let ign = SignalAction {
                    handler: 1,
                    tramp: 0,
                    mask: 0,
                    flags: 0,
                };
                tab[d as usize] = ign;
                sigtab_publish(d as usize, ign);
            }
        }
    }
    // SAFETY: registra `SIGABRT` y las syscalls BSD durante el arranque de `tahoe-run`.
    unsafe {
        tahoe_sigaction(SIGABRT, on_sigabrt);
        reg_bsd(26, bsd_ptrace);
        reg_bsd(515, bsd_ulock_wait);
        reg_bsd(516, bsd_ulock_wake);
        reg_bsd(544, bsd_ulock_wait2);
        reg_bsd(550, bsd_map_with_linking_stub);
        reg_bsd(96, bsd_setpriority);
        reg_bsd(100, bsd_getpriority);
        reg_bsd(322, bsd_noop);
        reg_bsd(331, bsd_noop);
        reg_bsd(111, bsd_sigsuspend);
        reg_bsd(410, bsd_sigsuspend);
        reg_bsd(446, bsd_noop);
        reg_bsd(243, bsd_noop);
        reg_bsd(499, bsd_work_interval_ctl);
        reg_bsd(440, bsd_noop);
        reg_bsd(552, bsd_noop);
        reg_bsd(50, bsd_noop);
        reg_bsd(367, bsd_workq_open);
        reg_bsd(368, bsd_workq_kernreturn);
        reg_bsd(360, bsd_bsdthread_create);
        reg_bsd(361, bsd_bsdthread_terminate);
        reg_bsd(478, bsd_bsdthread_ctl);
        reg_bsd(244, bsd_posix_spawn);
        reg_bsd(2, bsd_fork);
        reg_bsd(66, bsd_fork);
        reg_bsd(7, bsd_wait4);
        reg_bsd(42, bsd_pipe);
        reg_bsd(31, bsd_getpeername_stub);
        reg_bsd(59, bsd_execve);
        reg_bsd(39, bsd_getppid);
        reg_bsd(81, bsd_getpgrp);
        reg_bsd(151, bsd_getpgid);
        reg_bsd(82, bsd_setpgid);
        reg_bsd(310, bsd_getsid);
        reg_bsd(147, bsd_setsid);
        reg_bsd(60, bsd_umask);
        reg_bsd(194, bsd_getrlimit);
        reg_bsd(195, bsd_setrlimit);
        reg_bsd(117, bsd_getrusage);
        reg_bsd(83, bsd_setitimer);
        reg_bsd(86, bsd_getitimer);
        reg_bsd(453, bsd_memorystatus_get_level);
        reg_bsd(184, bsd_sigreturn);
        reg_bsd(46, bsd_sigaction);
        reg_bsd(53, bsd_sigaltstack);
        reg_bsd(329, bsd_pthread_sigmask);
        reg_bsd(330, bsd_sigwait);
        reg_bsd(333, bsd_pthread_canceled);
        reg_bsd(422, bsd_sigwait);
        reg_bsd(52, bsd_sigpending);
        reg_bsd(37, bsd_kill);
        reg_bsd(328, bsd_pthread_kill);
        reg_bsd(98, bsd_connect_stub);
        reg_bsd(97, bsd_socket_stub);
        reg_bsd(267, bsd_shm_unlink);
        reg_bsd(116, bsd_gettimeofday);
        reg_bsd(266, bsd_shm_open);
        reg_bsd(54, bsd_ioctl_stub);
        reg_bsd(366, bsd_bsdthread_register);
    }
}
