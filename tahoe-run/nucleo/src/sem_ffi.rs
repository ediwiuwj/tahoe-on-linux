//! Frontera FFI de semáforos Mach, `__semwait_signal` y semáforos POSIX con nombre.
//!
//! Reemplaza por completo `emu_sem.c`: exporta `sem_create`, `machsem_destroy` y
//! `emu_sem_init`. Usa la máquina de estados pura de `mach_semaforo.rs` y las esperas
//! basadas en futex de `candado.rs` (resistentes a `fork` directo y con `CLOCK_MONOTONIC`).
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::{CStr, c_char, c_int, c_long, c_uint, c_void};
use core::sync::atomic::AtomicU32;
use core::{mem, ptr};

use super::candado::{ETIMEDOUT, avisar, esperar, reloj, soltar, sumar_ns, tomar};
use super::mach_semaforo::{
    BAD_ARG, Estado, LINUX_O_CREAT, OK, TIMED_OUT, WAIT, formatear_nombre_psem, psem_open_flags,
    relative_ns,
};
use super::runtime_ffi::{
    Cerrojo, Ctx, D_EFAULT, D_EINTR, D_EINVAL, D_EMFILE, D_ETIMEDOUT, __errno_location, alloc_port,
    ctx_arg, err_darwin, reg_bsd, reg_mach, safe_string,
};

const CLOCK_REALTIME: c_int = 0;
const CLOCK_MONOTONIC: c_int = 1;
const EINTR_LINUX: c_int = 4;
const PSEM_MAX: usize = 256;

#[repr(C)]
struct Sem {
    name: u32,
    state: Estado,
    lk: AtomicU32,
    cv: AtomicU32,
    next: *mut Sem,
}

/// Puntero a la cabeza de la lista enlazada de semáforos Mach activos.
struct ListaSem(*mut Sem);
// SAFETY: todo acceso a `ListaSem` está serializado por `TABLE_LOCK`; los nodos nunca se liberan
// mientras pueda existir un hilo en `wait_sem` (misma política deliberada que `emu_sem.c`).
unsafe impl Send for ListaSem {}

static TABLE_LOCK: Cerrojo<ListaSem> = Cerrojo::nuevo(ListaSem(ptr::null_mut()));

/// Tabla de semáforos POSIX con nombre (`sem_t*` de glibc); Darwin recibe `índice + 1`.
struct TablaPsem([*mut c_void; PSEM_MAX]);
// SAFETY: todo acceso a `TablaPsem` está serializado por `PSEM_LOCK`.
unsafe impl Send for TablaPsem {}

static PSEM_LOCK: Cerrojo<TablaPsem> = Cerrojo::nuevo(TablaPsem([ptr::null_mut(); PSEM_MAX]));

extern "C" {
    fn calloc(nmemb: usize, size: usize) -> *mut c_void;
    fn sem_open(name: *const c_char, oflag: c_int, ...) -> *mut c_void;
    fn sem_close(sem: *mut c_void) -> c_int;
    fn sem_unlink(name: *const c_char) -> c_int;
    fn sem_wait(sem: *mut c_void) -> c_int;
    fn sem_trywait(sem: *mut c_void) -> c_int;
    fn sem_post(sem: *mut c_void) -> c_int;
}

/// Crea un semáforo Mach con contador inicial `value` y devuelve su nombre de puerto (o 0 si falla).
// SAFETY: símbolo único que coincide con `uint32_t sem_create(int)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn sem_create(value: c_int) -> u32 {
    if value < 0 {
        return 0;
    }
    // SAFETY: reservamos un `Sem` inicializado a cero (`lk = 0`, `cv = 0`, `next = null`).
    let s = unsafe { calloc(1, mem::size_of::<Sem>()) }.cast::<Sem>();
    if s.is_null() {
        return 0;
    }
    // SAFETY: `alloc_port` asigna un identificador único de puerto.
    let name = unsafe { alloc_port() };
    // SAFETY: `s` es un nodo recién reservado que todavía no está publicado.
    unsafe {
        (*s).state = Estado::new(value);
        (*s).name = name;
    }
    let mut head = TABLE_LOCK.bloquear();
    // SAFETY: bajo `TABLE_LOCK`, enlazamos `s` al frente de la lista.
    unsafe {
        (*s).next = head.0;
        head.0 = s;
    }
    name
}

