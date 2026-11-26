//! Frontera FFI de `psynch_*` (reemplazo completo de `emu_psynch.c`).
//!
//! Exporta `emu_psynch_init`, registra las 11 syscalls BSD (`psynch_mutexwait/drop`,
//! `psynch_cv*`, `psynch_rw_*`) y ejecuta las esperas con los futex de `candado.rs`
//! (sin dependencias de `pthread_mutex_t`/`pthread_cond_t`).
#![deny(unsafe_op_in_unsafe_fn)]

use core::cell::UnsafeCell;
use core::ffi::{c_char, c_int, c_long};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use super::candado::{ETIMEDOUT, avisar, esperar, reloj, soltar, sumar_ns, tomar};
use super::psynch::{PS_SLOTS, TablaPsynch, plazo_cvwait_ns};
use super::runtime_ffi::{
    Ctx, D_ENOMEM, D_ESRCH, D_ETIMEDOUT, ctx_arg, getpid, logf_, reg_bsd,
};
use super::rwlock::{Bloqueo, PTHREAD_PROCESS_SHARED, TIPO_ESCRITURA, TIPO_LECTURA, Tabla as TablaRw};

const CLOCK_MONOTONIC: c_int = 1;

struct EstadoPsynch {
    ps: TablaPsynch,
    rw: TablaRw,
    rw_visto: bool,
}

struct Protegido {
    lk: AtomicU32,
    datos: UnsafeCell<EstadoPsynch>,
}
// SAFETY: todo acceso a `datos` ocurre únicamente mientras el hilo posee `lk`.
unsafe impl Sync for Protegido {}

static ESTADO: Protegido = Protegido {
    lk: AtomicU32::new(0),
    datos: UnsafeCell::new(EstadoPsynch {
        ps: TablaPsynch::nueva(),
        rw: TablaRw::nueva(),
        rw_visto: false,
    }),
};

/// Secuencias de espera futex para cada ranura de `TablaPsynch` (evita `pthread_cond_init`).
static PS_CV: [AtomicU32; PS_SLOTS] = [const { AtomicU32::new(0) }; PS_SLOTS];

fn rw_ahora() -> u64 {
    reloj(CLOCK_MONOTONIC).tv_sec as u64
}

fn rw_aviso(que: *const c_char, addr: u64, l: u32, u: u32, s: u32, flags: u32, r: i32) {
    // SAFETY: `getpid` no tiene precondiciones y el formato coincide con los argumentos.
    unsafe {
        logf_(
            c"    psynch: <%d> %s 0x%lx L=0x%x U=0x%x S=0x%x flags=0x%x -> error %d\n".as_ptr(),
            getpid(),
            que,
            addr as core::ffi::c_ulong,
            l,
            u,
            s,
            flags,
            r,
        );
    }
}

fn rw_primera_vez(st: &mut EstadoPsynch) {
    if !st.rw_visto {
        st.rw_visto = true;
        // SAFETY: formato literal con un entero `pid`.
        unsafe {
            logf_(
                c"    psynch: <%d> primer rwlock con contención (psynch_rw_*)\n".as_ptr(),
                getpid(),
            );
        }
    }
}

struct RwEspera {
    listo: AtomicBool,
    valor: AtomicU32,
    cv: AtomicU32,
}

fn rw_despertar_local(espera: u64, valor: u32) -> bool {
    let ptr = espera as usize as *const RwEspera;
    // SAFETY: `ptr` apunta a un `RwEspera` vivo en la pila del hilo que espera; seguimos bajo `ESTADO.lk`
    // y el hilo dormido no sale del bucle ni destruye su marco hasta ver `listo == true`.
    let e = unsafe { &*ptr };
    e.valor.store(valor, Ordering::Relaxed);
    e.listo.store(true, Ordering::Release);
    avisar(&e.cv);
    true
}

unsafe extern "C" fn bsd_psynch_mutexwait(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador BSD.
    let (mutex, mgen) = unsafe { ((*c).a[0], (*c).a[1] as u32) };
    let _ = tomar(&ESTADO.lk);
    // SAFETY: poseemos `ESTADO.lk` en exclusiva.
    let idx = unsafe { (&mut *ESTADO.datos.get()).ps.mutex_entrar(mutex) };
    let Some(idx) = idx else {
        soltar(&ESTADO.lk);
        return -D_ENOMEM;
    };
    loop {
        // SAFETY: seguimos poseyendo `ESTADO.lk`.
        if unsafe { (&*ESTADO.datos.get()).ps.mutex_listo(idx) } {
            break;
        }
        let _ = esperar(&PS_CV[idx], &ESTADO.lk, None);
    }
    // SAFETY: poseemos `ESTADO.lk`.
    unsafe { (&mut *ESTADO.datos.get()).ps.mutex_salir(idx) };
    soltar(&ESTADO.lk);
    c_long::from(mgen)
}

