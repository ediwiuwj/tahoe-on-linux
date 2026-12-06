//! Despachador Mach IPC (`mach_msg2`, trampa 47) y `iokit_user_client_trap` (trampa 100),
//! reemplazo completo de `emu_mach.c`.
//!
//! Atiende las rutinas MIG de `host`, `task`, `thread`, `mach_port`, `mach_vm`, `clock`,
//! `processor_set`, `semaphore` y delega el rango 2800..2890 en [`super::iokit_ffi::mig_iokit`].
//! Reutiliza directamente los módulos seguros de `nucleo` (`mach_mig`, `mach_recepcion`,
//! `mach_planificacion`, `mensaje`, `iokit`) sin copias innecesarias ni referencias Rust a
//! direcciones del invitado.
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::{CStr, c_char, c_int, c_long, c_uint, c_ulong, c_void};
use core::ptr;
use core::slice;
use core::sync::atomic::{AtomicI8, AtomicU32, Ordering};

use super::candado;
use super::iokit::{
    extract_right_disp, msg_texts_extraer, parsear_proc_maps_prot, parsear_proc_stat,
    parsear_u64_auto, proc_kv_en_texto, thread_policy_defc, vm_copy_validar,
};
use super::iokit_ffi::{self, MachHdr, NDR_LE, reply_begin, reply_port};
use super::mach_mig;
use super::mach_planificacion;
use super::mach_recepcion::{self, Cabecera as RxCabecera, Emisor as RxEmisor};
use super::mensaje::{self, Clase, Desc};
use super::runtime_ffi::{
    Cerrojo, Ctx, KO_PSET, KO_TASK, KO_TASK_NAME, KO_THREAD, KO_IDENTITY_TOKEN, access, alloc_port,
    ctx_arg, escribir_invitado, getpid, kobj_lookup, kobj_make, leer_invitado, logf_, mach_trace,
    reg_mach, safe_read, safe_write, trace_all,
};

const PAGE: u64 = 4096;
const REQBUF: usize = 512 * 1024;
const REPBUF: usize = 8192;
const TLS_MAP_LEN: usize = REQBUF + REPBUF;

const MACH_MSG_SUCCESS: c_long = 0;
const MACH_SEND_INVALID_DATA: c_long = 0x1000_0002;
const MACH_SEND_INVALID_DEST: c_long = 0x1000_0003;
const MACH_SEND_NO_BUFFER: c_long = 0x1000_000d;
const MACH_RCV_TIMED_OUT: c_long = 0x1000_4003;
const MACH_RCV_TOO_LARGE: c_long = 0x1000_4004;
const MACH_RCV_INTERRUPTED: c_long = 0x1000_4005;
const MACH_RCV_INVALID_DATA: c_long = 0x1000_4008;

const MIG_BAD_ID: i32 = -303;
const KERN_SUCCESS: i32 = 0;
const KERN_INVALID_ADDR: i32 = 1;
const KERN_NO_SPACE: i32 = 3;
const KERN_INVALID_ARG: i32 = 4;
const KERN_FAILURE: i32 = 5;
const KERN_RES_SHORTAGE: i32 = 6;
const KERN_INVALID_NAME: i32 = 15;
const KERN_NOT_SUPPORTED: i32 = 46;

const PORT_TASK_SELF: u32 = 0x103;
const PORT_HOST_SELF: u32 = 0x303;

// Constantes Linux x86_64.
const O_RDONLY: c_int = 0;
const O_RDWR: c_int = 2;
const O_CREAT: c_int = 0o100;
const O_TRUNC: c_int = 0o1000;
const O_DIRECTORY: c_int = 0o200000;
const O_CLOEXEC: c_int = 0o2000000;
const PROT_READ: c_int = 1;
const PROT_WRITE: c_int = 2;
const MAP_SHARED: c_int = 0x01;
const MAP_PRIVATE: c_int = 0x02;
const MAP_FIXED: c_int = 0x10;
const MAP_ANONYMOUS: c_int = 0x20;
const MAP_FIXED_NOREPLACE: c_int = 0x10_0000;
const MAP_FAILED: *mut u8 = usize::MAX as *mut u8;
const MREMAP_MAYMOVE: c_long = 1;
const MREMAP_FIXED: c_long = 2;
const CLOCK_REALTIME: c_int = 0;
const SC_CLK_TCK: c_int = 2;
const SC_PAGESIZE: c_int = 30;
const SC_NPROCESSORS_ONLN: c_int = 84;
const SC_PHYS_PAGES: c_int = 85;
const ARCH_GET_GS: c_long = 0x1004;

const SYS_PREAD64: c_long = 17;
const SYS_SCHED_YIELD: c_long = 24;
const SYS_MREMAP: c_long = 25;
const SYS_ARCH_PRCTL: c_long = 158;
const SYS_GETTID: c_long = 186;
const SYS_GETDENTS64: c_long = 217;

extern "C" {
    fn syscall(n: c_long, ...) -> c_long;
    fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
    fn read(fd: c_int, buf: *mut u8, n: usize) -> isize;
    fn pwrite(fd: c_int, buf: *const c_void, count: usize, offset: i64) -> isize;
    fn close(fd: c_int) -> c_int;
    fn unlink(path: *const c_char) -> c_int;
    fn ftruncate(fd: c_int, len: i64) -> c_int;
    fn mmap(addr: *mut u8, len: usize, prot: c_int, flags: c_int, fd: c_int, off: i64) -> *mut u8;
    fn munmap(addr: *mut c_void, len: usize) -> c_int;
    fn mprotect(addr: *mut c_void, len: usize, prot: c_int) -> c_int;
    fn malloc(size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    fn getenv(name: *const c_char) -> *const c_char;
    fn sysconf(name: c_int) -> c_long;
    fn kill(pid: c_int, sig: c_int) -> c_int;
    fn pthread_key_create(key: *mut u32, dtor: Option<extern "C" fn(*mut c_void)>) -> c_int;
    fn pthread_getspecific(key: u32) -> *mut c_void;
    fn pthread_setspecific(key: u32, val: *const c_void) -> c_int;

    fn cred_auid() -> u32;
    fn cred_asid() -> u32;
    fn cred_euid() -> u32;
    fn cred_egid() -> u32;
    fn proc_dir(pid: c_int, out: *mut c_char, cap: usize) -> c_int;
    fn sem_create(value: c_int) -> u32;
    fn machsem_destroy(name: u32) -> c_int;

    fn port_create(is_set: c_int) -> u32;
    fn port_exists(name: u32) -> c_int;
    fn port_rpid(name: u32) -> c_int;
    fn port_send_got(port: u32);
    fn port_send_release(port: u32, delta: c_int);
    fn port_me_created(port: u32);
    fn port_me_hold(port: u32, pid: i32);
    fn port_destroy_receive(name: u32) -> c_int;
    fn port_send_timeout(dest: u32, msg: *const u8, size: u32, timeout_ms: c_int, notify: c_int) -> c_int;
    fn port_receive(
        name: u32,
        timeout_ms: c_int,
        out: *mut *mut u8,
        size: *mut u32,
        sender: *mut u32,
        limit: u32,
        large: c_int,
    ) -> c_int;
    fn port_move_receive(name: u32);
    fn port_release_send_once(name: u32) -> c_int;
    fn port_assert_guard(name: u32, guard: u64) -> c_int;
    fn port_guard(name: u32, guard: u64, strict: c_int) -> c_int;
    fn port_unguard(name: u32, guard: u64) -> c_int;
    fn port_swap_guard(name: u32, old: u64, nw: u64) -> c_int;
    fn port_get_refs(name: u32, right: u32, refs: *mut u32) -> c_int;
    fn port_list_owned(names: *mut u32, types: *mut u32, max: c_int) -> c_int;
    fn port_get_context(name: u32) -> u64;
    fn port_set_context(name: u32, v: u64) -> c_int;
    fn port_get_attributes(name: u32, flavor: c_int, out: *mut u32, cnt: *mut u32) -> c_int;
    fn port_set_attributes(name: u32, flavor: c_int, inp: *const u32, cnt: u32) -> c_int;
    fn special_port_get(which: c_int) -> u32;
    fn special_port_set(which: c_int, name: u32);
    fn registered_ports_set(p: *const u32, n: c_int);
    fn kobj_release_thread(name: u32);
    fn execwatch_del(port: u32);
    fn rmap_add(pid: i32, path: *const c_char, off: u64, len: u64, prot: c_int, align: u64) -> u64;

    fn diag_target() -> c_int;
    fn diag_all() -> c_int;
    fn msg_trace() -> c_int;
    fn diag_stack(uc: *mut c_void, what: *const c_char);
    fn tahoe_g_watch_get() -> c_int;
    fn tahoe_g_thread_port_get() -> u32;
    static dispatch_queue_offset: u64;
}

// ------------------------------------------------------------------ utilidades locales

fn round_up(v: u64) -> u64 {
    v.wrapping_add(PAGE - 1) & !(PAGE - 1)
}

fn pid_actual() -> c_int {
    // SAFETY: `getpid` no tiene precondiciones.
    unsafe { getpid() }
}

fn tid_actual() -> c_long {
    // SAFETY: `SYS_gettid` devuelve el TID de Linux actual.
    unsafe { syscall(SYS_GETTID) }
}

fn cstr_bytes(buf: &[u8]) -> &[u8] {
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    &buf[..n]
}

fn copiar_cstr(dst: &mut [u8], partes: &[&[u8]]) -> usize {
    if dst.is_empty() {
        return 0;
    }
    let lim = dst.len() - 1;
    let mut pos = 0usize;
    for p in partes {
        let take = p.len().min(lim - pos);
        dst[pos..pos + take].copy_from_slice(&p[..take]);
        pos += take;
    }
    dst[pos] = 0;
    pos
}

fn fmt_u64_dec(mut v: u64, out: &mut [u8; 24]) -> &[u8] {
    let mut i = 24;
    loop {
        i -= 1;
        out[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    &out[i..]
}

fn read_small_file(path: *const c_char, out: &mut [u8]) -> usize {
    if out.is_empty() {
        return 0;
    }
    // SAFETY: `path` es cadena C NUL-terminada.
    let fd = unsafe { open(path, O_RDONLY | O_CLOEXEC) };
    if fd < 0 {
        return 0;
    }
    let mut total = 0usize;
    while total + 1 < out.len() {
        // SAFETY: `fd` abierto y `out[total..]` escribible.
        let n = unsafe { read(fd, out.as_mut_ptr().add(total), out.len() - 1 - total) };
        if n <= 0 {
            break;
        }
        total += n as usize;
    }
    // SAFETY: cierra `fd`.
    unsafe { close(fd) };
    out[total] = 0;
    total
}

fn stat_fields_path(path: *const c_char) -> Option<(u8, [i64; 24], usize)> {
    let mut buf = [0u8; 1024];
    let n = read_small_file(path, &mut buf);
    if n == 0 {
        return None;
    }
    parsear_proc_stat(&buf[..n])
}

fn reply_end(r: &mut [u8], len: usize) {
    r[4..8].copy_from_slice(&(len as u32).to_le_bytes());
}

fn reply_ool(
    r: &mut [u8],
    req: &MachHdr,
    names: Option<&[u32]>,
    data: Option<&[u8]>,
    cnt: u32,
    extra: Option<u32>,
) -> usize {
    let len = match (names, data) {
        (Some(ns), _) => ns.len() * 4,
        (None, Some(ds)) => ds.len(),
        (None, None) => 0,
    };
    if len > u32::MAX as usize {
        return reply_begin(r, req, KERN_INVALID_ARG);
    }
    let map_len = if len > 0 { (len + 4095) & !4095 } else { 4096 };
    // SAFETY: mapeo anónimo privado para respuesta OOL con `deallocate = 1`.
    let mm = unsafe {
        mmap(ptr::null_mut(), map_len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0)
    };
    if mm == MAP_FAILED {
        return reply_begin(r, req, KERN_RES_SHORTAGE);
    }
    if len > 0 {
        let src = match (names, data) {
            (Some(ns), _) => ns.as_ptr().cast::<u8>(),
            (None, Some(ds)) => ds.as_ptr(),
            _ => ptr::null(),
        };
        if !src.is_null() {
            // SAFETY: `mm` tiene `>= len` bytes escribibles y `src` tiene `len` bytes legibles.
            unsafe { ptr::copy_nonoverlapping(src, mm, len) };
        }
    }
    let rep = mach_mig::ool(
        req.id,
        mm as usize as u64,
        len as u32,
        cnt,
        u32::from(names.is_some()),
        extra.unwrap_or(0),
        u32::from(extra.is_some()),
    );
    let n = rep.len as usize;
    r[..n].copy_from_slice(&rep.bytes[..n]);
    n
}

fn hexdump(b: &[u8]) {
    const DIG: &[u8; 16] = b"0123456789abcdef";
    let mut i = 0usize;
    while i < b.len() {
        let mut line = [0u8; 100];
        let mut pos = 0usize;
        for _ in 0..6 {
            line[pos] = b' ';
            pos += 1;
        }
        for sh in [12, 8, 4, 0] {
            line[pos] = DIG[(i >> sh) & 0xf];
            pos += 1;
        }
        line[pos] = b' ';
        pos += 1;
        let end = (i + 16).min(b.len());
        for &byte in &b[i..end] {
            if pos + 3 >= line.len() {
                break;
            }
            line[pos] = b' ';
            line[pos + 1] = DIG[(byte >> 4) as usize];
            line[pos + 2] = DIG[(byte & 0xf) as usize];
            pos += 3;
        }
        line[pos] = 0;
        // SAFETY: formato literal con `line` NUL-terminado.
        unsafe { logf_(c"%s\n".as_ptr(), line.as_ptr()) };
        i += 16;
    }
}

// ------------------------------------------------------------------ búferes TLS por hilo para mach_msg2

static MACH_TLS_KEY: AtomicU32 = AtomicU32::new(u32::MAX);
static MACH_TLS_INIT: Cerrojo<bool> = Cerrojo::nuevo(false);

extern "C" fn mach_tls_dtor(p: *mut c_void) {
    if !p.is_null() {
        // SAFETY: reservado con `mmap(..., TLS_MAP_LEN, ...)` en `mach_tls_bufs`.
        unsafe { munmap(p, TLS_MAP_LEN) };
    }
}

fn mach_tls_bufs() -> Option<(*mut u8, *mut u8)> {
    let mut key = MACH_TLS_KEY.load(Ordering::Acquire);
    if key == u32::MAX {
        let mut init = MACH_TLS_INIT.bloquear();
        key = MACH_TLS_KEY.load(Ordering::Relaxed);
        if !*init {
            let mut k = 0u32;
            // SAFETY: registra clave TLS con destructor `mach_tls_dtor`.
            if unsafe { pthread_key_create(&mut k, Some(mach_tls_dtor)) } != 0 {
                return None;
            }
            MACH_TLS_KEY.store(k, Ordering::Release);
            *init = true;
            key = k;
        }
    }
    // SAFETY: `key` fue creada por `pthread_key_create`.
    let mut base = unsafe { pthread_getspecific(key) }.cast::<u8>();
    if base.is_null() {
        // SAFETY: mapeo anónimo privado para los búferes `req` (512 KiB) y `rep` (8 KiB) de este hilo.
        let m = unsafe {
            mmap(ptr::null_mut(), TLS_MAP_LEN, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0)
        };
        if m == MAP_FAILED {
            return None;
        }
        // SAFETY: guarda `m` en la clave TLS del hilo actual.
        let _ = unsafe { pthread_setspecific(key, m.cast()) };
        base = m;
    }
    // SAFETY: `base` tiene `REQBUF + REPBUF` bytes exclusivos de este hilo.
    Some((base, unsafe { base.add(REQBUF) }))
}

// ------------------------------------------------------------------ tabla de políticas de hilo

const TPOL_MAX: usize = 16;
const TPOL_N: usize = 64;

#[derive(Clone, Copy)]
struct TpolEntry {
    port: u32,
    flavor: u32,
    cnt: u32,
    v: [u32; TPOL_MAX],
}

impl TpolEntry {
    const fn empty() -> Self {
        Self { port: 0, flavor: 0, cnt: 0, v: [0; TPOL_MAX] }
    }
}

static TPOL_LOCK: Cerrojo<[TpolEntry; TPOL_N]> = Cerrojo::nuevo([TpolEntry::empty(); TPOL_N]);

fn tpol_put(port: u32, flavor: u32, vals: &[u32]) {
    let mut tab = TPOL_LOCK.bloquear();
    let mut slot: Option<usize> = None;
    for (i, e) in tab.iter().enumerate() {
        if e.port == port && e.flavor == flavor {
            slot = Some(i);
            break;
        }
        if slot.is_none() && e.port == 0 {
            slot = Some(i);
        }
    }
    let idx = slot.unwrap_or((port as usize) % TPOL_N);
    let cnt = vals.len().min(TPOL_MAX);
    tab[idx].port = port;
    tab[idx].flavor = flavor;
    tab[idx].cnt = cnt as u32;
    tab[idx].v[..cnt].copy_from_slice(&vals[..cnt]);
}

fn tpol_get(port: u32, flavor: u32, out: &mut [u32]) -> bool {
    let tab = TPOL_LOCK.bloquear();
    for e in tab.iter() {
        if e.port == port && e.flavor == flavor && (e.cnt as usize) >= out.len() {
            out.copy_from_slice(&e.v[..out.len()]);
            return true;
        }
    }
    false
}

// ------------------------------------------------------------------ entradas de memoria y VM

fn me_path(out: &mut [u8; 128], port: u32) {
    // SAFETY: literal NUL-terminado.
    let owner_p = unsafe { getenv(c"TAHOE_PORTS_OWNER".as_ptr()) };
    let owner = if owner_p.is_null() {
        b"x" as &[u8]
    } else {
        // SAFETY: cadena C válida.
        unsafe { CStr::from_ptr(owner_p) }.to_bytes()
    };
    let mut pb = [0u8; 24];
    copiar_cstr(out, &[b"/dev/shm/tahoe-me-", owner, b"-", fmt_u64_dec(u64::from(port), &mut pb)]);
}

fn mig_make_memory_entry(req: &MachHdr, m: &[u8], r: &mut [u8]) -> usize {
    if m.len() < 68 {
        return reply_begin(r, req, KERN_INVALID_ARG);
    }
    let size = u64::from_le_bytes(m[48..56].try_into().unwrap());
    let off = u64::from_le_bytes(m[56..64].try_into().unwrap());
    let perm = u32::from_le_bytes(m[64..68].try_into().unwrap());
    let len = round_up(size);
    // SAFETY: crea puerto Mach para la entrada de memoria.
    let port = unsafe { port_create(0) };
    let mut path = [0u8; 128];
    me_path(&mut path, port);
    let named_create = (perm & 0x20000) != 0;
    // SAFETY: `path` termina en NUL.
    let fd = unsafe {
        open(path.as_ptr().cast(), O_RDWR | O_CREAT | O_TRUNC | O_CLOEXEC, 0o600 as c_uint)
    };
    let mut ok = fd >= 0
        && len != 0
        && unsafe { ftruncate(fd, len as i64) == 0 }
        && (off != 0 || named_create);
    let mut kr = KERN_INVALID_ARG;
    if ok && !named_create {
        // SAFETY: reserva búfer temporal para leer memoria invitada con `safe_read`.
        let tmp = unsafe { malloc(len as usize).cast::<u8>() };
        if tmp.is_null() {
            ok = false;
            kr = KERN_RES_SHORTAGE;
        } else {
            // SAFETY: `tmp` tiene `len` bytes escribibles; `safe_read` valida `off`.
            let rd = unsafe { safe_read(off, tmp.cast(), len as usize) };
            if rd != len as isize {
                ok = false;
            } else {
                // SAFETY: escribe `len` bytes en el respaldo `/dev/shm`.
                let wr = unsafe { pwrite(fd, tmp.cast(), len as usize, 0) };
                if wr != len as isize {
                    ok = false;
                }
            }
            // SAFETY: libera `tmp`.
            unsafe { free(tmp.cast()) };
            if ok {
                // SAFETY: sustituye el rango del creador por proyección compartida del respaldo.
                let mm = unsafe {
                    mmap(off as usize as *mut u8, len as usize, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_FIXED, fd, 0)
                };
                if mm == MAP_FAILED {
                    ok = false;
                }
            }
        }
    }
    if fd >= 0 {
        // SAFETY: cierra `fd`.
        unsafe { close(fd) };
    }
    if ok {
        // SAFETY: registra la entrada de memoria asociada a `port`.
        unsafe { port_me_created(port) };
    } else {
        // SAFETY: limpia archivo residual y destruye el puerto no entregado.
        unsafe {
            unlink(path.as_ptr().cast());
            execwatch_del(port);
        }
    }
    if mach_trace() {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    MT pid=%d make_memory_entry tamaño=0x%lx dir=0x%lx permiso=0x%x -> puerto 0x%x %s\n".as_ptr(),
                pid_actual(),
                size as c_ulong,
                off as c_ulong,
                perm,
                port,
                if ok { c"ok".as_ptr() } else { c"FALLO".as_ptr() },
            );
        }
    }
    if !ok {
        return reply_begin(r, req, kr);
    }
    let n = reply_port(r, req, port, 17);
    r[n..n + 8].copy_from_slice(&NDR_LE);
    r[n + 8..n + 16].copy_from_slice(&len.to_le_bytes());
    n + 16
}

fn mig_mach_vm_map(req: &MachHdr, m: &[u8], r: &mut [u8]) -> usize {
    if (req.size as usize) < 100 || m.len() < 100 {
        return reply_begin(r, req, KERN_INVALID_ARG);
    }
    let objname = u32::from_le_bytes(m[28..32].try_into().unwrap());
    let mut addr = u64::from_le_bytes(m[48..56].try_into().unwrap());
    let size = u64::from_le_bytes(m[56..64].try_into().unwrap());
    let mask = u64::from_le_bytes(m[64..72].try_into().unwrap());
    let flags = i32::from_le_bytes(m[72..76].try_into().unwrap());
    let moff = u64::from_le_bytes(m[76..84].try_into().unwrap());
    let cur = i32::from_le_bytes(m[88..92].try_into().unwrap());

    let mut kr = KERN_SUCCESS;
    let mut ttype: c_int = 0;
    let mut tpid: i32 = 0;
    // SAFETY: consulta si `req.remote` es la tarea de otro proceso.
    let remote_other = objname != 0
        && unsafe { kobj_lookup(req.remote, &mut ttype, &mut tpid) != 0 }
        && ttype == KO_TASK
        && tpid != pid_actual();

    if remote_other {
        let mut path = [0u8; 128];
        me_path(&mut path, objname);
        // SAFETY: reserva proyección remota para `tpid`.
        addr = unsafe { rmap_add(tpid, path.as_ptr().cast(), moff, round_up(size), cur & 7, mask.wrapping_add(1)) };
        if addr == 0 {
            kr = KERN_NO_SPACE;
        } else {
            // SAFETY: mantiene viva la entrada de memoria hasta que `tpid` la mapee.
            unsafe { port_me_hold(objname, tpid) };
        }
    } else if objname != 0 {
        let mut path = [0u8; 128];
        me_path(&mut path, objname);
        // SAFETY: abre el archivo `/dev/shm/tahoe-me-*`.
        let fd = unsafe { open(path.as_ptr().cast(), O_RDWR | O_CLOEXEC) };
        if fd < 0 {
            kr = KERN_INVALID_ARG;
        } else {
            let len = round_up(size) as usize;
            let hint = if (flags & 1) != 0 { ptr::null_mut() } else { addr as usize as *mut u8 };
            let mflags = MAP_SHARED
                | if (flags & 1) != 0 {
                    0
                } else if (flags & 0x4000) != 0 {
                    MAP_FIXED
                } else {
                    MAP_FIXED_NOREPLACE
                };
            // SAFETY: proyección compartida del respaldo de la entrada de memoria.
            let p = unsafe { mmap(hint, len, cur & 7, mflags, fd, moff as i64) };
            // SAFETY: cierra `fd`.
            unsafe { close(fd) };
            if p == MAP_FAILED {
                kr = KERN_NO_SPACE;
            } else {
                addr = p as usize as u64;
            }
        }
    } else {
        let prot = cur & 7;
        let len = round_up(size);
        let p = if (flags & 1) != 0 {
            let align = mask.wrapping_add(1).max(PAGE);
            // SAFETY: reserva anónima sobredimensionada para garantizar alineación `align`.
            let q = unsafe {
                mmap(ptr::null_mut(), (len + align) as usize, prot, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0)
            };
            if q == MAP_FAILED {
                MAP_FAILED
            } else {
                let qa = q as usize as u64;
                let a = (qa + align - 1) & !(align - 1);
                if a > qa {
                    // SAFETY: libera prefijo sobrante.
                    unsafe { munmap(q.cast(), (a - qa) as usize) };
                }
                if qa + len + align > a + len {
                    // SAFETY: libera sufijo sobrante.
                    unsafe { munmap((a + len) as usize as *mut c_void, (qa + len + align - (a + len)) as usize) };
                }
                a as usize as *mut u8
            }
        } else {
            let extra = if (flags & 0x4000) != 0 { MAP_FIXED } else { MAP_FIXED_NOREPLACE };
            // SAFETY: proyección anónima en la dirección pedida.
            unsafe { mmap(addr as usize as *mut u8, len as usize, prot, MAP_PRIVATE | MAP_ANONYMOUS | extra, -1, 0) }
        };
        if p == MAP_FAILED {
            kr = KERN_NO_SPACE;
        } else {
            addr = p as usize as u64;
        }
    }

    if mach_trace() && objname != 0 {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    MT pid=%d vm_map objeto=0x%x tamaño=0x%lx flags=0x%x prot=%d -> 0x%lx kr=%d\n".as_ptr(),
                pid_actual(),
                objname,
                size as c_ulong,
                flags,
                cur,
                addr as c_ulong,
                kr,
            );
        }
    }
    let n = reply_begin(r, req, kr);
    r[n..n + 8].copy_from_slice(&addr.to_le_bytes());
    n + 8
}

