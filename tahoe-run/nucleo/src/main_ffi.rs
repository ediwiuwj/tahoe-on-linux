//! Punto de entrada y despachador principal de `tahoe-run` en Rust (reemplaza por completo a
//! `tahoe_run.c`).
//!
//! Responsabilidades:
//! - arrancar el proceso invitado (mapear `dyld_shared_cache`, región dinámica y subcachés con
//!   reubicación v2 persistida en `TAHOE_CACHE_DIR`, parchear `sidt` si no hay UMIP, construir el
//!   commpage de macOS 26, cargar `dyld` y el ejecutable Mach-O, montar la pila inicial y saltar a
//!   `dyld`);
//! - interceptar syscalls de macOS mediante `PR_SET_SYSCALL_USER_DISPATCH` + `SIGSYS` (`on_sigsys`),
//!   despachando llamadas BSD, trampas Mach y `machdep` (`thread_fast_set_cthread_self`), entregando
//!   señales pendientes al epílogo y manejando `SIGSEGV`/`SIGBUS`/`SIGILL`;
//! - ofrecer las primitivas FFI que consumen los demás módulos de `nucleo`: lectura/escritura segura
//!   de memoria invitada vía `/proc/self/mem`, registro variádico `logf_`, tablas de registro
//!   `reg_bsd`/`reg_mach`, descriptores internos (`fd_hi`/`fd_limit_raise`), TLS rápido seguro en
//!   señales (`tahoe_core_tls`) y trampolines de entrada/hilo/restaurador (`global_asm!`).
//!
//! La lógica pura (slide v2, decodificador `SIDT`, `proc_bsdinfo`, análisis de `/proc` y cabeceras
//! Mach-O) vive en `runtime.rs` (`#![forbid(unsafe_code)]`).
#![deny(unsafe_op_in_unsafe_fn)]
#![allow(dead_code)]

use core::arch::{global_asm, x86_64::_rdtsc};
use core::cell::UnsafeCell;
use core::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void, CStr};
use core::ptr;
use core::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering};

use crate::runtime::{
    apply_slide_v2_buf, buscar_home_passwd, buscar_rebanada_fat_x86_64,
    buscar_seccion_all_image_info, emulate_sidt_decodificar, es_lib_cpu_sidt, es_subcache_nombre,
    guest_strip_root, parsear_macho_hdr64, parsear_proc_status,
    patch_cpu_sidt_match, put_bsdinfo, put_bsdshortinfo, resolve_skip, round_up, watch_path_args,
    ProcInfoSnap, SlideInfo2, PAGE, REG_EFL, REG_R10, REG_R8, REG_R9, REG_RAX, REG_RBP, REG_RDI,
    REG_RDX, REG_RIP, REG_RSI, REG_RSP,
};
#[cfg(not(test))]
use crate::runtime::NOCANCEL_ALIASES;
use crate::runtime_ffi::{
    kobj_lookup, Ctx, EmuFn, D_EBADF, D_EFAULT, D_EINTR, D_EINVAL, D_ENOENT, D_ENOSYS, D_ENOTSUP,
    D_EPERM, D_ERANGE, D_EROFS, D_ESRCH, FD_INTERNAL_BASE, FD_INTERNAL_LIMIT, KO_THREAD,
};

mod sysnames {
    include!(concat!(env!("OUT_DIR"), "/sysnames.rs"));
}

// =========================================================================
// Constantes de Linux x86_64 y Darwin
// =========================================================================

const CACHE_BASE: u64 = 0x0000_7ff8_0000_0000;
const STACK_TOP: u64 = 0x0000_7ff7_bff0_0000;
const COMMPAGE: u64 = 0x0000_7fff_ffe0_0000;
const DYLD_SLIDE: u64 = 0x0000_7ff0_0000_0000;
const STACK_SIZE: u64 = 8 << 20;

const SYS_USER_DISPATCH: c_int = 2;
const PR_SET_SYSCALL_USER_DISPATCH: c_int = 59;
const PR_SYS_DISPATCH_OFF: c_ulong = 0;
const PR_SYS_DISPATCH_ON: c_ulong = 1;
const SYSCALL_DISPATCH_FILTER_ALLOW: i8 = 0;
const SYSCALL_DISPATCH_FILTER_BLOCK: i8 = 1;

const ADDR_NO_RANDOMIZE: c_ulong = 0x0040_000;

const PROT_NONE: c_int = 0;
const PROT_READ: c_int = 1;
const PROT_WRITE: c_int = 2;
const PROT_EXEC: c_int = 4;
const ALT_STACK_SIZE: usize = 1 << 20;
const ALT_STACK_GUARD: usize = 4096;
const MAP_PRIVATE: c_int = 0x02;
const MAP_FIXED: c_int = 0x10;
const MAP_ANONYMOUS: c_int = 0x20;
const MAP_NORESERVE: c_int = 0x4000;
const MAP_FIXED_NOREPLACE: c_int = 0x10_0000;
const MAP_FAILED: *mut u8 = (!0usize) as *mut u8;

const O_RDONLY: c_int = 0;
const EFAULT: c_int = 14;
const O_WRONLY: c_int = 1;
const O_RDWR: c_int = 2;
const O_CREAT: c_int = 0o100;
const O_TRUNC: c_int = 0o1000;
const O_APPEND: c_int = 0o2000;
const O_DIRECTORY: c_int = 0o200000;
const O_NOFOLLOW: c_int = 0o400000;
const O_CLOEXEC: c_int = 0o2000000;
const O_PATH: c_int = 0o10000000;

const AT_FDCWD: c_int = -100;
const F_DUPFD: c_int = 0;
const F_GETFD: c_int = 1;
const F_SETFD: c_int = 2;
const F_DUPFD_CLOEXEC: c_int = 1030;
const FD_CLOEXEC: c_int = 1;

const F_OK: c_int = 0;
const W_OK: c_int = 2;

const EEXIST: c_int = 17;
const EINVAL: c_int = 22;
const ELOOP: c_int = 40;

const RLIMIT_NOFILE: c_int = 7;
const RLIM_INFINITY: u64 = u64::MAX;
const RUSAGE_SELF: c_int = 0;

const CLOCK_REALTIME: c_int = 0;
const CLOCK_MONOTONIC: c_int = 1;
const CLOCK_BOOTTIME: c_int = 7;

const SC_CLK_TCK: c_int = 2;
const SC_PAGESIZE: c_int = 30;
const SC_NPROCESSORS_ONLN: c_int = 84;
const SC_PHYS_PAGES: c_int = 85;

const SIGINT: c_int = 2;
const SIGILL: c_int = 4;
const SIGBUS: c_int = 7;
const SIGUSR1: c_int = 10;
const SIGSEGV: c_int = 11;
const SIGUSR2: c_int = 12;
const SIGSYS: c_int = 31;
const SIG_THREAD_SUSPEND: c_int = 40; // SIGRTMIN (34) + 6

const SA_SIGINFO: c_ulong = 4;
const SA_RESTORER: c_ulong = 0x0400_0000;
const SA_ONSTACK: c_ulong = 0x0800_0000;
const SA_RESTART: c_ulong = 0x1000_0000;
const SA_NODEFER: c_ulong = 0x4000_0000;
const SS_DISABLE: c_int = 2;
const SI_KERNEL: c_int = 0x80;

const ESRCH: c_int = 3;
const FUTEX_WAIT_PRIVATE: c_int = 128;
const FUTEX_WAKE_PRIVATE: c_int = 129;
const KERN_TERMINATED: i32 = 37;

// Números de syscall de Linux x86_64.
const SYS_READ: c_long = 0;
const SYS_WRITE: c_long = 1;
const SYS_OPEN: c_long = 2;
const SYS_CLOSE: c_long = 3;
const SYS_STAT: c_long = 4;
const SYS_FSTAT: c_long = 5;
const SYS_RT_SIGACTION: c_long = 13;
const SYS_GETRUSAGE: c_long = 98;
const SYS_ARCH_PRCTL: c_long = 158;
const SYS_GETTID: c_long = 186;
const SYS_FUTEX: c_long = 202;
const SYS_GETDENTS64: c_long = 217;
const SYS_TGKILL: c_long = 234;
const SYS_OPENAT: c_long = 257;
const SYS_DUP3: c_long = 292;
const SYS_GETRANDOM: c_long = 318;

const ARCH_SET_GS: c_long = 0x1001;

// Constantes Mach y Mach-O.
const PORT_TASK_SELF: u32 = 0x103;
const PORT_THREAD_SELF: u32 = 0x203;
const PORT_HOST_SELF: u32 = 0x303;
const KERN_SUCCESS: c_long = 0;
const KERN_INVALID_ADDRESS: c_long = 1;
const KERN_PROTECTION_FAILURE: c_long = 2;
const KERN_NO_SPACE: c_long = 3;
const KERN_INVALID_ARGUMENT: c_long = 4;
const KERN_FAILURE: c_long = 5;
const KERN_NOT_SUPPORTED: c_long = 46;
const VM_FLAGS_ANYWHERE: c_int = 0x0001;
const VM_FLAGS_OVERWRITE: c_int = 0x4000;

const LC_SEGMENT_64: u32 = 0x19;
const LC_UNIXTHREAD: u32 = 0x5;
const LC_MAIN: u32 = 0x8000_0028;

// Offsets de `struct stat` (144 B), `ucontext_t` y `siginfo_t` en Linux x86_64.
const STAT_DEV_OFF: usize = 0;
const STAT_INO_OFF: usize = 8;
const STAT_MODE_OFF: usize = 24;
const STAT_RDEV_OFF: usize = 40;
const STAT_SIZE_OFF: usize = 48;
const STAT_MTIME_OFF: usize = 88;
const S_IFMT: u32 = 0o170000;
const S_IFCHR: u32 = 0o020000;
const DEV_NULL_RDEV: u64 = 259; // makedev(1, 3) en Linux

const UC_GREGS_OFF: usize = 40;
const SIGINFO_CODE_OFF: usize = 8;
const SIGINFO_ADDR_OFF: usize = 16;

// =========================================================================
// Estructuras ABI de Linux / Mach-O
// =========================================================================