unsafe extern "C" fn bsd_psynch_mutexdrop(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador BSD.
    let mutex = unsafe { (*c).a[0] };
    let _ = tomar(&ESTADO.lk);
    // SAFETY: poseemos `ESTADO.lk`.
    if let Some(idx) = unsafe { (&mut *ESTADO.datos.get()).ps.mutex_grant(mutex) } {
        avisar(&PS_CV[idx]);
    }
    soltar(&ESTADO.lk);
    0
}

unsafe extern "C" fn bsd_psynch_cvwait(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador BSD; argumentos 6 y 7 vienen por `ctx_arg`.
    let (cv, mutex, sec, nsec) = unsafe {
        (
            (*c).a[0],
            (*c).a[3],
            ctx_arg(c, 6) as i64,
            ctx_arg(c, 7) as u32,
        )
    };
    let plazo_ns = plazo_cvwait_ns(sec, nsec);
    let deadline = if plazo_ns != 0 {
        Some(sumar_ns(reloj(CLOCK_MONOTONIC), plazo_ns))
    } else {
        None
    };

    let _ = tomar(&ESTADO.lk);
    if mutex != 0 {
        // SAFETY: poseemos `ESTADO.lk`.
        if let Some(midx) = unsafe { (&mut *ESTADO.datos.get()).ps.mutex_grant(mutex) } {
            avisar(&PS_CV[midx]);
        }
    }
    // SAFETY: poseemos `ESTADO.lk`.
    let entrada = unsafe { (&mut *ESTADO.datos.get()).ps.cv_entrar(cv) };
    let Some((idx, gen0)) = entrada else {
        soltar(&ESTADO.lk);
        return -D_ENOMEM;
    };
    let mut timed_out = false;
    loop {
        // SAFETY: poseemos `ESTADO.lk`.
        if unsafe { (&*ESTADO.datos.get()).ps.cv_listo(idx, gen0) } {
            break;
        }
        let r = esperar(&PS_CV[idx], &ESTADO.lk, deadline.as_ref());
        if r == ETIMEDOUT {
            timed_out = true;
            break;
        }
    }
    // SAFETY: poseemos `ESTADO.lk`.
    unsafe { (&mut *ESTADO.datos.get()).ps.cv_salir(idx, timed_out) };
    soltar(&ESTADO.lk);
    if timed_out { -D_ETIMEDOUT } else { 0 }
}

unsafe extern "C" fn bsd_psynch_cvsignal(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador BSD.
    let cv = unsafe { (*c).a[0] };
    let _ = tomar(&ESTADO.lk);
    // SAFETY: poseemos `ESTADO.lk`.
    if let Some(idx) = unsafe { (&mut *ESTADO.datos.get()).ps.cv_signal(cv) } {
        avisar(&PS_CV[idx]);
    }
    soltar(&ESTADO.lk);
    0
}

unsafe extern "C" fn bsd_psynch_cvbroad(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador BSD.
    let cv = unsafe { (*c).a[0] };
    let _ = tomar(&ESTADO.lk);
    // SAFETY: poseemos `ESTADO.lk`.
    if let Some(idx) = unsafe { (&mut *ESTADO.datos.get()).ps.cv_broad(cv) } {
        avisar(&PS_CV[idx]);
    }
    soltar(&ESTADO.lk);
    0
}