fn find_sem(name: u32) -> *mut Sem {
    let head = TABLE_LOCK.bloquear();
    let mut s = head.0;
    while !s.is_null() {
        // SAFETY: los nodos de `SEMS` permanecen asignados durante la vida del proceso.
        if unsafe { (*s).name } == name {
            return s;
        }
        s = unsafe { (*s).next };
    }
    ptr::null_mut()
}

/// Destruye el semáforo Mach `name` y despierta a los hilos que esperaban.
// SAFETY: símbolo único que coincide con `int machsem_destroy(uint32_t)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn machsem_destroy(name: u32) -> c_int {
    let s = {
        let mut head = TABLE_LOCK.bloquear();
        let mut prev: *mut Sem = ptr::null_mut();
        let mut cur = head.0;
        while !cur.is_null() {
            // SAFETY: recorrido bajo `TABLE_LOCK` sobre nodos válidos.
            if unsafe { (*cur).name } == name {
                let next = unsafe { (*cur).next };
                if prev.is_null() {
                    head.0 = next;
                } else {
                    unsafe { (*prev).next = next };
                }
                break;
            }
            prev = cur;
            cur = unsafe { (*cur).next };
        }
        cur
    };
    if s.is_null() {
        return BAD_ARG;
    }
    // SAFETY: `s` sigue vivo y serializamos su estado con `(*s).lk`.
    unsafe {
        let _ = tomar(&(*s).lk);
        (*s).state = (*s).state.destroy().state;
        avisar(&(*s).cv);
        soltar(&(*s).lk);
    }
    OK
}

fn signal_sem(s: *mut Sem, all: bool) -> c_int {
    // SAFETY: `s` proviene de `find_sem` y su memoria no se libera; `lk` serializa el estado.
    unsafe {
        let _ = tomar(&(*s).lk);
        let t = (*s).state.signal(all);
        (*s).state = t.state;
        if t.result == 0 {
            avisar(&(*s).cv);
        }
        soltar(&(*s).lk);
        t.result
    }
}

fn wait_sem(s: *mut Sem, rel_ns: i64) -> c_int {
    let deadline = if rel_ns >= 0 {
        Some(sumar_ns(reloj(CLOCK_MONOTONIC), rel_ns as u64))
    } else {
        None
    };
    // SAFETY: `s` proviene de `find_sem` y permanece válido durante toda la espera; `lk` protege `state`.
    unsafe {
        let _ = tomar(&(*s).lk);
        let generation = (*s).state.generation;
        let mut error = 0;
        loop {
            let t = (*s).state.poll(generation, error);
            (*s).state = t.state;
            if t.result != WAIT {
                soltar(&(*s).lk);
                return t.result;
            }
            let r = esperar(&(*s).cv, &(*s).lk, deadline.as_ref());
            error = if r == ETIMEDOUT { TIMED_OUT } else { 0 };
        }
    }
}

unsafe extern "C" fn t_signal(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador Mach.
    let s = find_sem(unsafe { (*c).a[0] } as u32);
    c_long::from(if s.is_null() { BAD_ARG } else { signal_sem(s, false) })
}

unsafe extern "C" fn t_signal_all(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador Mach.
    let s = find_sem(unsafe { (*c).a[0] } as u32);
    c_long::from(if s.is_null() { BAD_ARG } else { signal_sem(s, true) })
}

unsafe extern "C" fn t_wait(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador Mach.
    let s = find_sem(unsafe { (*c).a[0] } as u32);
    c_long::from(if s.is_null() { BAD_ARG } else { wait_sem(s, -1) })
}

unsafe extern "C" fn t_wait_signal(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador Mach.
    let (w, g) = unsafe { (find_sem((*c).a[0] as u32), find_sem((*c).a[1] as u32)) };
    if w.is_null() || g.is_null() {
        return c_long::from(BAD_ARG);
    }
    let r = signal_sem(g, false);
    c_long::from(if r != 0 { r } else { wait_sem(w, -1) })
}

