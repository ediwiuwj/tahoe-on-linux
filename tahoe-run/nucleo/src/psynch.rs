//! Tabla de estado puro para `psynch_mutex*` y `psynch_cv*` de libpthread.
//!
//! Conserva la misma semántica de handoff por dirección que `emu_psynch.c`: las entregas
//! (`grants`) que llegan antes de una espera se conservan para no perder despertares, mientras
//! que las señales de variable de condición (`signals`) sin nadie esperando no se acumulan.
//! La espera real sobre futex y el despacho de `psynch_rw_*` (vía `rwlock.rs`) viven en `psynch_ffi.rs`.
#![forbid(unsafe_code)]

pub const PS_SLOTS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PsObj {
    pub addr: u64,
    pub waiters: i32,
    pub grants: i32,
    pub gen: u64,
    pub signals: i32,
}

const PS_OBJ0: PsObj = PsObj {
    addr: 0,
    waiters: 0,
    grants: 0,
    gen: 0,
    signals: 0,
};

pub struct TablaPsynch {
    objs: [PsObj; PS_SLOTS],
}

impl TablaPsynch {
    pub const fn nueva() -> Self {
        Self {
            objs: [PS_OBJ0; PS_SLOTS],
        }
    }

    /// Busca o asigna una ranura para `addr` mediante hash lineal idéntico a `ps_get`.
    pub fn obtener(&mut self, addr: u64) -> Option<usize> {
        let h = ((addr >> 3).wrapping_mul(2_654_435_761) as u32 as usize) % PS_SLOTS;
        for i in 0..PS_SLOTS {
            let idx = (h + i) % PS_SLOTS;
            if self.objs[idx].addr == addr {
                return Some(idx);
            }
            if self.objs[idx].addr == 0 {
                self.objs[idx].addr = addr;
                return Some(idx);
            }
        }
        None
    }

    pub fn mutex_grant(&mut self, mutex: u64) -> Option<usize> {
        let idx = self.obtener(mutex)?;
        self.objs[idx].grants += 1;
        Some(idx)
    }

    pub fn mutex_entrar(&mut self, mutex: u64) -> Option<usize> {
        let idx = self.obtener(mutex)?;
        self.objs[idx].waiters += 1;
        Some(idx)
    }

    pub fn mutex_listo(&self, idx: usize) -> bool {
        self.objs[idx].grants > 0
    }

    pub fn mutex_salir(&mut self, idx: usize) {
        self.objs[idx].grants -= 1;
        self.objs[idx].waiters -= 1;
    }

    pub fn cv_entrar(&mut self, cv: u64) -> Option<(usize, u64)> {
        let idx = self.obtener(cv)?;
        self.objs[idx].waiters += 1;
        Some((idx, self.objs[idx].gen))
    }

    pub fn cv_listo(&self, idx: usize, gen0: u64) -> bool {
        self.objs[idx].signals > 0 || self.objs[idx].gen != gen0
    }

    pub fn cv_salir(&mut self, idx: usize, timed_out: bool) {
        let o = &mut self.objs[idx];
        if !timed_out && o.signals > 0 {
            o.signals -= 1;
        }
        o.waiters -= 1;
        if o.waiters == 0 {
            o.signals = 0;
        }
    }

    pub fn cv_signal(&mut self, cv: u64) -> Option<usize> {
        let idx = self.obtener(cv)?;
        let o = &mut self.objs[idx];
        if o.waiters > o.signals {
            o.signals += 1;
            Some(idx)
        } else {
            None
        }
    }

    pub fn cv_broad(&mut self, cv: u64) -> Option<usize> {
        let idx = self.obtener(cv)?;
        self.objs[idx].gen = self.objs[idx].gen.wrapping_add(1);
        Some(idx)
    }
}

/// Calcula el plazo relativo en nanosegundos para `psynch_cvwait` (`0` = sin plazo).
pub fn plazo_cvwait_ns(sec: i64, nsec: u32) -> u64 {
    if sec > 0 || nsec != 0 {
        let s = if sec > 0 { sec as u64 } else { 0 };
        s.saturating_mul(1_000_000_000)
            .saturating_add(u64::from(nsec))
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutex_handoff_preserva_entregas_previas() {
        let mut t = TablaPsynch::nueva();
        let idx = t.mutex_grant(0x1000).unwrap();
        assert!(t.mutex_listo(idx));
        assert_eq!(t.mutex_entrar(0x1000), Some(idx));
        assert!(t.mutex_listo(idx));
        t.mutex_salir(idx);
        assert!(!t.mutex_listo(idx));
        assert_eq!(t.objs[idx].waiters, 0);
        assert_eq!(t.objs[idx].grants, 0);
    }

    #[test]
    fn cv_signal_y_broadcast_no_acumulan_sin_waiters() {
        let mut t = TablaPsynch::nueva();
        // Sin nadie esperando, cv_signal no acumula señales.
        assert_eq!(t.cv_signal(0x2000), None);
        let (idx, gen0) = t.cv_entrar(0x2000).unwrap();
        assert!(!t.cv_listo(idx, gen0));
        assert_eq!(t.cv_signal(0x2000), Some(idx));
        assert!(t.cv_listo(idx, gen0));
        // Una segunda señal con un solo waiter no excede `waiters`.
        assert_eq!(t.cv_signal(0x2000), None);
        t.cv_salir(idx, false);
        assert_eq!(t.objs[idx].signals, 0);

        // Broadcast despierta a todos mediante generación.
        let (idx2, g1) = t.cv_entrar(0x2000).unwrap();
        assert_eq!(idx2, idx);
        assert_eq!(t.cv_broad(0x2000), Some(idx));
        assert!(t.cv_listo(idx, g1));
        t.cv_salir(idx, false);
    }

    #[test]
    fn plazo_cvwait_casos_borde() {
        assert_eq!(plazo_cvwait_ns(0, 0), 0);
        assert_eq!(plazo_cvwait_ns(-5, 0), 0);
        assert_eq!(plazo_cvwait_ns(-5, 250), 250);
        assert_eq!(plazo_cvwait_ns(2, 500), 2_000_000_500);
    }
}