unsafe fn rw_lock_comun(c: *mut Ctx, tipo: u32) -> c_long {
    // SAFETY: `c` proviene del despachador BSD.
    let (addr, l, u, s, flags) = unsafe {
        (
            (*c).a[0],
            (*c).a[1] as u32,
            (*c).a[2] as u32,
            (*c).a[3] as u32,
            (*c).a[4] as u32,
        )
    };
    if flags & PTHREAD_PROCESS_SHARED != 0 {
        rw_aviso(
            c"rwlock compartido entre procesos (se trata como privado)".as_ptr(),
            addr,
            l,
            u,
            s,
            flags,
            0,
        );
    }
    let e = RwEspera {
        listo: AtomicBool::new(false),
        valor: AtomicU32::new(0),
        cv: AtomicU32::new(0),
    };
    let mut despertar = rw_despertar_local;
    let _ = tomar(&ESTADO.lk);
    // SAFETY: poseemos `ESTADO.lk` en exclusiva durante `rw.lock`.
    let res = unsafe {
        let st = &mut *ESTADO.datos.get();
        rw_primera_vez(st);
        st.rw.lock(
            tipo,
            addr,
            l,
            u,
            s,
            flags,
            (&e as *const RwEspera) as usize as u64,
            rw_ahora(),
            &mut despertar,
        )
    };
    let (err, valor) = match res {
        Ok(Bloqueo::Concedido(v)) => (0, v),
        Ok(Bloqueo::Espera(ranura)) => {
            while !e.listo.load(Ordering::Acquire) {
                let _ = esperar(&e.cv, &ESTADO.lk, None);
            }
            let v = e.valor.load(Ordering::Relaxed);
            // SAFETY: poseemos `ESTADO.lk`; soltamos la referencia de la cola.
            unsafe { (&mut *ESTADO.datos.get()).rw.wqrelease(ranura, rw_ahora()) };
            (0, v)
        }
        Err(code) => (code, 0),
    };
    soltar(&ESTADO.lk);
    if err != 0 {
        let nombre = if tipo == TIPO_LECTURA {
            c"rw_rdlock".as_ptr()
        } else {
            c"rw_wrlock".as_ptr()
        };
        rw_aviso(nombre, addr, l, u, s, flags, err);
        return -c_long::from(err);
    }
    c_long::from(valor)
}

unsafe extern "C" fn bsd_psynch_rw_rdlock(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador BSD.
    unsafe { rw_lock_comun(c, TIPO_LECTURA) }
}

unsafe extern "C" fn bsd_psynch_rw_wrlock(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador BSD.
    unsafe { rw_lock_comun(c, TIPO_ESCRITURA) }
}

unsafe extern "C" fn bsd_psynch_rw_unlock(c: *mut Ctx) -> c_long {
    // SAFETY: `c` proviene del despachador BSD.
    let (addr, l, u, s, flags) = unsafe {
        (
            (*c).a[0],
            (*c).a[1] as u32,
            (*c).a[2] as u32,
            (*c).a[3] as u32,
            (*c).a[4] as u32,
        )
    };
    let mut despertar = rw_despertar_local;
    let _ = tomar(&ESTADO.lk);
    // SAFETY: poseemos `ESTADO.lk` en exclusiva durante `rw.unlock`.
    let res = unsafe {
        let st = &mut *ESTADO.datos.get();
        rw_primera_vez(st);
        st.rw.unlock(addr, l, u, s, flags, rw_ahora(), &mut despertar)
    };
    soltar(&ESTADO.lk);
    match res {
        Ok(v) => c_long::from(v),
        Err(err) => {
            rw_aviso(c"rw_unlock".as_ptr(), addr, l, u, s, flags, err);
            -c_long::from(err)
        }
    }
}

unsafe extern "C" fn bsd_psynch_esrch(_c: *mut Ctx) -> c_long {
    -D_ESRCH
}

unsafe extern "C" fn bsd_psynch_ret0(_c: *mut Ctx) -> c_long {
    0
}

/// Registra las 11 syscalls BSD de `psynch_*`.
// SAFETY: símbolo único que coincide con `void emu_psynch_init(void)` en `tahoe.h`.
#[unsafe(no_mangle)]
pub extern "C" fn emu_psynch_init() {
    // SAFETY: registro de manejadores `EmuFn` durante la inicialización.
    unsafe {
        reg_bsd(301, bsd_psynch_mutexwait);
        reg_bsd(302, bsd_psynch_mutexdrop);
        reg_bsd(303, bsd_psynch_cvbroad);
        reg_bsd(304, bsd_psynch_cvsignal);
        reg_bsd(305, bsd_psynch_cvwait);
        reg_bsd(312, bsd_psynch_ret0);
        reg_bsd(297, bsd_psynch_esrch);
        reg_bsd(298, bsd_psynch_esrch);
        reg_bsd(306, bsd_psynch_rw_rdlock);
        reg_bsd(307, bsd_psynch_rw_wrlock);
        reg_bsd(308, bsd_psynch_rw_unlock);
    }
}