fn prot_of(addr: u64) -> c_int {
    // SAFETY: abre `/proc/self/maps`.
    let fd = unsafe { open(c"/proc/self/maps".as_ptr(), O_RDONLY | O_CLOEXEC) };
    if fd < 0 {
        return -1;
    }
    let mut cap = 65536usize;
    // SAFETY: búfer temporal para leer `/proc/self/maps`.
    let mut p = unsafe { malloc(cap).cast::<u8>() };
    if p.is_null() {
        // SAFETY: cierra `fd`.
        unsafe { close(fd) };
        return -1;
    }
    let mut len = 0usize;
    loop {
        if len + 4096 > cap {
            let ncap = cap * 2;
            // SAFETY: reserva nuevo búfer y copia lo leído.
            let np = unsafe { malloc(ncap).cast::<u8>() };
            if np.is_null() {
                break;
            }
            // SAFETY: `p` tiene `len` bytes, `np` tiene `ncap`.
            unsafe {
                ptr::copy_nonoverlapping(p, np, len);
                free(p.cast());
            }
            p = np;
            cap = ncap;
        }
        // SAFETY: `p + len` tiene al menos 4096 bytes escribibles.
        let r = unsafe { read(fd, p.add(len), cap - len) };
        if r <= 0 {
            break;
        }
        len += r as usize;
    }
    // SAFETY: cierra `fd` y parsea los bytes leídos.
    let prot = unsafe {
        close(fd);
        let s = slice::from_raw_parts(p, len);
        let res = parsear_proc_maps_prot(s, addr);
        free(p.cast());
        res
    };
    prot
}

fn mig_mach_vm_remap(req: &MachHdr, m: &[u8], r: &mut [u8], is_new: bool) -> usize {
    let min_len = if is_new { 100 } else { 92 };
    if (req.size as usize) < min_len || m.len() < min_len {
        return reply_begin(r, req, KERN_INVALID_ARG);
    }
    let srctask = u32::from_le_bytes(m[28..32].try_into().unwrap());
    let addr = u64::from_le_bytes(m[48..56].try_into().unwrap());
    let size = u64::from_le_bytes(m[56..64].try_into().unwrap());
    let mask = u64::from_le_bytes(m[64..72].try_into().unwrap());
    let flags = i32::from_le_bytes(m[72..76].try_into().unwrap());
    let src = u64::from_le_bytes(m[76..84].try_into().unwrap());
    let copy = i32::from_le_bytes(m[84..88].try_into().unwrap());
    let req_max_prot = if is_new { i32::from_le_bytes(m[92..96].try_into().unwrap()) } else { 7 };

    let dst_pid = match pid_de_tarea(req.remote, false) {
        Ok(p) => p,
        Err(kr) => return reply_begin(r, req, kr),
    };
    let src_pid = match pid_de_tarea(srctask, false) {
        Ok(p) => p,
        Err(kr) => return reply_begin(r, req, kr),
    };
    let self_pid = pid_actual();
    if dst_pid != self_pid {
        return reply_begin(r, req, KERN_NOT_SUPPORTED);
    }
    let s0 = src & !(PAGE - 1);
    let len = round_up(src.wrapping_add(size)).wrapping_sub(s0);
    if size == 0 || len == 0 || len > (1u64 << 28) {
        return reply_begin(r, req, KERN_INVALID_ADDR);
    }
    let remote_src = src_pid != self_pid;
    if remote_src && copy == 0 && (req_max_prot & 2) != 0 {
        // Alias compartida escribible entre procesos distintos: no falsificarla.
        return reply_begin(r, req, KERN_NOT_SUPPORTED);
    }
    let prot = if remote_src {
        if (req_max_prot & 2) != 0 { PROT_READ | PROT_WRITE } else { PROT_READ }
    } else {
        let p0 = prot_of(s0);
        if p0 < 0 {
            return reply_begin(r, req, KERN_INVALID_ADDR);
        }
        p0
    };
    let mut kr = KERN_SUCCESS;
    let want = if (flags & 1) != 0 { 0 } else { addr & !(PAGE - 1) };
    let mut p = MAP_FAILED;
    if !remote_src && copy == 0 {
        // SAFETY: `mremap` con tamaño origen 0 intenta compartir páginas sobre mapeos compartidos.
        let res = if want != 0 {
            unsafe { syscall(SYS_MREMAP, s0 as c_long, 0 as c_long, len as c_long, MREMAP_MAYMOVE | MREMAP_FIXED, want as c_long) }
        } else {
            unsafe { syscall(SYS_MREMAP, s0 as c_long, 0 as c_long, len as c_long, MREMAP_MAYMOVE) }
        };
        if res != -1 && (res as usize as *mut u8) != MAP_FAILED && res >= 0 {
            p = res as usize as *mut u8;
        }
    }
    if p == MAP_FAILED {
        let align = mask.wrapping_add(1).max(PAGE);
        if want != 0 {
            let extra = if (flags & 0x4000) != 0 { MAP_FIXED } else { MAP_FIXED_NOREPLACE };
            // SAFETY: reserva destino para copiar páginas privadas.
            p = unsafe {
                mmap(want as usize as *mut u8, len as usize, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | extra, -1, 0)
            };
        } else {
            // SAFETY: reserva sobredimensionada para alinear a `align`.
            let q = unsafe {
                mmap(ptr::null_mut(), (len + align) as usize, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0)
            };
            if q != MAP_FAILED {
                let qa = q as usize as u64;
                let a = (qa + align - 1) & !(align - 1);
                if a > qa {
                    // SAFETY: libera prefijo sobrante.
                    unsafe { munmap(q.cast(), (a - qa) as usize) };
                }
                if qa + len + align > a + len {
                    // SAFETY: libera sufijo sobrante.
                    unsafe { munmap((a + len) as usize as *mut c_void, (qa + len + align - (a + len)) as usize) };
                }
                p = a as usize as *mut u8;
            }
        }
        if p == MAP_FAILED {
            kr = KERN_NO_SPACE;
        } else if remote_src {
            // SAFETY: `p` tiene `len` bytes escribibles recién mapeados por `mmap`.
            let dst = unsafe { slice::from_raw_parts_mut(p, len as usize) };
            let rkr = vm_leer(src_pid, s0, dst);
            if rkr != KERN_SUCCESS {
                // SAFETY: libera el mapeo si falló la lectura remota.
                unsafe { munmap(p.cast(), len as usize) };
                return reply_begin(r, req, rkr);
            }
            // SAFETY: aplica la protección final (`PROT_READ` o `PROT_READ|PROT_WRITE`).
            unsafe { mprotect(p.cast(), len as usize, prot) };
        } else {
            // SAFETY: `s0` está mapeado según `/proc/self/maps`; copiamos `len` bytes y aplicamos `prot`.
            unsafe {
                if (prot & 1) == 0 {
                    mprotect(s0 as usize as *mut c_void, len as usize, prot | PROT_READ);
                }
                let _ = safe_read(s0, p.cast(), len as usize);
                if (prot & 1) == 0 {
                    mprotect(s0 as usize as *mut c_void, len as usize, prot);
                }
                mprotect(p.cast(), len as usize, prot);
            }
        }
    }
    let out = if p == MAP_FAILED { 0 } else { (p as usize as u64).wrapping_add(src.wrapping_sub(s0)) };
    if mach_trace() {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    MT pid=%d vm_remap 0x%lx (0x%lx) copy=%d flags=0x%x -> 0x%lx kr=%d\n".as_ptr(),
                self_pid,
                src as c_ulong,
                size as c_ulong,
                copy,
                flags,
                out as c_ulong,
                kr,
            );
        }
    }
    let out_max = if remote_src { prot as i32 } else { 7i32 };
    let n = reply_begin(r, req, kr);
    r[n..n + 8].copy_from_slice(&out.to_le_bytes());
    r[n + 8..n + 12].copy_from_slice(&(prot as i32).to_le_bytes());
    r[n + 12..n + 16].copy_from_slice(&out_max.to_le_bytes());
    n + 16
}

/// `mapa` admite `KO_TASK_NAME` (solo recorrer regiones). Leer o escribir memoria
/// exige `KO_TASK`: un nombre de tarea no autoriza `pwrite` en otro proceso.
/// Un puerto que no es una tarea devuelve `KERN_INVALID_ARGUMENT`, no el pid propio.
fn pid_de_tarea(remote: u32, mapa: bool) -> Result<i32, i32> {
    if remote == PORT_TASK_SELF {
        return Ok(pid_actual());
    }
    let mut ktype: c_int = 0;
    let mut kpid: i32 = 0;
    // SAFETY: `kobj_lookup` escribe en punteros locales.
    let ok = unsafe { kobj_lookup(remote, &mut ktype, &mut kpid) != 0 };
    if !ok || kpid <= 0 {
        return Err(KERN_INVALID_ARG);
    }
    if ktype == KO_TASK || (mapa && ktype == KO_TASK_NAME) {
        Ok(kpid)
    } else {
        Err(KERN_INVALID_ARG)
    }
}