unsafe extern "C" fn t_timedwait(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador Mach.
    let (nm, sec, nsec) = unsafe { ((*c).a[0] as u32, (*c).a[1] as u32, (*c).a[2] as u32) };
    let s = find_sem(nm);
    let ns = relative_ns(sec, nsec);
    c_long::from(if s.is_null() || ns < 0 { BAD_ARG } else { wait_sem(s, ns) })
}

unsafe extern "C" fn t_timedwait_signal(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador Mach.
    let (w, g, sec, nsec) = unsafe {
        (
            find_sem((*c).a[0] as u32),
            find_sem((*c).a[1] as u32),
            (*c).a[2] as u32,
            (*c).a[3] as u32,
        )
    };
    let ns = relative_ns(sec, nsec);
    if w.is_null() || g.is_null() || ns < 0 {
        return c_long::from(BAD_ARG);
    }
    let r = signal_sem(g, false);
    c_long::from(if r != 0 { r } else { wait_sem(w, ns) })
}

unsafe extern "C" fn bsd_semwait_signal(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador BSD.
    let (a0, a1, a2, a3, a4) = unsafe { ((*c).a[0], (*c).a[1], (*c).a[2], (*c).a[3], (*c).a[4]) };
    let w = find_sem(a0 as u32);
    if w.is_null() {
        return -D_EINVAL;
    }
    if a1 != 0 {
        let g = find_sem(a1 as u32);
        if !g.is_null() {
            let _ = signal_sem(g, false);
        }
    }
    let mut ns: i64 = -1;
    if a2 != 0 {
        let sec = a4 as i64;
        // SAFETY: `ctx_arg(c, 5)` lee el sexto argumento del contexto de syscall.
        let nsec = i64::from(unsafe { ctx_arg(c, 5) } as i32);
        if a3 != 0 {
            ns = sec.saturating_mul(1_000_000_000).saturating_add(nsec);
        } else {
            let now = reloj(CLOCK_REALTIME);
            ns = (sec - now.tv_sec)
                .saturating_mul(1_000_000_000)
                .saturating_add(nsec - now.tv_nsec);
            if ns < 0 {
                ns = 0;
            }
        }
    }
    let r = wait_sem(w, ns);
    if r == OK {
        0
    } else if r == TIMED_OUT {
        -D_ETIMEDOUT
    } else {
        -D_EINTR
    }
}

// ---- Semáforos POSIX con nombre ----

fn leer_psem_nombre(gname: u64, out: &mut [u8; 300]) -> Result<(), c_long> {
    let mut raw = [0u8; 256];
    // SAFETY: `safe_string` copia una cadena NUL-terminada desde memoria invitada en `raw`.
    if unsafe { safe_string(gname, raw.as_mut_ptr().cast(), raw.len()) } != 0 {
        return Err(-D_EFAULT);
    }
    // SAFETY: `safe_string` devolvió 0, por lo que `raw` contiene un NUL terminador.
    let bytes = unsafe { CStr::from_ptr(raw.as_ptr().cast()) }.to_bytes();
    let _ = formatear_nombre_psem(bytes, out);
    Ok(())
}

fn psem_get(id: u64) -> *mut c_void {
    if id < 1 || id > PSEM_MAX as u64 {
        return ptr::null_mut();
    }
    PSEM_LOCK.bloquear().0[(id - 1) as usize]
}

unsafe extern "C" fn bsd_sem_open(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador BSD.
    let (gname, df, mode, val) = unsafe { ((*c).a[0], (*c).a[1] as i32, (*c).a[2] as c_uint, (*c).a[3] as c_uint) };
    let mut nm = [0u8; 300];
    if let Err(e) = leer_psem_nombre(gname, &mut nm) {
        return e;
    }
    let lf = psem_open_flags(df);
    // SAFETY: `nm` está terminado en NUL; pasamos `(mode, val)` únicamente con `O_CREAT`.
    let s = if lf & LINUX_O_CREAT != 0 {
        unsafe { sem_open(nm.as_ptr().cast(), lf, mode, val) }
    } else {
        unsafe { sem_open(nm.as_ptr().cast(), lf) }
    };
    // En glibc `SEM_FAILED` es `(sem_t*)0` (`NULL`).
    if s.is_null() {
        return err_darwin();
    }
    let id = {
        let mut tab = PSEM_LOCK.bloquear();
        let mut asignado: c_long = -D_EMFILE;
        for (i, slot) in tab.0.iter_mut().enumerate() {
            if slot.is_null() {
                *slot = s;
                asignado = (i + 1) as c_long;
                break;
            }
        }
        asignado
    };
    if id < 0 {
        // SAFETY: `s` fue abierto por `sem_open` y no se insertó en la tabla.
        unsafe { sem_close(s) };
    }
    id
}