#[repr(C)]
#[derive(Clone, Copy)]
struct Timespec {
    tv_sec: i64,
    tv_nsec: i64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Rlimit {
    rlim_cur: u64,
    rlim_max: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct StackT {
    ss_sp: *mut c_void,
    ss_flags: c_int,
    _pad: c_int,
    ss_size: usize,
}

#[repr(C)]
struct KernelSigaction {
    handler: *const c_void,
    flags: c_ulong,
    restorer: *const c_void,
    mask: c_ulong,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CacheMapping {
    addr: u64,
    size: u64,
    fileoff: u64,
    maxprot: u32,
    initprot: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CacheSlideMapping {
    address: u64,
    size: u64,
    fileoff: u64,
    slide_off: u64,
    slide_size: u64,
    flags: u64,
    maxprot: u32,
    initprot: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Seg64 {
    cmd: u32,
    cmdsize: u32,
    segname: [u8; 16],
    vmaddr: u64,
    vmsize: u64,
    fileoff: u64,
    filesize: u64,
    maxprot: u32,
    initprot: u32,
    nsects: u32,
    flags: u32,
}

#[derive(Default)]
struct LoadedImage {
    mh: u64,
    entry: u64,
    filetype: u32,
    hi: u64,
}

/// Bloque TLS por hilo en `.tbss`, seguro dentro de manejadores de señal (`SIGSYS`/`SIGSEGV`).
#[repr(C)]
struct CoreTls {
    selector: i8,
    _pad0: [u8; 3],
    g_watch: c_int,
    g_thread_port: u32, // 0 equivale a PORT_THREAD_SELF (0x203)
    _pad1: u32,
    t_cur: *mut Ctx,
    alt_stack: *mut c_void,
    ts_ptr: *mut c_void, // puntero a `ThreadState` de `proc_ffi`, legible sin candado en señales
}

const _: () = {
    assert!(core::mem::size_of::<CoreTls>() == 40);
    assert!(core::mem::size_of::<StackT>() == 24);
    assert!(core::mem::size_of::<KernelSigaction>() == 32);
    assert!(core::mem::size_of::<CacheMapping>() == 32);
    assert!(core::mem::size_of::<CacheSlideMapping>() == 56);
    assert!(core::mem::size_of::<Seg64>() == 72);
};

// =========================================================================
// Ensamblador x86_64: TLS `.tbss`, `logf_` variádica, `tahoe_restorer` y saltos
// =========================================================================

global_asm!(
    r#"
.section .tbss,"awT",@nobits
.balign 8
tahoe_tls_block:
    .zero 40
.size tahoe_tls_block, 40

.text
.globl tahoe_core_tls
.type tahoe_core_tls,@function
tahoe_core_tls:
    movq %fs:0, %rax
    leaq tahoe_tls_block@tpoff(%rax), %rax
    ret
.size tahoe_core_tls, .-tahoe_core_tls

.balign 16
.globl tahoe_restorer
.type tahoe_restorer,@function
tahoe_restorer:
    movq $15, %rax
    syscall
    .space 7, 0x90
.size tahoe_restorer, .-tahoe_restorer

.globl logf_
.type logf_,@function
logf_:
    pushq %rbp
    movq %rsp, %rbp
    subq $208, %rsp
    movq %rdi, 32(%rsp)
    movq %rsi, 40(%rsp)
    movq %rdx, 48(%rsp)
    movq %rcx, 56(%rsp)
    movq %r8,  64(%rsp)
    movq %r9,  72(%rsp)
    testb %al, %al
    je 1f
    movaps %xmm0, 80(%rsp)
    movaps %xmm1, 96(%rsp)
    movaps %xmm2, 112(%rsp)
    movaps %xmm3, 128(%rsp)
    movaps %xmm4, 144(%rsp)
    movaps %xmm5, 160(%rsp)
    movaps %xmm6, 176(%rsp)
    movaps %xmm7, 192(%rsp)
1:
    movl $8, 0(%rsp)
    movl $48, 4(%rsp)
    leaq 16(%rbp), %rax
    movq %rax, 8(%rsp)
    leaq 32(%rsp), %rax
    movq %rax, 16(%rsp)
    movq %rsp, %rsi
    call tahoe_vlogf
    leave
    ret
.size logf_, .-logf_

.globl tahoe_enter_asm
.type tahoe_enter_asm,@function
tahoe_enter_asm:
    movq g_entry_rsp(%rip), %rsp
    xorl %eax, %eax
    xorl %ebx, %ebx
    xorl %ecx, %ecx
    xorl %edx, %edx
    xorl %esi, %esi
    xorl %edi, %edi
    xorl %ebp, %ebp
    xorl %r8d, %r8d
    xorl %r9d, %r9d
    xorl %r10d, %r10d
    xorl %r11d, %r11d
    xorl %r12d, %r12d
    xorl %r13d, %r13d
    xorl %r14d, %r14d
    xorl %r15d, %r15d
    jmpq *g_entry_rip(%rip)
.size tahoe_enter_asm, .-tahoe_enter_asm

.globl tahoe_jump_guest_thread
.type tahoe_jump_guest_thread,@function
tahoe_jump_guest_thread:
    movq 8(%rsp), %rax
    movq 16(%rsp), %r10
    movq %r10, %rsp
    xorl %ebx, %ebx
    xorl %ebp, %ebp
    xorl %r10d, %r10d
    xorl %r11d, %r11d
    xorl %r12d, %r12d
    xorl %r13d, %r13d
    xorl %r14d, %r14d
    xorl %r15d, %r15d
    jmpq *%rax
.size tahoe_jump_guest_thread, .-tahoe_jump_guest_thread
"#,
    options(att_syntax)
);

extern "C" {
    fn tahoe_core_tls() -> *mut CoreTls;
    fn tahoe_restorer();
    fn tahoe_enter_asm() -> !;
    fn tahoe_jump_guest_thread(
        a0: u64,
        a1: u64,
        a2: u64,
        a3: u64,
        a4: u64,
        a5: u64,
        rip: u64,
        rsp: u64,
    ) -> !;
    fn logf_(fmt: *const c_char, ...);

    // Libc del anfitrión Linux (enlazado estáticamente).
    fn __errno_location() -> *mut c_int;
    fn _exit(code: c_int) -> !;
    fn access(path: *const c_char, mode: c_int) -> c_int;
    fn calloc(nmemb: usize, size: usize) -> *mut c_void;
    fn chdir(path: *const c_char) -> c_int;
    fn clock_gettime(clk: c_int, ts: *mut Timespec) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn dup3(oldfd: c_int, newfd: c_int, flags: c_int) -> c_int;
    fn execve(
        path: *const c_char,
        argv: *const *const c_char,
        envp: *const *const c_char,
    ) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn free(p: *mut c_void);
    fn ftruncate(fd: c_int, len: i64) -> c_int;
    fn getcwd(buf: *mut c_char, size: usize) -> *mut c_char;
    fn getenv(name: *const c_char) -> *const c_char;
    fn getpid() -> c_int;
    fn getrlimit(resource: c_int, rlim: *mut Rlimit) -> c_int;
    fn getsid(pid: c_int) -> c_int;
    fn getuid() -> c_uint;
    fn kill(pid: c_int, sig: c_int) -> c_int;
    fn malloc(size: usize) -> *mut c_void;
    fn mkdir(path: *const c_char, mode: c_uint) -> c_int;
    fn mmap(
        addr: *mut u8,
        len: usize,
        prot: c_int,
        flags: c_int,
        fd: c_int,
        off: i64,
    ) -> *mut u8;
    fn mprotect(addr: *mut c_void, len: usize, prot: c_int) -> c_int;
    fn munmap(addr: *mut c_void, len: usize) -> c_int;
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn personality(persona: c_ulong) -> c_int;
    fn prctl(option: c_int, ...) -> c_int;
    fn pread(fd: c_int, buf: *mut c_void, count: usize, off: i64) -> isize;
    fn pwrite(fd: c_int, buf: *const c_void, count: usize, off: i64) -> isize;
    fn read(fd: c_int, buf: *mut u8, n: usize) -> isize;
    fn readlink(path: *const c_char, buf: *mut c_char, bufsiz: usize) -> isize;
    fn realpath(path: *const c_char, resolved: *mut c_char) -> *mut c_char;
    fn rename(old: *const c_char, new: *const c_char) -> c_int;
    fn sched_getcpu() -> c_int;
    fn setenv(name: *const c_char, val: *const c_char, overwrite: c_int) -> c_int;
    fn setrlimit(resource: c_int, rlim: *const Rlimit) -> c_int;
    fn sigaltstack(ss: *const StackT, old: *mut StackT) -> c_int;
    fn snprintf(buf: *mut c_char, size: usize, fmt: *const c_char, ...) -> c_int;
    fn strerror(errnum: c_int) -> *const c_char;
    fn strlen(s: *const c_char) -> usize;
    fn syscall(num: c_long, ...) -> c_long;
    fn sysconf(name: c_int) -> c_long;
    fn unlink(path: *const c_char) -> c_int;
    fn unsetenv(name: *const c_char) -> c_int;
    fn vsnprintf(buf: *mut c_char, size: usize, fmt: *const c_char, ap: *mut c_void) -> c_int;
    fn write(fd: c_int, buf: *const u8, n: usize) -> isize;

    static environ: *const *const c_char;

    // Otros subsistemas de `nucleo` (todos ya en Rust).
    fn darwin_errno(e: c_int) -> c_int;
    fn darwin_open_flags(df: c_int) -> c_int;
    fn darwin_sig_to_linux(s: c_int) -> c_int;
    fn diag_all() -> c_int;
    fn diag_breakpoints();
    fn diag_crash(uc: *mut c_void);
    fn diag_dump_threads();
    fn diag_target() -> c_int;
    fn dsmos_unprotect(seg: *mut u8, fileoff: u64, filesize: u64, path: *const c_char);
    fn emu_cred_init();
    fn emu_cs_init();
    fn emu_fileport_init();
    fn emu_fs2_init();
    fn emu_fs_init();
    fn emu_fs_xattr_init();
    fn emu_kqueue_init();
    fn emu_mach_init();
    fn emu_net_init();
    fn emu_port_init();
    fn emu_proc_init();
    fn emu_psynch_init();
    fn emu_sem_init();
    fn emu_signal_eintr_action(c: *mut Ctx, bsd_num: u32) -> c_int;
    fn emu_signal_epilogue(c: *mut Ctx) -> c_long;
    fn emu_signal_mask(c: *mut Ctx) -> c_long;
    fn emu_signal_thread_done();
    fn emu_signal_thread_enter();
    fn emu_sysctl_init();
    fn exe_host_path(pid: c_int, out: *mut c_char, cap: usize) -> c_int;
    fn exe_uuid(pid: c_int, out: *mut u8) -> c_int;
    fn fsevents_open() -> c_int;
    fn ports_cleanup();
    fn proc_dir(pid: c_int, out: *mut c_char, cap: usize) -> c_int;
    fn rmap_fault(addr: u64) -> c_int;
    fn sys_volumes_mount();
    fn tahoe_dev_alias(p: *const c_char, buf: *mut c_char, cap: usize) -> *const c_char;
    fn tahoe_host_passthrough(p: *const c_char) -> c_int;
    fn tahoe_metal_path(guest: *const c_char, out: *mut c_char, cap: usize) -> c_int;
}

// =========================================================================
// Estado global exportado hacia los demás módulos de `nucleo`
// =========================================================================

#[no_mangle]
pub static mut trace_all: c_int = 0;
#[no_mangle]
pub static mut tahoe_root: *const c_char = ptr::null();
#[no_mangle]
pub static mut cache_guest_path: [c_char; 1024] = [0; 1024];
#[no_mangle]
pub static mut g_cache_path: *const c_char = ptr::null();
#[no_mangle]
pub static mut g_dyld_path: *const c_char = ptr::null();
#[no_mangle]
pub static mut g_self_exe: *const c_char = ptr::null();
#[no_mangle]
pub static mut cache_ino: u64 = 0;
#[no_mangle]
pub static mut tsc_hz: u64 = 0;
#[no_mangle]
pub static mut g_entry_rip: u64 = 0;
#[no_mangle]
pub static mut g_entry_rsp: u64 = 0;

static LOGFD: AtomicI32 = AtomicI32::new(2);
static MEMFD: AtomicI32 = AtomicI32::new(-1);
static NEXT_PORT: AtomicU32 = AtomicU32::new(0x1103);
static DYLD_ALL_IMAGE_INFO_ADDR: AtomicU64 = AtomicU64::new(0);
static DYLD_ALL_IMAGE_INFO_SIZE: AtomicU64 = AtomicU64::new(0);

pub(crate) fn dyld_all_image_info_set(addr: u64, size: u64) {
    DYLD_ALL_IMAGE_INFO_ADDR.store(addr, Ordering::Relaxed);
    DYLD_ALL_IMAGE_INFO_SIZE.store(size, Ordering::Relaxed);
}

pub(crate) fn dyld_all_image_info_get() -> (u64, u64) {
    (
        DYLD_ALL_IMAGE_INFO_ADDR.load(Ordering::Relaxed),
        DYLD_ALL_IMAGE_INFO_SIZE.load(Ordering::Relaxed),
    )
}

// =========================================================================
// Registro lock-free de hilos locales y suspensión Mach (thread_suspend/resume/get_state)
// =========================================================================

const MAX_LOCAL_THREADS: usize = 256;

#[repr(C)]
struct LocalThreadSlot {
    port: AtomicU32,
    tid: AtomicI32,
    suspend_count: AtomicI32,
    seq: AtomicU32,
    parked: AtomicU32,
    parked_seq: AtomicU32,
    dirty: AtomicU32,
    regs: UnsafeCell<[u64; 21]>,
}

// SAFETY: el acceso a `regs` está sincronizado mediante el protocolo atómico `parked`/`parked_seq`
// (solo el hilo detenido escribe `regs` antes de publicar `parked_seq == parked`; el lector solo lee
// cuando `parked_seq == parked` y el hilo está bloqueado en `futex`).
unsafe impl Sync for LocalThreadSlot {}

impl LocalThreadSlot {
    const fn new() -> Self {
        Self {
            port: AtomicU32::new(0),
            tid: AtomicI32::new(0),
            suspend_count: AtomicI32::new(0),
            seq: AtomicU32::new(0),
            parked: AtomicU32::new(0),
            parked_seq: AtomicU32::new(0),
            dirty: AtomicU32::new(0),
            regs: UnsafeCell::new([0u64; 21]),
        }
    }
}

static LOCAL_THREADS: [LocalThreadSlot; MAX_LOCAL_THREADS] =
    [const { LocalThreadSlot::new() }; MAX_LOCAL_THREADS];

fn thread_reg_register(port: u32, tid: i32) {
    if port == 0 || tid <= 0 {
        return;
    }
    for slot in &LOCAL_THREADS {
        if slot.port.load(Ordering::Acquire) == port {
            slot.suspend_count.store(0, Ordering::Relaxed);
            slot.parked.store(0, Ordering::Relaxed);
            slot.parked_seq.store(0, Ordering::Relaxed);
            slot.dirty.store(0, Ordering::Relaxed);
            slot.tid.store(tid, Ordering::Release);
            return;
        }
    }
    for slot in &LOCAL_THREADS {
        if slot
            .port
            .compare_exchange(0, port, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            slot.suspend_count.store(0, Ordering::Relaxed);
            slot.parked.store(0, Ordering::Relaxed);
            slot.parked_seq.store(0, Ordering::Relaxed);
            slot.dirty.store(0, Ordering::Relaxed);
            slot.tid.store(tid, Ordering::Release);
            return;
        }
    }
}

fn thread_reg_unregister(port: u32) {
    if port == 0 {
        return;
    }
    for slot in &LOCAL_THREADS {
        if slot.port.load(Ordering::Acquire) == port {
            slot.tid.store(0, Ordering::Release);
            slot.parked.store(0, Ordering::Release);
            slot.suspend_count.store(0, Ordering::Release);
            slot.dirty.store(0, Ordering::Release);
            // SAFETY: despierta cualquier `thread_suspend` concurrente esperando `parked_seq`.
            unsafe {
                let _ = syscall(SYS_FUTEX, slot.parked_seq.as_ptr(), FUTEX_WAKE_PRIVATE, i32::MAX);
                let _ = syscall(SYS_FUTEX, slot.parked.as_ptr(), FUTEX_WAKE_PRIVATE, i32::MAX);
            }
            slot.port.store(0, Ordering::Release);
            return;
        }
    }
}

#[no_mangle]
pub extern "C" fn thread_reg_forked_child() {
    for slot in &LOCAL_THREADS {
        slot.tid.store(0, Ordering::Relaxed);
        slot.suspend_count.store(0, Ordering::Relaxed);
        slot.seq.store(0, Ordering::Relaxed);
        slot.parked.store(0, Ordering::Relaxed);
        slot.parked_seq.store(0, Ordering::Relaxed);
        slot.dirty.store(0, Ordering::Relaxed);
        slot.port.store(0, Ordering::Relaxed);
    }
    // SAFETY: consulta el TID real del hilo sobreviviente tras `fork()`.
    let tid = unsafe { syscall(SYS_GETTID) as i32 };
    thread_reg_register(tahoe_g_thread_port_get(), tid);
}

fn thread_reg_find_by_port(port: u32) -> Option<&'static LocalThreadSlot> {
    if port == 0 {
        return None;
    }
    for slot in &LOCAL_THREADS {
        if slot.port.load(Ordering::Acquire) == port {
            return Some(slot);
        }
    }
    let mut kt: c_int = 0;
    let mut tid: i32 = 0;
    // SAFETY: `kobj_lookup` escribe en `kt` y `tid`.
    if unsafe { kobj_lookup(port, &mut kt, &mut tid) } != 0 && kt == KO_THREAD && tid > 0 {
        for slot in &LOCAL_THREADS {
            if slot.tid.load(Ordering::Acquire) == tid && slot.port.load(Ordering::Acquire) != 0 {
                return Some(slot);
            }
        }
    }
    None
}

fn thread_reg_find_by_port_or_tid(port: u32, tid: i32) -> Option<&'static LocalThreadSlot> {
    for slot in &LOCAL_THREADS {
        if slot.port.load(Ordering::Acquire) == port {
            return Some(slot);
        }
    }
    if tid > 0 {
        for slot in &LOCAL_THREADS {
            if slot.tid.load(Ordering::Acquire) == tid && slot.port.load(Ordering::Acquire) != 0 {
                return Some(slot);
            }
        }
    }
    None
}

extern "C" fn on_sig_suspend(_sig: c_int, _si: *mut c_void, v: *mut c_void) {
    // SAFETY: manejador de señal async-signal-safe; no toma cerrojos ni usa memoria dinámica.
    unsafe {
        let tls = tahoe_core_tls();
        let prev_sel = (*tls).selector;
        (*tls).selector = SYSCALL_DISPATCH_FILTER_ALLOW;
        let port = tahoe_g_thread_port_get();
        let my_tid = syscall(SYS_GETTID) as i32;
        if let Some(slot) = thread_reg_find_by_port_or_tid(port, my_tid) {
            loop {
                let target_seq = slot.parked.load(Ordering::Acquire);
                if target_seq == 0 {
                    break;
                }
                // Si el hilo está dentro de `on_sigsys`, su contexto invitado está en `(*t_cur).uc`.
                let t_cur = (*tls).t_cur;
                let guest_uc = if !t_cur.is_null() && !(*t_cur).uc.is_null() {
                    (*t_cur).uc
                } else {
                    v
                };
                if !guest_uc.is_null() {
                    let g_ptr = guest_uc.cast::<u8>().add(UC_GREGS_OFF).cast::<u64>();
                    let mut gregs = [0u64; 18];
                    ptr::copy_nonoverlapping(g_ptr, gregs.as_mut_ptr(), 18);
                    let st = crate::mach_mig::gregs_a_x86_thread_state64(&gregs);
                    ptr::write(slot.regs.get(), st);
                }
                slot.parked_seq.store(target_seq, Ordering::Release);
                let _ = syscall(
                    SYS_FUTEX,
                    slot.parked_seq.as_ptr(),
                    FUTEX_WAKE_PRIVATE,
                    i32::MAX,
                );
                while slot.parked.load(Ordering::Acquire) == target_seq {
                    let _ = syscall(
                        SYS_FUTEX,
                        slot.parked.as_ptr(),
                        FUTEX_WAIT_PRIVATE,
                        target_seq,
                        ptr::null::<Timespec>(),
                    );
                }
                if slot.dirty.swap(0, Ordering::AcqRel) != 0 && !guest_uc.is_null() {
                    let g_ptr = guest_uc.cast::<u8>().add(UC_GREGS_OFF).cast::<u64>();
                    let mut gregs = [0u64; 18];
                    ptr::copy_nonoverlapping(g_ptr, gregs.as_mut_ptr(), 18);
                    let st = ptr::read(slot.regs.get());
                    crate::mach_mig::x86_thread_state64_a_gregs(&st, &mut gregs);
                    ptr::copy_nonoverlapping(gregs.as_ptr(), g_ptr, 18);
                }
            }
        }
        (*tls).selector = prev_sel;
    }
}

fn wait_for_parked(slot: &LocalThreadSlot, target_seq: u32, tid: i32) -> bool {
    let ts = Timespec {
        tv_sec: 0,
        tv_nsec: 5_000_000, // 5 ms por intento antes de re-señalar si hubo carrera
    };
    let mut tries = 0u32;
    while slot.parked_seq.load(Ordering::Acquire) != target_seq {
        if slot.tid.load(Ordering::Acquire) != tid || slot.parked.load(Ordering::Acquire) != target_seq {
            return false;
        }
        let cur_pseq = slot.parked_seq.load(Ordering::Acquire);
        if cur_pseq == target_seq {
            break;
        }
        // SAFETY: `FUTEX_WAIT_PRIVATE` sobre `slot.parked_seq` con plazo acotado.
        unsafe {
            let _ = syscall(
                SYS_FUTEX,
                slot.parked_seq.as_ptr(),
                FUTEX_WAIT_PRIVATE,
                cur_pseq,
                &ts as *const Timespec,
            );
        }
        if slot.parked_seq.load(Ordering::Acquire) == target_seq {
            break;
        }
        tries += 1;
        if tries >= 200 {
            return false;
        }
        // SAFETY: reenvía `SIG_THREAD_SUSPEND` si la señal previa coincidió con salida de handler.
        let r = unsafe { syscall(SYS_TGKILL, getpid() as c_long, tid as c_long, SIG_THREAD_SUSPEND as c_long) };
        if r < 0 && unsafe { *__errno_location() } == ESRCH {
            return false;
        }
    }
    true
}

pub(crate) fn mach_thread_suspend(port: u32) -> i32 {
    let Some(slot) = thread_reg_find_by_port(port) else {
        return KERN_TERMINATED;
    };
    let tid = slot.tid.load(Ordering::Acquire);
    if tid <= 0 {
        return KERN_TERMINATED;
    }
    // SAFETY: `SYS_GETTID`.
    let my_tid = unsafe { syscall(SYS_GETTID) as i32 };
    if tid == my_tid {
        slot.suspend_count.fetch_add(1, Ordering::AcqRel);
        return KERN_SUCCESS as i32;
    }
    let prev = slot.suspend_count.fetch_add(1, Ordering::AcqRel);
    if prev == 0 {
        let my_seq = slot.seq.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        let my_seq = if my_seq == 0 {
            slot.seq.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
        } else {
            my_seq
        };
        slot.parked.store(my_seq, Ordering::Release);
        // SAFETY: envía `SIG_THREAD_SUSPEND` al hilo destino del mismo proceso.
        let r = unsafe { syscall(SYS_TGKILL, getpid() as c_long, tid as c_long, SIG_THREAD_SUSPEND as c_long) };
        if r < 0 && unsafe { *__errno_location() } == ESRCH {
            slot.parked.store(0, Ordering::Release);
            slot.suspend_count.fetch_sub(1, Ordering::AcqRel);
            return KERN_TERMINATED;
        }
        if !wait_for_parked(slot, my_seq, tid) {
            slot.parked.store(0, Ordering::Release);
            slot.suspend_count.fetch_sub(1, Ordering::AcqRel);
            // SAFETY: despierta el hilo si llegó a entrar tarde al manejador.
            unsafe {
                let _ = syscall(SYS_FUTEX, slot.parked.as_ptr(), FUTEX_WAKE_PRIVATE, i32::MAX);
            }
            return KERN_TERMINATED;
        }
    } else {
        let cur_seq = slot.parked.load(Ordering::Acquire);
        if cur_seq != 0 {
            let _ = wait_for_parked(slot, cur_seq, tid);
        }
    }
    KERN_SUCCESS as i32
}

pub(crate) fn mach_thread_resume(port: u32) -> i32 {
    let Some(slot) = thread_reg_find_by_port(port) else {
        return KERN_TERMINATED;
    };
    loop {
        let cur = slot.suspend_count.load(Ordering::Acquire);
        if cur <= 0 {
            return KERN_FAILURE as i32;
        }
        if slot
            .suspend_count
            .compare_exchange(cur, cur - 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            if cur == 1 {
                slot.parked.store(0, Ordering::Release);
                // SAFETY: despierta el hilo pausado en `on_sig_suspend`.
                unsafe {
                    let _ = syscall(SYS_FUTEX, slot.parked.as_ptr(), FUTEX_WAKE_PRIVATE, i32::MAX);
                }
            }
            return KERN_SUCCESS as i32;
        }
    }
}

pub(crate) fn mach_thread_get_state(port: u32, out: &mut [u64; 21]) -> i32 {
    // SAFETY: consulta el hilo actual.
    let my_port = tahoe_g_thread_port_get();
    let my_tid = unsafe { syscall(SYS_GETTID) as i32 };
    if port == my_port {
        // SAFETY: lee el `ucontext_t` del invitado actual desde `(*t_cur).uc`.
        unsafe {
            let t_cur = (*tahoe_core_tls()).t_cur;
            if !t_cur.is_null() && !(*t_cur).uc.is_null() {
                let g_ptr = (*t_cur).uc.cast::<u8>().add(UC_GREGS_OFF).cast::<u64>();
                let mut gregs = [0u64; 18];
                ptr::copy_nonoverlapping(g_ptr, gregs.as_mut_ptr(), 18);
                *out = crate::mach_mig::gregs_a_x86_thread_state64(&gregs);
                return KERN_SUCCESS as i32;
            }
        }
        out.fill(0);
        return KERN_SUCCESS as i32;
    }
    let Some(slot) = thread_reg_find_by_port(port) else {
        return KERN_TERMINATED;
    };
    let tid = slot.tid.load(Ordering::Acquire);
    if tid <= 0 {
        return KERN_TERMINATED;
    }
    if tid == my_tid {
        return mach_thread_get_state(my_port, out);
    }
    let cur_seq = slot.parked.load(Ordering::Acquire);
    if cur_seq != 0 {
        if !wait_for_parked(slot, cur_seq, tid) {
            return KERN_TERMINATED;
        }
        // SAFETY: el hilo está pausado en `on_sig_suspend` con `parked_seq == cur_seq`.
        *out = unsafe { ptr::read(slot.regs.get()) };
        return KERN_SUCCESS as i32;
    }
    // Hilo en ejecución: suspender brevemente para capturar una foto coherente de registros.
    let kr = mach_thread_suspend(port);
    if kr != KERN_SUCCESS as i32 {
        return kr;
    }
    // SAFETY: el hilo quedó pausado por `mach_thread_suspend`.
    *out = unsafe { ptr::read(slot.regs.get()) };
    let _ = mach_thread_resume(port);
    KERN_SUCCESS as i32
}

pub(crate) fn mach_thread_set_state(port: u32, st: &[u64; 21]) -> i32 {
    let my_port = tahoe_g_thread_port_get();
    if port == my_port {
        // SAFETY: modifica el `ucontext_t` invitado del hilo actual.
        unsafe {
            let t_cur = (*tahoe_core_tls()).t_cur;
            if !t_cur.is_null() && !(*t_cur).uc.is_null() {
                let g_ptr = (*t_cur).uc.cast::<u8>().add(UC_GREGS_OFF).cast::<u64>();
                let mut gregs = [0u64; 18];
                ptr::copy_nonoverlapping(g_ptr, gregs.as_mut_ptr(), 18);
                crate::mach_mig::x86_thread_state64_a_gregs(st, &mut gregs);
                ptr::copy_nonoverlapping(gregs.as_ptr(), g_ptr, 18);
            }
        }
        return KERN_SUCCESS as i32;
    }
    let Some(slot) = thread_reg_find_by_port(port) else {
        return KERN_TERMINATED;
    };
    if slot.tid.load(Ordering::Acquire) <= 0 {
        return KERN_TERMINATED;
    }
    if slot.parked.load(Ordering::Acquire) != 0 {
        // SAFETY: el hilo está pausado en `on_sig_suspend`.
        unsafe { ptr::write(slot.regs.get(), *st) };
        slot.dirty.store(1, Ordering::Release);
    }
    KERN_SUCCESS as i32
}
static SC_COUNT: [AtomicU64; 4] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
static SC_CYCLES: AtomicU64 = AtomicU64::new(0);

static mut G_ARGV: *mut *mut c_char = ptr::null_mut();
static mut SELF_EXE_BUF: [c_char; 4096] = [0; 4096];
static mut PROG_NAME: [c_char; 64] = {
    let mut b = [0 as c_char; 64];
    b[0] = b'?' as c_char;
    b
};

static mut BSD_TABLE: [Option<EmuFn>; sysnames::BSD_NAMES_N] = [None; sysnames::BSD_NAMES_N];
static mut MACH_TABLE: [Option<EmuFn>; sysnames::MACH_NAMES_N] = [None; sysnames::MACH_NAMES_N];

// =========================================================================
// Utilidades de registro, errno y TLS
// =========================================================================

#[inline]
fn host_errno() -> c_int {
    // SAFETY: `__errno_location` devuelve un puntero válido al errno del hilo actual.
    unsafe { *__errno_location() }
}

#[inline]
fn set_host_errno(e: c_int) {
    // SAFETY: `__errno_location` devuelve un puntero válido al errno del hilo actual.
    unsafe {
        *__errno_location() = e;
    }
}

#[inline]
fn host_strerror() -> *const c_char {
    // SAFETY: `strerror` acepta cualquier errno entero y devuelve un puntero C válido.
    unsafe { strerror(host_errno()) }
}

/// Implementación en Rust llamada desde el trampolín `global_asm!` de `logf_`.
#[no_mangle]
pub unsafe extern "C" fn tahoe_vlogf(fmt: *const c_char, ap: *mut c_void) {
    let mut buf = [0u8; 1024];
    // SAFETY: `buf` tiene 1024 bytes escribibles; `fmt` y `ap` los entrega `logf_`.
    let n = unsafe { vsnprintf(buf.as_mut_ptr().cast(), buf.len(), fmt, ap) };
    if n > 0 {
        let len = if (n as usize) < buf.len() {
            n as usize
        } else {
            buf.len() - 1
        };
        let fd = LOGFD.load(Ordering::Relaxed);
        // SAFETY: `buf[..len]` es legible; ignoramos errores de escritura en el registro.
        unsafe {
            let _ = write(fd, buf.as_ptr().cast(), len);
        }
    }
}

fn copy_cstr_trunc(dst: &mut [c_char], src: &[u8]) {
    if dst.is_empty() {
        return;
    }
    let n = src.len().min(dst.len() - 1);
    for i in 0..n {
        dst[i] = src[i] as c_char;
    }
    dst[n] = 0;
}

unsafe fn cstr_bytes<'a>(p: *const c_char) -> &'a [u8] {
    if p.is_null() {
        return b"";
    }
    // SAFETY: el llamador garantiza que `p` apunta a una cadena C terminada en NUL.
    unsafe { CStr::from_ptr(p).to_bytes() }
}

fn cstr_slice_to_bytes(buf: &[u8]) -> &[u8] {
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    &buf[..n]
}

fn basename_bytes(p: &[u8]) -> &[u8] {
    match p.iter().rposition(|&b| b == b'/') {
        Some(pos) => &p[pos + 1..],
        None => p,
    }
}

fn raw_stat(path: *const c_char, out: &mut [u8; 144]) -> bool {
    // SAFETY: `SYS_STAT` escribe 144 bytes de `struct stat` de Linux x86_64 en `out`.
    unsafe { syscall(SYS_STAT, path, out.as_mut_ptr()) == 0 }
}

fn raw_fstat(fd: c_int, out: &mut [u8; 144]) -> bool {
    // SAFETY: `SYS_FSTAT` escribe 144 bytes de `struct stat` de Linux x86_64 en `out`.
    unsafe { syscall(SYS_FSTAT, fd, out.as_mut_ptr()) == 0 }
}

fn stat_u64(st: &[u8; 144], off: usize) -> u64 {
    u64::from_ne_bytes(st[off..off + 8].try_into().unwrap())
}

fn stat_u32(st: &[u8; 144], off: usize) -> u32 {
    u32::from_ne_bytes(st[off..off + 4].try_into().unwrap())
}

fn stat_i64(st: &[u8; 144], off: usize) -> i64 {
    i64::from_ne_bytes(st[off..off + 8].try_into().unwrap())
}

fn now_mono() -> Timespec {
    let mut ts = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` es un `Timespec` escribible válido.
    unsafe {
        clock_gettime(CLOCK_MONOTONIC, &mut ts);
    }
    ts
}

fn elapsed_ms(a: Timespec, b: Timespec) -> f64 {
    (b.tv_sec - a.tv_sec) as f64 * 1e3 + (b.tv_nsec - a.tv_nsec) as f64 / 1e6
}

#[no_mangle]
pub extern "C" fn tahoe_g_watch_get() -> c_int {
    // SAFETY: `tahoe_core_tls` devuelve el bloque `.tbss` exclusivo del hilo actual.
    unsafe { (*tahoe_core_tls()).g_watch }
}

#[no_mangle]
pub extern "C" fn tahoe_g_watch_set(v: c_int) {
    // SAFETY: `tahoe_core_tls` devuelve el bloque `.tbss` exclusivo del hilo actual.
    unsafe {
        (*tahoe_core_tls()).g_watch = v;
    }
}

#[no_mangle]
pub extern "C" fn tahoe_t_cur_get() -> *mut Ctx {
    // SAFETY: `tahoe_core_tls` devuelve el bloque `.tbss` exclusivo del hilo actual.
    unsafe { (*tahoe_core_tls()).t_cur }
}

#[no_mangle]
pub extern "C" fn tahoe_t_cur_set(p: *mut Ctx) {
    // SAFETY: `tahoe_core_tls` devuelve el bloque `.tbss` exclusivo del hilo actual.
    unsafe {
        (*tahoe_core_tls()).t_cur = p;
    }
}

#[no_mangle]
pub extern "C" fn tahoe_g_thread_port_get() -> u32 {
    // SAFETY: `tahoe_core_tls` devuelve el bloque `.tbss` exclusivo del hilo actual.
    let p = unsafe { (*tahoe_core_tls()).g_thread_port };
    if p == 0 {
        PORT_THREAD_SELF
    } else {
        p
    }
}

#[no_mangle]
pub extern "C" fn tahoe_selector_get() -> c_char {
    // SAFETY: `tahoe_core_tls` devuelve el bloque `.tbss` exclusivo del hilo actual.
    unsafe { (*tahoe_core_tls()).selector as c_char }
}

#[no_mangle]
pub extern "C" fn tahoe_selector_set(v: c_char) {
    // SAFETY: `tahoe_core_tls` devuelve el bloque `.tbss` exclusivo del hilo actual.
    unsafe {
        (*tahoe_core_tls()).selector = v as i8;
    }
}

#[no_mangle]
pub extern "C" fn tahoe_ts_ptr_get() -> *mut c_void {
    // SAFETY: `tahoe_core_tls` devuelve el bloque `.tbss` exclusivo del hilo actual.
    unsafe { (*tahoe_core_tls()).ts_ptr }
}

#[no_mangle]
pub extern "C" fn tahoe_ts_ptr_set(p: *mut c_void) {
    // SAFETY: `tahoe_core_tls` devuelve el bloque `.tbss` exclusivo del hilo actual.
    unsafe {
        (*tahoe_core_tls()).ts_ptr = p;
    }
}

#[no_mangle]
pub extern "C" fn tahoe_restorer_addr() -> *mut c_void {
    tahoe_restorer as *const () as *mut c_void
}

// =========================================================================
// Lectura/escritura segura de memoria del invitado vía `/proc/self/mem`
// =========================================================================

fn memfd_init() {
    // SAFETY: llamadas de Linux para abrir `/proc/self/mem` y duplicarlo en la zona interna.
    unsafe {
        let fd = open(c"/proc/self/mem".as_ptr(), O_RDWR | O_CLOEXEC);
        if fd < 0 {
            logf_(
                c"tahoe-run: no puedo abrir /proc/self/mem: %s\n".as_ptr(),
                host_strerror(),
            );
            _exit(111);
        }
        let hi = fcntl(fd, F_DUPFD_CLOEXEC, FD_INTERNAL_BASE);
        close(fd);
        if hi < 0 {
            logf_(
                c"tahoe-run: no puedo reservar el descriptor de /proc/self/mem: %s\n".as_ptr(),
                host_strerror(),
            );
            _exit(111);
        }
        MEMFD.store(hi, Ordering::Relaxed);
    }
}

#[no_mangle]
pub extern "C" fn memfd_reopen() {
    let target = MEMFD.load(Ordering::Relaxed);
    // SAFETY: tras `fork`, el hijo reabre `/proc/self/mem` en el mismo número `target`.
    unsafe {
        let fd = open(c"/proc/self/mem".as_ptr(), O_RDWR | O_CLOEXEC);
        if fd < 0 {
            logf_(
                c"tahoe-run: hijo: no puedo abrir /proc/self/mem: %s\n".as_ptr(),
                host_strerror(),
            );
            _exit(111);
        }
        if dup3(fd, target, O_CLOEXEC) < 0 {
            logf_(
                c"tahoe-run: hijo: dup3 de /proc/self/mem: %s\n".as_ptr(),
                host_strerror(),
            );
            _exit(111);
        }
        close(fd);
    }
}

#[no_mangle]
pub unsafe extern "C" fn safe_read(addr: u64, buf: *mut c_void, len: usize) -> isize {
    let fd = MEMFD.load(Ordering::Relaxed);
    let mut done = 0usize;
    while done < len {
        // SAFETY: `buf + done` es válido para `len - done` bytes según el contrato FFI;
        // `pread` sobre `/proc/self/mem` valida la dirección del invitado sin lanzar SIGSEGV.
        let n = unsafe {
            pread(
                fd,
                buf.cast::<u8>().add(done).cast(),
                len - done,
                addr.wrapping_add(done as u64) as i64,
            )
        };
        if n <= 0 {
            // `-EFAULT`, no `-1`: el llamador no debe leerlo como `EPERM`.
            return if done > 0 { done as isize } else { -(EFAULT as isize) };
        }
        done += n as usize;
    }
    done as isize
}

/// Lee `len` bytes de la memoria del proceso invitado `pid` (PID de macOS, no el del
/// espacio de nombres de Linux) hacia `buf`. El proceso actual sigue usando el
/// descriptor ya abierto de `/proc/self/mem`.
///
/// # Safety
/// `buf` es escribible durante `len` bytes. `pid` identifica un proceso de este arranque.
pub(crate) unsafe fn leer_memoria_pid(pid: i32, addr: u64, buf: *mut c_void, len: usize) -> isize {
    if len == 0 {
        return 0;
    }
    // SAFETY: `getpid` no tiene precondiciones.
    if pid <= 0 || pid == unsafe { getpid() } {
        return unsafe { safe_read(addr, buf, len) };
    }
    let mut dir = [0 as c_char; 128];
    let mut path = [0 as c_char; 160];
    // SAFETY: `proc_dir` resuelve `/proc/<hp>` o `/proc/<hp>/task/<tid>` (p. ej. PID 1 cuyo hilo líder terminó).
    unsafe {
        if proc_dir(pid, dir.as_mut_ptr(), dir.len()) != 0 {
            return -(ESRCH as isize);
        }
        snprintf(path.as_mut_ptr(), path.len(), c"%s/mem".as_ptr(), dir.as_ptr());
        let fd = open(path.as_ptr(), O_RDONLY | O_CLOEXEC);
        if fd < 0 {
            let e = *__errno_location();
            logf_(
                c"    memoria de pid %d: open %s: errno %d\n".as_ptr(),
                pid,
                path.as_ptr(),
                e,
            );
            return if e > 0 { -(e as isize) } else { -(EFAULT as isize) };
        }
        let mut done = 0usize;
        while done < len {
            let n = pread(
                fd,
                buf.cast::<u8>().add(done).cast(),
                len - done,
                addr.wrapping_add(done as u64) as i64,
            );
            if n < 0 {
                let e = *__errno_location();
                close(fd);
                return if e > 0 { -(e as isize) } else { -(EFAULT as isize) };
            }
            if n == 0 {
                close(fd);
                return done as isize;
            }
            done += n as usize;
        }
        close(fd);
        done as isize
    }
}

/// Escribe `len` bytes en la memoria del proceso invitado `pid`.
///
/// # Safety
/// `buf` es legible durante `len` bytes.
pub(crate) unsafe fn escribir_memoria_pid(pid: i32, addr: u64, buf: *const c_void, len: usize) -> isize {
    if len == 0 {
        return 0;
    }
    // SAFETY: `getpid` no tiene precondiciones.
    if pid <= 0 || pid == unsafe { getpid() } {
        return unsafe { safe_write(addr, buf, len) };
    }
    let mut dir = [0 as c_char; 128];
    let mut path = [0 as c_char; 160];
    // SAFETY: `proc_dir` resuelve `/proc/<hp>` o `/proc/<hp>/task/<tid>`.
    unsafe {
        if proc_dir(pid, dir.as_mut_ptr(), dir.len()) != 0 {
            return -(ESRCH as isize);
        }
        snprintf(path.as_mut_ptr(), path.len(), c"%s/mem".as_ptr(), dir.as_ptr());
        let fd = open(path.as_ptr(), O_RDWR | O_CLOEXEC);
        if fd < 0 {
            let e = *__errno_location();
            logf_(
                c"    memoria de pid %d: open %s (escritura): errno %d\n".as_ptr(),
                pid,
                path.as_ptr(),
                e,
            );
            return if e > 0 { -(e as isize) } else { -(EFAULT as isize) };
        }
        let mut done = 0usize;
        while done < len {
            let n = pwrite(
                fd,
                buf.cast::<u8>().add(done).cast(),
                len - done,
                addr.wrapping_add(done as u64) as i64,
            );
            if n < 0 {
                let e = *__errno_location();
                close(fd);
                return if e > 0 { -(e as isize) } else { -(EFAULT as isize) };
            }
            if n == 0 {
                close(fd);
                return done as isize;
            }
            done += n as usize;
        }
        close(fd);
        done as isize
    }
}

#[no_mangle]
pub unsafe extern "C" fn safe_write(addr: u64, buf: *const c_void, len: usize) -> isize {
    let fd = MEMFD.load(Ordering::Relaxed);
    let mut done = 0usize;
    while done < len {
        // SAFETY: `buf + done` es legible durante `len - done` bytes según el contrato FFI;
        // `pwrite` sobre `/proc/self/mem` falla limpiamente si `addr` no es escribible.
        let n = unsafe {
            pwrite(
                fd,
                buf.cast::<u8>().add(done).cast(),
                len - done,
                addr.wrapping_add(done as u64) as i64,
            )
        };
        if n <= 0 {
            return if done > 0 { done as isize } else { -(EFAULT as isize) };
        }
        done += n as usize;
    }
    done as isize
}

#[no_mangle]
pub unsafe extern "C" fn safe_string(addr: u64, out: *mut c_char, max: usize) -> c_int {
    if max == 0 {
        return -1;
    }
    if addr == 0 {
        // SAFETY: `max > 0`, luego `out` apunta al menos a 1 byte escribible.
        unsafe {
            *out = 0;
        }
        return -1;
    }
    let mut n = 0usize;
    while n + 1 < max {
        let mut ch: u8 = 0;
        // SAFETY: `ch` es un byte local válido; `safe_read` valida `addr + n`.
        if unsafe { safe_read(addr.wrapping_add(n as u64), (&mut ch as *mut u8).cast(), 1) } != 1 {
            // SAFETY: `n < max`.
            unsafe {
                *out.add(n) = 0;
            }
            return if n > 0 { 0 } else { -1 };
        }
        // SAFETY: `n < max`.
        unsafe {
            *out.add(n) = ch as c_char;
        }
        n += 1;
        if ch == 0 {
            return 0;
        }
    }
    // SAFETY: `n == max - 1 < max`.
    unsafe {
        *out.add(n) = 0;
    }
    0
}

fn safe_write64(addr: u64, v: u64) -> bool {
    let b = v.to_ne_bytes();
    // SAFETY: `b` es un arreglo local de 8 bytes.
    unsafe { safe_write(addr, b.as_ptr().cast(), 8) == 8 }
}

// =========================================================================
// Descriptores internos y recorrido de directorios (sin `glob` ni `dirent` de glibc)
// =========================================================================

#[no_mangle]
pub extern "C" fn fd_limit_raise() {
    let mut rl = Rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    let lim = FD_INTERNAL_LIMIT as u64;
    // SAFETY: `getrlimit`/`setrlimit` operan sobre `rl` en la pila.
    unsafe {
        if getrlimit(RLIMIT_NOFILE, &mut rl) != 0 || rl.rlim_cur >= lim {
            return;
        }
        if rl.rlim_max != RLIM_INFINITY && rl.rlim_max < lim {
            rl.rlim_max = lim;
        }
        rl.rlim_cur = lim;
        if setrlimit(RLIMIT_NOFILE, &rl) != 0 {
            getrlimit(RLIMIT_NOFILE, &mut rl);
            rl.rlim_cur = rl.rlim_max;
            setrlimit(RLIMIT_NOFILE, &rl);
        }
    }
}

#[no_mangle]
pub extern "C" fn fd_hi(fd: c_int) -> c_int {
    if fd < 0 || fd >= FD_INTERNAL_BASE {
        return fd;
    }
    // SAFETY: `fcntl` y `close` operan sobre el descriptor `fd`.
    unsafe {
        let fl = fcntl(fd, F_GETFD);
        let cmd = if fl >= 0 && (fl & FD_CLOEXEC) != 0 {
            F_DUPFD_CLOEXEC
        } else {
            F_DUPFD
        };
        let n = fcntl(fd, cmd, FD_INTERNAL_BASE);
        if n < 0 {
            return fd;
        }
        close(fd);
        n
    }
}

/// Recorre las entradas de un directorio con `SYS_getdents64` y llama a `cb` con cada nombre.
/// Si `cb` devuelve `false`, detiene la iteración.
fn iter_dir<F: FnMut(&[u8]) -> bool>(dir_path: *const c_char, mut cb: F) {
    // SAFETY: abre el directorio en solo lectura y lee `linux_dirent64` en un búfer local.
    let dfd = unsafe { open(dir_path, O_RDONLY | O_DIRECTORY | O_CLOEXEC) };
    if dfd < 0 {
        return;
    }
    let mut buf = [0u8; 4096];
    loop {
        // SAFETY: `SYS_GETDENTS64` escribe registros `linux_dirent64` acotados a `buf.len()`.
        let n = unsafe { syscall(SYS_GETDENTS64, dfd, buf.as_mut_ptr(), buf.len()) };
        if n <= 0 {
            break;
        }
        let n = n as usize;
        let mut pos = 0usize;
        let mut keep_going = true;
        while pos + 19 <= n {
            let reclen = u16::from_ne_bytes([buf[pos + 16], buf[pos + 17]]) as usize;
            if reclen < 19 || pos + reclen > n {
                break;
            }
            let raw_name = &buf[pos + 19..pos + reclen];
            let name = cstr_slice_to_bytes(raw_name);
            if !cb(name) {
                keep_going = false;
                break;
            }
            pos += reclen;
        }
        if !keep_going {
            break;
        }
    }
    // SAFETY: `dfd` es un descriptor abierto por esta función.
    unsafe {
        close(dfd);
    }
}

// =========================================================================
// Mapeo de `dyld_shared_cache`, slide v2, región dinámica y subcachés
// =========================================================================

fn apply_cache_slide(fd: c_int, path: *const c_char) {
    let mut off: u32 = 0;
    let mut cnt: u32 = 0;
    // SAFETY: lectura de `off` y `cnt` en offsets 0x138/0x13c de la cabecera de la caché.
    unsafe {
        if pread(fd, (&mut off as *mut u32).cast(), 4, 0x138) != 4
            || pread(fd, (&mut cnt as *mut u32).cast(), 4, 0x13c) != 4
            || off == 0
            || cnt == 0
            || cnt > 16
        {
            return;
        }
    }
    let mut m = [CacheSlideMapping {
        address: 0,
        size: 0,
        fileoff: 0,
        slide_off: 0,
        slide_size: 0,
        flags: 0,
        maxprot: 0,
        initprot: 0,
    }; 16];
    let bytes = cnt as usize * core::mem::size_of::<CacheSlideMapping>();
    // SAFETY: `m` tiene capacidad para 16 elementos y `cnt <= 16`.
    if unsafe { pread(fd, m.as_mut_ptr().cast(), bytes, i64::from(off)) } != bytes as isize {
        return;
    }
    for i in 0..cnt as usize {
        if m[i].slide_size == 0 {
            continue;
        }
        let ssz = m[i].slide_size as usize;
        // SAFETY: `malloc`/`pread` reservan y leen la tabla `slide_info2`; `mprotect` habilita RW
        // temporalmente sobre el mapeo recién creado y restaura `initprot & 7`.
        unsafe {
            let si_ptr = malloc(ssz).cast::<u8>();
            if si_ptr.is_null()
                || pread(fd, si_ptr.cast(), ssz, m[i].slide_off as i64) != ssz as isize
                || ssz < core::mem::size_of::<SlideInfo2>()
            {
                logf_(c"tahoe-run: slide info ilegible en %s\n".as_ptr(), path);
                _exit(111);
            }
            let si = si_ptr.cast::<SlideInfo2>().read_unaligned();
            if si.version != 2 {
                logf_(
                    c"tahoe-run: %s: versión de slide info %u no soportada (solo v2)\n".as_ptr(),
                    path,
                    si.version,
                );
                _exit(111);
            }
            let si_bytes = core::slice::from_raw_parts(si_ptr, ssz);
            mprotect(
                m[i].address as usize as *mut c_void,
                m[i].size as usize,
                PROT_READ | PROT_WRITE,
            );
            let data = core::slice::from_raw_parts_mut(
                m[i].address as usize as *mut u8,
                m[i].size as usize,
            );
            apply_slide_v2_buf(data, &si, si_bytes, 0);
            mprotect(
                m[i].address as usize as *mut c_void,
                m[i].size as usize,
                (m[i].initprot & 7) as c_int,
            );
            free(si_ptr.cast());
        }
    }
}

fn resolve_home_fallback(buf: &mut [u8; 256]) -> *const c_char {
    // SAFETY: lectura simple de `/etc/passwd` sin invocar `getpwuid` (evita aviso de NSS estático).
    let fd = unsafe { open(c"/etc/passwd".as_ptr(), O_RDONLY | O_CLOEXEC) };
    if fd >= 0 {
        let mut pw = [0u8; 16384];
        // SAFETY: `pw` es un búfer local escribible.
        let n = unsafe { read(fd, pw.as_mut_ptr().cast(), pw.len()) };
        // SAFETY: cerramos `fd` abierto arriba.
        unsafe {
            close(fd);
        }
        if n > 0 {
            // SAFETY: `getuid` no tiene precondiciones.
            let uid = unsafe { getuid() };
            if let Some(home) = buscar_home_passwd(&pw[..n as usize], uid) {
                let len = home.len().min(buf.len() - 1);
                buf[..len].copy_from_slice(&home[..len]);
                buf[len] = 0;
                return buf.as_ptr().cast();
            }
        }
    }
    c"/tmp".as_ptr()
}

fn slid_open(path: *const c_char, create_flags: c_int, out: &mut [c_char; 1024]) -> c_int {
    let mut st = [0u8; 144];
    if !raw_stat(path, &mut st) {
        return -1;
    }
    // SAFETY: lectura/escritura de variables de entorno y creación del directorio de caché.
    unsafe {
        let mut dir = getenv(c"TAHOE_CACHE_DIR".as_ptr());
        let mut d = [0 as c_char; 512];
        let mut pw_home = [0u8; 256];
        if dir.is_null() {
            let h = getenv(c"HOME".as_ptr());
            let base_home = if !h.is_null() {
                h
            } else {
                resolve_home_fallback(&mut pw_home)
            };
            snprintf(
                d.as_mut_ptr(),
                d.len(),
                c"%s/.cache/tahoe-run".as_ptr(),
                base_home,
            );
            setenv(c"TAHOE_CACHE_DIR".as_ptr(), d.as_ptr(), 1);
            dir = getenv(c"TAHOE_CACHE_DIR".as_ptr());
        }
        if dir.is_null() {
            return -1;
        }
        mkdir(dir, 0o755);
        let path_b = cstr_bytes(path);
        let base_off = match path_b.iter().rposition(|&b| b == b'/') {
            Some(pos) => pos + 1,
            None => 0,
        };
        let base = path.add(base_off);
        snprintf(
            out.as_mut_ptr(),
            out.len(),
            c"%s/%s.%llx.%llx.slid".as_ptr(),
            dir,
            base,
            stat_i64(&st, STAT_SIZE_OFF) as u64,
            stat_i64(&st, STAT_MTIME_OFF) as u64,
        );
        open(out.as_ptr(), create_flags, 0o644)
    }
}

fn map_one(path: *const c_char) {
    // SAFETY: abre el archivo de la caché, mapea cada región con `MAP_FIXED_NOREPLACE` y, si
    // aún no existe `.slid`, aplica slide v2 y lo publica con `rename` atómico.
    unsafe {
        let fd = open(path, O_RDONLY);
        if fd < 0 {
            logf_(
                c"tahoe-run: no puedo abrir %s: %s\n".as_ptr(),
                path,
                host_strerror(),
            );
            _exit(111);
        }
        let mut h = [0u8; 0x20];
        if pread(fd, h.as_mut_ptr().cast(), h.len(), 0) != h.len() as isize
            || &h[0..7] != b"dyld_v1"
        {
            logf_(
                c"tahoe-run: %s no es una dyld_shared_cache\n".as_ptr(),
                path,
            );
            _exit(111);
        }
        let off = u32::from_le_bytes(h[0x10..0x14].try_into().unwrap());
        let cnt = u32::from_le_bytes(h[0x14..0x18].try_into().unwrap());
        let mut m = [CacheMapping {
            addr: 0,
            size: 0,
            fileoff: 0,
            maxprot: 0,
            initprot: 0,
        }; 16];
        let mbytes = cnt as usize * core::mem::size_of::<CacheMapping>();
        if cnt > 16 || pread(fd, m.as_mut_ptr().cast(), mbytes, i64::from(off)) != mbytes as isize {
            logf_(
                c"tahoe-run: tabla de mapeos ilegible en %s\n".as_ptr(),
                path,
            );
            _exit(111);
        }

        let mut soff: u32 = 0;
        let mut scnt: u32 = 0;
        let mut sm = [CacheSlideMapping {
            address: 0,
            size: 0,
            fileoff: 0,
            slide_off: 0,
            slide_size: 0,
            flags: 0,
            maxprot: 0,
            initprot: 0,
        }; 16];
        let mut has_slide = [false; 16];
        if pread(fd, (&mut soff as *mut u32).cast(), 4, 0x138) == 4
            && pread(fd, (&mut scnt as *mut u32).cast(), 4, 0x13c) == 4
            && soff != 0
            && scnt != 0
            && scnt <= 16
        {
            let smbytes = scnt as usize * core::mem::size_of::<CacheSlideMapping>();
            if pread(fd, sm.as_mut_ptr().cast(), smbytes, i64::from(soff)) == smbytes as isize {
                for i in 0..(scnt.min(cnt) as usize) {
                    has_slide[i] = sm[i].slide_size != 0;
                }
            }
        }

        let mut slidpath = [0 as c_char; 1024];
        let sfd = slid_open(path, O_RDONLY, &mut slidpath);
        let have_slid = sfd >= 0;
        for i in 0..cnt as usize {
            let from = if have_slid && has_slide[i] { sfd } else { fd };
            let p = mmap(
                m[i].addr as usize as *mut u8,
                m[i].size as usize,
                m[i].initprot as c_int,
                MAP_PRIVATE | MAP_FIXED_NOREPLACE,
                from,
                m[i].fileoff as i64,
            );
            if p == MAP_FAILED {
                if host_errno() == EEXIST && getenv(c"TAHOE_REEXEC".as_ptr()).is_null() {
                    setenv(c"TAHOE_REEXEC".as_ptr(), c"1".as_ptr(), 1);
                    let cur = personality(0xffff_ffff) as c_ulong;
                    personality(cur | ADDR_NO_RANDOMIZE);
                    let self_path = if !g_self_exe.is_null() {
                        g_self_exe
                    } else {
                        c"/proc/self/exe".as_ptr()
                    };
                    execve(self_path, G_ARGV.cast(), environ);
                }
                logf_(
                    c"tahoe-run: mmap de la caché falló en 0x%lx (+0x%lx): %s\n".as_ptr(),
                    m[i].addr,
                    m[i].size,
                    host_strerror(),
                );
                _exit(111);
            }
        }

        if !have_slid {
            apply_cache_slide(fd, path);
            let mut tmp = [0 as c_char; 1100];
            snprintf(
                tmp.as_mut_ptr(),
                tmp.len(),
                c"%s.%d.tmp".as_ptr(),
                slidpath.as_ptr(),
                getpid(),
            );
            let tf = open(tmp.as_ptr(), O_WRONLY | O_CREAT | O_TRUNC, 0o644);
            if tf >= 0 {
                let mut st = [0u8; 144];
                let mut ok = raw_fstat(fd, &mut st) && ftruncate(tf, stat_i64(&st, STAT_SIZE_OFF)) == 0;
                for i in 0..cnt as usize {
                    if !ok {
                        break;
                    }
                    if !has_slide[i] {
                        continue;
                    }
                    let mut done = 0u64;
                    while done < m[i].size {
                        let w = pwrite(
                            tf,
                            (m[i].addr + done) as usize as *const c_void,
                            (m[i].size - done) as usize,
                            (m[i].fileoff + done) as i64,
                        );
                        if w <= 0 {
                            ok = false;
                            break;
                        }
                        done += w as u64;
                    }
                }
                close(tf);
                if ok && rename(tmp.as_ptr(), slidpath.as_ptr()) == 0 {
                    if trace_all != 0 {
                        logf_(
                            c"    caché con slide guardada en %s\n".as_ptr(),
                            slidpath.as_ptr(),
                        );
                    }
                } else {
                    unlink(tmp.as_ptr());
                }
            }
        }
        if sfd >= 0 {
            close(sfd);
        }
        close(fd);
    }
}

fn map_dynamic_region(main_path: *const c_char) {
    // SAFETY: lee `dynamicDataOffset` y `dynamicDataMaxSize`, mapea la región dinámica v3 y la
    // protege solo lectura para dyld.
    unsafe {
        let mut off = 0u64;
        let mut maxsize = 0u64;
        let fd = open(main_path, O_RDONLY);
        if fd < 0
            || pread(fd, (&mut off as *mut u64).cast(), 8, 0x1f0) != 8
            || pread(fd, (&mut maxsize as *mut u64).cast(), 8, 0x1f8) != 8
        {
            logf_(c"tahoe-run: no puedo leer dynamicDataOffset de la cabecera\n".as_ptr());
            _exit(111);
        }
        let mut st = [0u8; 144];
        let _ = raw_fstat(fd, &mut st);
        close(fd);
        if off == 0 || maxsize == 0 {
            return;
        }
        let p = mmap(
            (CACHE_BASE + off) as usize as *mut u8,
            maxsize as usize,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE,
            -1,
            0,
        );
        if p == MAP_FAILED {
            logf_(
                c"tahoe-run: región dinámica en 0x%lx: %s\n".as_ptr(),
                CACHE_BASE + off,
                host_strerror(),
            );
            _exit(111);
        }
        cache_ino = stat_u64(&st, STAT_INO_OFF);
        let root_opt = if tahoe_root.is_null() {
            None
        } else {
            Some(cstr_bytes(tahoe_root))
        };
        let main_b = cstr_bytes(main_path);
        let guest_b = guest_strip_root(main_b, root_opt);
        copy_cstr_trunc(ptr::addr_of_mut!(cache_guest_path).as_mut().unwrap(), guest_b);

        let dst = core::slice::from_raw_parts_mut(p.cast::<u8>(), maxsize as usize);
        dst[0..16].copy_from_slice(b"dyld_data    v3\0");
        dst[16..24].copy_from_slice(&stat_u64(&st, STAT_DEV_OFF).to_le_bytes());
        dst[24..32].copy_from_slice(&stat_u64(&st, STAT_INO_OFF).to_le_bytes());
        dst[36..40].copy_from_slice(&80u32.to_le_bytes());
        if maxsize > 80 {
            let cap = (maxsize as usize) - 80;
            let n = guest_b.len().min(cap - 1);
            dst[80..80 + n].copy_from_slice(&guest_b[..n]);
            dst[80 + n] = 0;
        }
        const CRYPTEX: &[u8] = b"/System/Volumes/Preboot/Cryptexes/OS";
        let mut coff: u32 = 0;
        if guest_b.len() > CRYPTEX.len()
            && guest_b.starts_with(CRYPTEX)
            && guest_b[CRYPTEX.len()] == b'/'
        {
            let cand = 80 + guest_b.len() + 1;
            if cand + CRYPTEX.len() + 1 <= maxsize as usize {
                dst[cand..cand + CRYPTEX.len()].copy_from_slice(CRYPTEX);
                dst[cand + CRYPTEX.len()] = 0;
                coff = cand as u32;
            }
        }
        dst[32..36].copy_from_slice(&coff.to_le_bytes());
        mprotect(p.cast(), maxsize as usize, PROT_READ);
    }
}

fn map_cache(main_path: *const c_char) {
    map_one(main_path);
    map_dynamic_region(main_path);

    // Subcachés `<main_path>.[0-9]*` ordenadas lexicográficamente (equivalente a `glob`).
    // SAFETY: `main_path` es una cadena C válida provista por `argv[1]`.
    let full_b = unsafe { cstr_bytes(main_path) };
    let (dir_b, base_b) = match full_b.iter().rposition(|&b| b == b'/') {
        Some(pos) => (if pos == 0 { &b"/"[..] } else { &full_b[..pos] }, &full_b[pos + 1..]),
        None => (&b"."[..], full_b),
    };
    let mut dir_c = [0 as c_char; 4096];
    copy_cstr_trunc(&mut dir_c, dir_b);

    let mut subs: [[u8; 128]; 64] = [[0; 128]; 64];
    let mut nsubs = 0usize;
    iter_dir(dir_c.as_ptr(), |entry| {
        if nsubs < subs.len() && es_subcache_nombre(base_b, entry) && entry.len() < 128 {
            subs[nsubs][..entry.len()].copy_from_slice(entry);
            subs[nsubs][entry.len()] = 0;
            nsubs += 1;
        }
        true
    });
    subs[..nsubs].sort_unstable_by(|a, b| cstr_slice_to_bytes(a).cmp(cstr_slice_to_bytes(b)));

    let mut sub_path = [0 as c_char; 4096];
    for item in &subs[..nsubs] {
        let name = cstr_slice_to_bytes(item);
        // SAFETY: `snprintf` escribe dentro de `sub_path` con terminador NUL.
        unsafe {
            if dir_b == b"/" {
                snprintf(
                    sub_path.as_mut_ptr(),
                    sub_path.len(),
                    c"/%s".as_ptr(),
                    name.as_ptr().cast::<c_char>(),
                );
            } else {
                snprintf(
                    sub_path.as_mut_ptr(),
                    sub_path.len(),
                    c"%s/%s".as_ptr(),
                    dir_c.as_ptr(),
                    name.as_ptr().cast::<c_char>(),
                );
            }
        }
        map_one(sub_path.as_ptr());
    }
}

// =========================================================================
// Commpage de macOS 26 (x86_64)
// =========================================================================

fn tsc_hz_estimate() -> u64 {
    let a = now_mono();
    // SAFETY: `rdtsc` siempre está disponible en x86_64.
    let t0 = unsafe { _rdtsc() };
    let mut b;
    loop {
        b = now_mono();
        let dt = (b.tv_sec - a.tv_sec) * 1_000_000_000 + (b.tv_nsec - a.tv_nsec);
        if dt >= 30_000_000 {
            break;
        }
    }
    // SAFETY: `rdtsc` siempre está disponible en x86_64.
    let t1 = unsafe { _rdtsc() };
    let ns = ((b.tv_sec - a.tv_sec) as u64) * 1_000_000_000 + (b.tv_nsec - a.tv_nsec) as u64;
    if ns == 0 {
        return 2_000_000_000;
    }
    ((t1.wrapping_sub(t0) as u128 * 1_000_000_000u128) / (ns as u128)) as u64
}

fn parse_u64_ascii(s: &[u8]) -> u64 {
    let mut v = 0u64;
    for &b in s {
        if !b.is_ascii_digit() {
            break;
        }
        v = v.saturating_mul(10).saturating_add(u64::from(b - b'0'));
    }
    v
}

fn setup_commpage() {
    // SAFETY: mapea `COMMPAGE` (1 página), rellena los campos de `cpu_capabilities.h` de XNU 12377
    // y protege la página como solo lectura.
    unsafe {
        let p = mmap(
            COMMPAGE as usize as *mut u8,
            PAGE as usize,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE,
            -1,
            0,
        );
        if p == MAP_FAILED {
            logf_(
                c"tahoe-run: no puedo mapear el commpage: %s\n".as_ptr(),
                host_strerror(),
            );
            _exit(111);
        }
        let page = core::slice::from_raw_parts_mut(p.cast::<u8>(), PAGE as usize);
        page[0..16].copy_from_slice(b"commpage 64-bit\0");
        let ncpu = sysconf(SC_NPROCESSORS_ONLN).max(1);
        let mut caps: u64 = 0x0000_0001
            | 0x2
            | 0x4
            | 0x8
            | 0x20
            | 0x100
            | 0x1000
            | 0x0400_0000
            | 0x1000_0000
            | 0x4000_0000
            | 0x8000_0000;
        caps |= ((ncpu as u64) & 0xff) << 16;
        page[0x10..0x18].copy_from_slice(&caps.to_le_bytes());
        page[0x1e..0x20].copy_from_slice(&14u16.to_le_bytes());
        page[0x20..0x24].copy_from_slice(&(caps as u32).to_le_bytes());
        page[0x22] = ncpu as u8;
        page[0x26..0x28].copy_from_slice(&64u16.to_le_bytes());
        page[0x34] = ncpu as u8;
        page[0x35] = if ncpu > 1 { (ncpu / 2) as u8 } else { 1 };
        page[0x36] = ncpu as u8;
        let mem_bytes = (sysconf(SC_PHYS_PAGES) as u64).wrapping_mul(sysconf(SC_PAGESIZE) as u64);
        page[0x38..0x40].copy_from_slice(&mem_bytes.to_le_bytes());
        page[0x4d] = 12;
        page[0x4e] = 12;

        let mut hz: u64 = 0;
        let mut b = [0u8; 32];
        let f = open(c"/dev/shm/tahoe-tsc-hz".as_ptr(), O_RDONLY | O_CLOEXEC);
        if f >= 0 {
            let n = read(f, b.as_mut_ptr().cast(), b.len() - 1);
            close(f);
            if n > 0 {
                hz = parse_u64_ascii(&b[..n as usize]);
            }
        }
        if !(100_000_000..=10_000_000_000).contains(&hz) {
            hz = tsc_hz_estimate();
            let mut tmp = [0 as c_char; 64];
            snprintf(
                tmp.as_mut_ptr(),
                tmp.len(),
                c"/dev/shm/tahoe-tsc-hz.%d".as_ptr(),
                getpid(),
            );
            let wf = open(tmp.as_ptr(), O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0o644);
            if wf >= 0 {
                let n = snprintf(b.as_mut_ptr().cast(), b.len(), c"%lu\n".as_ptr(), hz);
                if n > 0 && write(wf, b.as_ptr().cast(), n as usize) == n as isize {
                    close(wf);
                    rename(tmp.as_ptr(), c"/dev/shm/tahoe-tsc-hz".as_ptr());
                } else {
                    close(wf);
                    unlink(tmp.as_ptr());
                }
            }
        }
        tsc_hz = hz;
        let now = now_mono();
        let tsc_now = _rdtsc();
        let scale = ((1_000_000_000u128 << 32) / u128::from(hz)) as u32;
        let ns_base = (now.tv_sec as u64)
            .wrapping_mul(1_000_000_000)
            .wrapping_add(now.tv_nsec as u64);
        page[0x50..0x58].copy_from_slice(&tsc_now.to_le_bytes());
        page[0x58..0x5c].copy_from_slice(&scale.to_le_bytes());
        page[0x5c..0x60].copy_from_slice(&0u32.to_le_bytes());
        page[0x60..0x68].copy_from_slice(&ns_base.to_le_bytes());
        page[0x68..0x6c].copy_from_slice(&1u32.to_le_bytes());
        mprotect(p.cast(), PAGE as usize, PROT_READ);
        logf_(
            c"tahoe-run: commpage listo (tsc ~ %lu MHz, %ld cpus)\n".as_ptr(),
            hz / 1_000_000,
            ncpu,
        );
    }
}

// =========================================================================
// Cargador Mach-O y construcción de la pila inicial
// =========================================================================

fn load_macho(path: *const c_char, slide: u64) -> LoadedImage {
    let lm0 = now_mono();
    let mut t_map = 0.0f64;
    let mut t_dsmos = 0.0f64;
    let mut t_prot = 0.0f64;

    // SAFETY: lectura del archivo Mach-O, mapeo de segmentos `LC_SEGMENT_64`, descifrado DSMOS si
    // corresponde y ajuste final de permisos.
    unsafe {
        let fd = open(path, O_RDONLY);
        if fd < 0 {
            logf_(
                c"tahoe-run: no puedo abrir %s: %s\n".as_ptr(),
                path,
                host_strerror(),
            );
            _exit(111);
        }
        let mut first = [0u8; 8];
        if pread(fd, first.as_mut_ptr().cast(), 8, 0) != 8 {
            logf_(c"tahoe-run: %s ilegible\n".as_ptr(), path);
            _exit(111);
        }
        let mut base_off = 0u64;
        if first[0..4] == [0xca, 0xfe, 0xba, 0xbe] {
            let n = u32::from_be_bytes(first[4..8].try_into().unwrap()) as usize;
            let hdr_sz = 8 + n.saturating_mul(20);
            let fat_ptr = malloc(hdr_sz).cast::<u8>();
            if fat_ptr.is_null()
                || pread(fd, fat_ptr.cast(), hdr_sz, 0) != hdr_sz as isize
            {
                logf_(c"tahoe-run: %s cabecera FAT ilegible\n".as_ptr(), path);
                _exit(111);
            }
            let fat_slice = core::slice::from_raw_parts(fat_ptr, hdr_sz);
            let found = buscar_rebanada_fat_x86_64(fat_slice);
            free(fat_ptr.cast());
            match found {
                Some(off) if off > 0 => base_off = off,
                _ => {
                    logf_(c"tahoe-run: %s no tiene rebanada x86_64\n".as_ptr(), path);
                    _exit(111);
                }
            }
        }
        let mut mh_bytes = [0u8; 32];
        if pread(fd, mh_bytes.as_mut_ptr().cast(), 32, base_off as i64) != 32 {
            logf_(c"tahoe-run: %s no es un Mach-O x86_64\n".as_ptr(), path);
            _exit(111);
        }
        let Some(mh) = parsear_macho_hdr64(&mh_bytes) else {
            logf_(c"tahoe-run: %s no es un Mach-O x86_64\n".as_ptr(), path);
            _exit(111);
        };
        let cmds_sz = mh.sizeofcmds as usize;
        let cmds_ptr = malloc(cmds_sz.max(1)).cast::<u8>();
        if cmds_ptr.is_null()
            || pread(fd, cmds_ptr.cast(), cmds_sz, (base_off + 32) as i64) != cmds_sz as isize
        {
            logf_(c"tahoe-run: %s comandos de carga ilegibles\n".as_ptr(), path);
            _exit(111);
        }
        let cmds = core::slice::from_raw_parts(cmds_ptr, cmds_sz);
        let mut out = LoadedImage {
            mh: 0,
            entry: 0,
            filetype: mh.filetype,
            hi: 0,
        };
        let mut entryoff = 0u64;
        let mut have_main = false;
        let mut pos = 0usize;
        for _ in 0..mh.ncmds {
            if pos + 8 > cmds.len() {
                break;
            }
            let cmd = u32::from_le_bytes(cmds[pos..pos + 4].try_into().unwrap());
            let cmdsize = u32::from_le_bytes(cmds[pos + 4..pos + 8].try_into().unwrap()) as usize;
            if cmdsize < 8 || pos + cmdsize > cmds.len() {
                break;
            }
            if cmd == LC_SEGMENT_64 && cmdsize >= core::mem::size_of::<Seg64>() {
                let s = cmds.as_ptr().add(pos).cast::<Seg64>().read_unaligned();
                let addr = s.vmaddr.wrapping_add(slide);
                if s.vmsize == 0 || addr < 0x10000 {
                    pos += cmdsize;
                    continue;
                }
                let maplen = round_up(s.filesize);
                let prot = (s.initprot & 7) as c_int;
                if s.filesize != 0 {
                    let q = now_mono();
                    let p = mmap(
                        addr as usize as *mut u8,
                        maplen as usize,
                        PROT_READ | PROT_WRITE,
                        MAP_PRIVATE | MAP_FIXED_NOREPLACE,
                        fd,
                        (base_off + s.fileoff) as i64,
                    );
                    if p == MAP_FAILED {
                        let mut seg_c = [0 as c_char; 17];
                        copy_cstr_trunc(&mut seg_c, cstr_slice_to_bytes(&s.segname));
                        logf_(
                            c"tahoe-run: %s: mmap de %s en 0x%lx falló: %s\n".as_ptr(),
                            path,
                            seg_c.as_ptr(),
                            addr,
                            host_strerror(),
                        );
                        _exit(111);
                    }
                    if s.vmsize > s.filesize && maplen > s.filesize {
                        ptr::write_bytes(
                            (addr + s.filesize) as usize as *mut u8,
                            0,
                            (maplen - s.filesize) as usize,
                        );
                    }
                    t_map += elapsed_ms(q, now_mono());
                    let q2 = now_mono();
                    if (s.flags & 0x8) != 0 {
                        dsmos_unprotect(addr as usize as *mut u8, s.fileoff, s.filesize, path);
                    }
                    t_dsmos += elapsed_ms(q2, now_mono());
                    let q3 = now_mono();
                    mprotect(addr as usize as *mut c_void, maplen as usize, prot);
                    t_prot += elapsed_ms(q3, now_mono());
                }
                let vm_up = round_up(s.vmsize);
                if vm_up > maplen {
                    let p = mmap(
                        (addr + maplen) as usize as *mut u8,
                        (vm_up - maplen) as usize,
                        if prot != 0 { prot } else { PROT_READ },
                        MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE,
                        -1,
                        0,
                    );
                    if p == MAP_FAILED {
                        let mut seg_c = [0 as c_char; 17];
                        copy_cstr_trunc(&mut seg_c, cstr_slice_to_bytes(&s.segname));
                        logf_(
                            c"tahoe-run: %s: relleno de %s falló: %s\n".as_ptr(),
                            path,
                            seg_c.as_ptr(),
                            host_strerror(),
                        );
                        _exit(111);
                    }
                }
                if s.fileoff == 0 && s.filesize != 0 {
                    out.mh = addr;
                }
                if addr + s.vmsize > out.hi {
                    out.hi = addr + s.vmsize;
                }
            } else if cmd == LC_UNIXTHREAD && cmdsize >= 8 + 8 + 17 * 8 {
                let flavor = u32::from_le_bytes(cmds[pos + 8..pos + 12].try_into().unwrap());
                if flavor == 4 {
                    let rip_off = pos + 16 + 16 * 8;
                    let rip = u64::from_le_bytes(cmds[rip_off..rip_off + 8].try_into().unwrap());
                    out.entry = rip.wrapping_add(slide);
                }
            } else if cmd == LC_MAIN && cmdsize >= 16 {
                entryoff = u64::from_le_bytes(cmds[pos + 8..pos + 16].try_into().unwrap());
                have_main = true;
            }
            pos += cmdsize;
        }
        if mh.filetype == 7 {
            if let Some((addr, size)) = buscar_seccion_all_image_info(cmds, mh.ncmds, slide) {
                dyld_all_image_info_set(addr, size);
            }
        }
        if have_main && out.mh != 0 {
            out.entry = out.mh.wrapping_add(entryoff);
        }
        free(cmds_ptr.cast());
        close(fd);
        if out.mh == 0 {
            logf_(
                c"tahoe-run: %s: no se encontró el segmento __TEXT\n".as_ptr(),
                path,
            );
            _exit(111);
        }
        let path_b = cstr_bytes(path);
        let base_off_name = match path_b.iter().rposition(|&b| b == b'/') {
            Some(p) => p + 1,
            None => 0,
        };
        let base_c = path.add(base_off_name);
        if access(c"/dev/shm/tahoe-log-time".as_ptr(), F_OK) == 0 {
            logf_(
                c"    carga <%d> %s: %.1f ms (mmap %.1f, dsmos %.1f, mprotect %.1f)\n".as_ptr(),
                getpid(),
                base_c,
                elapsed_ms(lm0, now_mono()),
                t_map,
                t_dsmos,
                t_prot,
            );
        }
        logf_(
            c"tahoe-run: <%d> cargado %-28s mh=0x%lx entrada=0x%lx tipo=%u\n".as_ptr(),
            getpid(),
            base_c,
            out.mh,
            out.entry,
            out.filetype,
        );
        if out.filetype == 2 {
            copy_cstr_trunc(ptr::addr_of_mut!(PROG_NAME).as_mut().unwrap(), basename_bytes(path_b));
        }
        out
    }
}

fn rnd64() -> u64 {
    let mut v = 0u64;
    while v == 0 {
        // SAFETY: `SYS_GETRANDOM` escribe 8 bytes en `v`.
        let r = unsafe { syscall(SYS_GETRANDOM, &mut v as *mut u64, 8usize, 0u32) };
        if r != 8 {
            v = 0x9e37_79b9_7f4a_7c15;
        }
    }
    v
}

unsafe fn build_stack(
    exe_mh: u64,
    argc: c_int,
    argv: *const *const c_char,
    envp: *const *const c_char,
    exe_path: *const c_char,
) -> u64 {
    // SAFETY: mapea la pila del invitado en `STACK_TOP - STACK_SIZE` y construye la disposición
    // Darwin `[mh][argc][argv...][0][envp...][0][apple...][0]`.
    unsafe {
        let lo = mmap(
            (STACK_TOP - STACK_SIZE) as usize as *mut u8,
            STACK_SIZE as usize,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE,
            -1,
            0,
        );
        if lo == MAP_FAILED {
            logf_(
                c"tahoe-run: no puedo mapear la pila: %s\n".as_ptr(),
                host_strerror(),
            );
            _exit(111);
        }
        const NAPPLE: usize = 5;
        let mut apple = [[0 as c_char; 1100]; NAPPLE];
        snprintf(
            apple[0].as_mut_ptr(),
            apple[0].len(),
            c"executable_path=%s".as_ptr(),
            exe_path,
        );
        snprintf(
            apple[1].as_mut_ptr(),
            apple[1].len(),
            c"main_stack=0x%lx,0x%lx,0x%lx,0x%lx".as_ptr(),
            STACK_TOP,
            STACK_SIZE,
            STACK_TOP - STACK_SIZE,
            STACK_SIZE,
        );
        snprintf(
            apple[2].as_mut_ptr(),
            apple[2].len(),
            c"ptr_munge=0x%lx".as_ptr(),
            rnd64(),
        );
        snprintf(
            apple[3].as_mut_ptr(),
            apple[3].len(),
            c"stack_guard=0x%lx".as_ptr(),
            rnd64() & !0xffu64,
        );
        snprintf(
            apple[4].as_mut_ptr(),
            apple[4].len(),
            c"malloc_entropy=0x%lx,0x%lx".as_ptr(),
            rnd64(),
            rnd64(),
        );

        let mut nenv = 0usize;
        while !(*envp.add(nenv)).is_null() {
            nenv += 1;
        }
        let argc_u = argc.max(0) as usize;
        let av = calloc(argc_u + 1, core::mem::size_of::<u64>()).cast::<u64>();
        let ev = calloc(nenv + 1, core::mem::size_of::<u64>()).cast::<u64>();
        let mut ap = [0u64; NAPPLE];
        let mut sp = STACK_TOP - 64;

        for i in (0..NAPPLE).rev() {
            let n = strlen(apple[i].as_ptr()) + 1;
            sp -= n as u64;
            ptr::copy_nonoverlapping(apple[i].as_ptr().cast::<u8>(), sp as usize as *mut u8, n);
            ap[i] = sp;
        }
        for i in (0..nenv).rev() {
            let s = *envp.add(i);
            let n = strlen(s) + 1;
            sp -= n as u64;
            ptr::copy_nonoverlapping(s.cast::<u8>(), sp as usize as *mut u8, n);
            *ev.add(i) = sp;
        }
        for i in (0..argc_u).rev() {
            let s = *argv.add(i);
            let n = strlen(s) + 1;
            sp -= n as u64;
            ptr::copy_nonoverlapping(s.cast::<u8>(), sp as usize as *mut u8, n);
            *av.add(i) = sp;
        }
        sp &= !15u64;
        let words = 1 + 1 + argc_u + 1 + nenv + 1 + NAPPLE + 1;
        sp -= (words * 8) as u64;
        sp &= !15u64;

        let w = sp as usize as *mut u64;
        let mut k = 0usize;
        *w.add(k) = exe_mh;
        k += 1;
        *w.add(k) = argc_u as u64;
        k += 1;
        for i in 0..argc_u {
            *w.add(k) = *av.add(i);
            k += 1;
        }
        *w.add(k) = 0;
        k += 1;
        for i in 0..nenv {
            *w.add(k) = *ev.add(i);
            k += 1;
        }
        *w.add(k) = 0;
        k += 1;
        for item in &ap {
            *w.add(k) = *item;
            k += 1;
        }
        *w.add(k) = 0;

        free(av.cast());
        free(ev.cast());
        sp
    }
}

// =========================================================================
// Manejadores BSD base
// =========================================================================

unsafe fn show_payload(
    what: *const c_char,
    ns: u64,
    code: u64,
    payload: u64,
    size: u64,
    reason: u64,
) {
    let mut msg = [0 as c_char; 512];
    let mut pl = [0u8; 600];
    // SAFETY: copias acotadas desde memoria invitada mediante `safe_string`/`safe_read`.
    unsafe {
        let _ = safe_string(reason, msg.as_mut_ptr(), msg.len());
        if payload != 0 && size != 0 {
            let n = (size as usize).min(pl.len() - 1);
            if safe_read(payload, pl.as_mut_ptr().cast(), n) == n as isize {
                for b in &mut pl[..n] {
                    if *b != 0 && (*b < 32 || *b > 126) {
                        *b = b'.';
                    }
                }
                pl[n] = 0;
            } else {
                pl[0] = 0;
            }
        }
        logf_(
            c"\n  === %s: espacio=%lu codigo=%lu\n  === motivo: \"%s\"\n  === carga: \"%s\"\n"
                .as_ptr(),
            what,
            ns,
            code,
            msg.as_ptr(),
            pl.as_ptr().cast::<c_char>(),
        );
    }
}

unsafe fn show_frames(c: *mut Ctx) {
    // SAFETY: recorre hasta 24 marcos de pila usando `safe_read` para no provocar fallos.
    unsafe {
        logf_(c"  === pid %d, marcos (rbp):".as_ptr(), getpid());
        let uc = (*c).uc;
        let mut fp = if !uc.is_null() {
            uc.cast::<u8>()
                .add(UC_GREGS_OFF)
                .cast::<u64>()
                .add(REG_RBP)
                .read()
        } else {
            0
        };
        for _ in 0..24 {
            if fp == 0 {
                break;
            }
            let mut fr = [0u64; 2];
            if safe_read(fp, fr.as_mut_ptr().cast(), 16) != 16 || fr[1] == 0 {
                break;
            }
            logf_(c" 0x%lx".as_ptr(), fr[1]);
            if fr[0] <= fp {
                break;
            }
            fp = fr[0];
        }
        logf_(c"\n".as_ptr());
    }
}

unsafe extern "C" fn bsd_exit(c: *mut Ctx) -> c_long {
    // SAFETY: consulta `getrusage`, registra estadísticas, limpia puertos y sale con `_exit`.
    unsafe {
        let mut ru = [0u8; 144];
        let _ = syscall(SYS_GETRUSAGE, RUSAGE_SELF, ru.as_mut_ptr());
        let ut_s = i64::from_ne_bytes(ru[0..8].try_into().unwrap());
        let ut_u = i64::from_ne_bytes(ru[8..16].try_into().unwrap());
        let st_s = i64::from_ne_bytes(ru[16..24].try_into().unwrap());
        let st_u = i64::from_ne_bytes(ru[24..32].try_into().unwrap());
        let cpu = (ut_s + st_s) as f64 + (ut_u + st_u) as f64 / 1e6;
        let hz = tsc_hz;
        let handler_s = if hz != 0 {
            SC_CYCLES.load(Ordering::Relaxed) as f64 / hz as f64
        } else {
            0.0
        };
        let code = (*c).a[0] as c_int;
        logf_(
            c"    fin <%d> [%s] exit(%d) cpu=%.2fs llamadas bsd=%lu mach=%lu manejador=%.2fs\n"
                .as_ptr(),
            getpid(),
            ptr::addr_of!(PROG_NAME).cast::<c_char>(),
            code,
            cpu,
            SC_COUNT[2].load(Ordering::Relaxed),
            SC_COUNT[1].load(Ordering::Relaxed),
            handler_s,
        );
        if code != 0 && diag_target() != 0 {
            show_frames(c);
        }
        ports_cleanup();
        _exit(code);
    }
}

unsafe extern "C" fn bsd_getpid(_c: *mut Ctx) -> c_long {
    // SAFETY: `getpid` no tiene precondiciones.
    unsafe { c_long::from(getpid()) }
}

unsafe extern "C" fn bsd_issetugid(_c: *mut Ctx) -> c_long {
    0
}

unsafe extern "C" fn bsd_write(c: *mut Ctx) -> c_long {
    static FD2LOG: AtomicI32 = AtomicI32::new(-1);
    let mut f2l = FD2LOG.load(Ordering::Relaxed);
    if f2l < 0 {
        // SAFETY: `getenv` con literal C.
        f2l = c_int::from(!unsafe { getenv(c"TAHOE_FD2LOG".as_ptr()) }.is_null());
        FD2LOG.store(f2l, Ordering::Relaxed);
    }
    // SAFETY: `c` proviene del despachador SIGSYS; el kernel Linux valida el búfer del invitado.
    unsafe {
        let mut fd = (*c).a[0];
        if f2l != 0 && (fd == 1 || fd == 2) {
            let mut st = [0u8; 144];
            if raw_fstat(fd as c_int, &mut st)
                && (stat_u32(&st, STAT_MODE_OFF) & S_IFMT) == S_IFCHR
                && stat_u64(&st, STAT_RDEV_OFF) == DEV_NULL_RDEV
            {
                fd = LOGFD.load(Ordering::Relaxed) as u64;
            }
        }
        let r = syscall(SYS_WRITE, fd, (*c).a[1], (*c).a[2]);
        if r < 0 {
            -c_long::from(darwin_errno(host_errno()))
        } else {
            if r >= 42 && crate::net_ffi::bpf_activo() {
                let mut hdr = [0u8; 64];
                let want = (r as usize).min(hdr.len());
                if safe_read((*c).a[1], hdr.as_mut_ptr().cast(), want) == want as isize {
                    crate::net_ffi::bpf_post_write(fd as c_int, &hdr[..want]);
                }
            }
            r
        }
    }
}

unsafe extern "C" fn bsd_read(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador SIGSYS; el kernel Linux valida la dirección del búfer.
    unsafe {
        let r = syscall(SYS_READ, (*c).a[0], (*c).a[1], (*c).a[2]);
        if r < 0 {
            -c_long::from(darwin_errno(host_errno()))
        } else {
            r
        }
    }
}

unsafe extern "C" fn bsd_close(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador SIGSYS.
    let fd = unsafe { (*c).a[0] as c_int };
    if fd >= FD_INTERNAL_BASE {
        return -D_EBADF;
    }
    // SAFETY: `SYS_CLOSE` cierra el descriptor del invitado.
    unsafe {
        let r = syscall(SYS_CLOSE, fd);
        if r < 0 {
            -c_long::from(darwin_errno(host_errno()))
        } else {
            r
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn open_symlink(
    dfd: c_int,
    p: *const c_char,
    dflags: c_int,
    lflags: c_int,
    fd: c_long,
) -> c_long {
    if fd >= 0 || (dflags & 0x20_0000) == 0 || host_errno() != ELOOP {
        return fd;
    }
    // SAFETY: `p` es una cadena C válida entregada por el llamador; `O_PATH | O_NOFOLLOW` abre el
    // enlace simbólico sin seguirlo.
    unsafe { syscall(SYS_OPENAT, dfd, p, O_PATH | O_NOFOLLOW | (lflags & O_CLOEXEC)) }
}

unsafe extern "C" fn bsd_open(c: *mut Ctx) -> c_long {
    let mut path = [0 as c_char; 4096];
    let mut full = [0 as c_char; 4200];
    // SAFETY: `c` es válido; `safe_string` copia la ruta del invitado en `path`.
    unsafe {
        if safe_string((*c).a[0], path.as_mut_ptr(), path.len()) != 0 {
            return -D_EFAULT;
        }
        let pb = cstr_bytes(path.as_ptr());
        let skip = resolve_skip(pb);
        if skip > 0 {
            let rem = pb.len() - skip + 1;
            ptr::copy(path.as_ptr().add(skip), path.as_mut_ptr(), rem);
        }
        let cur = cstr_bytes(path.as_ptr());
        if cur == b"/dev/console" {
            if access(c"/dev/shm/tahoe-console".as_ptr(), W_OK) == 0 {
                let f = syscall(
                    SYS_OPEN,
                    c"/dev/shm/tahoe-console".as_ptr(),
                    O_WRONLY | O_APPEND | O_CLOEXEC,
                );
                if f >= 0 && ((*c).a[1] & 0x100_0000) == 0 {
                    fcntl(f as c_int, F_SETFD, 0);
                }
                return if f < 0 {
                    -c_long::from(darwin_errno(host_errno()))
                } else {
                    f
                };
            }
            copy_cstr_trunc(&mut path, b"/dev/null");
        }
        if cstr_bytes(path.as_ptr()) == b"/dev/fsevents" {
            let f = fsevents_open();
            return if f < 0 { -D_ENOENT } else { c_long::from(f) };
        }
        if crate::fs::es_dev_bpf(cstr_bytes(path.as_ptr())) {
            let f = crate::net_ffi::bpf_open();
            return if f < 0 { -D_ENOENT } else { c_long::from(f) };
        }
        let dflags = (*c).a[1] as c_int;
        let mode = (*c).a[2] as c_int;
        let flags = darwin_open_flags(dflags);
        let p_bytes = cstr_bytes(path.as_ptr());
        let mut full_u8 = [0u8; 4200];
        let es_escritura = crate::fs_ffi::es_open_escritura(flags);
        let mut fd: c_long = -1;
        let mut stop = false;
        if crate::fs_ffi::tahoe_linux_path(p_bytes, &mut full_u8).is_some() {
            if es_escritura && crate::fs_ffi::linux_guest_es_ro() {
                return -D_EROFS;
            }
            let raw = syscall(SYS_OPEN, full_u8.as_ptr().cast::<c_char>(), flags, mode);
            fd = open_symlink(AT_FDCWD, full_u8.as_ptr().cast::<c_char>(), dflags, flags, raw);
            stop = true;
        } else if path[0] != b'/' as c_char
            && es_escritura
            && crate::fs_ffi::linux_guest_es_ro()
            && crate::fs_ffi::dfd_en_raiz_linux(AT_FDCWD)
        {
            return -D_EROFS;
        } else if !tahoe_root.is_null()
            && path[0] == b'/' as c_char
            && tahoe_host_passthrough(path.as_ptr()) == 0
        {
            if tahoe_metal_path(path.as_ptr(), full.as_mut_ptr(), full.len()) == 0 {
                snprintf(
                    full.as_mut_ptr(),
                    full.len(),
                    c"%s%s".as_ptr(),
                    tahoe_root,
                    path.as_ptr(),
                );
            }
            let raw = syscall(SYS_OPEN, full.as_ptr(), flags, mode);
            fd = open_symlink(AT_FDCWD, full.as_ptr(), dflags, flags, raw);
            if fd < 0 && ((flags & O_CREAT) != 0 || tahoe_host_passthrough(path.as_ptr()) == 0) {
                stop = true;
            }
        }
        if !stop && fd < 0 {
            let mut al = [0 as c_char; 64];
            let target = tahoe_dev_alias(path.as_ptr(), al.as_mut_ptr(), al.len());
            fd = syscall(SYS_OPEN, target, flags, mode);
        }
        if trace_all != 0 {
            logf_(
                c"    open(\"%s\") -> %ld%s%s\n".as_ptr(),
                path.as_ptr(),
                fd,
                if fd < 0 { c" ".as_ptr() } else { c"".as_ptr() },
                if fd < 0 {
                    host_strerror()
                } else {
                    c"".as_ptr()
                },
            );
        }
        if fd < 0 {
            -c_long::from(darwin_errno(host_errno()))
        } else {
            fd
        }
    }
}

unsafe extern "C" fn bsd_guarded_pwrite(c: *mut Ctx) -> c_long {
    // SAFETY: `pwrite` valida en el kernel la dirección del búfer del invitado.
    unsafe {
        let r = pwrite(
            (*c).a[0] as c_int,
            (*c).a[2] as usize as *const c_void,
            (*c).a[3] as usize,
            (*c).a[4] as i64,
        );
        if r < 0 {
            -c_long::from(darwin_errno(host_errno()))
        } else {
            r as c_long
        }
    }
}

unsafe extern "C" fn bsd_proc_info_ext(c: *mut Ctx) -> c_long {
    // SAFETY: copia el `Ctx` y reubica `arg`, `buffer` y `buffersize` (argumentos 6 y 7 en pila).
    unsafe {
        let mut c2 = Ctx {
            nr: (*c).nr,
            a: (*c).a,
            uc: (*c).uc,
            ret2: (*c).ret2,
            has_ret2: (*c).has_ret2,
            raw_ret: (*c).raw_ret,
            ind: (*c).ind,
            context_restored: (*c).context_restored,
        };
        c2.a[3] = (*c).a[5];
        c2.a[4] = ctx_arg(c, 6);
        c2.a[5] = ctx_arg(c, 7);
        bsd_proc_info(&mut c2)
    }
}

unsafe extern "C" fn bsd_open_dprotected(c: *mut Ctx) -> c_long {
    // SAFETY: `c` válido; reubica `mode` desde `a[4]` a `a[2]` y delega en `bsd_open`.
    unsafe {
        let mut c2 = Ctx {
            nr: (*c).nr,
            a: (*c).a,
            uc: (*c).uc,
            ret2: (*c).ret2,
            has_ret2: (*c).has_ret2,
            raw_ret: (*c).raw_ret,
            ind: (*c).ind,
            context_restored: (*c).context_restored,
        };
        c2.a[2] = (*c).a[4];
        bsd_open(&mut c2)
    }
}

unsafe extern "C" fn bsd_getlogin(c: *mut Ctx) -> c_long {
    const ROOT_NUL: &[u8; 5] = b"root\0";
    // SAFETY: `c` válido; escribe en memoria invitada vía `safe_write`.
    unsafe {
        if (*c).a[1] < ROOT_NUL.len() as u64 {
            return -D_ERANGE;
        }
        if safe_write((*c).a[0], ROOT_NUL.as_ptr().cast(), ROOT_NUL.len())
            == ROOT_NUL.len() as isize
        {
            0
        } else {
            -D_EFAULT
        }
    }
}

unsafe extern "C" fn bsd_enotsup(_c: *mut Ctx) -> c_long {
    -D_ENOTSUP
}

unsafe extern "C" fn bsd_reboot(c: *mut Ctx) -> c_long {
    // SAFETY: solo el PID 1 (launchd) termina el espacio de procesos; el resto recibe `EPERM`.
    unsafe {
        if getpid() != 1 {
            return -D_EPERM;
        }
        logf_(
            c"    reinicio pedido (reboot howto=0x%lx) por <%d> [%s]: fin del arranque\n".as_ptr(),
            (*c).a[0] as c_ulong,
            getpid(),
            ptr::addr_of!(PROG_NAME).cast::<c_char>(),
        );
        ports_cleanup();
        _exit(0);
    }
}

unsafe extern "C" fn bsd_guarded_open(c: *mut Ctx) -> c_long {
    // SAFETY: reubica `oflags` y `mode` desde `a[3]`/`a[4]` a `a[1]`/`a[2]` y delega en `bsd_open`.
    unsafe {
        let mut c2 = Ctx {
            nr: (*c).nr,
            a: (*c).a,
            uc: (*c).uc,
            ret2: (*c).ret2,
            has_ret2: (*c).has_ret2,
            raw_ret: (*c).raw_ret,
            ind: (*c).ind,
            context_restored: (*c).context_restored,
        };
        c2.a[1] = (*c).a[3];
        c2.a[2] = (*c).a[4];
        bsd_open(&mut c2)
    }
}

unsafe extern "C" fn bsd_guarded_close(c: *mut Ctx) -> c_long {
    // SAFETY: `c` válido; ignora la guarda y cierra el descriptor.
    unsafe { bsd_close(c) }
}

unsafe extern "C" fn bsd_getentropy(c: *mut Ctx) -> c_long {
    // SAFETY: `SYS_GETRANDOM` valida el puntero invitado en el kernel Linux.
    unsafe {
        let r = syscall(SYS_GETRANDOM, (*c).a[0], (*c).a[1], 0u32);
        if r < 0 {
            -c_long::from(darwin_errno(host_errno()))
        } else {
            0
        }
    }
}

unsafe extern "C" fn bsd_sigprocmask(c: *mut Ctx) -> c_long {
    // SAFETY: delega en `emu_signal_mask` de `proc_ffi.rs`.
    unsafe { emu_signal_mask(c) }
}

unsafe extern "C" fn bsd_abort_with_payload(c: *mut Ctx) -> c_long {
    // SAFETY: vuelca el motivo y los marcos antes de abortar con código 134.
    unsafe {
        show_payload(
            c"abort_with_payload".as_ptr(),
            (*c).a[0],
            (*c).a[1],
            (*c).a[2],
            (*c).a[3],
            (*c).a[4],
        );
        show_frames(c);
        _exit(134);
    }
}

unsafe extern "C" fn bsd_os_fault_with_payload(c: *mut Ctx) -> c_long {
    // SAFETY: registra el fallo sin terminar el proceso.
    unsafe {
        show_payload(
            c"os_fault_with_payload".as_ptr(),
            (*c).a[0],
            (*c).a[1],
            (*c).a[2],
            (*c).a[3],
            (*c).a[4],
        );
        show_frames(c);
        0
    }
}

unsafe extern "C" fn bsd_terminate_with_payload(c: *mut Ctx) -> c_long {
    // SAFETY: vuelca el motivo y los marcos antes de abortar con código 134.
    unsafe {
        show_payload(
            c"terminate_with_payload".as_ptr(),
            (*c).a[1],
            (*c).a[2],
            (*c).a[3],
            (*c).a[4],
            (*c).a[5],
        );
        show_frames(c);
        _exit(134);
    }
}

unsafe extern "C" fn bsd_csrctl(_c: *mut Ctx) -> c_long {
    0
}

unsafe extern "C" fn bsd_system_override(_c: *mut Ctx) -> c_long {
    0
}

// =========================================================================
// `proc_info` y consultas sobre `/proc`
// =========================================================================

fn proc_snapshot(mut pid: c_int) -> Option<ProcInfoSnap> {
    if pid <= 0 {
        // SAFETY: `getpid` no tiene precondiciones.
        pid = unsafe { getpid() };
    }
    let mut dir = [0 as c_char; 128];
    let mut p = [0 as c_char; 160];
    let mut b = [0u8; 4096];

    // SAFETY: `proc_dir`, `snprintf`, `open`, `read` y `clock_gettime` operan sobre búferes
    // locales acotados.
    unsafe {
        if proc_dir(pid, dir.as_mut_ptr(), dir.len()) != 0 {
            return None;
        }
        snprintf(p.as_mut_ptr(), p.len(), c"%s/stat".as_ptr(), dir.as_ptr());
        let fd = open(p.as_ptr(), O_RDONLY | O_CLOEXEC);
        if fd < 0 {
            return None;
        }
        let n = read(fd, b.as_mut_ptr().cast(), b.len() - 1);
        close(fd);
        if n <= 0 {
            return None;
        }
        let st_full = crate::proc_info::parsear_proc_stat_completo(&b[..n as usize])?;
        let status = st_full.status_darwin;
        let mut ppid = st_full.ppid;
        let mut pgid = st_full.pgid;
        let start_ticks = st_full.start_ticks;
        if crate::cs_ffi::proc_ns_mismatch() {
            ppid = crate::cs_ffi::proc_inner_pid(ppid);
            // Linux x86_64 `SYS_getpgid = 121`
            let pg = syscall(121, pid as c_long) as c_int;
            if pg >= 0 {
                pgid = pg;
            }
        }
        let mut hz = sysconf(SC_CLK_TCK);
        if hz <= 0 {
            hz = 100;
        }
        let mut now = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let mut up = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        clock_gettime(CLOCK_REALTIME, &mut now);
        clock_gettime(CLOCK_BOOTTIME, &mut up);
        let boot = now.tv_sec as f64 + now.tv_nsec as f64 / 1e9
            - (up.tv_sec as f64 + up.tv_nsec as f64 / 1e9);
        let s = (boot + start_ticks as f64 / hz as f64).max(0.0);
        let start_sec = s as u64;
        let start_usec = ((s - start_sec as f64) * 1e6) as u64;

        let mut snap = ProcInfoSnap {
            pid,
            ppid,
            pgid,
            status,
            tdev: crate::proc_info_ffi::darwin_tdev_de_tty_nr(st_full.tty_nr),
            nfiles: crate::proc_info_ffi::contar_fds_visibles(pid),
            start_sec,
            start_usec,
            ..Default::default()
        };
        if st_full.comm_len > 0 {
            snap.comm[..st_full.comm_len].copy_from_slice(&st_full.comm[..st_full.comm_len]);
            snap.name[..st_full.comm_len].copy_from_slice(&st_full.comm[..st_full.comm_len]);
        }

        snprintf(p.as_mut_ptr(), p.len(), c"%s/status".as_ptr(), dir.as_ptr());
        let sfd = open(p.as_ptr(), O_RDONLY | O_CLOEXEC);
        if sfd >= 0 {
            let sn = read(sfd, b.as_mut_ptr().cast(), b.len() - 1);
            close(sfd);
            if sn > 0 {
                parsear_proc_status(&b[..sn as usize], &mut snap);
            }
        }

        snprintf(p.as_mut_ptr(), p.len(), c"%s/cmdline".as_ptr(), dir.as_ptr());
        let cfd = open(p.as_ptr(), O_RDONLY | O_CLOEXEC);
        if cfd >= 0 {
            let cn = read(cfd, b.as_mut_ptr().cast(), b.len() - 1);
            close(cfd);
            if cn > 0 {
                let slice = &b[..cn as usize];
                let arg0 = cstr_slice_to_bytes(slice);
                if basename_bytes(arg0) == b"tahoe-run" {
                    let mut pos = 0usize;
                    let mut idx = 0usize;
                    while pos < slice.len() && idx < 3 {
                        let end = slice[pos..]
                            .iter()
                            .position(|&x| x == 0)
                            .map(|d| pos + d)
                            .unwrap_or(slice.len());
                        pos = (end + 1).min(slice.len());
                        idx += 1;
                    }
                    if pos < slice.len() {
                        let arg3 = cstr_slice_to_bytes(&slice[pos..]);
                        let base = basename_bytes(arg3);
                        if !base.is_empty() {
                            snap.comm.fill(0);
                            snap.name.fill(0);
                            let c_len = base.len().min(15);
                            snap.comm[..c_len].copy_from_slice(&base[..c_len]);
                            let n_len = base.len().min(31);
                            snap.name[..n_len].copy_from_slice(&base[..n_len]);
                        }
                    }
                }
            }
        }
        Some(snap)
    }
}

unsafe fn proc_signal_call(c: *mut Ctx) -> c_long {
    // SAFETY: lee los argumentos y el token de auditoría vía `safe_read` y reenvía la señal.
    unsafe {
        let call = (*c).a[0] as c_int;
        let mut pid = (*c).a[1] as c_int;
        if call != 7 {
            let mut tok = [0u32; 16];
            let sz = ((*c).a[5] as usize).min(core::mem::size_of_val(&tok));
            if sz < 32 || safe_read((*c).a[4], tok.as_mut_ptr().cast(), sz) != sz as isize {
                return -D_EINVAL;
            }
            pid = if call >= 0x13 && sz >= 64 {
                tok[8 + 5] as c_int
            } else {
                tok[5] as c_int
            };
        }
        let terminate = call == 7 || call == 0x12 || call == 0x14;
        let sig = if terminate { 15 } else { (*c).a[2] as c_int };
        if pid <= 0 {
            return -D_ESRCH;
        }
        let ls = if sig != 0 { darwin_sig_to_linux(sig) } else { 0 };
        if sig != 0 && ls <= 0 {
            return -D_EINVAL;
        }
        let r = kill(pid, ls);
        logf_(
            c"    proc_info 0x%x: señal %d -> pid %d%s\n".as_ptr(),
            call,
            sig,
            pid,
            if r != 0 { c" (falló)".as_ptr() } else { c"".as_ptr() },
        );
        if r != 0 {
            return -c_long::from(darwin_errno(host_errno()));
        }
        if terminate {
            c_long::from(sig)
        } else {
            0
        }
    }
}

unsafe fn proc_listpids(c: *mut Ctx) -> c_long {
    // SAFETY: recorre `/proc` con `iter_dir` y escribe los PIDs con `safe_write`.
    let (ptype, info, buf, cap) = unsafe {
        (
            (*c).a[1] as c_int,
            (*c).a[2] as u32,
            (*c).a[4],
            ((*c).a[5] as usize) / 4,
        )
    };
    let mut n = 0usize;
    let mut total = 0usize;
    let mut fault = false;
    iter_dir(c"/proc".as_ptr(), |name| {
        if name.is_empty() || !name.iter().all(|b| b.is_ascii_digit()) {
            return true;
        }
        let raw_pid = parse_u64_ascii(name) as c_int;
        let pid = crate::cs_ffi::proc_inner_pid(raw_pid);
        if pid <= 0 {
            return true;
        }
        let Some(pi) = proc_snapshot(pid) else {
            return true;
        };
        let keep = ptype == 1
            || (ptype == 2 && pi.pgid as u32 == info)
            || (ptype == 4 && pi.uid as u32 == info)
            || (ptype == 5 && pi.ruid as u32 == info)
            || (ptype == 6 && pi.ppid as u32 == info);
        if !keep {
            return true;
        }
        total += 1;
        if buf != 0 && n < cap {
            let v = (pid as i32).to_ne_bytes();
            // SAFETY: `v` es un arreglo local de 4 bytes.
            if unsafe { safe_write(buf + (n * 4) as u64, v.as_ptr().cast(), 4) } != 4 {
                fault = true;
                return false;
            }
            n += 1;
        }
        true
    });
    if fault {
        return -D_EFAULT;
    }
    if buf == 0 || cap == 0 {
        ((total + 16) * 4) as c_long
    } else {
        (n * 4) as c_long
    }
}

unsafe extern "C" fn bsd_proc_info(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido; toda transferencia con el invitado usa `safe_read`/`safe_write`.
    unsafe {
        let call = (*c).a[0] as c_int;
        let pid = (*c).a[1] as c_int;
        let flavor = (*c).a[2] as c_int;
        let arg = (*c).a[3];
        let buf = (*c).a[4];
        let bufsz = (*c).a[5] as usize;

        if call == 15 {
            // PROC_INFO_CALL_SETDYLD_INFO: dyld actualiza la ubicación de `dyld_all_image_infos`
            // (p. ej. al pivotar a la copia residente en `dyld_shared_cache`).
            if (pid == 0 || pid == getpid()) && buf != 0 && bufsz > 0 {
                dyld_all_image_info_set(buf, bufsz as u64);
                // Solo aquí y tras `fork`: `load_macho` también anota la dirección, pero
                // todavía no debe crear `/dev/shm` (si el arranque falla, quedaría huérfana).
                crate::port_ffi::dyld_info_publicar(getpid(), buf, bufsz as u64);
                if trace_all != 0 {
                    logf_(
                        c"    proc_info(SETDYLD_INFO): addr=0x%lx size=0x%zx\n".as_ptr(),
                        buf,
                        bufsz,
                    );
                }
            }
            return 0;
        }
        if call == 1 {
            return proc_listpids(c);
        }
        if call == 3 {
            return crate::proc_info_ffi::handle_pidfdinfo(pid, flavor, arg, buf, bufsz);
        }
        if call == 7 || (0x11..=0x14).contains(&call) {
            return proc_signal_call(c);
        }
        if call == 5 || call == 8 {
            return 0;
        }
        if call == 9 {
            let z = [0u8; 512];
            let n = bufsz.min(z.len());
            return if safe_write(buf, z.as_ptr().cast(), n) == n as isize {
                0
            } else {
                -D_EFAULT
            };
        }
        if call == 2 && (flavor == 2 || flavor == 4) {
            let Some(pi) = proc_snapshot(pid) else {
                return -D_ESRCH;
            };
            return crate::proc_info_ffi::handle_task_info(pid, flavor, &pi, buf, bufsz);
        }
        if call == 2 && (flavor == 3 || flavor == 13) {
            let want = if flavor == 3 { 136usize } else { 64usize };
            let Some(pi) = proc_snapshot(pid) else {
                return -D_ESRCH;
            };
            let mut b = [0u8; 136];
            if flavor == 3 {
                let sleader = getsid(pi.pid) == pi.pid;
                put_bsdinfo(&mut b, &pi, sleader);
            } else {
                let mut short = [0u8; 64];
                put_bsdshortinfo(&mut short, &pi);
                b[..64].copy_from_slice(&short);
            }
            if bufsz < want {
                return -D_EINVAL;
            }
            return if safe_write(buf, b.as_ptr().cast(), want) == want as isize {
                want as c_long
            } else {
                -D_EFAULT
            };
        }
        if call == 2 {
            if let Some(rc) =
                crate::proc_info_ffi::handle_pidinfo_ext(pid, flavor, arg, buf, bufsz)
            {
                return rc;
            }
        }
        if call == 2 && (flavor == 17 || flavor == 18) {
            let Some(pi) = proc_snapshot(pid) else {
                return -D_ESRCH;
            };
            let mut b = [0u8; 136 + 56];
            let sleader = getsid(pi.pid) == pi.pid;
            let mut head = [0u8; 136];
            put_bsdinfo(&mut head, &pi, sleader);
            b[..136].copy_from_slice(&head);
            exe_uuid(pi.pid, b.as_mut_ptr().add(136));
            let uniq = pi.pid as u64;
            b[136 + 16..136 + 24].copy_from_slice(&uniq.to_le_bytes());
            let (src, size) = if flavor == 18 {
                (b.as_ptr(), 136 + 56)
            } else {
                (b.as_ptr().add(136), 56)
            };
            if bufsz < size {
                return -D_EINVAL;
            }
            return if safe_write(buf, src.cast(), size) == size as isize {
                size as c_long
            } else {
                -D_EFAULT
            };
        }
        if call == 2 && flavor == 11 {
            let mut hp = [0 as c_char; 4096];
            if exe_host_path(pid, hp.as_mut_ptr(), hp.len()) != 0 {
                return -D_ESRCH;
            }
            let root_opt = if tahoe_root.is_null() {
                None
            } else {
                Some(cstr_bytes(tahoe_root))
            };
            let g = guest_strip_root(cstr_bytes(hp.as_ptr()), root_opt);
            let len = g.len() + 1;
            if bufsz < 1024 || bufsz < len {
                return -D_EINVAL;
            }
            return if safe_write(buf, g.as_ptr().cast(), len) == len as isize {
                len as c_long
            } else {
                -D_EFAULT
            };
        }
        if call == 2 && flavor == 20 {
            let b: [u64; 5] = [1, 1, 0, 0, 0];
            let sz = core::mem::size_of_val(&b);
            if bufsz < sz {
                return -D_EINVAL;
            }
            return if safe_write(buf, b.as_ptr().cast(), sz) == sz as isize {
                sz as c_long
            } else {
                -D_EFAULT
            };
        }
        -D_EINVAL
    }
}

unsafe extern "C" fn bsd_thread_selfid(_c: *mut Ctx) -> c_long {
    // SAFETY: `SYS_GETTID` no tiene precondiciones.
    unsafe { syscall(SYS_GETTID) }
}

unsafe extern "C" fn bsd_shared_region_check_np(c: *mut Ctx) -> c_long {
    // SAFETY: `c` válido; escribe `CACHE_BASE` mediante `safe_write64`.
    if safe_write64(unsafe { (*c).a[0] }, CACHE_BASE) {
        0
    } else {
        -D_EFAULT
    }
}

// =========================================================================
// Trampas Mach base
// =========================================================================

unsafe extern "C" fn mach_task_self_trap(_c: *mut Ctx) -> c_long {
    c_long::from(PORT_TASK_SELF)
}

unsafe extern "C" fn mach_thread_self_trap(_c: *mut Ctx) -> c_long {
    c_long::from(tahoe_g_thread_port_get())
}

unsafe extern "C" fn mach_host_self_trap(_c: *mut Ctx) -> c_long {
    c_long::from(PORT_HOST_SELF)
}

unsafe extern "C" fn mach_reply_port_trap(_c: *mut Ctx) -> c_long {
    c_long::from(NEXT_PORT.fetch_add(0x100, Ordering::Relaxed))
}

unsafe extern "C" fn mach_vm_protect_trap(c: *mut Ctx) -> c_long {
    // SAFETY: `c` válido; `mprotect` ajusta protección de memoria del invitado.
    unsafe {
        if (*c).a[3] != 0 {
            return KERN_SUCCESS;
        }
        if mprotect(
            (*c).a[1] as usize as *mut c_void,
            round_up((*c).a[2]) as usize,
            ((*c).a[4] & 7) as c_int,
        ) == 0
        {
            KERN_SUCCESS
        } else {
            KERN_PROTECTION_FAILURE
        }
    }
}

fn vm_alloc(addr_ptr: u64, mut size: u64, flags: c_int, mask: u64, prot: c_int) -> c_long {
    let mut want_bytes = [0u8; 8];
    // SAFETY: lectura/escritura segura de `*addr_ptr` y reserva anónima con `mmap`.
    unsafe {
        if safe_read(addr_ptr, want_bytes.as_mut_ptr().cast(), 8) != 8 {
            return KERN_INVALID_ADDRESS;
        }
        let want = u64::from_ne_bytes(want_bytes);
        if size == 0 {
            return KERN_INVALID_ARGUMENT;
        }
        size = round_up(size);
        let p = if (flags & VM_FLAGS_ANYWHERE) != 0 {
            if mask > PAGE - 1 {
                let align = mask.wrapping_add(1);
                let total = size.wrapping_add(align);
                let q = mmap(
                    ptr::null_mut(),
                    total as usize,
                    prot,
                    MAP_PRIVATE | MAP_ANONYMOUS,
                    -1,
                    0,
                );
                if q == MAP_FAILED {
                    return KERN_NO_SPACE;
                }
                let q_addr = q as usize as u64;
                let a = (q_addr.wrapping_add(mask)) & !mask;
                if a > q_addr {
                    munmap(q.cast(), (a - q_addr) as usize);
                }
                if q_addr + total > a + size {
                    munmap(
                        (a + size) as usize as *mut c_void,
                        (q_addr + total - (a + size)) as usize,
                    );
                }
                a as usize as *mut u8
            } else {
                mmap(
                    ptr::null_mut(),
                    size as usize,
                    prot,
                    MAP_PRIVATE | MAP_ANONYMOUS,
                    -1,
                    0,
                )
            }
        } else {
            let extra = if (flags & VM_FLAGS_OVERWRITE) != 0 {
                MAP_FIXED
            } else {
                MAP_FIXED_NOREPLACE
            };
            mmap(
                want as usize as *mut u8,
                size as usize,
                prot,
                MAP_PRIVATE | MAP_ANONYMOUS | extra,
                -1,
                0,
            )
        };
        if trace_all != 0 {
            logf_(
                c"    vm_alloc <%d> (size=0x%lx mask=0x%lx flags=0x%x prot=%d) -> %p\n".as_ptr(),
                getpid(),
                size,
                mask,
                flags,
                prot,
                p,
            );
        }
        if p != MAP_FAILED && mask == 0x7f_ffff && size == 0x200_0000 && (flags & VM_FLAGS_ANYWHERE) != 0
        {
            let seg = mmap(
                (p as usize as u64 + (0xfffu64 << 23)) as usize as *mut u8,
                1usize << 23,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE | MAP_NORESERVE,
                -1,
                0,
            );
            if seg == MAP_FAILED && trace_all != 0 {
                logf_(
                    c"    vm_alloc: no se pudo reservar el segmento SIDT (%s)\n".as_ptr(),
                    host_strerror(),
                );
            }
        }
        if p == MAP_FAILED {
            return KERN_NO_SPACE;
        }
        if safe_write64(addr_ptr, p as usize as u64) {
            KERN_SUCCESS
        } else {
            KERN_INVALID_ADDRESS
        }
    }
}

unsafe extern "C" fn mach_vm_allocate_trap(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    unsafe {
        vm_alloc(
            (*c).a[1],
            (*c).a[2],
            (*c).a[3] as c_int,
            0,
            PROT_READ | PROT_WRITE,
        )
    }
}

unsafe extern "C" fn mach_vm_map_trap(c: *mut Ctx) -> c_long {
    // SAFETY: `c` es válido.
    unsafe {
        vm_alloc(
            (*c).a[1],
            (*c).a[2],
            (*c).a[4] as c_int,
            (*c).a[3],
            ((*c).a[5] & 7) as c_int,
        )
    }
}

unsafe extern "C" fn mach_vm_deallocate_trap(c: *mut Ctx) -> c_long {
    // SAFETY: `c` válido; `munmap` devuelve 0 si el rango se liberó correctamente.
    unsafe {
        if munmap((*c).a[1] as usize as *mut c_void, round_up((*c).a[2]) as usize) == 0 {
            KERN_SUCCESS
        } else {
            KERN_INVALID_ADDRESS
        }
    }
}

unsafe extern "C" fn mach_nop_success(_c: *mut Ctx) -> c_long {
    KERN_SUCCESS
}

unsafe extern "C" fn mach_not_supported(_c: *mut Ctx) -> c_long {
    KERN_NOT_SUPPORTED
}

unsafe extern "C" fn mach_timebase_info_trap(c: *mut Ctx) -> c_long {
    let tb: [u32; 2] = [1, 1];
    // SAFETY: `tb` tiene 8 bytes; `safe_write` valida `c.a[0]`.
    if unsafe { safe_write((*c).a[0], tb.as_ptr().cast(), 8) } == 8 {
        KERN_SUCCESS
    } else {
        KERN_INVALID_ADDRESS
    }
}

unsafe extern "C" fn mach_vm_purgable_trap(c: *mut Ctx) -> c_long {
    let zero: c_int = 0;
    // SAFETY: `c` válido; si `a[3] != 0`, escribe `VM_PURGABLE_NONVOLATILE` (0).
    let dst = unsafe { (*c).a[3] };
    if dst != 0 && unsafe { safe_write(dst, (&zero as *const c_int).cast(), 4) } != 4 {
        return KERN_INVALID_ARGUMENT;
    }
    KERN_SUCCESS
}

// =========================================================================
// Registro de tablas, acceso a pila de syscalls y despachador `on_sigsys`
// =========================================================================

#[no_mangle]
pub unsafe extern "C" fn ctx_arg(c: *mut Ctx, i: c_int) -> u64 {
    if i < 6 {
        // SAFETY: `i < 6` y `c` es un puntero válido a `Ctx`.
        return unsafe { (*c).a[i as usize] };
    }
    let mut v = 0u64;
    // SAFETY: lee el argumento `i` desde la pila del invitado usando `safe_read`.
    unsafe {
        let rsp = (*c)
            .uc
            .cast::<u8>()
            .add(UC_GREGS_OFF)
            .cast::<u64>()
            .add(REG_RSP)
            .read();
        let slot = (i - 5 + (*c).ind) as u64;
        let _ = safe_read(rsp.wrapping_add(slot * 8), (&mut v as *mut u64).cast(), 8);
    }
    v
}

#[no_mangle]
pub extern "C" fn reg_bsd(num: c_uint, fn_: EmuFn) {
    let idx = num as usize;
    if idx < sysnames::BSD_NAMES_N {
        // SAFETY: `reg_bsd` se invoca exclusivamente durante la inicialización monohilo antes de
        // activar `SIGSYS` y crear hilos invitados.
        unsafe {
            BSD_TABLE[idx] = Some(fn_);
        }
    }
}

#[no_mangle]
pub extern "C" fn reg_mach(num: c_uint, fn_: EmuFn) {
    let idx = num as usize;
    if idx < sysnames::MACH_NAMES_N {
        // SAFETY: `reg_mach` se invoca exclusivamente durante la inicialización monohilo.
        unsafe {
            MACH_TABLE[idx] = Some(fn_);
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn emu_signal_ruid(c: *mut Ctx) -> u32 {
    // SAFETY: consulta el manejador BSD 24 (`getuid`) registrado por `cred_ffi`.
    unsafe {
        let mut query = Ctx {
            nr: (*c).nr,
            a: (*c).a,
            uc: (*c).uc,
            ret2: (*c).ret2,
            has_ret2: (*c).has_ret2,
            raw_ret: (*c).raw_ret,
            ind: (*c).ind,
            context_restored: (*c).context_restored,
        };
        if let Some(f) = BSD_TABLE[24] {
            f(&mut query) as u32
        } else {
            getuid()
        }
    }
}

fn init_base_tables() {
    let bsd_entries: &[(c_uint, EmuFn)] = &[
        (1, bsd_exit),
        (3, bsd_read),
        (4, bsd_write),
        (5, bsd_open),
        (6, bsd_close),
        (20, bsd_getpid),
        (48, bsd_sigprocmask),
        (49, bsd_getlogin),
        (55, bsd_reboot),
        (216, bsd_open_dprotected),
        (294, bsd_shared_region_check_np),
        (327, bsd_issetugid),
        (336, bsd_proc_info),
        (372, bsd_thread_selfid),
        (441, bsd_guarded_open),
        (442, bsd_guarded_close),
        (454, bsd_system_override),
        (483, bsd_csrctl),
        (486, bsd_guarded_pwrite),
        (494, bsd_enotsup),
        (500, bsd_getentropy),
        (520, bsd_terminate_with_payload),
        (521, bsd_abort_with_payload),
        (529, bsd_os_fault_with_payload),
        (545, bsd_proc_info_ext),
    ];
    for &(n, f) in bsd_entries {
        reg_bsd(n, f);
    }

    let mach_entries: &[(c_uint, EmuFn)] = &[
        (10, mach_vm_allocate_trap),
        (11, mach_vm_purgable_trap),
        (12, mach_vm_deallocate_trap),
        (14, mach_vm_protect_trap),
        (15, mach_vm_map_trap),
        (18, mach_nop_success),
        (19, mach_nop_success),
        (21, mach_nop_success),
        (24, mach_nop_success),
        (25, mach_nop_success),
        (26, mach_reply_port_trap),
        (27, mach_thread_self_trap),
        (28, mach_task_self_trap),
        (29, mach_host_self_trap),
        (51, mach_nop_success),
        (88, mach_not_supported),
        (89, mach_timebase_info_trap),
    ];
    for &(n, f) in mach_entries {
        reg_mach(n, f);
    }
}

unsafe fn log_call(
    kind: *const c_char,
    num: u32,
    name: *const c_char,
    c: *const Ctx,
    verdict: *const c_char,
) {
    // SAFETY: `c` válido; las cadenas son C terminadas en NUL (o NULL para `name`).
    unsafe {
        let pid = getpid();
        let tid = syscall(SYS_GETTID) as c_int;
        logf_(
            c"  [%s] <%d:%d> %s %u %s(0x%lx, 0x%lx, 0x%lx, 0x%lx)\n".as_ptr(),
            verdict,
            pid,
            tid - pid,
            kind,
            num,
            if name.is_null() { c"?".as_ptr() } else { name },
            (*c).a[0],
            (*c).a[1],
            (*c).a[2],
            (*c).a[3],
        );
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

unsafe fn watch_path_call(num: u32, c: *const Ctx, r: c_long) {
    static ON: AtomicI32 = AtomicI32::new(-1);
    static mut WANT: [u8; 128] = [0; 128];
    let mut on = ON.load(Ordering::Relaxed);
    if on < 0 {
        on = 0;
        // SAFETY: inicialización perezosa del filtro opcional `/dev/shm/tahoe-watch-path`.
        unsafe {
            let fd = open(c"/dev/shm/tahoe-watch-path".as_ptr(), O_RDONLY | O_CLOEXEC);
            if fd >= 0 {
                let mut tmp = [0u8; 128];
                let n = read(fd, tmp.as_mut_ptr().cast(), tmp.len() - 1);
                close(fd);
                if n > 0 {
                    let end = tmp[..n as usize]
                        .iter()
                        .position(|&b| b == b'\n' || b == 0)
                        .unwrap_or(n as usize);
                    if end > 0 {
                        let dst = ptr::addr_of_mut!(WANT).cast::<u8>();
                        ptr::copy_nonoverlapping(tmp.as_ptr(), dst, end);
                        *dst.add(end) = 0;
                        on = 1;
                    }
                }
            }
        }
        ON.store(on, Ordering::Relaxed);
    }
    if on == 0 {
        return;
    }
    // SAFETY: `c` válido; lectura segura de las cadenas de ruta del invitado.
    unsafe {
        let Some((p1, p2)) = watch_path_args(num, &(*c).a) else {
            return;
        };
        let mut a = [0 as c_char; 300];
        let mut b = [0 as c_char; 300];
        let _ = safe_string((*c).a[p1], a.as_mut_ptr(), a.len());
        if let Some(i2) = p2 {
            let _ = safe_string((*c).a[i2], b.as_mut_ptr(), b.len());
        }
        let want = cstr_slice_to_bytes(&*ptr::addr_of!(WANT));
        if !contains_bytes(cstr_bytes(a.as_ptr()), want)
            && !contains_bytes(cstr_bytes(b.as_ptr()), want)
        {
            return;
        }
        logf_(
            c"    VIGILA <%d:%ld> %s bsd %u \"%s\"%s%s%s -> %ld\n".as_ptr(),
            getpid(),
            syscall(SYS_GETTID),
            ptr::addr_of!(PROG_NAME).cast::<c_char>(),
            num,
            a.as_ptr(),
            if p2.is_some() {
                c" -> \"".as_ptr()
            } else {
                c"".as_ptr()
            },
            b.as_ptr(),
            if p2.is_some() {
                c"\"".as_ptr()
            } else {
                c"".as_ptr()
            },
            r,
        );
    }
}

extern "C" fn on_sigsys(_sig: c_int, si: *mut c_void, v: *mut c_void) {
    // SAFETY: manejador `SA_SIGINFO` de Linux para `SIGSYS`; `si` y `v` son válidos.
    unsafe {
        let tls = tahoe_core_tls();
        (*tls).selector = SYSCALL_DISPATCH_FILTER_ALLOW;
        let t_in = _rdtsc();
        let g = v.cast::<u8>().add(UC_GREGS_OFF).cast::<u64>();
        let si_code = si.cast::<u8>().add(SIGINFO_CODE_OFF).cast::<c_int>().read();
        if si_code != SYS_USER_DISPATCH {
            logf_(
                c"tahoe-run: SIGSYS inesperado (si_code=%d) en rip=0x%llx\n".as_ptr(),
                si_code,
                g.add(REG_RIP).read(),
            );
            _exit(111);
        }
        let mut c = Ctx {
            nr: g.add(REG_RAX).read(),
            a: [
                g.add(REG_RDI).read(),
                g.add(REG_RSI).read(),
                g.add(REG_RDX).read(),
                g.add(REG_R10).read(),
                g.add(REG_R8).read(),
                g.add(REG_R9).read(),
            ],
            uc: v,
            ret2: 0,
            has_ret2: 0,
            raw_ret: 0,
            ind: 0,
            context_restored: 0,
        };
        (*tls).t_cur = &mut c;

        let orig_rax = c.nr;
        let cls = (c.nr >> 24) as u32;
        let mut num = (c.nr & 0x00ff_ffff) as u32;
        if cls == 2 && num == 0 {
            let code = c.a[0];
            let a5 = ctx_arg(&mut c, 6);
            for i in 0..5 {
                c.a[i] = c.a[i + 1];
            }
            c.a[5] = a5;
            c.ind = 1;
            num = if (code as usize) < sysnames::BSD_NAMES_N {
                code as u32
            } else {
                0x00ff_ffff
            };
            c.nr = (2u64 << 24) | u64::from(num);
        }

        if cls == 2 {
            let name = sysnames::bsd_name(num as usize)
                .map(|s| s.as_ptr())
                .unwrap_or(ptr::null());
            let (r, verdict, is_missing) = if (num as usize) < sysnames::BSD_NAMES_N {
                if let Some(f) = BSD_TABLE[num as usize] {
                    (f(&mut c), c"ok   ".as_ptr(), false)
                } else {
                    (-D_ENOSYS, c"FALTA".as_ptr(), true)
                }
            } else {
                (-D_ENOSYS, c"FALTA".as_ptr(), true)
            };
            if trace_all != 0 || (*tls).g_watch != 0 || is_missing {
                log_call(c"bsd".as_ptr(), num, name, &c, verdict);
            } else if diag_target() != 0
                && ((r < 0 && r > -4096 && c.raw_ret == 0) || diag_all() != 0)
            {
                let mut vbuf = [0 as c_char; 24];
                if r < 0 && r > -4096 && c.raw_ret == 0 {
                    snprintf(vbuf.as_mut_ptr(), vbuf.len(), c"E%-4ld".as_ptr(), -r);
                } else {
                    snprintf(vbuf.as_mut_ptr(), vbuf.len(), c"=%lx".as_ptr(), r);
                }
                log_call(c"bsd".as_ptr(), num, name, &c, vbuf.as_ptr());
                let pa = match num {
                    5 | 398 | 33 | 58 | 338 | 340 | 220 | 136 | 10 | 128 | 345 => Some(0usize),
                    463 | 464 | 469 | 470 | 466 => Some(1usize),
                    _ => None,
                };
                if let Some(idx) = pa {
                    let mut pbuf = [0 as c_char; 200];
                    if safe_read(c.a[idx], pbuf.as_mut_ptr().cast(), pbuf.len() - 1) > 0 {
                        pbuf[199] = 0;
                        logf_(c"        ruta: \"%s\"\n".as_ptr(), pbuf.as_ptr());
                    }
                }
            }
            watch_path_call(num, &c, r);
            if c.context_restored != 0 {
                // `sigreturn` ya restauró la CPU; no tocar RAX/CF/RDX.
            } else if c.raw_ret != 0 {
                g.add(REG_RAX).write(r as u64);
                g.add(REG_EFL).write(g.add(REG_EFL).read() & !1u64);
            } else if r == -D_EINTR && emu_signal_eintr_action(&mut c, num) != 0 {
                // Reinicio POSIX/XNU (`SA_RESTART` o señal bloqueada en syscall reiniciable):
                // retrocedemos RIP 2 bytes (`syscall` = `0f 05`) y restauramos RAX original antes
                // de que el epílogo de señales construya el marco; al hacer `sigreturn`, la CPU
                // reejecutará la syscall transparentemente.
                g.add(REG_RIP).write(g.add(REG_RIP).read().wrapping_sub(2));
                g.add(REG_RAX).write(orig_rax);
                g.add(REG_EFL).write(g.add(REG_EFL).read() & !1u64);
            } else if r < 0 && r > -4096 {
                g.add(REG_RAX).write((-r) as u64);
                g.add(REG_EFL).write(g.add(REG_EFL).read() | 1u64);
            } else {
                g.add(REG_RAX).write(r as u64);
                g.add(REG_EFL).write(g.add(REG_EFL).read() & !1u64);
                if c.has_ret2 != 0 {
                    g.add(REG_RDX).write(c.ret2);
                }
            }
        } else if cls == 1 {
            let name = sysnames::mach_name(num as usize)
                .map(|s| s.as_ptr())
                .unwrap_or(ptr::null());
            let handler = if (num as usize) < sysnames::MACH_NAMES_N {
                MACH_TABLE[num as usize]
            } else {
                None
            };
            if let Some(f) = handler {
                let res = f(&mut c) as u64;
                g.add(REG_RAX).write(res);
                if trace_all != 0 || (*tls).g_watch != 0 {
                    log_call(c"mach".as_ptr(), num, name, &c, c"ok   ".as_ptr());
                } else if diag_target() != 0 && diag_all() != 0 {
                    let mut vbuf = [0 as c_char; 24];
                    snprintf(vbuf.as_mut_ptr(), vbuf.len(), c"=%llx".as_ptr(), res);
                    log_call(c"mach".as_ptr(), num, name, &c, vbuf.as_ptr());
                }
            } else {
                log_call(c"mach".as_ptr(), num, name, &c, c"FALTA".as_ptr());
                g.add(REG_RAX).write(KERN_FAILURE as u64);
            }
        } else if cls == 3 {
            if num == 3 {
                let _ = syscall(SYS_ARCH_PRCTL, ARCH_SET_GS, c.a[0]);
                g.add(REG_RAX).write(0);
                if trace_all != 0 {
                    log_call(
                        c"machdep".as_ptr(),
                        num,
                        c"thread_fast_set_cthread_self".as_ptr(),
                        &c,
                        c"ok   ".as_ptr(),
                    );
                }
            } else {
                log_call(c"machdep".as_ptr(), num, ptr::null(), &c, c"FALTA".as_ptr());
                g.add(REG_RAX).write(0);
            }
        } else {
            log_call(
                c"clase".as_ptr(),
                c.nr as u32,
                ptr::null(),
                &c,
                c"FALTA".as_ptr(),
            );
            g.add(REG_RAX).write(u64::MAX);
        }

        let signal_error = emu_signal_epilogue(&mut c);
        if signal_error != 0 {
            if cls == 2 && num == 37 && c.context_restored == 0 {
                g.add(REG_RAX).write((-signal_error) as u64);
                g.add(REG_EFL).write(g.add(REG_EFL).read() | 1u64);
            } else {
                logf_(
                    c"    entrega de señal: no se pudo construir marco (%ld)\n".as_ptr(),
                    signal_error,
                );
                _exit(128 + SIGSEGV);
            }
        }

        (*tls).t_cur = ptr::null_mut();
        SC_COUNT[(cls & 3) as usize].fetch_add(1, Ordering::Relaxed);
        SC_CYCLES.fetch_add(_rdtsc().wrapping_sub(t_in), Ordering::Relaxed);
        (*tls).selector = SYSCALL_DISPATCH_FILTER_BLOCK;
    }
}

// =========================================================================
// Instalación de señales, hilos invitados y emulación de `SIDT` / `SIGILL`
// =========================================================================

/// Instala en Linux la disposición para cualquier señal atrapable del invitado (sin `SA_RESTART`
/// en Linux para que las syscalls bloqueantes despierten y ejecuten el manejador invitado; el
/// reinicio `SA_RESTART` se gestiona en `on_sigsys` tras `sigreturn`).
#[no_mangle]
pub extern "C" fn tahoe_guest_sigaction(
    sig: c_int,
    h: extern "C" fn(c_int, *mut c_void, *mut c_void),
    disposition: c_int,
    extra_flags: c_ulong,
) -> c_int {
    // Nunca permitir que el invitado pise señales no atrapables ni las reservadas al emulador.
    if sig <= 0 || sig >= 32 || matches!(sig, 4 | 7 | 9 | 11 | 19 | 31) {
        set_host_errno(EINVAL);
        return -1;
    }
    let handler = match disposition {
        0 => ptr::null(),                   // SIG_DFL
        1 => 1usize as *const c_void,       // SIG_IGN
        _ => h as *const () as *const c_void,
    };
    let mask = crate::senales::linux_mask_atrapables();
    let ks = KernelSigaction {
        handler,
        flags: SA_SIGINFO | SA_ONSTACK | SA_RESTORER | extra_flags,
        restorer: tahoe_restorer as *const () as *const c_void,
        mask: mask as c_ulong,
    };
    // SAFETY: `SYS_RT_SIGACTION` lee `ks` (32 B) con `sigsetsize = 8`.
    unsafe { syscall(SYS_RT_SIGACTION, sig, &ks as *const KernelSigaction, ptr::null::<c_void>(), 8usize) as c_int }
}

#[no_mangle]
pub extern "C" fn tahoe_usr_sigaction(
    sig: c_int,
    h: extern "C" fn(c_int, *mut c_void, *mut c_void),
    disposition: c_int,
) -> c_int {
    tahoe_guest_sigaction(sig, h, disposition, 0)
}

#[no_mangle]
pub extern "C" fn tahoe_sigaction(
    sig: c_int,
    h: extern "C" fn(c_int, *mut c_void, *mut c_void),
) -> c_int {
    let ks = KernelSigaction {
        handler: h as *const () as *const c_void,
        flags: SA_SIGINFO | SA_NODEFER | SA_ONSTACK | SA_RESTORER,
        restorer: tahoe_restorer as *const () as *const c_void,
        mask: 0,
    };
    // SAFETY: `SYS_RT_SIGACTION` lee `ks` (32 B) con `sigsetsize = 8`.
    unsafe { syscall(SYS_RT_SIGACTION, sig, &ks as *const KernelSigaction, ptr::null::<c_void>(), 8usize) as c_int }
}

#[no_mangle]
pub extern "C" fn reenable_dispatch() {
    // SAFETY: registra el selector `.tbss` del hilo actual y la ventana exenta de 16 B de `tahoe_restorer`.
    unsafe {
        let sel_ptr = ptr::addr_of_mut!((*tahoe_core_tls()).selector);
        if prctl(
            PR_SET_SYSCALL_USER_DISPATCH,
            PR_SYS_DISPATCH_ON,
            tahoe_restorer as *const () as usize as c_ulong,
            16 as c_ulong,
            sel_ptr,
        ) != 0
        {
            logf_(
                c"tahoe-run: hijo: no puedo reactivar PR_SET_SYSCALL_USER_DISPATCH: %s\n".as_ptr(),
                host_strerror(),
            );
            _exit(111);
        }
    }
}

#[no_mangle]
pub extern "C" fn guest_thread_done() {
    // SAFETY: desactiva el despacho de syscalls y libera la pila alterna del hilo actual.
    unsafe {
        thread_reg_unregister(tahoe_g_thread_port_get());
        emu_signal_thread_done();
        let tls = tahoe_core_tls();
        (*tls).selector = SYSCALL_DISPATCH_FILTER_ALLOW;
        let _ = prctl(
            PR_SET_SYSCALL_USER_DISPATCH,
            PR_SYS_DISPATCH_OFF,
            0 as c_ulong,
            0 as c_ulong,
            0 as c_ulong,
        );
        if !(*tls).alt_stack.is_null() {
            let ss = StackT {
                ss_sp: ptr::null_mut(),
                ss_flags: SS_DISABLE,
                _pad: 0,
                ss_size: 0,
            };
            sigaltstack(&ss, ptr::null_mut());
            munmap((*tls).alt_stack, ALT_STACK_SIZE);
            (*tls).alt_stack = ptr::null_mut();
        }
    }
}

#[no_mangle]
pub extern "C" fn enter_guest_thread(
    rip: u64,
    rsp: u64,
    a0: u64,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
) -> ! {
    // SAFETY: prepara la pila alterna, el puerto de hilo y el despacho de syscalls, luego salta
    // al punto de entrada del hilo invitado mediante `tahoe_jump_guest_thread`.
    unsafe {
        emu_signal_thread_enter();
        let tls = tahoe_core_tls();
        (*tls).g_thread_port = a1 as u32;
        thread_reg_register(a1 as u32, syscall(SYS_GETTID) as i32);
        if (*tls).alt_stack.is_null() {
            let sp = mmap(
                ptr::null_mut(),
                ALT_STACK_SIZE,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANONYMOUS,
                -1,
                0,
            );
            mprotect(sp.cast(), ALT_STACK_GUARD, PROT_NONE);
            (*tls).alt_stack = sp.cast();
            let ss = StackT {
                ss_sp: sp.add(ALT_STACK_GUARD).cast(),
                ss_flags: 0,
                _pad: 0,
                ss_size: ALT_STACK_SIZE - ALT_STACK_GUARD,
            };
            if sigaltstack(&ss, ptr::null_mut()) != 0 {
                logf_(c"tahoe-run: hilo: sigaltstack: %s\n".as_ptr(), host_strerror());
                _exit(111);
            }
        }
        reenable_dispatch();
        (*tls).t_cur = ptr::null_mut();
        (*tls).selector = SYSCALL_DISPATCH_FILTER_BLOCK;
        tahoe_jump_guest_thread(a0, a1, a2, a3, a4, a5, rip, rsp);
    }
}

extern "C" fn on_sigill(_sig: c_int, _si: *mut c_void, v: *mut c_void) {
    // SAFETY: manejador de `SIGILL`; lee 4 bytes de `rip` mediante `safe_read` y termina con 132.
    unsafe {
        (*tahoe_core_tls()).selector = SYSCALL_DISPATCH_FILTER_ALLOW;
        let ip = v
            .cast::<u8>()
            .add(UC_GREGS_OFF)
            .cast::<u64>()
            .add(REG_RIP)
            .read();
        let mut b = [0u8; 4];
        let _ = safe_read(ip, b.as_mut_ptr().cast(), 4);
        logf_(
            c"    SIGILL <%d> hilo %ld rip=%p (%02x %02x %02x %02x)\n".as_ptr(),
            getpid(),
            syscall(SYS_GETTID),
            ip as usize as *const c_void,
            c_uint::from(b[0]),
            c_uint::from(b[1]),
            c_uint::from(b[2]),
            c_uint::from(b[3]),
        );
        diag_crash(v);
        diag_dump_threads();
        _exit(132);
    }
}

unsafe fn emulate_sidt(uc: *mut c_void) -> bool {
    // SAFETY: `uc` es un `ucontext_t*` válido entregado por el kernel Linux; lee hasta 15 bytes de
    // la instrucción en `RIP` con `safe_read` y escribe el descriptor de 10 bytes con `safe_write`.
    unsafe {
        let g_ptr = uc.cast::<u8>().add(UC_GREGS_OFF).cast::<u64>();
        let mut gregs = [0u64; 18];
        ptr::copy_nonoverlapping(g_ptr, gregs.as_mut_ptr(), 18);
        let mut code = [0u8; 15];
        let n = safe_read(gregs[REG_RIP], code.as_mut_ptr().cast(), code.len());
        if n <= 0 {
            return false;
        }
        let Some(dec) = emulate_sidt_decodificar(&code[..n as usize], &gregs) else {
            return false;
        };
        let cpu = sched_getcpu();
        let cpu_idx = (if cpu < 0 { 0 } else { cpu }) as u64 % 4;
        let limit: u16 = 0x1000 + cpu_idx as u16;
        let base: u64 = 0xffff_ff80_0000_0000 | cpu_idx;
        let mut desc = [0u8; 10];
        desc[0..2].copy_from_slice(&limit.to_le_bytes());
        desc[2..10].copy_from_slice(&base.to_le_bytes());
        if safe_write(dec.target_addr, desc.as_ptr().cast(), 10) != 10 {
            return false;
        }
        g_ptr.add(REG_RIP).write(gregs[REG_RIP].wrapping_add(dec.instr_len as u64));
        true
    }
}

extern "C" fn on_sigsegv(sig: c_int, si: *mut c_void, v: *mut c_void) {
    // SAFETY: manejador de `SIGSEGV`/`SIGBUS`; intenta emular `SIDT` o resolver un mapeo remoto
    // (`rmap_fault`) antes de volcar diagnóstico y salir con 139.
    unsafe {
        let tls = tahoe_core_tls();
        (*tls).selector = SYSCALL_DISPATCH_FILTER_ALLOW;
        let si_code = si.cast::<u8>().add(SIGINFO_CODE_OFF).cast::<c_int>().read();
        if si_code == SI_KERNEL && emulate_sidt(v) {
            (*tls).selector = SYSCALL_DISPATCH_FILTER_BLOCK;
            return;
        }
        let fault_addr = si.cast::<u8>().add(SIGINFO_ADDR_OFF).cast::<u64>().read();
        if rmap_fault(fault_addr) != 0 {
            (*tls).selector = SYSCALL_DISPATCH_FILTER_BLOCK;
            return;
        }
        let rip = v
            .cast::<u8>()
            .add(UC_GREGS_OFF)
            .cast::<u64>()
            .add(REG_RIP)
            .read();
        logf_(
            c"    %s <%d> hilo %ld dirección=%p rip=0x%llx\n".as_ptr(),
            if sig == SIGBUS {
                c"SIGBUS".as_ptr()
            } else {
                c"SIGSEGV".as_ptr()
            },
            getpid(),
            syscall(SYS_GETTID),
            fault_addr as usize as *const c_void,
            rip,
        );
        diag_crash(v);
        diag_dump_threads();
        _exit(139);
    }
}

fn install_dispatch() {
    // SAFETY: instala `SIGSEGV`, `SIGBUS`, `SIGILL`, la pila alterna, `SIGSYS` y activa
    // `PR_SET_SYSCALL_USER_DISPATCH` con la ventana exenta de `tahoe_restorer`.
    unsafe {
        tahoe_sigaction(SIGSEGV, on_sigsegv);
        tahoe_sigaction(SIGBUS, on_sigsegv);
        let ks_susp = KernelSigaction {
            handler: on_sig_suspend as *const () as *const c_void,
            flags: SA_SIGINFO | SA_RESTART | SA_ONSTACK | SA_RESTORER,
            restorer: tahoe_restorer as *const () as *const c_void,
            mask: 0,
        };
        let _ = syscall(
            SYS_RT_SIGACTION,
            SIG_THREAD_SUSPEND,
            &ks_susp as *const KernelSigaction,
            ptr::null::<c_void>(),
            8usize,
        );
        thread_reg_register(PORT_THREAD_SELF, syscall(SYS_GETTID) as i32);
        let ks_ill = KernelSigaction {
            handler: on_sigill as *const () as *const c_void,
            flags: SA_SIGINFO | SA_ONSTACK | SA_RESTORER,
            restorer: tahoe_restorer as *const () as *const c_void,
            mask: 0,
        };
        let _ = syscall(
            SYS_RT_SIGACTION,
            SIGILL,
            &ks_ill as *const KernelSigaction,
            ptr::null::<c_void>(),
            8usize,
        );

        let sp = mmap(
            ptr::null_mut(),
            ALT_STACK_SIZE,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANONYMOUS,
            -1,
            0,
        );
        mprotect(sp.cast(), ALT_STACK_GUARD, PROT_NONE);
        let ss = StackT {
            ss_sp: sp.add(ALT_STACK_GUARD).cast(),
            ss_flags: 0,
            _pad: 0,
            ss_size: ALT_STACK_SIZE - ALT_STACK_GUARD,
        };
        if sigaltstack(&ss, ptr::null_mut()) != 0 {
            logf_(c"tahoe-run: sigaltstack: %s\n".as_ptr(), host_strerror());
            _exit(111);
        }
        let ks_sys = KernelSigaction {
            handler: on_sigsys as *const () as *const c_void,
            flags: SA_SIGINFO | SA_NODEFER | SA_ONSTACK | SA_RESTORER,
            restorer: tahoe_restorer as *const () as *const c_void,
            mask: 0,
        };
        if syscall(
            SYS_RT_SIGACTION,
            SIGSYS,
            &ks_sys as *const KernelSigaction,
            ptr::null::<c_void>(),
            8usize,
        ) != 0
        {
            logf_(c"tahoe-run: rt_sigaction: %s\n".as_ptr(), host_strerror());
            _exit(111);
        }
        let sel_ptr = ptr::addr_of_mut!((*tahoe_core_tls()).selector);
        if prctl(
            PR_SET_SYSCALL_USER_DISPATCH,
            PR_SYS_DISPATCH_ON,
            tahoe_restorer as *const () as usize as c_ulong,
            16 as c_ulong,
            sel_ptr,
        ) != 0
        {
            logf_(
                c"tahoe-run: PR_SET_SYSCALL_USER_DISPATCH: %s (hace falta Linux >= 5.11)\n"
                    .as_ptr(),
                host_strerror(),
            );
            _exit(111);
        }
    }
}

// =========================================================================
// Parcheo de `sidt` en la copia privada de `dyld_shared_cache`
// =========================================================================

fn patch_cpu_number() {
    // SAFETY: recorre la tabla de imágenes de la caché mapeada en `CACHE_BASE` y sustituye
    // `sidt [rsp-0x10]` / `sidt [rbp-0x10]` en `__TEXT` de libdispatch/malloc/pthread.
    unsafe {
        let io = ((CACHE_BASE + 0x1c0) as usize as *const u32).read();
        let ic = ((CACHE_BASE + 0x1c4) as usize as *const u32).read();
        let mut patched: c_int = 0;
        let limit = ic.min(10_000);
        for i in 0..limit {
            let entry = CACHE_BASE + u64::from(io) + u64::from(i) * 32;
            let mh = (entry as usize as *const u64).read();
            let path_off = ((entry + 24) as usize as *const u32).read();
            let path_ptr = (CACHE_BASE + u64::from(path_off)) as usize as *const c_char;
            if !es_lib_cpu_sidt(cstr_bytes(path_ptr)) {
                continue;
            }
            if (mh as usize as *const u32).read() != 0xfeed_facf {
                continue;
            }
            let ncmds = ((mh + 16) as usize as *const u32).read();
            let mut lc = mh + 32;
            for _ in 0..ncmds {
                let cmd = (lc as usize as *const u32).read();
                let cmdsize = ((lc + 4) as usize as *const u32).read();
                if cmd == LC_SEGMENT_64 {
                    let sg = (lc as usize as *const Seg64).read_unaligned();
                    if cstr_slice_to_bytes(&sg.segname) == b"__TEXT" {
                        let a = sg.vmaddr as usize as *mut u8;
                        let n = sg.vmsize as usize;
                        let mut off = 0usize;
                        while off + 5 <= n {
                            if *a.add(off) == 0x0f && *a.add(off + 1) == 0x01 {
                                let win = core::slice::from_raw_parts(a.add(off), 5);
                                if let Some(repl) = patch_cpu_sidt_match(win) {
                                    let pg = (sg.vmaddr + off as u64) & !(PAGE - 1);
                                    if mprotect(
                                        pg as usize as *mut c_void,
                                        (PAGE * 2) as usize,
                                        PROT_READ | PROT_WRITE | PROT_EXEC,
                                    ) == 0
                                    {
                                        ptr::copy_nonoverlapping(
                                            repl.as_ptr(),
                                            a.add(off),
                                            repl.len(),
                                        );
                                        mprotect(
                                            pg as usize as *mut c_void,
                                            (PAGE * 2) as usize,
                                            PROT_READ | PROT_EXEC,
                                        );
                                        patched += 1;
                                    }
                                }
                            }
                            off += 1;
                        }
                    }
                }
                lc += u64::from(cmdsize);
            }
        }
        if trace_all != 0 || getpid() == 1 {
            logf_(c"    número de CPU: %d sidt sustituidas\n".as_ptr(), patched);
        }
    }
}

// =========================================================================
// Salto a `dyld` y `main` (solo en el binario final, no en `cargo test`)
// =========================================================================

fn enter(rip: u64, rsp: u64) -> ! {
    // SAFETY: guarda `rip` y `rsp` en memoria global, bloquea el selector de syscalls y transfiere
    // el control a `dyld` limpiando todos los registros de propósito general.
    unsafe {
        g_entry_rip = rip;
        g_entry_rsp = rsp;
        (*tahoe_core_tls()).selector = SYSCALL_DISPATCH_FILTER_BLOCK;
        tahoe_enter_asm();
    }
}

#[cfg(not(test))]
#[no_mangle]
pub unsafe extern "C" fn main(
    argc: c_int,
    argv: *mut *mut c_char,
    envp: *mut *mut c_char,
) -> c_int {
    // SAFETY: punto de entrada C estándar; `argv[0..argc]` y `envp` son válidos.
    unsafe {
        if argc < 4 {
            let mut msg = [0 as c_char; 512];
            let prog = if argc > 0 && !(*argv).is_null() {
                *argv
            } else {
                c"tahoe-run".as_ptr()
            };
            let n = snprintf(
                msg.as_mut_ptr(),
                msg.len(),
                c"uso: %s <dyld_shared_cache_x86_64> <dyld> <programa> [args...]\n".as_ptr(),
                prog,
            );
            if n > 0 {
                let _ = write(2, msg.as_ptr().cast(), (n as usize).min(msg.len() - 1));
            }
            return 2;
        }
        G_ARGV = argv;
        fd_limit_raise();
        let f_err = fcntl(2, F_DUPFD_CLOEXEC, FD_INTERNAL_BASE);
        if f_err >= 0 {
            LOGFD.store(f_err, Ordering::Relaxed);
        }
        let log_env = getenv(c"TAHOE_LOGFILE".as_ptr());
        if !log_env.is_null() {
            let f = open(log_env, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0o644);
            if f >= 0 {
                let g = fcntl(f, F_DUPFD_CLOEXEC, FD_INTERNAL_BASE);
                close(f);
                if g >= 0 {
                    LOGFD.store(g, Ordering::Relaxed);
                }
            }
        }
        tahoe_root = getenv(c"TAHOE_ROOT".as_ptr());
        trace_all = c_int::from(!getenv(c"TAHOE_TRACE".as_ptr()).is_null());

        let cache = *argv.add(1);
        let dyld = *argv.add(2);
        let exe = *argv.add(3);
        g_cache_path = cache;
        g_dyld_path = dyld;
        let sl = readlink(
            c"/proc/self/exe".as_ptr(),
            ptr::addr_of_mut!(SELF_EXE_BUF).cast(),
            4095,
        );
        g_self_exe = if sl > 0 {
            (*ptr::addr_of_mut!(SELF_EXE_BUF))[sl as usize] = 0;
            ptr::addr_of!(SELF_EXE_BUF).cast()
        } else {
            *argv
        };

        let mut ft = [Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        }; 8];
        let mut nft = 0usize;
        let mut fase = |idx: &mut usize| {
            ft[*idx] = now_mono();
            *idx += 1;
        };

        fase(&mut nft);
        if getpid() == 1 {
            sys_volumes_mount();
        }
        map_cache(cache);
        fase(&mut nft);
        patch_cpu_number();
        fase(&mut nft);
        logf_(c"tahoe-run: caché mapeada en 0x%lx\n".as_ptr(), CACHE_BASE);
        setup_commpage();
        fase(&mut nft);

        let di = load_macho(dyld, DYLD_SLIDE);
        let ei = load_macho(exe, 0);
        fase(&mut nft);
        diag_breakpoints();
        if di.filetype != 7 {
            logf_(c"tahoe-run: %s no es un MH_DYLINKER\n".as_ptr(), dyld);
            _exit(111);
        }

        let argv0 = getenv(c"TAHOE_ARGV0".as_ptr());
        if !argv0.is_null() {
            *argv.add(3) = argv0.cast_mut();
            unsetenv(c"TAHOE_ARGV0".as_ptr());
        }
        let mut real = [0 as c_char; 4096];
        if realpath(exe, real.as_mut_ptr()).is_null() {
            snprintf(real.as_mut_ptr(), real.len(), c"%s".as_ptr(), exe);
        }
        let rl = if tahoe_root.is_null() {
            0
        } else {
            strlen(tahoe_root)
        };
        let real_b = cstr_bytes(real.as_ptr());
        let guest = if rl > 0 && real_b.len() > rl && &real_b[..rl] == cstr_bytes(tahoe_root) && real_b[rl] == b'/' {
            real.as_ptr().add(rl)
        } else {
            real.as_ptr()
        };
        if argv0.is_null() && rl > 0 {
            let a3_b = cstr_bytes(*argv.add(3));
            if a3_b.len() > rl && &a3_b[..rl] == cstr_bytes(tahoe_root) && a3_b[rl] == b'/' {
                *argv.add(3) = (*argv.add(3)).add(rl);
            }
        }
        if !tahoe_root.is_null() {
            let mut cwd = [0 as c_char; 4300];
            let inside = if !getcwd(cwd.as_mut_ptr(), cwd.len()).is_null() {
                let cwd_b = cstr_bytes(cwd.as_ptr());
                let root_b = cstr_bytes(tahoe_root);
                cwd_b.len() >= root_b.len()
                    && &cwd_b[..root_b.len()] == root_b
                    && (cwd_b.len() == root_b.len() || cwd_b[root_b.len()] == b'/')
            } else {
                false
            };
            let conservar_linux = !argv0.is_null()
                && crate::fs_ffi::linux_root_mode() != crate::fs::LinuxRootMode::Off;
            if !inside && !conservar_linux && chdir(tahoe_root) != 0 {
                logf_(
                    c"tahoe-run: aviso: no puedo entrar en TAHOE_ROOT: %s\n".as_ptr(),
                    host_strerror(),
                );
            }
        }

        let sp = build_stack(ei.mh, argc - 3, argv.add(3).cast(), envp.cast(), guest);
        memfd_init();
        init_base_tables();
        emu_sysctl_init();
        emu_fileport_init();
        emu_fs_init();
        emu_mach_init();
        emu_proc_init();
        emu_kqueue_init();
        emu_net_init();
        emu_fs2_init();
        emu_port_init();
        emu_sem_init();
        emu_psynch_init();
        emu_cs_init();
        emu_cred_init();
        emu_fs_xattr_init();

        for &(nocancel, normal) in &NOCANCEL_ALIASES {
            let nc = nocancel as usize;
            let nm = normal as usize;
            if nc < sysnames::BSD_NAMES_N
                && nm < sysnames::BSD_NAMES_N
                && BSD_TABLE[nm].is_some()
                && BSD_TABLE[nc].is_none()
            {
                BSD_TABLE[nc] = BSD_TABLE[nm];
            }
        }

        install_dispatch();
        fase(&mut nft);
        if access(c"/dev/shm/tahoe-log-time".as_ptr(), F_OK) == 0 {
            logf_(
                c"    arranque <%d>: caché %.1f ms, cpu %.1f, commpage %.1f, mach-o %.1f, resto %.1f, total %.1f\n".as_ptr(),
                getpid(),
                elapsed_ms(ft[0], ft[1]),
                elapsed_ms(ft[1], ft[2]),
                elapsed_ms(ft[2], ft[3]),
                elapsed_ms(ft[3], ft[4]),
                elapsed_ms(ft[4], ft[5]),
                elapsed_ms(ft[0], ft[5]),
            );
        }
        logf_(
            c"tahoe-run: saltando a dyld (rip=0x%lx rsp=0x%lx)\n".as_ptr(),
            di.entry,
            sp,
        );
        enter(di.entry, sp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tls_restorer_y_logf_variadica() {
        // Verifica el bloque `.tbss` por hilo, el valor por defecto del puerto de hilo y el restaurador.
        assert_eq!(tahoe_g_thread_port_get(), PORT_THREAD_SELF);
        assert_eq!(tahoe_selector_get(), 0);
        tahoe_selector_set(1);
        assert_eq!(tahoe_selector_get(), 1);
        tahoe_selector_set(0);

        tahoe_g_watch_set(7);
        assert_eq!(tahoe_g_watch_get(), 7);
        tahoe_g_watch_set(0);

        assert!(!tahoe_restorer_addr().is_null());

        // Prueba `logf_` variádica con >6 argumentos enteros/cadena y flotantes (XMM) redirigida a un pipe.
        let mut fds = [0 as c_int; 2];
        extern "C" {
            fn pipe(fds: *mut c_int) -> c_int;
        }
        // SAFETY: `pipe` inicializa `fds[0..2]` y `LOGFD` se restaura tras la comprobación.
        unsafe {
            assert_eq!(pipe(fds.as_mut_ptr()), 0);
            let prev = LOGFD.swap(fds[1], Ordering::SeqCst);
            logf_(
                c"v:%d,%d,%d,%d,%d,%d,%d,%s,%.2f,%.1f".as_ptr(),
                1 as c_int,
                2 as c_int,
                3 as c_int,
                4 as c_int,
                5 as c_int,
                6 as c_int,
                7 as c_int,
                c"ok".as_ptr(),
                3.25f64,
                9.5f64,
            );
            LOGFD.store(prev, Ordering::SeqCst);
            close(fds[1]);
            let mut out = [0u8; 128];
            let n = read(fds[0], out.as_mut_ptr().cast(), out.len());
            close(fds[0]);
            assert!(n > 0);
            assert_eq!(
                core::str::from_utf8(&out[..n as usize]).unwrap(),
                "v:1,2,3,4,5,6,7,ok,3.25,9.5"
            );
        }
    }
}