fn vm_codigo(n: isize, esperado: usize) -> i32 {
    if esperado == 0 || n == esperado as isize {
        return KERN_SUCCESS;
    }
    if n < 0 {
        let errno = (-n) as i32;
        // SAFETY: formato literal.
        unsafe {
            logf_(c"    memoria remota: errno %d\n".as_ptr(), errno);
        }
        return mach_mig::kern_de_errno_memoria(errno);
    }
    KERN_INVALID_ADDR
}

fn vm_leer(pid: i32, addr: u64, buf: &mut [u8]) -> i32 {
    if buf.is_empty() {
        return KERN_SUCCESS;
    }
    // SAFETY: `buf` es el trozo que reserva el llamador.
    let n = unsafe { crate::main_ffi::leer_memoria_pid(pid, addr, buf.as_mut_ptr().cast(), buf.len()) };
    vm_codigo(n, buf.len())
}

fn vm_escribir(pid: i32, addr: u64, buf: &[u8]) -> i32 {
    if buf.is_empty() {
        return KERN_SUCCESS;
    }
    // SAFETY: `buf` es legible durante esta llamada.
    let n = unsafe { crate::main_ffi::escribir_memoria_pid(pid, addr, buf.as_ptr().cast(), buf.len()) };
    vm_codigo(n, buf.len())
}

fn vm_copy_guest(src_pid: i32, dst_pid: i32, src: u64, dst: u64, size: u64) -> i32 {
    let back = match vm_copy_validar(src, dst, size) {
        Ok(b) => b,
        Err(kr) => return kr,
    };
    if size == 0 {
        return KERN_SUCCESS;
    }
    const TROZO: usize = 64 * 1024;
    // SAFETY: búfer temporal de 64 KiB para copiar a trozos sin dereferenciar al invitado.
    let buf = unsafe { malloc(TROZO).cast::<u8>() };
    if buf.is_null() {
        return KERN_RES_SHORTAGE;
    }
    let mut kr = KERN_SUCCESS;
    let mut hecho = 0u64;
    while hecho < size {
        let n = (size - hecho).min(TROZO as u64) as usize;
        let off = if back { size - hecho - n as u64 } else { hecho };
        // SAFETY: `buf` tiene `TROZO >= n` bytes. La copia entre el mismo proceso
        // y hacia atrás sigue el orden de `vm_copy_validar`.
        let trozo = unsafe { slice::from_raw_parts_mut(buf, n) };
        let kr_l = vm_leer(src_pid, src + off, trozo);
        if kr_l != KERN_SUCCESS {
            kr = kr_l;
            break;
        }
        let kr_e = vm_escribir(dst_pid, dst + off, trozo);
        if kr_e != KERN_SUCCESS {
            kr = kr_e;
            break;
        }
        hecho += n as u64;
    }
    // SAFETY: libera `buf`.
    unsafe { free(buf.cast()) };
    if kr != KERN_SUCCESS {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    mach_msg2: mach_vm_copy: rango no válido 0x%lx -> 0x%lx (%lu bytes): kr=%d\n".as_ptr(),
                src as c_ulong,
                dst as c_ulong,
                size as c_ulong,
                kr,
            );
        }
    }
    kr
}

struct RegionVista {
    start: u64,
    end: u64,
    prot: u32,
    shared: bool,
    offset: u64,
}

fn vista_de(reg: crate::proc_info::RegionAcotada) -> RegionVista {
    RegionVista {
        start: reg.start,
        end: reg.end,
        prot: reg.prot,
        shared: reg.shared,
        offset: reg.offset,
    }
}

/// Primera región de usuario cuyo final supera `addr`. Pasado el final del mapa,
/// o si lo único que queda es `[vsyscall]`, el código es `KERN_INVALID_ADDRESS`:
/// `vmmap` corta el bucle con 1, no con `KERN_NO_SPACE`.
fn region_de_tarea(pid: i32, addr: u64) -> Result<RegionVista, i32> {
    let mut dir = [0u8; 128];
    // SAFETY: `proc_dir` escribe una ruta NUL-terminada en `dir`.
    if unsafe { proc_dir(pid, dir.as_mut_ptr().cast(), dir.len()) } != 0 {
        return Err(KERN_FAILURE);
    }
    let mut path = [0u8; 160];
    copiar_cstr(&mut path, &[cstr_bytes(&dir), b"/maps"]);
    // SAFETY: `path` termina en NUL.
    let fd = unsafe { open(path.as_ptr().cast(), O_RDONLY | O_CLOEXEC) };
    if fd < 0 {
        return Err(KERN_FAILURE);
    }
    let mut esc = crate::proc_info::EscannerMapas::nuevo();
    let mut chunk = [0u8; 4096];
    loop {
        // SAFETY: `chunk` es un búfer local y `fd` está abierto.
        let n = unsafe { read(fd, chunk.as_mut_ptr(), chunk.len()) };
        if n < 0 {
            // SAFETY: `fd` lo abrió esta función.
            unsafe { close(fd) };
            return Err(KERN_FAILURE);
        }
        if n == 0 {
            // SAFETY: `fd` lo abrió esta función.
            unsafe { close(fd) };
            return esc.cerrar(addr).map(vista_de).map_err(|_| KERN_INVALID_ADDR);
        }
        if let Some(paso) = esc.empujar(&chunk[..n as usize], addr) {
            // SAFETY: `fd` lo abrió esta función.
            unsafe { close(fd) };
            return paso.map(vista_de).map_err(|_| KERN_INVALID_ADDR);
        }
    }
}

fn mig_mach_vm_region(req: &MachHdr, m: &[u8], r: &mut [u8]) -> usize {
    if m.len() < 48 {
        return reply_begin(r, req, KERN_INVALID_ARG);
    }
    let addr = u64::from_le_bytes(m[32..40].try_into().unwrap());
    let flavor = i32::from_le_bytes(m[40..44].try_into().unwrap());
    let count = i32::from_le_bytes(m[44..48].try_into().unwrap());
    let (flavor, _need) = match mach_mig::sabor_region(flavor, count) {
        Ok(v) => v,
        Err(kr) => return reply_begin(r, req, kr),
    };
    let pid = match pid_de_tarea(req.remote, true) {
        Ok(p) => p,
        Err(kr) => return reply_begin(r, req, kr),
    };
    let vm = match region_de_tarea(pid, addr) {
        Ok(v) => v,
        Err(kr) => return reply_begin(r, req, kr),
    };
    let mut info = [0u8; 36];
    let Some(words) = mach_mig::codificar_info_region(flavor, vm.prot, vm.shared, vm.offset, &mut info) else {
        return reply_begin(r, req, KERN_INVALID_ARG);
    };
    // Respuesta compleja: descriptor de puerto (nombre nulo) + address + size + info.
    // El cliente de macOS 26 exige el bit complejo y lee el contador en +64.
    r[..104].fill(0);
    r[0..4].copy_from_slice(&0x8000_0000u32.to_le_bytes());
    r[20..24].copy_from_slice(&(req.id.wrapping_add(100) as u32).to_le_bytes());
    r[24..28].copy_from_slice(&1u32.to_le_bytes());
    r[38] = 17;
    r[40..48].copy_from_slice(&NDR_LE);
    let mut n = 48usize;
    r[n..n + 8].copy_from_slice(&vm.start.to_le_bytes());
    n += 8;
    let sz = vm.end.saturating_sub(vm.start);
    r[n..n + 8].copy_from_slice(&sz.to_le_bytes());
    n += 8;
    r[n..n + 4].copy_from_slice(&(words as i32).to_le_bytes());
    n += 4;
    let nb = (words as usize) * 4;
    r[n..n + nb].copy_from_slice(&info[..nb]);
    n + nb
}

fn mig_mach_vm_region_recurse(req: &MachHdr, m: &[u8], r: &mut [u8]) -> usize {
    if m.len() < 48 {
        return reply_begin(r, req, KERN_INVALID_ARG);
    }
    let addr = u64::from_le_bytes(m[32..40].try_into().unwrap());
    let _depth = i32::from_le_bytes(m[40..44].try_into().unwrap());
    let count = i32::from_le_bytes(m[44..48].try_into().unwrap());
    let need = match mach_mig::cuenta_region_recurse(count) {
        Ok(n) => n,
        Err(kr) => return reply_begin(r, req, kr),
    };
    let pid = match pid_de_tarea(req.remote, true) {
        Ok(p) => p,
        Err(kr) => return reply_begin(r, req, kr),
    };
    let vm = match region_de_tarea(pid, addr) {
        Ok(v) => v,
        Err(kr) => return reply_begin(r, req, kr),
    };
    let mut info = [0u8; 76];
    let Some(words) = mach_mig::codificar_info_submapa(vm.prot, vm.shared, vm.offset, need, &mut info) else {
        return reply_begin(r, req, KERN_INVALID_ARG);
    };
    // Respuesta simple: el cliente lee address en +36, size en +44, profundidad en +52 y count en +56.
    let mut n = reply_begin(r, req, KERN_SUCCESS);
    r[n..n + 8].copy_from_slice(&vm.start.to_le_bytes());
    n += 8;
    let sz = vm.end.saturating_sub(vm.start);
    r[n..n + 8].copy_from_slice(&sz.to_le_bytes());
    n += 8;
    // Sin submapas la profundidad de salida es 0, aunque el cliente haya pedido otra.
    r[n..n + 4].copy_from_slice(&0i32.to_le_bytes());
    n += 4;
    r[n..n + 4].copy_from_slice(&(words as i32).to_le_bytes());
    n += 4;
    let nb = (words as usize) * 4;
    r[n..n + nb].copy_from_slice(&info[..nb]);
    n + nb
}

fn mig_mach_vm_page_range_query(req: &MachHdr, m: &[u8], r: &mut [u8]) -> usize {
    if m.len() < 64 {
        return reply_begin(r, req, KERN_INVALID_ARG);
    }
    let pid = match pid_de_tarea(req.remote, true) {
        Ok(p) => p,
        Err(kr) => return reply_begin(r, req, kr),
    };
    let address = u64::from_le_bytes(m[32..40].try_into().unwrap());
    let size = u64::from_le_bytes(m[40..48].try_into().unwrap());
    let disp_addr = u64::from_le_bytes(m[48..56].try_into().unwrap());
    let disp_cap = u64::from_le_bytes(m[56..64].try_into().unwrap());
    let total_pages = size.saturating_add(4095) / 4096;
    let count = total_pages.min(disp_cap);
    if count > 0 && disp_addr == 0 {
        return reply_begin(r, req, KERN_INVALID_ADDR);
    }
    let mut dir = [0u8; 128];
    // SAFETY: `proc_dir` escribe cadena NUL-terminada en `dir`.
    if unsafe { proc_dir(pid, dir.as_mut_ptr().cast(), dir.len()) } != 0 {
        return reply_begin(r, req, KERN_FAILURE);
    }
    let mut path = [0u8; 160];
    copiar_cstr(&mut path, &[cstr_bytes(&dir), b"/pagemap"]);
    // SAFETY: `path` termina en NUL; si `pagemap` no es accesible, devolvemos ceros limpios.
    let fd = unsafe { open(path.as_ptr().cast(), O_RDONLY | O_CLOEXEC) };
    const CHUNK: usize = 512;
    let mut raw_pm = [0u64; CHUNK];
    let mut disp_u32 = [0u32; CHUNK];
    let mut done: u64 = 0;
    let start_vpn = address / 4096;
    while done < count {
        let take = (count - done).min(CHUNK as u64) as usize;
        let mut got = 0usize;
        if fd >= 0 {
            let off = (start_vpn.wrapping_add(done)).wrapping_mul(8) as i64;
            // SAFETY: `raw_pm` tiene `take * 8` bytes escribibles.
            let nr = unsafe {
                syscall(
                    SYS_PREAD64,
                    fd,
                    raw_pm.as_mut_ptr().cast::<c_void>(),
                    take * 8,
                    off,
                )
            };
            if nr > 0 {
                got = (nr as usize) / 8;
            }
        }
        for i in 0..take {
            disp_u32[i] = if i < got {
                mach_mig::disposicion_desde_pagemap(raw_pm[i])
            } else {
                0
            };
        }
        // SAFETY: `disp_u32[..take]` son `take * 4` bytes contiguos little-endian.
        let bytes = unsafe { slice::from_raw_parts(disp_u32.as_ptr().cast::<u8>(), take * 4) };
        if escribir_invitado(disp_addr.wrapping_add(done * 4), bytes).is_err() {
            if fd >= 0 {
                // SAFETY: cierra `fd`.
                unsafe { close(fd) };
            }
            return reply_begin(r, req, KERN_INVALID_ADDR);
        }
        done += take as u64;
    }
    if fd >= 0 {
        // SAFETY: cierra `fd`.
        unsafe { close(fd) };
    }
    let n = reply_begin(r, req, KERN_SUCCESS);
    r[n..n + 8].copy_from_slice(&count.to_le_bytes());
    n + 8
}

// ------------------------------------------------------------------ host / processor / task / clock

fn parsear_mili(tok: &[u8]) -> u64 {
    let mut it = tok.split(|&b| b == b'.');
    let whole = it.next().map(parsear_u64_auto).unwrap_or(0);
    let frac = it.next().unwrap_or(b"");
    let mut f = 0u64;
    let mut mult = 100u64;
    for &b in frac.iter().take(3) {
        if !b.is_ascii_digit() {
            break;
        }
        f += u64::from(b - b'0') * mult;
        mult /= 10;
    }
    whole.saturating_mul(1000).saturating_add(f)
}

fn mig_host_statistics(req: &MachHdr, m: &[u8], r: &mut [u8], is64: bool) -> usize {
    if m.len() < 40 {
        return reply_begin(r, req, KERN_INVALID_ARG);
    }
    let flavor = i32::from_le_bytes(m[32..36].try_into().unwrap());
    let cap = i32::from_le_bytes(m[36..40].try_into().unwrap());
    let mut out = [0u32; 64];
    let mut cnt = 0i32;

    if flavor == 1 {
        let mut buf = [0u8; 128];
        let n = read_small_file(c"/proc/loadavg".as_ptr(), &mut buf);
        let mut l = [0u64; 3];
        for (i, tok) in buf[..n].split(|&b| b == b' ').filter(|s| !s.is_empty()).take(3).enumerate() {
            l[i] = parsear_mili(tok);
        }
        // SAFETY: `sysconf` válido.
        let ncpu = unsafe { sysconf(SC_NPROCESSORS_ONLN) }.max(0) as u64;
        let ncpu_m = ncpu.saturating_mul(1000);
        for i in 0..3 {
            out[i] = l[i] as u32;
            out[3 + i] = ncpu_m.saturating_sub(l[i]) as u32;
        }
        cnt = 6;
    } else if flavor == 3 {
        let mut buf = [0u8; 512];
        let n = read_small_file(c"/proc/stat".as_ptr(), &mut buf);
        let line = buf[..n].split(|&b| b == b'\n').next().unwrap_or(b"");
        if let Some(rest) = line.strip_prefix(b"cpu ") {
            let mut vals = [0u64; 7];
            for (i, tok) in rest.split(|&b| b == b' ').filter(|s| !s.is_empty()).take(7).enumerate() {
                vals[i] = parsear_u64_auto(tok);
            }
            out[0] = vals[0] as u32;
            out[1] = (vals[2] + vals[5] + vals[6]) as u32;
            out[2] = (vals[3] + vals[4]) as u32;
            out[3] = vals[1] as u32;
        }
        cnt = 4;
    } else if flavor == 2 || flavor == 4 {
        let mut mbuf = [0u8; 4096];
        let mn = read_small_file(c"/proc/meminfo".as_ptr(), &mut mbuf);
        let mi = &mbuf[..mn];
        let mut vbuf = [0u8; 8192];
        let vn = read_small_file(c"/proc/vmstat".as_ptr(), &mut vbuf);
        let vm = &vbuf[..vn];
        let pg = 4096u64;
        let total = proc_kv_en_texto(mi, b"MemTotal") * 1024 / pg;
        let freep = proc_kv_en_texto(mi, b"MemFree") * 1024 / pg;
        let active = proc_kv_en_texto(mi, b"Active") * 1024 / pg;
        let inactive = proc_kv_en_texto(mi, b"Inactive") * 1024 / pg;
        let file = (proc_kv_en_texto(mi, b"Active(file)") + proc_kv_en_texto(mi, b"Inactive(file)")) * 1024 / pg;
        let anon = (proc_kv_en_texto(mi, b"Active(anon)") + proc_kv_en_texto(mi, b"Inactive(anon)")) * 1024 / pg;
        let used = freep + active + inactive;
        let wired = total.saturating_sub(used);
        let faults = proc_kv_en_texto(vm, b"pgfault");
        let major = proc_kv_en_texto(vm, b"pgmajfault");
        let pin = proc_kv_en_texto(vm, b"pgpgin") * 1024 / pg;
        let pout = proc_kv_en_texto(vm, b"pgpgout") * 1024 / pg;
        let swin = proc_kv_en_texto(vm, b"pswpin");
        let swout = proc_kv_en_texto(vm, b"pswpout");
        if flavor == 2 {
            let v: [u32; 15] = [
                freep as u32,
                active as u32,
                inactive as u32,
                wired as u32,
                faults.saturating_sub(major) as u32,
                0,
                pin as u32,
                pout as u32,
                faults as u32,
                0, 0, 0, 0, 0, 0,
            ];
            out[..15].copy_from_slice(&v);
            cnt = 15;
        } else {
            let mut o = [0u8; 256];
            for (i, w) in [freep as u32, active as u32, inactive as u32, wired as u32].iter().enumerate() {
                o[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
            }
            let n8: [u64; 9] = [faults.saturating_sub(major), 0, pin, pout, faults, 0, 0, 0, 0];
            for (i, w) in n8.iter().enumerate() {
                o[16 + i * 8..24 + i * 8].copy_from_slice(&w.to_le_bytes());
            }
            let c8: [u64; 4] = [0, 0, swin, swout];
            for (i, w) in c8.iter().enumerate() {
                o[96 + i * 8..104 + i * 8].copy_from_slice(&w.to_le_bytes());
            }
            let q4: [u32; 4] = [0, 0, file as u32, anon as u32];
            for (i, w) in q4.iter().enumerate() {
                o[128 + i * 4..132 + i * 4].copy_from_slice(&w.to_le_bytes());
            }
            for i in 0..38 {
                out[i] = u32::from_le_bytes(o[i * 4..i * 4 + 4].try_into().unwrap());
            }
            cnt = 38;
        }
    } else if flavor == 6 {
        // HOST_EXPIRED_TASK_INFO (`TASK_POWER_INFO_V2_COUNT = 24`)
        out[..24].fill(0);
        cnt = 24;
    }

    if cnt == 0 || (flavor == 2 && is64) || (flavor == 4 && !is64) || cap < 1 {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    host_statistics%s: sabor %d (capacidad %d) sin implementar\n".as_ptr(),
                if is64 { c"64".as_ptr() } else { c"".as_ptr() },
                flavor,
                cap,
            );
        }
        return reply_begin(r, req, KERN_INVALID_ARG);
    }
    if flavor == 4 && cap > cnt {
        cnt = cap.min(64);
    }
    if cap < cnt {
        cnt = cap;
    }
    let n = reply_begin(r, req, KERN_SUCCESS);
    r[n..n + 4].copy_from_slice(&cnt.to_le_bytes());
    for i in 0..cnt as usize {
        r[n + 4 + i * 4..n + 8 + i * 4].copy_from_slice(&out[i].to_le_bytes());
    }
    n + 4 + (cnt as usize) * 4
}