unsafe extern "C" fn bsd_sem_close(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador BSD.
    let id = unsafe { (*c).a[0] };
    let s = {
        let mut tab = PSEM_LOCK.bloquear();
        if id >= 1 && id <= PSEM_MAX as u64 {
            let slot = &mut tab.0[(id - 1) as usize];
            let prev = *slot;
            *slot = ptr::null_mut();
            prev
        } else {
            ptr::null_mut()
        }
    };
    if s.is_null() {
        return -D_EINVAL;
    }
    // SAFETY: `s` fue retirado de la tabla y pertenecía a este proceso.
    unsafe { sem_close(s) };
    0
}

unsafe extern "C" fn bsd_sem_unlink(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador BSD.
    let gname = unsafe { (*c).a[0] };
    let mut nm = [0u8; 300];
    if let Err(e) = leer_psem_nombre(gname, &mut nm) {
        return e;
    }
    // SAFETY: `nm` está terminado en NUL.
    if unsafe { sem_unlink(nm.as_ptr().cast()) } == 0 {
        0
    } else {
        err_darwin()
    }
}

unsafe extern "C" fn bsd_sem_wait(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador BSD.
    let s = psem_get(unsafe { (*c).a[0] });
    if s.is_null() {
        return -D_EINVAL;
    }
    // SAFETY: `s` es un `sem_t*` válido devuelto por `sem_open`.
    if unsafe { sem_wait(s) } != 0 {
        // SAFETY: lectura del errno del hilo actual.
        if unsafe { *__errno_location() } != EINTR_LINUX {
            return err_darwin();
        }
        return -D_EINTR;
    }
    0
}

unsafe extern "C" fn bsd_sem_trywait(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador BSD.
    let s = psem_get(unsafe { (*c).a[0] });
    if s.is_null() {
        return -D_EINVAL;
    }
    // SAFETY: `s` es un `sem_t*` válido devuelto por `sem_open`.
    if unsafe { sem_trywait(s) } == 0 {
        0
    } else {
        err_darwin()
    }
}

unsafe extern "C" fn bsd_sem_post(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador BSD.
    let s = psem_get(unsafe { (*c).a[0] });
    if s.is_null() {
        return -D_EINVAL;
    }
    // SAFETY: `s` es un `sem_t*` válido devuelto por `sem_open`.
    if unsafe { sem_post(s) } == 0 {
        0
    } else {
        err_darwin()
    }
}

/// Registra las 6 trampas Mach de semáforos y las 8 syscalls BSD asociadas.
// SAFETY: símbolo único que coincide con `void emu_sem_init(void)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn emu_sem_init() {
    // SAFETY: registro de manejadores `EmuFn` durante la inicialización.
    unsafe {
        reg_mach(33, t_signal);
        reg_mach(34, t_signal_all);
        reg_mach(36, t_wait);
        reg_mach(37, t_wait_signal);
        reg_mach(38, t_timedwait);
        reg_mach(39, t_timedwait_signal);
        reg_bsd(334, bsd_semwait_signal);
        reg_bsd(423, bsd_semwait_signal);
        reg_bsd(268, bsd_sem_open);
        reg_bsd(269, bsd_sem_close);
        reg_bsd(270, bsd_sem_unlink);
        reg_bsd(271, bsd_sem_wait);
        reg_bsd(272, bsd_sem_trywait);
        reg_bsd(273, bsd_sem_post);
    }
}