fn mig_host_info(req: &MachHdr, m: &[u8], r: &mut [u8]) -> usize {
    if m.len() < 40 {
        return reply_begin(r, req, KERN_INVALID_ARG);
    }
    let flavor = i32::from_le_bytes(m[32..36].try_into().unwrap());
    let cap = i32::from_le_bytes(m[36..40].try_into().unwrap());
    if flavor == 2 && cap >= 6 {
        // `HOST_LOAD_INFO` (2): `avenrun[3]` + `mach_factor[3]` (escala 1000).
        let load: [i32; 6] = [0, 0, 0, 1000, 1000, 1000];
        let n = reply_begin(r, req, KERN_SUCCESS);
        r[n..n + 4].copy_from_slice(&6i32.to_le_bytes());
        for (i, &w) in load.iter().enumerate() {
            r[n + 4 + i * 4..n + 8 + i * 4].copy_from_slice(&w.to_le_bytes());
        }
        return n + 4 + 24;
    }
    if flavor == 5 && cap >= 8 {
        let prio: [i32; 8] = [80, 80, 64, 31, 0, 0, 0, 79];
        let n = reply_begin(r, req, KERN_SUCCESS);
        r[n..n + 4].copy_from_slice(&8i32.to_le_bytes());
        for (i, &w) in prio.iter().enumerate() {
            r[n + 4 + i * 4..n + 8 + i * 4].copy_from_slice(&w.to_le_bytes());
        }
        return n + 4 + 32;
    }
    // `HOST_PREFERRED_USER_ARCH` (12): `[CPU_TYPE_X86_64, CPU_SUBTYPE_X86_64_ALL]`.
    if flavor == 12 && cap >= 2 {
        let n = reply_begin(r, req, KERN_SUCCESS);
        r[n..n + 4].copy_from_slice(&2i32.to_le_bytes());
        r[n + 4..n + 8].copy_from_slice(&0x0100_0007u32.to_le_bytes());
        r[n + 8..n + 12].copy_from_slice(&3u32.to_le_bytes());
        return n + 12;
    }
    if flavor != 1 || cap < 12 {
        // SAFETY: formato literal.
        unsafe { logf_(c"    host_info: sabor %d (capacidad %d) sin implementar\n".as_ptr(), flavor, cap) };
        return reply_begin(r, req, KERN_INVALID_ARG);
    }
    // SAFETY: `sysconf` válido.
    let ncpu = unsafe { sysconf(SC_NPROCESSORS_ONLN) }.max(1) as i32;
    // SAFETY: `sysconf` válido.
    let mem = (unsafe { sysconf(SC_PHYS_PAGES) }.max(0) as u64)
        .saturating_mul(unsafe { sysconf(SC_PAGESIZE) }.max(4096) as u64);
    let phys = if ncpu > 1 { ncpu / 2 } else { 1 };
    let mem32 = mem.min(0x7fff_ffff) as i32;
    let mut info = [0u8; 48];
    let words: [i32; 10] = [ncpu, ncpu, mem32, 7, 8, 0, phys, phys, ncpu, ncpu];
    for (i, &w) in words.iter().enumerate() {
        info[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    info[40..48].copy_from_slice(&mem.to_le_bytes());
    let n = reply_begin(r, req, KERN_SUCCESS);
    r[n..n + 4].copy_from_slice(&12i32.to_le_bytes());
    r[n + 4..n + 52].copy_from_slice(&info);
    n + 52
}

fn mig_host_kernel_version(req: &MachHdr, r: &mut [u8]) -> usize {
    const VER: &[u8] = b"Darwin Kernel Version 25.6.0: tahoe-run; root:xnu-12377.121.6~1/RELEASE_X86_64\0";
    let n = reply_begin(r, req, KERN_SUCCESS);
    r[n..n + 4].copy_from_slice(&0u32.to_le_bytes());
    r[n + 4..n + 8].copy_from_slice(&(VER.len() as u32).to_le_bytes());
    let padded = (VER.len() + 3) & !3;
    r[n + 8..n + 8 + padded].fill(0);
    r[n + 8..n + 8 + VER.len()].copy_from_slice(VER);
    n + 8 + padded
}

fn mig_mach_memory_info(req: &MachHdr, r: &mut [u8]) -> usize {
    // Respuesta compleja con 3 descriptores OOL vacíos (`names`, `info`, `memory_info`) + 3 contadores `u32`.
    r[..96].fill(0);
    let nh = MachHdr { bits: 0x8000_0000, size: 96, remote: 0, local: 0, voucher: 0, id: req.id.wrapping_add(100) };
    // SAFETY: `MachHdr` 24 bytes POD.
    let hb = unsafe { slice::from_raw_parts((&nh as *const MachHdr).cast::<u8>(), 24) };
    r[..24].copy_from_slice(hb);
    r[24..28].copy_from_slice(&3u32.to_le_bytes());
    for i in 0..3 {
        let off = 28 + i * 16;
        r[off + 8] = 1; // deallocate
        r[off + 9] = 1; // copy = VIRTUAL
        r[off + 11] = 1; // MACH_MSG_OOL_DESCRIPTOR
    }
    r[76..84].copy_from_slice(&NDR_LE);
    96
}

fn mig_kext_request(req: &MachHdr, r: &mut [u8]) -> usize {
    // Devuelve un plist XML vacío de 0 kexts cargados (`response_data` OOL + `log_data` OOL vacío + `op_result=0`).
    const PLIST: &[u8] = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict/></plist>\0";
    // SAFETY: proyección anónima privada para OOL con `deallocate = 1`.
    let mm = unsafe {
        mmap(ptr::null_mut(), 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0)
    };
    if mm == MAP_FAILED {
        return reply_begin(r, req, KERN_RES_SHORTAGE);
    }
    // SAFETY: `mm` tiene 4096 bytes escribibles.
    unsafe { ptr::copy_nonoverlapping(PLIST.as_ptr(), mm, PLIST.len()) };
    r[..80].fill(0);
    let nh = MachHdr { bits: 0x8000_0000, size: 80, remote: 0, local: 0, voucher: 0, id: req.id.wrapping_add(100) };
    // SAFETY: `MachHdr` 24 bytes POD.
    let hb = unsafe { slice::from_raw_parts((&nh as *const MachHdr).cast::<u8>(), 24) };
    r[..24].copy_from_slice(hb);
    r[24..28].copy_from_slice(&2u32.to_le_bytes());
    // Descriptor 0: `response_data`
    r[28..36].copy_from_slice(&(mm as usize as u64).to_le_bytes());
    r[36] = 1;
    r[37] = 1;
    r[39] = 1;
    r[40..44].copy_from_slice(&(PLIST.len() as u32).to_le_bytes());
    // Descriptor 1: `log_data` vacío
    r[52] = 1;
    r[53] = 1;
    r[55] = 1;
    r[60..68].copy_from_slice(&NDR_LE);
    r[68..72].copy_from_slice(&(PLIST.len() as u32).to_le_bytes());
    r[72..76].copy_from_slice(&0u32.to_le_bytes());
    r[76..80].copy_from_slice(&KERN_SUCCESS.to_le_bytes());
    80
}

fn mig_mach_port_space_info(req: &MachHdr, r: &mut [u8]) -> usize {
    // Respuesta compleja: 2 OOL (`table_info`, `tree_info`) vacíos + `NDR` + `ipc_info_space_t` (24B) + 2 contadores.
    r[..100].fill(0);
    let nh = MachHdr { bits: 0x8000_0000, size: 100, remote: 0, local: 0, voucher: 0, id: req.id.wrapping_add(100) };
    // SAFETY: `MachHdr` 24 bytes POD.
    let hb = unsafe { slice::from_raw_parts((&nh as *const MachHdr).cast::<u8>(), 24) };
    r[..24].copy_from_slice(hb);
    r[24..28].copy_from_slice(&2u32.to_le_bytes());
    for i in 0..2 {
        let off = 28 + i * 16;
        r[off + 8] = 1;
        r[off + 9] = 1;
        r[off + 11] = 1;
    }
    r[60..68].copy_from_slice(&NDR_LE);
    100
}

fn mig_host_port_and_words(req: &MachHdr, r: &mut [u8], words: &[i32]) -> usize {
    let nb = words.len() * 4;
    let total = 52 + nb;
    r[..total].fill(0);
    let nh = MachHdr { bits: 0x8000_0000, size: total as u32, remote: 0, local: 0, voucher: 0, id: req.id.wrapping_add(100) };
    // SAFETY: `MachHdr` 24 bytes POD.
    let hb = unsafe { slice::from_raw_parts((&nh as *const MachHdr).cast::<u8>(), 24) };
    r[..24].copy_from_slice(hb);
    r[24..28].copy_from_slice(&1u32.to_le_bytes());
    r[28..32].copy_from_slice(&PORT_HOST_SELF.to_le_bytes());
    r[38] = 17; // MACH_MSG_TYPE_PORT_SEND
    r[40..48].copy_from_slice(&NDR_LE);
    r[48..52].copy_from_slice(&(words.len() as i32).to_le_bytes());
    for (i, &w) in words.iter().enumerate() {
        r[52 + i * 4..56 + i * 4].copy_from_slice(&w.to_le_bytes());
    }
    total
}

fn mig_processor_info(req: &MachHdr, m: &[u8], r: &mut [u8]) -> usize {
    if m.len() < 40 {
        return reply_begin(r, req, KERN_INVALID_ARG);
    }
    let flavor = i32::from_le_bytes(m[32..36].try_into().unwrap());
    let cap = i32::from_le_bytes(m[36..40].try_into().unwrap());
    // Los puertos de procesador se asignan en `0x2403 + idx * 0x100` (`host_processors` 407).
    let slot = if req.remote >= 0x2403 && ((req.remote - 0x2403) & 0xff) == 0 {
        ((req.remote - 0x2403) >> 8).min(63) as i32
    } else {
        0
    };
    let is_master = i32::from(slot == 0);
    match flavor {
        1 if cap >= 5 => mig_host_port_and_words(req, r, &[0x0100_0007i32, 3, 1, slot, is_master]),
        2 if cap >= 4 => mig_host_port_and_words(req, r, &[10, 5, 100, 0]),
        _ => reply_begin(r, req, KERN_INVALID_ARG),
    }
}

fn mig_processor_set_info(req: &MachHdr, m: &[u8], r: &mut [u8]) -> usize {
    if m.len() < 40 {
        return reply_begin(r, req, KERN_INVALID_ARG);
    }
    let flavor = i32::from_le_bytes(m[32..36].try_into().unwrap());
    let cap = i32::from_le_bytes(m[36..40].try_into().unwrap());
    // SAFETY: `sysconf` válido.
    let ncpu = unsafe { sysconf(SC_NPROCESSORS_ONLN) }.max(1) as i32;
    match flavor {
        1 | 5 if cap >= 2 => mig_host_port_and_words(req, r, &[ncpu, 1]),
        4 if cap >= 4 => mig_host_port_and_words(req, r, &[1, 1, 0, 1000]),
        _ => reply_begin(r, req, KERN_INVALID_ARG),
    }
}

fn mig_processor_set_statistics(req: &MachHdr, m: &[u8], r: &mut [u8]) -> usize {
    if m.len() < 40 {
        return reply_begin(r, req, KERN_INVALID_ARG);
    }
    let flavor = i32::from_le_bytes(m[32..36].try_into().unwrap());
    let cap = i32::from_le_bytes(m[36..40].try_into().unwrap());
    if flavor == 4 && cap >= 4 {
        // `PROCESSOR_SET_LOAD_INFO`: `[task_count, thread_count, load_average, mach_factor]`.
        let words: [i32; 4] = [1, 1, 0, 1000];
        let n = reply_begin(r, req, KERN_SUCCESS);
        r[n..n + 4].copy_from_slice(&4i32.to_le_bytes());
        for (i, &w) in words.iter().enumerate() {
            r[n + 4 + i * 4..n + 8 + i * 4].copy_from_slice(&w.to_le_bytes());
        }
        n + 4 + 16
    } else {
        reply_begin(r, req, KERN_INVALID_ARG)
    }
}

fn mig_host_get_clock_service(req: &MachHdr, m: &[u8], r: &mut [u8]) -> usize {
    let clock_id = if m.len() >= 36 {
        i32::from_le_bytes(m[32..36].try_into().unwrap())
    } else {
        0
    };
    let name = 0x2203u32.wrapping_add((clock_id as u32).wrapping_mul(0x100));
    reply_port(r, req, name, 17)
}

fn pset_name() -> u32 {
    // SAFETY: crea o reutiliza el kobject único `KO_PSET`.
    unsafe { kobj_make(KO_PSET, 0) }
}

fn for_each_numeric_dir(dir_path: *const c_char, mut f: impl FnMut(i32)) {
    // SAFETY: abre directorio con `O_DIRECTORY | O_CLOEXEC`.
    let dfd = unsafe { open(dir_path, O_RDONLY | O_DIRECTORY | O_CLOEXEC) };
    if dfd < 0 {
        return;
    }
    let mut buf = [0u8; 4096];
    loop {
        // SAFETY: `SYS_getdents64` sobre `dfd` abierto.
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
            if !nm.is_empty() && nm.iter().all(|b| b.is_ascii_digit()) {
                let v = parsear_u64_auto(nm) as i32;
                if v > 0 {
                    f(v);
                }
            }
            pos += reclen;
        }
    }
    // SAFETY: cierra `dfd`.
    unsafe { close(dfd) };
}

fn mig_processor_set_tasks(req: &MachHdr, r: &mut [u8]) -> usize {
    let mut t = [0u32; 1024];
    let mut cnt = 0usize;
    let me = pid_actual();
    for_each_numeric_dir(c"/proc".as_ptr(), |raw_pid| {
        if cnt >= 1024 {
            return;
        }
        let pid = crate::cs_ffi::proc_inner_pid(raw_pid);
        if pid <= 0 {
            return;
        }
        let mut pb = [0u8; 24];
        let mut sp = [0u8; 64];
        copiar_cstr(&mut sp, &[b"/proc/", fmt_u64_dec(raw_pid as u64, &mut pb), b"/stat"]);
        let Some((st, _, _)) = stat_fields_path(sp.as_ptr().cast()) else { return };
        if st == b'Z' || st == b'X' {
            return;
        }
        t[cnt] = if pid == me {
            PORT_TASK_SELF
        } else {
            // SAFETY: crea kobject `KO_TASK` para `pid`.
            unsafe { kobj_make(KO_TASK, pid) }
        };
        cnt += 1;
    });
    reply_ool(r, req, Some(&t[..cnt]), None, cnt as u32, None)
}

fn mig_host_processor_info(req: &MachHdr, m: &[u8], r: &mut [u8]) -> usize {
    if m.len() < 36 {
        return reply_begin(r, req, KERN_INVALID_ARG);
    }
    let flavor = i32::from_le_bytes(m[32..36].try_into().unwrap());
    let mut info = [0u32; 256 * 5];
    let mut ncpu = 0usize;
    let per: usize;
    if flavor == 2 {
        per = 4;
        let mut buf = [0u8; 16384];
        let n = read_small_file(c"/proc/stat".as_ptr(), &mut buf);
        for line in buf[..n].split(|&b| b == b'\n') {
            if ncpu >= 256 || !line.starts_with(b"cpu") || line.get(3) == Some(&b' ') {
                continue;
            }
            let mut it = line.split(|&b| b == b' ').filter(|s| !s.is_empty());
            let _cpu_tok = it.next();
            let mut vals = [0u64; 7];
            let mut k = 0usize;
            for tok in it.take(7) {
                vals[k] = parsear_u64_auto(tok);
                k += 1;
            }
            if k < 4 {
                continue;
            }
            let base = ncpu * per;
            info[base] = vals[0] as u32;
            info[base + 1] = (vals[2] + vals[5] + vals[6]) as u32;
            info[base + 2] = (vals[3] + vals[4]) as u32;
            info[base + 3] = vals[1] as u32;
            ncpu += 1;
        }
    } else if flavor == 1 {
        per = 5;
        // SAFETY: `sysconf` válido.
        ncpu = (unsafe { sysconf(SC_NPROCESSORS_ONLN) }.clamp(0, 256)) as usize;
        for i in 0..ncpu {
            let base = i * per;
            info[base] = 7;
            info[base + 1] = 8;
            info[base + 2] = 1;
            info[base + 3] = i as u32;
            info[base + 4] = u32::from(i == 0);
        }
    } else {
        // SAFETY: formato literal.
        unsafe { logf_(c"    host_processor_info: sabor %d sin implementar\n".as_ptr(), flavor) };
        return reply_begin(r, req, KERN_INVALID_ARG);
    }
    let total_words = ncpu * per;
    // SAFETY: `info` contiene `total_words` `u32` contiguos en orden little-endian.
    let bytes = unsafe { slice::from_raw_parts(info.as_ptr().cast::<u8>(), total_words * 4) };
    reply_ool(r, req, None, Some(bytes), total_words as u32, Some(ncpu as u32))
}

fn mig_task_info(req: &MachHdr, m: &[u8], r: &mut [u8]) -> usize {
    if m.len() < 40 {
        return reply_begin(r, req, KERN_INVALID_ARG);
    }
    let flavor = i32::from_le_bytes(m[32..36].try_into().unwrap());
    let cap = i32::from_le_bytes(m[36..40].try_into().unwrap());
    if flavor == 15 && cap >= 8 {
        // SAFETY: consulta credenciales del proceso actual.
        let mut tok: [u32; 8] = unsafe {
            [cred_auid(), cred_euid(), cred_egid(), cred_euid(), cred_egid(), pid_actual() as u32, cred_asid(), 1]
        };
        let mut ktype: c_int = 0;
        let mut kpid: i32 = 0;
        // SAFETY: comprueba si es la tarea de otro proceso.
        let other = unsafe { kobj_lookup(req.remote, &mut ktype, &mut kpid) != 0 }
            && (ktype == KO_TASK || ktype == KO_TASK_NAME)
            && kpid != pid_actual();
        if other {
            let mut d = [0u8; 128];
            // SAFETY: `proc_dir` escribe cadena NUL-terminada en `d`.
            if unsafe { proc_dir(kpid, d.as_mut_ptr().cast(), d.len()) } != 0 {
                return reply_begin(r, req, KERN_FAILURE);
            }
            let mut sp = [0u8; 160];
            copiar_cstr(&mut sp, &[cstr_bytes(&d), b"/status"]);
            let mut sbuf = [0u8; 4096];
            let sn = read_small_file(sp.as_ptr().cast(), &mut sbuf);
            if sn == 0 {
                return reply_begin(r, req, KERN_FAILURE);
            }
            let (mut ru, mut eu, mut rg, mut eg) = (0u32, 0u32, 0u32, 0u32);
            for line in sbuf[..sn].split(|&b| b == b'\n') {
                if let Some(rest) = line.strip_prefix(b"Uid:") {
                    let mut it = rest.split(|&b| matches!(b, b' ' | b'\t')).filter(|s| !s.is_empty());
                    ru = it.next().map(parsear_u64_auto).unwrap_or(0) as u32;
                    eu = it.next().map(parsear_u64_auto).unwrap_or(0) as u32;
                } else if let Some(rest) = line.strip_prefix(b"Gid:") {
                    let mut it = rest.split(|&b| matches!(b, b' ' | b'\t')).filter(|s| !s.is_empty());
                    rg = it.next().map(parsear_u64_auto).unwrap_or(0) as u32;
                    eg = it.next().map(parsear_u64_auto).unwrap_or(0) as u32;
                }
            }
            tok = [u32::MAX, eu, eg, ru, rg, kpid as u32, 100000, 1];
        }
        let n = reply_begin(r, req, KERN_SUCCESS);
        r[n..n + 4].copy_from_slice(&8i32.to_le_bytes());
        for (i, &w) in tok.iter().enumerate() {
            r[n + 4 + i * 4..n + 8 + i * 4].copy_from_slice(&w.to_le_bytes());
        }
        return n + 36;
    }

    let mut ktype: c_int = 0;
    let mut kpid = pid_actual();
    if req.remote != PORT_TASK_SELF {
        // SAFETY: `kobj_lookup`.
        if !(unsafe { kobj_lookup(req.remote, &mut ktype, &mut kpid) != 0 }
            && (ktype == KO_TASK || ktype == KO_TASK_NAME))
        {
            kpid = pid_actual();
        }
    }
    if flavor == 17 {
        let local = if kpid == pid_actual() {
            crate::main_ffi::dyld_all_image_info_get()
        } else {
            (0, 0)
        };
        let (addr, size) = if local.0 != 0 {
            local
        } else {
            crate::port_ffi::dyld_info_consultar(kpid)
        };
        let mut o = [0u8; 20];
        let Some(words) = mach_mig::codificar_task_dyld_info(addr, size, cap, &mut o) else {
            return reply_begin(r, req, KERN_INVALID_ARG);
        };
        let n = reply_begin(r, req, KERN_SUCCESS);
        r[n..n + 4].copy_from_slice(&words.to_le_bytes());
        let nb = (words as usize) * 4;
        r[n + 4..n + 4 + nb].copy_from_slice(&o[..nb]);
        return n + 4 + nb;
    }
    if flavor == 28 {
        if cap < 1 {
            return reply_begin(r, req, KERN_INVALID_ARG);
        }
        let n = reply_begin(r, req, KERN_SUCCESS);
        r[n..n + 4].copy_from_slice(&1i32.to_le_bytes());
        r[n + 4..n + 8].copy_from_slice(&mach_mig::TASK_FLAGS_LP64_64B_DATA.to_le_bytes());
        return n + 8;
    }
    if flavor == 25 {
        // TASK_WAIT_STATE_INFO (8 palabras de 32 bits = 32 bytes; obsoleto en XNU).
        if cap < 8 {
            return reply_begin(r, req, KERN_INVALID_ARG);
        }
        let n = reply_begin(r, req, KERN_SUCCESS);
        r[n..n + 4].copy_from_slice(&8i32.to_le_bytes());
        r[n + 4..n + 36].fill(0);
        return n + 36;
    }
    if flavor == 22 || flavor == 23 {
        // TASK_VM_INFO (22) y TASK_VM_INFO_PURGEABLE (23).
        if cap < 8 {
            return reply_begin(r, req, KERN_INVALID_ARG);
        }
        let mut d = [0u8; 128];
        // SAFETY: `proc_dir` escribe en `d`.
        if unsafe { proc_dir(kpid, d.as_mut_ptr().cast(), d.len()) } != 0 {
            return reply_begin(r, req, KERN_FAILURE);
        }
        let mut p = [0u8; 160];
        copiar_cstr(&mut p, &[cstr_bytes(&d), b"/stat"]);
        let Some((_, g, gc)) = stat_fields_path(p.as_ptr().cast()) else {
            return reply_begin(r, req, KERN_FAILURE);
        };
        if gc < 22 {
            return reply_begin(r, req, KERN_FAILURE);
        }
        // SAFETY: `sysconf` válido.
        let pg = unsafe { sysconf(SC_PAGESIZE) }.max(4096) as u64;
        let vsz = g[20] as u64;
        let rss = (g[21] as u64).saturating_mul(pg);
        let mut o = [0u8; 372];
        let Some(words) = mach_mig::codificar_task_vm_info(vsz, rss, pg as u32, cap, &mut o) else {
            return reply_begin(r, req, KERN_INVALID_ARG);
        };
        let n = reply_begin(r, req, KERN_SUCCESS);
        r[n..n + 4].copy_from_slice(&words.to_le_bytes());
        let nb = (words as usize) * 4;
        r[n + 4..n + 4 + nb].copy_from_slice(&o[..nb]);
        return n + 4 + nb;
    }
    let need = match flavor {
        5 => 10,
        20 => 12,
        3 => 4,
        10 => 5,
        2 => 8,
        26 => 24,
        _ => -1,
    };
    if need > 0 {
        if cap < need {
            return reply_begin(r, req, KERN_INVALID_ARG);
        }
        let mut d = [0u8; 128];
        // SAFETY: `proc_dir` escribe en `d`.
        if unsafe { proc_dir(kpid, d.as_mut_ptr().cast(), d.len()) } != 0 {
            return reply_begin(r, req, KERN_FAILURE);
        }
        let hp = crate::cs_ffi::proc_host_pid(kpid);
        if hp <= 0 {
            return reply_begin(r, req, KERN_FAILURE);
        }
        let mut pb = [0u8; 24];
        let mut p = [0u8; 160];
        copiar_cstr(&mut p, &[b"/proc/", fmt_u64_dec(hp as u64, &mut pb), b"/stat"]);
        let Some((_, f, cnt)) = stat_fields_path(p.as_ptr().cast()) else {
            return reply_begin(r, req, KERN_FAILURE);
        };
        if cnt < 22 {
            return reply_begin(r, req, KERN_FAILURE);
        }
        // SAFETY: `sysconf` válido.
        let pg = unsafe { sysconf(SC_PAGESIZE) }.max(4096) as u64;
        // SAFETY: `sysconf` válido.
        let hz = unsafe { sysconf(SC_CLK_TCK) };
        copiar_cstr(&mut p, &[cstr_bytes(&d), b"/stat"]);
        let g = match stat_fields_path(p.as_ptr().cast()) {
            Some((_, gf, gc)) if gc >= 22 => gf,
            _ => f,
        };
        let vsz = g[20] as u64;
        let rss = (g[21] as u64).saturating_mul(pg);
        let ut = mach_planificacion::ticks(f[11], hz);
        let stm = mach_planificacion::ticks(f[12], hz);
        let mut ut_b = [0u8; 8];
        ut_b[0..4].copy_from_slice(&ut.segundos.to_le_bytes());
        ut_b[4..8].copy_from_slice(&ut.microsegundos.to_le_bytes());
        let mut st_b = [0u8; 8];
        st_b[0..4].copy_from_slice(&stm.segundos.to_le_bytes());
        st_b[4..8].copy_from_slice(&stm.microsegundos.to_le_bytes());

        let mut o = [0u8; 96];
        if flavor == 5 {
            o[4..12].copy_from_slice(&vsz.to_le_bytes());
            o[12..20].copy_from_slice(&rss.to_le_bytes());
            o[20..28].copy_from_slice(&ut_b);
            o[28..36].copy_from_slice(&st_b);
            o[36..40].copy_from_slice(&1i32.to_le_bytes());
        } else if flavor == 20 {
            o[0..8].copy_from_slice(&vsz.to_le_bytes());
            o[8..16].copy_from_slice(&rss.to_le_bytes());
            o[16..24].copy_from_slice(&rss.to_le_bytes());
            o[24..32].copy_from_slice(&ut_b);
            o[32..40].copy_from_slice(&st_b);
            o[40..44].copy_from_slice(&1i32.to_le_bytes());
        } else if flavor == 3 {
            o[0..8].copy_from_slice(&ut_b);
            o[8..16].copy_from_slice(&st_b);
        } else if flavor == 10 {
            let pr = mach_planificacion::prioridad(f[16]);
            for (i, w) in [63i32, pr, pr, 0, 0].iter().enumerate() {
                o[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
            }
        } else if flavor == 2 {
            let v = [(f[7] + f[9]) as i32, f[9] as i32];
            o[0..4].copy_from_slice(&v[0].to_le_bytes());
            o[4..8].copy_from_slice(&v[1].to_le_bytes());
        } else if flavor == 26 {
            let ut_ns = (ut.segundos as u64)
                .saturating_mul(1_000_000_000)
                .saturating_add((ut.microsegundos as u64).saturating_mul(1_000));
            let st_ns = (stm.segundos as u64)
                .saturating_mul(1_000_000_000)
                .saturating_add((stm.microsegundos as u64).saturating_mul(1_000));
            o[0..8].copy_from_slice(&ut_ns.to_le_bytes());
            o[8..16].copy_from_slice(&st_ns.to_le_bytes());
        }
        let n = reply_begin(r, req, KERN_SUCCESS);
        r[n..n + 4].copy_from_slice(&need.to_le_bytes());
        let nb = (need as usize) * 4;
        r[n + 4..n + 4 + nb].copy_from_slice(&o[..nb]);
        return n + 4 + nb;
    }
    // SAFETY: formato literal.
    unsafe { logf_(c"    task_info: sabor %d (capacidad %d) sin implementar\n".as_ptr(), flavor, cap) };
    reply_begin(r, req, KERN_INVALID_ARG)
}

fn mig_clock_get_time(req: &MachHdr, r: &mut [u8]) -> usize {
    let ts = candado::reloj(CLOCK_REALTIME);
    let n = reply_begin(r, req, KERN_SUCCESS);
    r[n..n + 4].copy_from_slice(&(ts.tv_sec as u32).to_le_bytes());
    r[n + 4..n + 8].copy_from_slice(&(ts.tv_nsec as u32).to_le_bytes());
    n + 8
}

fn mig_host_get_exception_ports(req: &MachHdr, r: &mut [u8]) -> usize {
    let n = 24 + 4 + 32 * 12 + 8 + 4;
    r[..n].fill(0);
    let h = MachHdr { bits: 0x8000_0000, size: n as u32, remote: 0, local: 0, voucher: 0, id: req.id.wrapping_add(100) };
    // SAFETY: `MachHdr` de 24 bytes POD.
    let hb = unsafe { slice::from_raw_parts((&h as *const MachHdr).cast::<u8>(), 24) };
    r[..24].copy_from_slice(hb);
    r[24..28].copy_from_slice(&32u32.to_le_bytes());
    r[28 + 32 * 12..28 + 32 * 12 + 8].copy_from_slice(&NDR_LE);
    n
}

fn mig_mach_ports_lookup(req: &MachHdr, r: &mut [u8]) -> usize {
    // SAFETY: lee puerto bootstrap registrado.
    let ports = [unsafe { special_port_get(4) }, 0u32, 0u32];
    r[..64].fill(0);
    let h = MachHdr { bits: 0x8000_0000, size: 64, remote: 0, local: 0, voucher: 0, id: req.id.wrapping_add(100) };
    // SAFETY: `MachHdr` 24 bytes POD.
    let hb = unsafe { slice::from_raw_parts((&h as *const MachHdr).cast::<u8>(), 24) };
    r[..24].copy_from_slice(hb);
    r[24..28].copy_from_slice(&3u32.to_le_bytes());
    for (i, &p) in ports.iter().enumerate() {
        r[28 + i * 12..32 + i * 12].copy_from_slice(&p.to_le_bytes());
        r[28 + i * 12 + 10] = 17;
    }
    64
}

// ------------------------------------------------------------------ recepción de mensajes de usuario

/// Recibe un mensaje de `rcv_name` en el búfer invitado `buf` (capacidad `cap`) con el trailer
/// solicitado por `options`. Exportado para `kqueue_ffi.rs` y usado internamente por `mach_msg2`.
///
/// # Safety
/// `total` puede ser nulo; si no lo es, debe apuntar a un `u32` escribible válido.
#[no_mangle]
pub unsafe extern "C" fn mach_rx_message(
    rcv_name: u32,
    timeout_ms: c_int,
    options: u64,
    buf: u64,
    cap: u32,
    total: *mut u32,
) -> c_long {
    let tsize = mach_recepcion::tam_trailer(options);
    let mut m: *mut u8 = ptr::null_mut();
    let mut size: u32 = 0;
    let mut snd: [u32; 5] = [0, 0, 0, u32::MAX, 0];
    let large = (options & 0x4) != 0;
    let lim = if cap > tsize { cap - tsize } else { 1 };
    // SAFETY: `port_receive` entrega un búfer `malloc` en `m` de `size` bytes cuando devuelve 0 o `TOO_LARGE`.
    let r = unsafe {
        port_receive(rcv_name, timeout_ms, &mut m, &mut size, snd.as_mut_ptr(), lim, c_int::from(large))
    };
    if r == MACH_RCV_TOO_LARGE as c_int && large {
        if !m.is_null() {
            let mut hh = RxCabecera { bits: 0, size: 0, remote: 0, local: 0, voucher: 0, id: 0 };
            if size >= 24 {
                // SAFETY: `m` tiene al menos 24 bytes legibles.
                unsafe { ptr::copy_nonoverlapping(m, (&mut hh as *mut RxCabecera).cast::<u8>(), 24) };
                if (options & 0x8) != 0 {
                    hh = mach_recepcion::cabecera_grande(hh, options);
                    // SAFETY: escribe cabecera ajustada de vuelta a `m`.
                    unsafe { ptr::copy_nonoverlapping((&hh as *const RxCabecera).cast::<u8>(), m, 24) };
                }
            }
            let copy_len = (size as usize).min(24);
            // SAFETY: `m` tiene `copy_len` bytes; `safe_write` valida `buf`.
            unsafe { safe_write(buf, m.cast(), copy_len) };
            // SAFETY: lectura de `trace_all`.
            if unsafe { trace_all != 0 } {
                // SAFETY: formato literal.
                unsafe {
                    logf_(
                        c"    mach_msg: 0x%x demasiado grande (%u bytes, cabía %u): RCV_LARGE\n".as_ptr(),
                        rcv_name,
                        size,
                        cap,
                    );
                }
            }
            if !total.is_null() {
                // SAFETY: `total` no nulo garantizado por el llamante.
                unsafe { *total = size.wrapping_add(tsize) };
            }
            // SAFETY: libera `m` asignado por `port_receive`.
            unsafe { free(m.cast()) };
        }
        return r as c_long;
    }
    if r != 0 {
        if r != MACH_RCV_TIMED_OUT as c_int {
            // SAFETY: formato literal.
            unsafe { logf_(c"    mach_msg: <%d> recepción en 0x%x falló: 0x%x\n".as_ptr(), pid_actual(), rcv_name, r) };
        }
        return r as c_long;
    }
    if m.is_null() || size < 24 {
        if !m.is_null() {
            // SAFETY: libera `m`.
            unsafe { free(m.cast()) };
        }
        return MACH_RCV_INVALID_DATA;
    }

    // SAFETY: `m` tiene `size >= 24` bytes exclusivos entregados por `port_receive`.
    let msg = unsafe { slice::from_raw_parts_mut(m, size as usize) };
    let mut h = RxCabecera { bits: 0, size: 0, remote: 0, local: 0, voucher: 0, id: 0 };
    // SAFETY: `RxCabecera` de 24 bytes POD.
    unsafe { ptr::copy_nonoverlapping(msg.as_ptr(), (&mut h as *mut RxCabecera).cast::<u8>(), 24) };
    h = mach_recepcion::cabecera(h);
    let remote = h.remote;
    let local = h.local;
    // SAFETY: copia la cabecera transformada de vuelta a `msg[..24]`.
    unsafe { ptr::copy_nonoverlapping((&h as *const RxCabecera).cast::<u8>(), msg.as_mut_ptr(), 24) };

    let mut descs = [Desc::default(); 64];
    let mut nd = 0usize;
    let _ = mensaje::descriptores(msg, |d| {
        if nd < 64 {
            descs[nd] = d;
            nd += 1;
        }
    });
    for d in &descs[..nd] {
        let cl = d.clase;
        if cl == Clase::Puerto as u8 || cl == Clase::PuertoConGuarda as u8 {
            // SAFETY: lectura de `trace_all`.
            if unsafe { trace_all != 0 } || mach_trace() {
                // SAFETY: formato literal.
                unsafe {
                    logf_(
                        c"    mach_msg: <%d> descriptor de puerto%s 0x%x disposición %u\n".as_ptr(),
                        pid_actual(),
                        if cl == Clase::PuertoConGuarda as u8 { c" con guarda".as_ptr() } else { c"".as_ptr() },
                        d.nombre,
                        u32::from(d.disp),
                    );
                }
            }
            if d.disp == 16 {
                // SAFETY: transfiere el derecho de recepción al proceso receptor.
                unsafe { port_move_receive(d.nombre) };
            }
        }
        if cl == Clase::Puerto as u8 || cl == Clase::Puertos as u8 {
            let off = d.off as usize + 10;
            if off < msg.len() {
                msg[off] = mach_mig::disposicion_recibida(u32::from(d.disp)) as u8;
            }
        }
    }

    let ctx = if tsize >= 60 {
        // SAFETY: consulta el contexto del puerto receptor.
        unsafe { port_get_context(local) }
    } else {
        0
    };
    let trailer = mach_recepcion::trailer(options, RxEmisor { datos: snd }, ctx);
    let tr = &trailer.bytes[..tsize as usize];

    let res = if size.saturating_add(tsize) > cap {
        let take = (cap as usize).min(size as usize);
        let _ = escribir_invitado(buf, &msg[..take]);
        if !total.is_null() {
            // SAFETY: `total` válido.
            unsafe { *total = size.wrapping_add(tsize) };
        }
        MACH_RCV_TOO_LARGE
    } else if escribir_invitado(buf, msg).is_err() || escribir_invitado(buf + u64::from(size), tr).is_err() {
        MACH_RCV_INVALID_DATA
    } else {
        if !total.is_null() {
            // SAFETY: `total` válido.
            unsafe { *total = size.wrapping_add(tsize) };
        }
        0
    };

    // SAFETY: lectura de `trace_all` y `msg_trace`.
    if unsafe { trace_all != 0 } {
        // SAFETY: formato literal.
        unsafe { logf_(c"    mach_msg: recibe en 0x%x id=%d (%u bytes) -> 0x%lx\n".as_ptr(), rcv_name, h.id, size, res) };
    }
    // SAFETY: consulta `msg_trace`.
    if unsafe { msg_trace() != 0 } {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    MSG <%d.%ld> recibe en=0x%x dest=0x%x resp=0x%x id=%d tam=%u de=%d -> 0x%lx\n".as_ptr(),
                pid_actual(),
                tid_actual(),
                rcv_name,
                local,
                remote,
                h.id,
                size,
                snd[0] as c_int,
                res,
            );
        }
    }
    if mach_trace() {
        let cx = if tsize >= 60 {
            u64::from_le_bytes(trailer.bytes[52..60].try_into().unwrap())
        } else {
            0
        };
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    MT pid=%d.%ld rx destino=0x%x id=%d trailer=%u ctx=0x%lx\n".as_ptr(),
                pid_actual(),
                tid_actual(),
                local,
                h.id,
                tsize,
                cx as c_ulong,
            );
        }
    }
    // SAFETY: libera `m` asignado por `port_receive`.
    unsafe { free(m.cast()) };
    res
}

fn user_receive(c: *mut Ctx, options: u64, buf: u64, rcv_name: u32, rcvsize: u32) -> c_long {
    let timeout = if (options & 0x100) != 0 {
        // SAFETY: `c` válido; lee el 7.º argumento.
        unsafe { ctx_arg(c, 7) as c_int }
    } else {
        -1
    };
    // SAFETY: comprueba trazas de diagnóstico.
    unsafe {
        if trace_all != 0 && timeout < 0 && !getenv(c"TAHOE_STACKS".as_ptr()).is_null() {
            diag_stack((*c).uc, c"espera".as_ptr());
        }
        if tahoe_g_watch_get() != 0 {
            logf_(
                c"    WATCH recv espera puerto 0x%x plazo=%d opciones=0x%lx\n".as_ptr(),
                rcv_name,
                timeout,
                options as c_ulong,
            );
        }
    }
    // SAFETY: `total` nulo permitido.
    let r = unsafe { mach_rx_message(rcv_name, timeout, options, buf, rcvsize, ptr::null_mut()) };
    if r != 0 && r != MACH_RCV_TIMED_OUT && r != MACH_RCV_INTERRUPTED && r != MACH_RCV_TOO_LARGE {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    mach_msg <%d:%ld>: recepción en 0x%x -> 0x%lx (opciones=0x%lx)\n".as_ptr(),
                pid_actual(),
                tid_actual(),
                rcv_name,
                r,
                options as c_ulong,
            );
        }
    }
    // SAFETY: literal NUL-terminado.
    if unsafe { access(c"/dev/shm/tahoe-mach-trace".as_ptr(), 0) == 0 } {
        let mut hh = [0u32; 6];
        if r == 0 {
            let mut hb = [0u8; 24];
            if leer_invitado(buf, &mut hb).is_ok() {
                for i in 0..6 {
                    hh[i] = u32::from_le_bytes(hb[i * 4..i * 4 + 4].try_into().unwrap());
                }
            }
        }
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    MT pid=%d.%ld recv port=0x%x r=0x%lx id=%d size=%u\n".as_ptr(),
                pid_actual(),
                tid_actual(),
                rcv_name,
                r,
                hh[5] as i32,
                hh[1],
            );
        }
        if r == MACH_RCV_TIMED_OUT && unsafe { access(c"/dev/shm/tahoe-stacks".as_ptr(), 0) == 0 } {
            // SAFETY: `(*c).uc` válido.
            unsafe { diag_stack((*c).uc, c"espera".as_ptr()) };
        }
    }
    r
}

fn vec_aux(r: c_long, aux_addr: u64, aux_size: u32) -> c_long {
    if r == 0 && aux_addr != 0 && aux_size >= 8 {
        let mut h = [0u8; 8];
        h[0..4].copy_from_slice(&8u32.to_le_bytes());
        let _ = escribir_invitado(aux_addr, &h);
    }
    r
}

// ------------------------------------------------------------------ mach_msg2 (trampa 47)

fn mtr_on() -> bool {
    static CACHE: AtomicI8 = AtomicI8::new(-1);
    let v = CACHE.load(Ordering::Relaxed);
    if v >= 0 {
        return v != 0;
    }
    // SAFETY: literal NUL-terminado.
    let on = unsafe { access(c"/dev/shm/tahoe-mach-trace".as_ptr(), 0) == 0 };
    CACHE.store(i8::from(on), Ordering::Relaxed);
    on
}

/// # Safety
/// `c` es un puntero válido a `struct ctx` entregado por el despachador SIGSYS.
unsafe extern "C" fn mach_msg2(c: *mut Ctx) -> c_long {
    // SAFETY: `c` válido; lectura de argumentos de la trampa 47.
    let (a0, options, a2, a3, a4, a5, arg6) = unsafe {
        ((*c).a[0], (*c).a[1], (*c).a[2], (*c).a[3], (*c).a[4], (*c).a[5], ctx_arg(c, 6))
    };
    let mut buf = a0;
    let mut rbuf = buf;
    let mut ssize = (a2 >> 32) as u32;
    let mut rcvsize = arg6 as u32;
    let mut aux_addr = 0u64;
    let mut aux_size = 0u32;

    if (options & 0x1_0000_0000) != 0 {
        let mut cnt = (a2 >> 32) as u32;
        let rc = arg6 as u32;
        if rc > cnt {
            cnt = rc;
        }
        if cnt > 2 {
            cnt = 2;
        }
        if cnt == 0 {
            cnt = 1;
        }
        let mut vb = [0u8; 48];
        if leer_invitado(a0, &mut vb[..(cnt as usize) * 24]).is_err() {
            return MACH_SEND_INVALID_DATA;
        }
        let v0 = u64::from_le_bytes(vb[0..8].try_into().unwrap());
        let v1 = u64::from_le_bytes(vb[8..16].try_into().unwrap());
        let v2 = u64::from_le_bytes(vb[16..24].try_into().unwrap());
        buf = v0;
        rbuf = if v1 != 0 { v1 } else { v0 };
        ssize = v2 as u32;
        rcvsize = (v2 >> 32) as u32;
        if cnt == 2 {
            let v3 = u64::from_le_bytes(vb[24..32].try_into().unwrap());
            let v4 = u64::from_le_bytes(vb[32..40].try_into().unwrap());
            let v5 = u64::from_le_bytes(vb[40..48].try_into().unwrap());
            aux_addr = if v4 != 0 { v4 } else { v3 };
            aux_size = (v5 >> 32) as u32;
        }
    }

    let rcv_name = (a5 >> 32) as u32;
    if (options & 1) == 0 && (options & 2) != 0 {
        return vec_aux(user_receive(c, options, rbuf, rcv_name, rcvsize), aux_addr, aux_size);
    }

    let Some((req_p, rep_p)) = mach_tls_bufs() else {
        return MACH_SEND_INVALID_DATA;
    };
    // SAFETY: `req_p` y `rep_p` son exclusivos de este hilo con tamaños `REQBUF` y `REPBUF`.
    let req_full = unsafe { slice::from_raw_parts_mut(req_p, REQBUF) };
    // SAFETY: idem.
    let rep = unsafe { slice::from_raw_parts_mut(rep_p, REPBUF) };

    if (ssize as usize) < 24 || (ssize as usize) > REQBUF || leer_invitado(buf, &mut req_full[..ssize as usize]).is_err() {
        // SAFETY: formato literal.
        unsafe { logf_(c"    mach_msg2: mensaje ilegible o fuera de tamaño (%u bytes)\n".as_ptr(), ssize) };
        return MACH_SEND_INVALID_DATA;
    }

    let req = &mut req_full[..ssize as usize];
    let h = MachHdr {
        bits: a2 as u32,
        size: ssize,
        remote: a3 as u32,
        local: (a3 >> 32) as u32,
        voucher: a4 as u32,
        id: (a4 >> 32) as i32,
    };
    let kobject = (options & 0x2_0000_0000) != 0;
    // SAFETY: consulta banderas de diagnóstico.
    let trace_mig = unsafe { trace_all != 0 || (diag_target() != 0 && diag_all() != 0) };
    let mtr = mtr_on();
    if trace_mig {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    MIG_REQ <%d> id=%d dest=0x%x local=0x%x kobject=%d size=%u opts=0x%lx\n".as_ptr(),
                pid_actual(),
                h.id,
                h.remote,
                h.local,
                c_int::from(kobject),
                ssize,
                options as c_ulong,
            );
        }
    }
    if mtr {
        // SAFETY: formato literal.
        let rpid = if kobject { 0 } else { unsafe { port_rpid(h.remote) } };
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    MT pid=%d.%ld %s dest=0x%x(->%d) resp=0x%x id=%d size=%u rcv=%d\n".as_ptr(),
                pid_actual(),
                tid_actual(),
                if kobject { c"kobj".as_ptr() } else { c"send".as_ptr() },
                h.remote,
                rpid,
                h.local,
                h.id,
                ssize,
                c_int::from((options & 2) != 0),
            );
        }
        if !kobject {
            let mut txt = [0u8; 200];
            if msg_texts_extraer(req, &mut txt) > 0 {
                // SAFETY: formato literal con `txt` NUL-terminado.
                unsafe { logf_(c"      MT textos: %s\n".as_ptr(), txt.as_ptr()) };
            }
        }
    }
    if !kobject && unsafe { msg_trace() != 0 } {
        let mut txt = [0u8; 200];
        let t = msg_texts_extraer(req, &mut txt);
        // SAFETY: formato literal con `txt` NUL-terminado.
        unsafe {
            logf_(
                c"    MSG <%d.%ld> envía dest=0x%x(->%d) resp=0x%x id=%d tam=%u bits=0x%x%s%s%s\n".as_ptr(),
                pid_actual(),
                tid_actual(),
                h.remote,
                port_rpid(h.remote),
                h.local,
                h.id,
                ssize,
                h.bits,
                if (options & 2) != 0 { c" y espera".as_ptr() } else { c"".as_ptr() },
                if t > 0 { c" | ".as_ptr() } else { c"".as_ptr() },
                if t > 0 { txt.as_ptr().cast() } else { c"".as_ptr() },
            );
        }
    }

    if !kobject && h.remote == 0 {
        // SAFETY: lectura de `trace_all`.
        if unsafe { trace_all != 0 } {
            // SAFETY: formato literal.
            unsafe { logf_(c"    mach_msg2: envío al puerto nulo (id=%d) -> MACH_SEND_INVALID_DEST\n".as_ptr(), h.id) };
        }
        return MACH_SEND_INVALID_DEST;
    }
    // SAFETY: comprueba existencia del puerto destino en la tabla compartida.
    let dest_exists = unsafe { port_exists(h.remote) != 0 };
    if !kobject && (h.bits & 0x1f) == 18 && !dest_exists {
        if mtr {
            // SAFETY: formato literal.
            unsafe {
                logf_(
                    c"    MT pid=%d respuesta id=%d a 0x%x, que ya no existe -> MACH_SEND_INVALID_DEST\n".as_ptr(),
                    pid_actual(),
                    h.id,
                    h.remote,
                );
            }
        }
        return MACH_SEND_INVALID_DEST;
    }
    if !kobject && dest_exists {
        // SAFETY: copia `MachHdr` (24 bytes) en `req[..24]`.
        let hb = unsafe { slice::from_raw_parts((&h as *const MachHdr).cast::<u8>(), 24) };
        req[..24].copy_from_slice(hb);
        let to = if (options & 0x10) != 0 {
            // SAFETY: `c` válido.
            unsafe { ctx_arg(c, 7) as c_int }
        } else {
            -1
        };
        let notify = c_int::from((options & 0x80) != 0);
        // SAFETY: `req` tiene `ssize` bytes válidos.
        let sr = unsafe { port_send_timeout(h.remote, req.as_ptr(), ssize, to, notify) };
        if sr > 0 {
            // SAFETY: consulta `msg_trace`.
            if unsafe { msg_trace() != 0 } {
                // SAFETY: formato literal.
                unsafe {
                    logf_(
                        c"    MSG <%d.%ld> envío a 0x%x id=%d falló 0x%x\n".as_ptr(),
                        pid_actual(),
                        tid_actual(),
                        h.remote,
                        h.id,
                        sr,
                    );
                }
            }
            return sr as c_long;
        }
        if sr != 0 {
            // SAFETY: formato literal.
            unsafe {
                logf_(
                    c"    mach_msg2: <%d> envío a 0x%x (id=%d, %u bytes) no encolado\n".as_ptr(),
                    pid_actual(),
                    h.remote,
                    h.id,
                    ssize,
                );
            }
            // SAFETY: consulta existencia del puerto.
            return if unsafe { port_exists(h.remote) != 0 } {
                MACH_SEND_NO_BUFFER
            } else {
                MACH_SEND_INVALID_DEST
            };
        }
        if trace_mig {
            // SAFETY: formato literal.
            unsafe { logf_(c"    MIG_SEND_OK <%d> id=%d dest=0x%x\n".as_ptr(), pid_actual(), h.id, h.remote) };
        }
        return if (options & 2) != 0 {
            vec_aux(user_receive(c, options, rbuf, rcv_name, rcvsize), aux_addr, aux_size)
        } else {
            MACH_MSG_SUCCESS
        };
    }

    // Despacho MIG de objetos del núcleo.
    let mut n: usize = match h.id {
        // 3407/3408 = task_suspend/resume, 3413 = task_set_exception_ports, 3437 = task_resume2,
        // 3456/3459 = task_dyld_process_info_notify_{register,deregister}, 3613 = thread_set_exception_ports
        217 | 3407 | 3408 | 3413 | 3437 | 3456 | 3459 | 3613 | 3616 | 3440 | 3420 | 4803 | 4809 | 4810 | 225 | 413 | 414 | 416 | 8000 | 8001 => {
            reply_begin(rep, &h, KERN_SUCCESS)
        }
        3436 => match pid_de_tarea(h.remote, false) {
            // `task_suspension_token_t` es un derecho `MACH_MSG_TYPE_PORT_SEND_ONCE` (18).
            // SAFETY: devuelve un puerto de token de suspensión único.
            Ok(_) => reply_port(rep, &h, unsafe { alloc_port() }, 18),
            Err(kr) => reply_begin(rep, &h, kr),
        },
        3603 => {
            if req.len() < 40 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let flavor = i32::from_le_bytes(req[32..36].try_into().unwrap());
                let cap = u32::from_le_bytes(req[36..40].try_into().unwrap());
                let mut st = [0u64; 21];
                let kr = crate::main_ffi::mach_thread_get_state(h.remote, &mut st);
                if kr != KERN_SUCCESS {
                    reply_begin(rep, &h, kr)
                } else {
                    let mut buf = [0u8; 176];
                    if let Some(words) = mach_mig::codificar_thread_state(flavor, &st, cap, &mut buf) {
                        let n = reply_begin(rep, &h, KERN_SUCCESS);
                        rep[n..n + 4].copy_from_slice(&words.to_le_bytes());
                        let nb = (words as usize) * 4;
                        rep[n + 4..n + 4 + nb].copy_from_slice(&buf[..nb]);
                        n + 4 + nb
                    } else {
                        reply_begin(rep, &h, KERN_INVALID_ARG)
                    }
                }
            }
        }
        3604 => {
            if req.len() < 40 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let flavor = i32::from_le_bytes(req[32..36].try_into().unwrap());
                let cnt = u32::from_le_bytes(req[36..40].try_into().unwrap()) as usize;
                let nb = cnt.saturating_mul(4);
                if 40 + nb > req.len() {
                    reply_begin(rep, &h, KERN_INVALID_ARG)
                } else if let Some(st) = mach_mig::decodificar_thread_state(flavor, &req[40..40 + nb]) {
                    reply_begin(rep, &h, crate::main_ffi::mach_thread_set_state(h.remote, &st))
                } else {
                    reply_begin(rep, &h, KERN_INVALID_ARG)
                }
            }
        }
        3605 => reply_begin(rep, &h, crate::main_ffi::mach_thread_suspend(h.remote)),
        3606 => reply_begin(rep, &h, crate::main_ffi::mach_thread_resume(h.remote)),
        5403 | 3442 => reply_begin(rep, &h, KERN_NOT_SUPPORTED),
        3415 => reply_begin(rep, &h, KERN_FAILURE),
        3450 => reply_begin(rep, &h, KERN_INVALID_ARG),
        412 => {
            // `host_get_special_port(host_priv, node, which, &port)`: `which` 1=HOST_PORT, 2=HOST_PRIV_PORT.
            let which = if req.len() >= 40 {
                i32::from_le_bytes(req[36..40].try_into().unwrap())
            } else {
                0
            };
            if which == 1 || which == 2 {
                reply_port(rep, &h, PORT_HOST_SELF, 17)
            } else {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            }
        }
        425 => mig_kext_request(&h, rep),
        3223 => mig_mach_port_space_info(&h, rep),
        3230 => {
            // `mach_port_kobject`: respuesta simple de 48 bytes (`object_type: u32` + `object_addr: u64`).
            let n0 = reply_begin(rep, &h, KERN_SUCCESS);
            rep[n0..n0 + 12].fill(0);
            n0 + 12
        }
        3460 | 3630 => {
            // `{task,thread}_get_exception_ports_info`: 0 manejadores (`masksCnt = 0`, resto `SameCount`).
            let n0 = reply_begin(rep, &h, KERN_SUCCESS);
            rep[n0..n0 + 4].copy_from_slice(&0u32.to_le_bytes());
            n0 + 4
        }
        3625 => reply_port(rep, &h, 0, 17),
        3617 => {
            if req.len() >= 40 {
                let flavor = u32::from_le_bytes(req[32..36].try_into().unwrap());
                let cnt = (u32::from_le_bytes(req[36..40].try_into().unwrap()) as usize).min(TPOL_MAX);
                let mut vals = [0u32; TPOL_MAX];
                let avail = req.len().saturating_sub(40) / 4;
                let take = cnt.min(avail);
                for (i, slot) in vals.iter_mut().enumerate().take(take) {
                    *slot = u32::from_le_bytes(req[40 + i * 4..44 + i * 4].try_into().unwrap());
                }
                tpol_put(h.remote, flavor, &vals[..cnt]);
            }
            reply_begin(rep, &h, KERN_SUCCESS)
        }
        3618 => {
            if req.len() < 44 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let flavor = u32::from_le_bytes(req[32..36].try_into().unwrap());
                let cnt = u32::from_le_bytes(req[36..40].try_into().unwrap());
                let mut gd = u32::from_le_bytes(req[40..44].try_into().unwrap());
                let outc = thread_policy_defc(flavor);
                if outc == 0 || cnt < outc {
                    reply_begin(rep, &h, KERN_INVALID_ARG)
                } else {
                    let mut info = [0u32; TPOL_MAX];
                    if gd == 0 && tpol_get(h.remote, flavor, &mut info[..outc as usize]) {
                        gd = 0;
                    } else {
                        gd = 1;
                        if flavor == 1 {
                            info[0] = 1;
                        } else if flavor == 2 {
                            info[0] = 0;
                            info[1] = 5_000_000;
                            info[2] = 10_000_000;
                            info[3] = 1;
                        }
                    }
                    let mut n0 = reply_begin(rep, &h, KERN_SUCCESS);
                    rep[n0..n0 + 4].copy_from_slice(&outc.to_le_bytes());
                    n0 += 4;
                    for &w in &info[..outc as usize] {
                        rep[n0..n0 + 4].copy_from_slice(&w.to_le_bytes());
                        n0 += 4;
                    }
                    rep[n0..n0 + 4].copy_from_slice(&gd.to_le_bytes());
                    n0 + 4
                }
            }
        }
        3205 => {
            if req.len() < 36 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let name = u32::from_le_bytes(req[32..36].try_into().unwrap());
                // SAFETY: destruye el derecho de recepción del puerto si pertenece al proceso.
                reply_begin(rep, &h, unsafe { port_destroy_receive(name) })
            }
        }
        3206 => {
            if req.len() >= 36 {
                let nm = u32::from_le_bytes(req[32..36].try_into().unwrap());
                // SAFETY: libera send-once, kobj de hilo externo y decrementa send refs.
                unsafe {
                    let _ = port_release_send_once(nm);
                    kobj_release_thread(nm);
                    port_send_release(nm, -1);
                }
            }
            reply_begin(rep, &h, KERN_SUCCESS)
        }
        3457 => {
            // SAFETY: crea token de identidad del proceso actual.
            let p = unsafe { kobj_make(KO_IDENTITY_TOKEN, pid_actual()) };
            reply_port(rep, &h, p, 17)
        }
        3458 => {
            let mut ty: c_int = 0;
            let mut pid: i32 = 0;
            // SAFETY: verifica token de identidad.
            if unsafe { kobj_lookup(h.remote, &mut ty, &mut pid) == 0 } || ty != KO_IDENTITY_TOKEN {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else if pid != pid_actual() && unsafe { kill(pid, 0) != 0 } {
                reply_begin(rep, &h, KERN_FAILURE)
            } else {
                let tp = if pid == pid_actual() {
                    PORT_TASK_SELF
                } else {
                    // SAFETY: crea kobject `KO_TASK`.
                    unsafe { kobj_make(KO_TASK, pid) }
                };
                reply_port(rep, &h, tp, 17)
            }
        }
        3455 => {
            let n0 = reply_begin(rep, &h, KERN_SUCCESS);
            let yes = u32::from(matches!(pid_de_tarea(h.remote, true), Ok(p) if p == pid_actual()));
            rep[n0..n0 + 4].copy_from_slice(&yes.to_le_bytes());
            n0 + 4
        }
        3242 => {
            if req.len() < 44 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let nm = u32::from_le_bytes(req[32..36].try_into().unwrap());
                let fl = u32::from_le_bytes(req[36..40].try_into().unwrap());
                let cnt = u32::from_le_bytes(req[40..44].try_into().unwrap());
                let g = if cnt >= 2 && req.len() >= 52 {
                    u64::from_le_bytes(req[44..52].try_into().unwrap())
                } else {
                    0
                };
                // SAFETY: verifica guarda del puerto si `flavor == 8`.
                let kr = if fl == 8 { unsafe { port_assert_guard(nm, g) } } else { KERN_INVALID_ARG };
                reply_begin(rep, &h, kr)
            }
        }
        3419 => {
            let nm = if req.len() >= 40 {
                u32::from_le_bytes(req[28..32].try_into().unwrap())
            } else {
                0
            };
            // SAFETY: destruye semáforo Mach.
            reply_begin(rep, &h, unsafe { machsem_destroy(nm) })
        }
        3200 => {
            let mut nm = [0u32; 2048];
            let mut ty = [0u32; 2048];
            // SAFETY: rellena `nm` y `ty` con hasta 2048 puertos del proceso.
            let cnt = unsafe { port_list_owned(nm.as_mut_ptr(), ty.as_mut_ptr(), 2048) }.clamp(0, 2048) as usize;
            let nh = MachHdr { bits: 0x8000_0000, size: 0, remote: 0, local: 0, voucher: 0, id: h.id.wrapping_add(100) };
            // SAFETY: `MachHdr` 24 bytes POD.
            let hb = unsafe { slice::from_raw_parts((&nh as *const MachHdr).cast::<u8>(), 24) };
            rep[..24].copy_from_slice(hb);
            rep[24..28].copy_from_slice(&2u32.to_le_bytes());
            let mut off = 28usize;
            for arr in [&nm[..cnt], &ty[..cnt]] {
                let mut len = arr.len() * 4;
                let mut addr = 0u64;
                if len > 0 {
                    let map_len = (len + 4095) & !4095;
                    // SAFETY: proyección anónima privada entregada como OOL.
                    let mm = unsafe {
                        mmap(ptr::null_mut(), map_len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0)
                    };
                    if mm != MAP_FAILED {
                        // SAFETY: copia `len` bytes en `mm`.
                        unsafe { ptr::copy_nonoverlapping(arr.as_ptr().cast::<u8>(), mm, len) };
                        addr = mm as usize as u64;
                    } else {
                        len = 0;
                    }
                }
                let mut dsc = [0u8; 16];
                dsc[0..8].copy_from_slice(&addr.to_le_bytes());
                dsc[8] = 1;
                dsc[9] = 1;
                dsc[11] = 1;
                dsc[12..16].copy_from_slice(&(len as u32).to_le_bytes());
                rep[off..off + 16].copy_from_slice(&dsc);
                off += 16;
            }
            rep[off..off + 8].copy_from_slice(&NDR_LE);
            off += 8;
            let c32 = cnt as u32;
            rep[off..off + 4].copy_from_slice(&c32.to_le_bytes());
            rep[off + 4..off + 8].copy_from_slice(&c32.to_le_bytes());
            off + 8
        }
        3612 => {
            if req.len() < 40 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let flavor = u32::from_le_bytes(req[32..36].try_into().unwrap());
                let cnt = u32::from_le_bytes(req[36..40].try_into().unwrap());
                let mut info = [0u32; 32];
                let mut outc = 0u32;
                // SAFETY: lee el puerto de hilo actual en TLS.
                let self_th = h.remote == unsafe { tahoe_g_thread_port_get() };
                let mut kt: c_int = 0;
                let mut tid: i32 = 0;
                // SAFETY: comprueba si es un hilo de otro proceso (`task_threads`).
                let other = !self_th && unsafe { kobj_lookup(h.remote, &mut kt, &mut tid) != 0 } && kt == KO_THREAD;
                let mut failed = false;
                if other && (flavor == 3 || flavor == 10) {
                    let htid = crate::cs_ffi::proc_host_pid(tid);
                    let mut tb = [0u8; 24];
                    let mut p = [0u8; 48];
                    copiar_cstr(&mut p, &[b"/proc/", fmt_u64_dec(htid.max(0) as u64, &mut tb), b"/stat"]);
                    if htid > 0 {
                    if let Some((st, f, fc)) = stat_fields_path(p.as_ptr().cast()) {
                        if fc < 17 {
                            failed = true;
                        } else if flavor == 3 {
                            // SAFETY: `sysconf` válido.
                            let hz = unsafe { sysconf(SC_CLK_TCK) };
                            let u = mach_planificacion::ticks(f[11], hz);
                            let s = mach_planificacion::ticks(f[12], hz);
                            info[0] = u.segundos as u32;
                            info[1] = u.microsegundos as u32;
                            info[2] = s.segundos as u32;
                            info[3] = s.microsegundos as u32;
                            info[5] = 1;
                            info[6] = mach_planificacion::estado(st) as u32;
                            outc = 10;
                        } else {
                            let pr = mach_planificacion::prioridad(f[16]) as u32;
                            info[0] = 63;
                            info[1] = pr;
                            info[2] = pr;
                            outc = 5;
                        }
                    } else {
                        failed = true;
                    }
                    } else {
                        failed = true;
                    }
                } else if flavor == 3 {
                    info[6] = 1;
                    outc = 10;
                } else if flavor == 4 {
                    let th_id = if self_th { tid_actual() as u64 } else { u64::from(h.remote) };
                    let mut gs = 0u64;
                    if self_th {
                        // SAFETY: `SYS_arch_prctl(ARCH_GET_GS)` escribe la base GS en `gs`.
                        unsafe { syscall(SYS_ARCH_PRCTL, ARCH_GET_GS, &mut gs as *mut u64) };
                    }
                    // SAFETY: lectura de `dispatch_queue_offset`.
                    let dq_off = unsafe { dispatch_queue_offset };
                    let dq = if self_th && gs != 0 && dq_off != 0 { gs.wrapping_add(dq_off) } else { 0 };
                    info[0] = th_id as u32;
                    info[1] = (th_id >> 32) as u32;
                    info[2] = gs as u32;
                    info[3] = (gs >> 32) as u32;
                    info[4] = dq as u32;
                    info[5] = (dq >> 32) as u32;
                    outc = 6;
                }
                if failed {
                    reply_begin(rep, &h, KERN_FAILURE)
                } else {
                    if cnt < outc {
                        outc = cnt;
                    }
                    if outc == 0 && flavor != 3 && flavor != 4 {
                        reply_begin(rep, &h, KERN_INVALID_ARG)
                    } else {
                        let mut n0 = reply_begin(rep, &h, KERN_SUCCESS);
                        rep[n0..n0 + 4].copy_from_slice(&outc.to_le_bytes());
                        n0 += 4;
                        for &w in &info[..outc as usize] {
                            rep[n0..n0 + 4].copy_from_slice(&w.to_le_bytes());
                            n0 += 4;
                        }
                        n0
                    }
                }
            }
        }
        3402 => match pid_de_tarea(h.remote, false) {
            Err(kr) => reply_begin(rep, &h, kr),
            Ok(kpid) => {
                let hp = crate::cs_ffi::proc_host_pid(kpid);
                if hp <= 0 {
                    reply_begin(rep, &h, KERN_FAILURE)
                } else {
                    let mut th = [0u32; 1024];
                    let mut cnt = 0usize;
                    let mut pb = [0u8; 24];
                    let mut tp = [0u8; 48];
                    copiar_cstr(&mut tp, &[b"/proc/", fmt_u64_dec(hp as u64, &mut pb), b"/task"]);
                    for_each_numeric_dir(tp.as_ptr().cast(), |raw_tid| {
                        if cnt >= 1024 {
                            return;
                        }
                        let mut tb = [0u8; 24];
                        let mut sp = [0u8; 96];
                        copiar_cstr(&mut sp, &[cstr_bytes(&tp), b"/", fmt_u64_dec(raw_tid as u64, &mut tb), b"/stat"]);
                        if let Some((st, _, _)) = stat_fields_path(sp.as_ptr().cast()) {
                            if st != b'Z' && st != b'X' {
                                let it = crate::cs_ffi::proc_inner_tid_of(hp, raw_tid);
                                if it > 0 {
                                    // SAFETY: crea kobject `KO_THREAD`.
                                    th[cnt] = unsafe { kobj_make(KO_THREAD, it) };
                                    cnt += 1;
                                }
                            }
                        }
                    });
                    if cnt == 0 {
                        reply_begin(rep, &h, KERN_FAILURE)
                    } else {
                        reply_ool(rep, &h, Some(&th[..cnt]), None, cnt as u32, None)
                    }
                }
            }
        },
        3240 => {
            let n0 = reply_begin(rep, &h, KERN_SUCCESS);
            rep[n0..n0 + 8].copy_from_slice(&0u64.to_le_bytes());
            n0 + 8
        }
        3217 => {
            if req.len() < 44 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let nm = u32::from_le_bytes(req[32..36].try_into().unwrap());
                let fl = u32::from_le_bytes(req[36..40].try_into().unwrap());
                let mut cnt = u32::from_le_bytes(req[40..44].try_into().unwrap()).min(17);
                let mut out = [0u32; 17];
                // SAFETY: consulta atributos del puerto.
                let kr = unsafe { port_get_attributes(nm, fl as c_int, out.as_mut_ptr(), &mut cnt) };
                let mut n0 = reply_begin(rep, &h, kr);
                if kr == 0 {
                    rep[n0..n0 + 4].copy_from_slice(&cnt.to_le_bytes());
                    n0 += 4;
                    for &w in &out[..(cnt as usize).min(17)] {
                        rep[n0..n0 + 4].copy_from_slice(&w.to_le_bytes());
                        n0 += 4;
                    }
                }
                n0
            }
        }
        3218 => {
            if req.len() < 44 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let nm = u32::from_le_bytes(req[32..36].try_into().unwrap());
                let fl = u32::from_le_bytes(req[36..40].try_into().unwrap());
                let cnt = u32::from_le_bytes(req[40..44].try_into().unwrap()).min(17);
                let mut inp = [0u32; 17];
                if 44 + (cnt as usize) * 4 <= req.len() {
                    for i in 0..cnt as usize {
                        inp[i] = u32::from_le_bytes(req[44 + i * 4..48 + i * 4].try_into().unwrap());
                    }
                }
                // SAFETY: actualiza atributos del puerto.
                reply_begin(rep, &h, unsafe { port_set_attributes(nm, fl as c_int, inp.as_ptr(), cnt) })
            }
        }
        3228 => {
            if req.len() < 36 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let nm = u32::from_le_bytes(req[32..36].try_into().unwrap());
                // SAFETY: comprueba existencia y lee contexto del puerto.
                let kr = if unsafe { port_exists(nm) != 0 } { KERN_SUCCESS } else { KERN_INVALID_NAME };
                let n0 = reply_begin(rep, &h, kr);
                let ctx = unsafe { port_get_context(nm) };
                rep[n0..n0 + 8].copy_from_slice(&ctx.to_le_bytes());
                n0 + 8
            }
        }
        3233 => {
            if req.len() < 48 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let nm = u32::from_le_bytes(req[32..36].try_into().unwrap());
                let g = u64::from_le_bytes(req[36..44].try_into().unwrap());
                let strict = u32::from_le_bytes(req[44..48].try_into().unwrap());
                // SAFETY: establece guarda del puerto.
                reply_begin(rep, &h, unsafe { port_guard(nm, g, strict as c_int) })
            }
        }
        3234 => {
            if req.len() < 44 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let nm = u32::from_le_bytes(req[32..36].try_into().unwrap());
                let g = u64::from_le_bytes(req[36..44].try_into().unwrap());
                // SAFETY: retira guarda del puerto.
                reply_begin(rep, &h, unsafe { port_unguard(nm, g) })
            }
        }
        3207 => {
            if req.len() < 40 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let nm = u32::from_le_bytes(req[32..36].try_into().unwrap());
                let right = u32::from_le_bytes(req[36..40].try_into().unwrap());
                let mut refs = 0u32;
                // SAFETY: lee referencias del derecho pedido.
                let kr = unsafe { port_get_refs(nm, right, &mut refs) };
                let n0 = reply_begin(rep, &h, kr);
                rep[n0..n0 + 4].copy_from_slice(&refs.to_le_bytes());
                n0 + 4
            }
        }
        3237 => {
            if req.len() < 52 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let nm = u32::from_le_bytes(req[32..36].try_into().unwrap());
                let g = u64::from_le_bytes(req[36..44].try_into().unwrap());
                let fl = u64::from_le_bytes(req[44..52].try_into().unwrap());
                // SAFETY: establece guarda con banderas.
                reply_begin(rep, &h, unsafe { port_guard(nm, g, (fl & 1) as c_int) })
            }
        }
        3238 => {
            if req.len() < 52 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let nm = u32::from_le_bytes(req[32..36].try_into().unwrap());
                let o = u64::from_le_bytes(req[36..44].try_into().unwrap());
                let nw = u64::from_le_bytes(req[44..52].try_into().unwrap());
                // SAFETY: intercambia guarda del puerto.
                reply_begin(rep, &h, unsafe { port_swap_guard(nm, o, nw) })
            }
        }
        3215 => {
            if req.len() < 40 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let nm = u32::from_le_bytes(req[32..36].try_into().unwrap());
                let how = u32::from_le_bytes(req[36..40].try_into().unwrap());
                // SAFETY: consulta dueño del puerto.
                let rp = unsafe { port_rpid(nm) };
                if rp < 0 {
                    reply_begin(rep, &h, KERN_INVALID_NAME)
                } else {
                    match extract_right_disp(how, rp == pid_actual()) {
                        Ok(disp) => reply_port(rep, &h, nm, disp),
                        Err(kr) => reply_begin(rep, &h, kr),
                    }
                }
            }
        }
        3229 => {
            if req.len() < 44 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let nm = u32::from_le_bytes(req[32..36].try_into().unwrap());
                let ctx = u64::from_le_bytes(req[36..44].try_into().unwrap());
                // SAFETY: actualiza contexto del puerto.
                reply_begin(rep, &h, unsafe { port_set_context(nm, ctx) })
            }
        }
        4811 => mig_mach_vm_map(&h, req, rep),
        4815 => mig_mach_vm_region_recurse(&h, req, rep),
        4816 => mig_mach_vm_region(&h, req, rep),
        4817 => mig_make_memory_entry(&h, req, rep),
        4820 => mig_mach_vm_page_range_query(&h, req, rep),
        4821 => mig_mach_vm_remap(&h, req, rep, true),
        4813 => mig_mach_vm_remap(&h, req, rep, false),
        4807 => {
            if req.len() < 56 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let src = u64::from_le_bytes(req[32..40].try_into().unwrap());
                let size = u64::from_le_bytes(req[40..48].try_into().unwrap());
                let dst = u64::from_le_bytes(req[48..56].try_into().unwrap());
                match pid_de_tarea(h.remote, false) {
                    Ok(pid) => reply_begin(rep, &h, vm_copy_guest(pid, pid, src, dst, size)),
                    Err(kr) => reply_begin(rep, &h, kr),
                }
            }
        }
        4808 => {
            if req.len() < 56 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let src = u64::from_le_bytes(req[32..40].try_into().unwrap());
                let size = u64::from_le_bytes(req[40..48].try_into().unwrap());
                let dst = u64::from_le_bytes(req[48..56].try_into().unwrap());
                match pid_de_tarea(h.remote, false) {
                    Err(kr) => reply_begin(rep, &h, kr),
                    Ok(pid) => {
                        let kr = vm_copy_guest(pid, pid_actual(), src, dst, size);
                        let mut n0 = reply_begin(rep, &h, kr);
                        if kr == KERN_SUCCESS {
                            rep[n0..n0 + 8].copy_from_slice(&size.to_le_bytes());
                            n0 += 8;
                        }
                        n0
                    }
                }
            }
        }
        4804 => {
            if req.len() < 48 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let src = u64::from_le_bytes(req[32..40].try_into().unwrap());
                let size = u64::from_le_bytes(req[40..48].try_into().unwrap());
                match pid_de_tarea(h.remote, false) {
                    Err(kr) => reply_begin(rep, &h, kr),
                    Ok(pid) => {
                if size > (1u64 << 30) {
                    reply_begin(rep, &h, KERN_INVALID_ARG)
                } else {
                    let map_len = ((size as usize) + 4095) & !4095;
                    let mm = if size > 0 {
                        // SAFETY: proyección anónima privada para OOL de `mach_vm_read`.
                        unsafe {
                            mmap(ptr::null_mut(), map_len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0)
                        }
                    } else {
                        ptr::null_mut()
                    };
                    if size > 0 && mm == MAP_FAILED {
                        reply_begin(rep, &h, KERN_RES_SHORTAGE)
                    } else if size > 0 {
                        let trozo = unsafe { slice::from_raw_parts_mut(mm, size as usize) };
                        let kr = vm_leer(pid, src, trozo);
                        if kr != KERN_SUCCESS {
                            // SAFETY: libera `mm` en error de lectura.
                            unsafe { munmap(mm.cast(), map_len) };
                            reply_begin(rep, &h, kr)
                        } else {
                            let ool_rep = mach_mig::ool(h.id, mm as usize as u64, size as u32, size as u32, 0, 0, 0);
                            let len = ool_rep.len as usize;
                            rep[..len].copy_from_slice(&ool_rep.bytes[..len]);
                            len
                        }
                    } else {
                        let ool_rep = mach_mig::ool(h.id, mm as usize as u64, size as u32, size as u32, 0, 0, 0);
                        let len = ool_rep.len as usize;
                        rep[..len].copy_from_slice(&ool_rep.bytes[..len]);
                        len
                    }
                }
                    }
                }
            }
        }
        200 => mig_host_info(&h, req, rep),
        201 => mig_host_kernel_version(&h, rep),
        213 => reply_port(rep, &h, pset_name(), 17),
        227 => mig_mach_memory_info(&h, rep),
        407 => {
            // `host_processors`: devuelve un puerto determinista `0x2403 + idx * 0x100` por cada CPU.
            // SAFETY: `sysconf` válido.
            let ncpu = unsafe { sysconf(SC_NPROCESSORS_ONLN) }.clamp(1, 64) as usize;
            let mut procs = [0u32; 64];
            for (idx, slot) in procs.iter_mut().take(ncpu).enumerate() {
                *slot = 0x2403u32.wrapping_add((idx as u32).wrapping_mul(0x100));
            }
            reply_ool(rep, &h, Some(&procs[..ncpu]), None, ncpu as u32, None)
        }
        216 => mig_host_statistics(&h, req, rep, false),
        219 => mig_host_statistics(&h, req, rep, true),
        204 => mig_host_processor_info(&h, req, rep),
        419 => {
            let ps = [pset_name()];
            reply_ool(rep, &h, Some(&ps), None, 1, None)
        }
        420 => reply_port(rep, &h, pset_name(), 17),
        3002 => mig_processor_info(&h, req, rep),
        4000 => mig_processor_set_statistics(&h, req, rep),
        4009 => mig_processor_set_info(&h, req, rep),
        4005 | 4010 => mig_processor_set_tasks(&h, rep),
        206 => mig_host_get_clock_service(&h, req, rep),
        222 | 205 => {
            // SAFETY: asigna un puerto ficticio único.
            reply_port(rep, &h, unsafe { alloc_port() }, 17)
        }
        1000 => mig_clock_get_time(&h, rep),
        3418 => {
            if req.len() < 40 {
                reply_begin(rep, &h, KERN_INVALID_ARG)
            } else {
                let policy = i32::from_le_bytes(req[32..36].try_into().unwrap());
                let value = i32::from_le_bytes(req[36..40].try_into().unwrap());
                // SAFETY: lectura de `trace_all`.
                if unsafe { trace_all != 0 } {
                    // SAFETY: formato literal.
                    unsafe { logf_(c"    semaphore_create(política=%d, valor=%d)\n".as_ptr(), policy, value) };
                }
                // SAFETY: crea semáforo Mach.
                reply_port(rep, &h, unsafe { sem_create(value) }, 17)
            }
        }
        3404 => mig_mach_ports_lookup(&h, rep),
        3403 => {
            let cnt = if req.len() >= 28 {
                u32::from_le_bytes(req[24..28].try_into().unwrap()).min(3)
            } else {
                0
            };
            let mut ports = [0u32; 3];
            for i in 0..cnt as usize {
                if 28 + i * 12 + 4 <= req.len() {
                    ports[i] = u32::from_le_bytes(req[28 + i * 12..32 + i * 12].try_into().unwrap());
                }
            }
            // SAFETY: registra puertos heredados por la tarea.
            unsafe { registered_ports_set(ports.as_ptr(), cnt as c_int) };
            if trace_mig {
                // SAFETY: formato literal.
                unsafe { logf_(c"    mach_ports_register: 0x%x 0x%x 0x%x\n".as_ptr(), ports[0], ports[1], ports[2]) };
            }
            reply_begin(rep, &h, KERN_SUCCESS)
        }
        3409 => {
            let which = if req.len() >= 36 {
                i32::from_le_bytes(req[32..36].try_into().unwrap())
            } else {
                0
            };
            // SAFETY: lectura de `trace_all`.
            if unsafe { trace_all != 0 } {
                // SAFETY: formato literal.
                unsafe { logf_(c"    task_get_special_port(%d)\n".as_ptr(), which) };
            }
            // SAFETY: obtiene puerto especial de la tarea.
            reply_port(rep, &h, unsafe { special_port_get(which) }, 17)
        }
        3410 => {
            if req.len() >= 52 {
                let name = u32::from_le_bytes(req[28..32].try_into().unwrap());
                let which = u32::from_le_bytes(req[48..52].try_into().unwrap());
                // SAFETY: fija puerto especial de la tarea.
                unsafe { special_port_set(which as c_int, name) };
                // SAFETY: lectura de `trace_all`.
                if unsafe { trace_all != 0 } {
                    // SAFETY: formato literal.
                    unsafe { logf_(c"    task_set_special_port(%u) = 0x%x\n".as_ptr(), which, name) };
                }
            }
            reply_begin(rep, &h, KERN_SUCCESS)
        }
        3405 => mig_task_info(&h, req, rep),
        415 => mig_host_get_exception_ports(&h, rep),
        _ => {
            if h.id >= 2800 && h.id < 2900 {
                let mut handled = false;
                let r2 = iokit_ffi::mig_iokit(&h, req, rep, &mut handled);
                if handled {
                    r2
                } else {
                    reply_begin(rep, &h, 0xe000_02f0u32 as i32)
                }
            } else {
                // SAFETY: formato literal.
                unsafe {
                    logf_(
                        c"    mach_msg2: opciones=0x%lx %s id=%d destino=0x%x local=0x%x (%u bytes, bits=0x%x) sin implementar -> MIG_BAD_ID\n".as_ptr(),
                        options as c_ulong,
                        if kobject { c"kobject".as_ptr() } else { c"puerto".as_ptr() },
                        h.id,
                        h.remote,
                        h.local,
                        ssize,
                        h.bits,
                    );
                }
                hexdump(&req[..req.len().min(128)]);
                reply_begin(rep, &h, MIG_BAD_ID)
            }
        }
    };

    // MIG: una respuesta simple con error es siempre `mig_reply_error_t` (36 bytes).
    if n > 36 {
        let bits = u32::from_le_bytes(rep[0..4].try_into().unwrap());
        let rc = i32::from_le_bytes(rep[32..36].try_into().unwrap());
        if (bits & 0x8000_0000) == 0 && rc != 0 {
            n = 36;
        }
    }
    if trace_mig {
        let kr = if n >= 36 { i32::from_le_bytes(rep[32..36].try_into().unwrap()) } else { -1 };
        // SAFETY: formato literal.
        unsafe { logf_(c"    MIG_REPLY <%d> id=%d kr=%d bytes=%zu\n".as_ptr(), pid_actual(), h.id, kr, n) };
    }
    reply_end(rep, n);
    if trace_mig {
        // SAFETY: formato literal.
        unsafe { logf_(c"    mach_msg2: id=%d -> respuesta id=%d (%zu bytes)\n".as_ptr(), h.id, h.id + 100, n) };
    }

    if (options & 2) == 0 {
        return MACH_MSG_SUCCESS;
    }
    rep[n..n + 4].fill(0);
    rep[n + 4..n + 8].copy_from_slice(&8u32.to_le_bytes());
    if kobject && rcvsize < 16 {
        rcvsize = (n + 8) as u32;
    }
    if n + 8 > rcvsize as usize {
        // SAFETY: formato literal.
        unsafe {
            logf_(
                c"    mach_msg2: la respuesta (%zu+8) no cabe en rcv_size=%u (id=%d destino=0x%x)\n".as_ptr(),
                n,
                rcvsize,
                h.id,
                h.remote,
            );
        }
        return MACH_RCV_TOO_LARGE;
    }
    if escribir_invitado(rbuf, &rep[..n + 8]).is_err() {
        return MACH_RCV_INVALID_DATA;
    }
    let bits = u32::from_le_bytes(rep[0..4].try_into().unwrap());
    if (bits & 0x8000_0000) != 0 {
        let mut descs = [Desc::default(); 16];
        let mut nd = 0usize;
        let _ = mensaje::descriptores(&rep[..n], |d| {
            if nd < 16 {
                descs[nd] = d;
                nd += 1;
            }
        });
        for d in &descs[..nd] {
            if (d.clase == Clase::Puerto as u8 || d.clase == Clase::PuertoConGuarda as u8)
                && d.disp == 17
                && d.nombre != 0
            {
                // SAFETY: contabiliza el derecho de envío recibido por este proceso para `NO_SENDERS`.
                unsafe { port_send_got(d.nombre) };
            }
        }
    }
    MACH_MSG_SUCCESS
}

/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_iokit_user_client_trap(c: *mut Ctx) -> c_long {
    let mut p = [0u64; 6];
    // SAFETY: `c` válido; lectura de argumentos 0..7 de la trampa 100.
    let (port, idx) = unsafe {
        for (i, slot) in p.iter_mut().enumerate() {
            *slot = ctx_arg(c, 2 + i as c_int);
        }
        ((*c).a[0] as u32, (*c).a[1] as u32)
    };
    iokit_ffi::io_user_client_trap(port, idx, &p)
}

/// Trampa Mach 59 (`swtch_pri`): cede el quantum al planificador de Linux y devuelve `FALSE` (0).
///
/// # Safety
/// `c` es un puntero válido a `struct ctx`.
unsafe extern "C" fn t_swtch_pri(_c: *mut Ctx) -> c_long {
    // SAFETY: `sched_yield` no tiene argumentos ni precondiciones.
    unsafe { syscall(SYS_SCHED_YIELD) };
    0
}

/// Registra las trampas Mach `mach_msg2` (47), `swtch_pri` (59) e `iokit_user_client_trap` (100).
#[no_mangle]
pub extern "C" fn emu_mach_init() {
    // SAFETY: registro de manejadores Mach en la tabla estática de `tahoe_run`.
    unsafe {
        reg_mach(47, mach_msg2);
        reg_mach(59, t_swtch_pri);
        reg_mach(100, t_iokit_user_client_trap);
    }
}
