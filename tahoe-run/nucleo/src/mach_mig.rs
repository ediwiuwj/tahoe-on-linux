//! Construcción de respuestas MIG LP64; enteramente sobre valores propios.
#![forbid(unsafe_code)]
const NDR: [u8;8] = [0,0,0,0,1,0,0,0];
#[repr(C)]
#[derive(Clone,Copy)]
pub struct Respuesta { pub bytes: [u8;60], pub len: u32 }
fn u32_en(b: &mut [u8;60], off: usize, v: u32) { b[off..off+4].copy_from_slice(&v.to_le_bytes()); }
fn base(id: i32, compleja: bool, len: u32) -> Respuesta {
    let mut r=Respuesta{bytes:[0;60],len};
    u32_en(&mut r.bytes,0,if compleja {0x80000000} else {0});
    u32_en(&mut r.bytes,20,id.wrapping_add(100) as u32);
    r
}
pub fn error(id: i32, codigo: i32) -> Respuesta {
    let mut r=base(id,false,36);
    r.bytes[24..32].copy_from_slice(&NDR);
    u32_en(&mut r.bytes,32,codigo as u32); r
}
pub fn puerto(id:i32,nombre:u32,disposicion:u8) -> Respuesta {
    let mut r=base(id,true,40);
    u32_en(&mut r.bytes,4,40);
    u32_en(&mut r.bytes,24,1);
    u32_en(&mut r.bytes,28,nombre);
    r.bytes[38]=disposicion; r
}
/// `direccion` es un valor ABI, no se desreferencia. Su ownership y mapping
/// se mantienen en la frontera Linux; aquí sólo se codifica el descriptor.
pub fn ool(id:i32,direccion:u64,len:u32,cantidad:u32,puertos:u32,extra:u32,tiene_extra:u32) -> Respuesta {
    let mut r=base(id,true,if tiene_extra!=0 {60} else {56});
    u32_en(&mut r.bytes,24,1);
    r.bytes[28..36].copy_from_slice(&direccion.to_le_bytes());
    r.bytes[36]=1; // deallocate
    if puertos!=0 { r.bytes[38]=17; r.bytes[39]=2; u32_en(&mut r.bytes,40,cantidad); }
    else {r.bytes[37]=1; r.bytes[39]=1; u32_en(&mut r.bytes,40,len);}
    r.bytes[44..52].copy_from_slice(&NDR);
    if tiene_extra!=0 {u32_en(&mut r.bytes,52,extra);u32_en(&mut r.bytes,56,cantidad);}
    else {u32_en(&mut r.bytes,52,cantidad);}
    r
}
pub const TASK_DYLD_ALL_IMAGE_INFO_64: i32 = 1;
pub const X86_THREAD_STATE64: i32 = 4;
pub const X86_EXCEPTION_STATE64: i32 = 6;
pub const X86_THREAD_STATE: i32 = 7;

/// Convierte `ucontext_t.uc_mcontext.gregs` (Linux x86_64, 18 registros `R8..EFL`)
/// en `x86_thread_state64_t` de Darwin (21 `u64`: `rax..r15, rip, rflags, cs, fs, gs`).
pub fn gregs_a_x86_thread_state64(g: &[u64; 18]) -> [u64; 21] {
    [
        g[13], // rax
        g[11], // rbx
        g[14], // rcx
        g[12], // rdx
        g[8],  // rdi
        g[9],  // rsi
        g[10], // rbp
        g[15], // rsp
        g[0],  // r8
        g[1],  // r9
        g[2],  // r10
        g[3],  // r11
        g[4],  // r12
        g[5],  // r13
        g[6],  // r14
        g[7],  // r15
        g[16], // rip
        g[17], // rflags
        0x2b,  // cs (usuario x86_64 en macOS)
        0,     // fs
        0,     // gs
    ]
}

/// Aplica un `x86_thread_state64_t` de Darwin sobre `gregs` de Linux x86_64.
pub fn x86_thread_state64_a_gregs(st: &[u64; 21], g: &mut [u64; 18]) {
    g[13] = st[0];  // rax
    g[11] = st[1];  // rbx
    g[14] = st[2];  // rcx
    g[12] = st[3];  // rdx
    g[8] = st[4];   // rdi
    g[9] = st[5];   // rsi
    g[10] = st[6];  // rbp
    g[15] = st[7];  // rsp
    g[0] = st[8];   // r8
    g[1] = st[9];   // r9
    g[2] = st[10];  // r10
    g[3] = st[11];  // r11
    g[4] = st[12];  // r12
    g[5] = st[13];  // r13
    g[6] = st[14];  // r14
    g[7] = st[15];  // r15
    g[16] = st[16]; // rip
    g[17] = st[17]; // rflags
}

/// Serializa la respuesta de `thread_get_state` (`flavor = 4, 6 o 7`) en palabras de 32 bits.
pub fn codificar_thread_state(flavor: i32, st: &[u64; 21], cap: u32, out: &mut [u8; 176]) -> Option<u32> {
    out.fill(0);
    match flavor {
        X86_THREAD_STATE64 => {
            if cap < 42 {
                return None;
            }
            for (i, &w) in st.iter().enumerate() {
                out[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
            }
            Some(42)
        }
        X86_THREAD_STATE => {
            if cap < 44 {
                return None;
            }
            out[0..4].copy_from_slice(&X86_THREAD_STATE64.to_le_bytes());
            out[4..8].copy_from_slice(&42i32.to_le_bytes());
            for (i, &w) in st.iter().enumerate() {
                out[8 + i * 8..16 + i * 8].copy_from_slice(&w.to_le_bytes());
            }
            Some(44)
        }
        X86_EXCEPTION_STATE64 => {
            if cap < 4 {
                return None;
            }
            Some(4)
        }
        _ => None,
    }
}

/// Decodifica `new_state` de `thread_set_state` (`flavor = 4 o 7`) en `[u64; 21]`.
pub fn decodificar_thread_state(flavor: i32, raw: &[u8]) -> Option<[u64; 21]> {
    let body = match flavor {
        X86_THREAD_STATE64 if raw.len() >= 168 => &raw[..168],
        X86_THREAD_STATE if raw.len() >= 176 => {
            let inner = i32::from_le_bytes(raw[0..4].try_into().unwrap());
            if inner != X86_THREAD_STATE64 {
                return None;
            }
            &raw[8..176]
        }
        _ => return None,
    };
    let mut st = [0u64; 21];
    for (i, slot) in st.iter_mut().enumerate() {
        *slot = u64::from_le_bytes(body[i * 8..i * 8 + 8].try_into().unwrap());
    }
    Some(st)
}

/// `VM_REGION_BASIC_INFO_64`. En `osfmk/mach/vm_region.h` estas estructuras van
/// bajo `#pragma pack(4)`: un `uint64` puede empezar en un múltiplo de 4.
pub const VM_REGION_BASIC_INFO_64: i32 = 9;
/// Sabor de 32 bits; XNU lo convierte a `VM_REGION_BASIC_INFO_64`.
pub const VM_REGION_BASIC_INFO: i32 = 10;
pub const VM_REGION_EXTENDED_INFO: i32 = 13;
/// 36 bytes: `offset` en +20, no en +24.
pub const VM_REGION_BASIC_INFO_COUNT_64: u32 = 9;
pub const VM_REGION_EXTENDED_INFO_COUNT: u32 = 9;
/// 48 bytes: `offset` en +12, `share_mode` en el byte +31.
pub const VM_REGION_SUBMAP_SHORT_INFO_COUNT_64: u32 = 12;
/// 64 bytes: `offset` en +12, `share_mode` en el byte +47. Sin `pages_reusable`.
pub const VM_REGION_SUBMAP_INFO_V0_COUNT_64: u32 = 16;
/// 76 bytes: `pages_reusable` en +64 y `object_id_full` en +68.
pub const VM_REGION_SUBMAP_INFO_V1_COUNT_64: u32 = 19;
pub const VM_INHERIT_COPY: u32 = 1;
pub const SM_PRIVATE: u32 = 2;
pub const SM_SHARED: u32 = 4;
pub const TASK_FLAGS_LP64_64B_DATA: u32 = 0x3; // TF_LP64 | TF_64B_DATA
pub const VM_PAGE_QUERY_PAGE_PRESENT: u32 = 0x1;
pub const VM_PAGE_QUERY_PAGE_PAGED_OUT: u32 = 0x2;
pub const VM_PAGE_QUERY_PAGE_DIRTY: u32 = 0x10;

/// Traduce una entrada de 64 bits de `/proc/<pid>/pagemap` de Linux a la máscara
/// `VM_PAGE_QUERY_PAGE_*` que devuelve `mach_vm_page_range_query` (MIG 4820).
pub const fn disposicion_desde_pagemap(entry: u64) -> u32 {
    if (entry & (1u64 << 63)) != 0 {
        let mut d = VM_PAGE_QUERY_PAGE_PRESENT;
        let soft_dirty = (entry & (1u64 << 55)) != 0;
        let file_or_shared = (entry & (1u64 << 61)) != 0;
        if soft_dirty || !file_or_shared {
            d |= VM_PAGE_QUERY_PAGE_DIRTY;
        }
        d
    } else if (entry & (1u64 << 62)) != 0 {
        VM_PAGE_QUERY_PAGE_PAGED_OUT
    } else {
        0
    }
}

/// Elige el sabor normalizado y las palabras que hay que devolver en `mach_vm_region`.
/// `Err(4)` es `KERN_INVALID_ARGUMENT` (sabor desconocido o cuenta demasiado corta).
pub fn sabor_region(flavor: i32, count: i32) -> Result<(i32, u32), i32> {
    let flavor = if flavor == VM_REGION_BASIC_INFO {
        VM_REGION_BASIC_INFO_64
    } else {
        flavor
    };
    let need = match flavor {
        VM_REGION_BASIC_INFO_64 => VM_REGION_BASIC_INFO_COUNT_64,
        VM_REGION_EXTENDED_INFO => VM_REGION_EXTENDED_INFO_COUNT,
        _ => return Err(4),
    };
    if count < need as i32 {
        return Err(4);
    }
    Ok((flavor, need))
}

/// Elige cuántas palabras empaquetadas a 4 bytes caben en `count`.
/// Corta = 12, V0 = 16, V1 = 19. Con 17 o 18 palabras se devuelve V0: la forma
/// de 19 no cabe y no hay que escribir `share_mode` encima de `is_submap`.
/// `Err(4)` si no cabe ni la versión corta.
pub fn cuenta_region_recurse(count: i32) -> Result<u32, i32> {
    if count < VM_REGION_SUBMAP_SHORT_INFO_COUNT_64 as i32 {
        return Err(4);
    }
    if count >= VM_REGION_SUBMAP_INFO_V1_COUNT_64 as i32 {
        Ok(VM_REGION_SUBMAP_INFO_V1_COUNT_64)
    } else if count >= VM_REGION_SUBMAP_INFO_V0_COUNT_64 as i32 {
        Ok(VM_REGION_SUBMAP_INFO_V0_COUNT_64)
    } else {
        Ok(VM_REGION_SUBMAP_SHORT_INFO_COUNT_64)
    }
}

fn poner_u32(out: &mut [u8], off: usize, v: u32) {
    out[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn poner_u64(out: &mut [u8], off: usize, v: u64) {
    out[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

/// Escribe `vm_region_basic_info_64` (36 bytes, pack 4) o `vm_region_extended_info` (36 bytes).
pub fn codificar_info_region(flavor: i32, prot: u32, shared: bool, offset: u64, out: &mut [u8]) -> Option<u32> {
    let share = u32::from(shared);
    if flavor == VM_REGION_BASIC_INFO_64 {
        if out.len() < 36 {
            return None;
        }
        out[..36].fill(0);
        poner_u32(out, 0, prot);
        poner_u32(out, 4, prot);
        poner_u32(out, 8, VM_INHERIT_COPY);
        poner_u32(out, 12, share);
        poner_u64(out, 20, offset);
        Some(VM_REGION_BASIC_INFO_COUNT_64)
    } else if flavor == VM_REGION_EXTENDED_INFO {
        if out.len() < 36 {
            return None;
        }
        out[..36].fill(0);
        poner_u32(out, 0, prot);
        let mode = if shared { SM_SHARED } else { SM_PRIVATE };
        poner_u32(out, 28, mode << 24);
        Some(VM_REGION_EXTENDED_INFO_COUNT)
    } else {
        None
    }
}

/// Escribe la versión corta (12), V0 (16) o V1 (19) con el reparto de `#pragma pack(4)`.
pub fn codificar_info_submapa(prot: u32, shared: bool, offset: u64, need: u32, out: &mut [u8]) -> Option<u32> {
    let nbytes = (need as usize).checked_mul(4)?;
    if out.len() < nbytes || !matches!(need, 12 | 16 | 19) {
        return None;
    }
    out[..nbytes].fill(0);
    let mode = if shared { SM_SHARED } else { SM_PRIVATE };
    poner_u32(out, 0, prot);
    poner_u32(out, 4, prot);
    poner_u32(out, 8, VM_INHERIT_COPY);
    if need == VM_REGION_SUBMAP_SHORT_INFO_COUNT_64 {
        poner_u64(out, 12, offset);
        // shadow_depth + external_pager + share_mode; share_mode queda en el byte +31.
        poner_u32(out, 28, mode << 24);
        return Some(need);
    }
    poner_u64(out, 12, offset);
    // share_mode en el byte +47. El byte +48 es `is_submap` y se queda en cero.
    poner_u32(out, 44, mode << 24);
    Some(need)
}

pub fn codificar_task_dyld_info(addr: u64, size: u64, cap: i32, out: &mut [u8; 20]) -> Option<i32> {
    if cap < 4 {
        return None;
    }
    out.fill(0);
    out[0..8].copy_from_slice(&addr.to_le_bytes());
    out[8..16].copy_from_slice(&size.to_le_bytes());
    if cap >= 5 {
        out[16..20].copy_from_slice(&TASK_DYLD_ALL_IMAGE_INFO_64.to_le_bytes());
        Some(5)
    } else {
        Some(4)
    }
}

pub const TASK_VM_INFO_MAX_WORDS: i32 = 93;

/// Serializa `struct task_vm_info` (`TASK_VM_INFO = 22` y `TASK_VM_INFO_PURGEABLE = 23`) en
/// hasta `cap.min(93)` palabras de 32 bits (`<= 372` bytes). Rellena `virtual_size`,
/// `page_size`, `resident_size`, `resident_size_peak`, `internal`, `internal_peak` y
/// `phys_footprint` según los desplazamientos de XNU x86_64.
pub fn codificar_task_vm_info(vsz: u64, rss: u64, pg: u32, cap: i32, out: &mut [u8; 372]) -> Option<i32> {
    if cap < 8 {
        return None;
    }
    out.fill(0);
    let words = cap.min(TASK_VM_INFO_MAX_WORDS);
    let nb = (words as usize) * 4;
    let put_u64 = |buf: &mut [u8], off: usize, v: u64| {
        if off + 8 <= nb {
            buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
        }
    };
    let put_u32 = |buf: &mut [u8], off: usize, v: u32| {
        if off + 4 <= nb {
            buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
        }
    };
    put_u64(out, 0, vsz);       // virtual_size
    put_u32(out, 12, pg);       // page_size
    put_u64(out, 16, rss);      // resident_size
    put_u64(out, 24, rss);      // resident_size_peak
    put_u64(out, 48, rss);      // internal
    put_u64(out, 56, rss);      // internal_peak
    put_u64(out, 136, rss);     // phys_footprint
    Some(words)
}

pub const KERN_SUCCESS: i32 = 0;
pub const KERN_INVALID_ADDRESS: i32 = 1;
pub const KERN_PROTECTION_FAILURE: i32 = 2;
pub const KERN_INVALID_ARGUMENT: i32 = 4;
pub const KERN_FAILURE: i32 = 5;

const EPERM: i32 = 1;
const ENOENT: i32 = 2;
const ESRCH: i32 = 3;
const EIO: i32 = 5;
const EACCES: i32 = 13;
const EFAULT: i32 = 14;
const EINVAL: i32 = 22;

/// `open("/proc/<pid>/mem")` frente a `pread` de una página no mapeada.
/// `EPERM`/`EACCES` es `KERN_PROTECTION_FAILURE`. `ESRCH` (no hay pid anfitrión)
/// es `KERN_INVALID_ARGUMENT`. `ENOENT` es `KERN_FAILURE`. `EFAULT`/`EIO`/
/// `EINVAL` (desplazamiento negativo si `addr >= 2^63`) es `KERN_INVALID_ADDRESS`.
pub fn kern_de_errno_memoria(errno: i32) -> i32 {
    match errno {
        EPERM | EACCES => KERN_PROTECTION_FAILURE,
        ESRCH => KERN_INVALID_ARGUMENT,
        EFAULT | EIO | EINVAL => KERN_INVALID_ADDRESS,
        ENOENT => KERN_FAILURE,
        _ => KERN_FAILURE,
    }
}

/// Ranura de `all_image_info`. El reclamo deja `pid = -1` antes de tocar `addr`,
/// así un lector no ve el pid nuevo con la dirección del proceso anterior.
#[repr(C)]
pub struct RanuraDyld {
    pub gen: core::sync::atomic::AtomicU32,
    pub pid: core::sync::atomic::AtomicI32,
    pub addr: core::sync::atomic::AtomicU64,
    pub size: core::sync::atomic::AtomicU64,
}

impl RanuraDyld {
    pub const fn vacia() -> Self {
        Self {
            gen: core::sync::atomic::AtomicU32::new(0),
            pid: core::sync::atomic::AtomicI32::new(0),
            addr: core::sync::atomic::AtomicU64::new(0),
            size: core::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Publica `nuevo` solo si el pid actual es `esperado` (0, el mismo pid, o uno muerto).
    pub fn publicar(&self, esperado: i32, nuevo: i32, addr: u64, size: u64) -> bool {
        use core::sync::atomic::{Ordering, fence};
        if nuevo <= 0 || addr == 0 {
            return false;
        }
        let g = self.gen.load(Ordering::Acquire);
        if g & 1 != 0 {
            return false;
        }
        if self
            .pid
            .compare_exchange(esperado, -1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        let impar = self.gen.load(Ordering::Relaxed) | 1;
        self.gen.store(impar, Ordering::Release);
        fence(Ordering::Release);
        self.addr.store(addr, Ordering::Relaxed);
        self.size.store(size, Ordering::Relaxed);
        self.pid.store(nuevo, Ordering::Release);
        self.gen.store(impar.wrapping_add(1), Ordering::Release);
        true
    }

    /// Borra la entrada de `pid`. Tras `exec` o la salida no queda la dirección vieja.
    pub fn olvidar(&self, pid: i32) -> bool {
        use core::sync::atomic::{Ordering, fence};
        if pid <= 0 {
            return false;
        }
        let g = self.gen.load(Ordering::Acquire);
        if g & 1 != 0 {
            return false;
        }
        if self
            .pid
            .compare_exchange(pid, -1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        let impar = self.gen.load(Ordering::Relaxed) | 1;
        self.gen.store(impar, Ordering::Release);
        fence(Ordering::Release);
        self.addr.store(0, Ordering::Relaxed);
        self.size.store(0, Ordering::Relaxed);
        self.pid.store(0, Ordering::Release);
        self.gen.store(impar.wrapping_add(1), Ordering::Release);
        true
    }

    pub fn consultar(&self, pid: i32) -> Option<(u64, u64)> {
        use core::sync::atomic::Ordering;
        if pid <= 0 {
            return None;
        }
        for _ in 0..8 {
            let g1 = self.gen.load(Ordering::Acquire);
            if g1 & 1 != 0 {
                continue;
            }
            let p = self.pid.load(Ordering::Acquire);
            let addr = self.addr.load(Ordering::Acquire);
            let size = self.size.load(Ordering::Acquire);
            let g2 = self.gen.load(Ordering::Acquire);
            if g1 == g2 && p == pid && addr != 0 {
                return Some((addr, size));
            }
            if g1 == g2 {
                return None;
            }
        }
        None
    }
}

pub fn disposicion_recibida(tx:u32) -> u32 {
    match tx { 16=>16,17|19|20=>17,18|21=>18,_=>tx }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn word(r:&Respuesta,o:usize)->u32 {u32::from_le_bytes(r.bytes[o..o+4].try_into().unwrap())}
    #[test] fn simple_y_error_firmado(){
        let r=error(3405,-303);assert_eq!(r.len,36);assert_eq!(word(&r,20),3505);
        assert_eq!(&r.bytes[24..32],&NDR);assert_eq!(word(&r,32),(-303i32)as u32);
        assert!(r.bytes[..20].iter().all(|&b|b==0));
    }
    #[test] fn id_no_desborda(){assert_eq!(word(&error(i32::MAX,0),20),(i32::MAX as u32).wrapping_add(100));}
    #[test] fn derecho_de_puerto(){let r=puerto(205,0x2203,17);assert_eq!(r.len,40);assert_eq!(word(&r,0),0x80000000);assert_eq!(word(&r,28),0x2203);assert_eq!(r.bytes[38],17);assert_eq!(r.bytes[39],0);}
    #[test] fn memoria_y_puertos_ool(){
        let r=ool(419,0x123456789abc,4,1,1,0,0);assert_eq!(r.len,56);
        assert_eq!(&r.bytes[28..36],&0x123456789abcu64.to_le_bytes());assert_eq!(r.bytes[38],17);assert_eq!(r.bytes[39],2);assert_eq!(word(&r,52),1);
        let r=ool(204,4096,80,20,0,2,1);assert_eq!(r.len,60);assert_eq!(r.bytes[37],1);assert_eq!(r.bytes[39],1);assert_eq!(word(&r,40),80);assert_eq!(word(&r,52),2);assert_eq!(word(&r,56),20);
    }
    #[test] fn task_dyld_info_codifica_formatos_y_valida_capacidad(){
        let mut buf = [0u8; 20];
        assert_eq!(codificar_task_dyld_info(0x7ff8_4352_0000, 0x170, 3, &mut buf), None);
        assert_eq!(codificar_task_dyld_info(0x7ff8_4352_0000, 0x170, 4, &mut buf), Some(4));
        assert_eq!(u64::from_le_bytes(buf[0..8].try_into().unwrap()), 0x7ff8_4352_0000);
        assert_eq!(u64::from_le_bytes(buf[8..16].try_into().unwrap()), 0x170);
        assert_eq!(i32::from_le_bytes(buf[16..20].try_into().unwrap()), 0);
        assert_eq!(codificar_task_dyld_info(0x7ff8_4352_0000, 0x170, 5, &mut buf), Some(5));
        assert_eq!(i32::from_le_bytes(buf[16..20].try_into().unwrap()), TASK_DYLD_ALL_IMAGE_INFO_64);
    }
    #[test]
    fn region_basica_y_recurse_respetan_cuenta_y_alineacion() {
        assert_eq!(sabor_region(VM_REGION_BASIC_INFO, 9), Ok((VM_REGION_BASIC_INFO_64, 9)));
        assert_eq!(sabor_region(VM_REGION_BASIC_INFO_64, 8), Err(4));
        assert_eq!(sabor_region(99, 20), Err(4));
        let mut info = [0u8; 76];
        assert_eq!(codificar_info_region(VM_REGION_BASIC_INFO_64, 5, true, 0x1000, &mut info), Some(9));
        assert_eq!(u32::from_le_bytes(info[0..4].try_into().unwrap()), 5);
        assert_eq!(u32::from_le_bytes(info[12..16].try_into().unwrap()), 1);
        assert_eq!(u64::from_le_bytes(info[20..28].try_into().unwrap()), 0x1000);
        assert_eq!(cuenta_region_recurse(11), Err(4));
        assert_eq!(cuenta_region_recurse(12), Ok(12));
        assert_eq!(cuenta_region_recurse(15), Ok(12));
        assert_eq!(cuenta_region_recurse(16), Ok(16));
        assert_eq!(cuenta_region_recurse(18), Ok(16));
        assert_eq!(cuenta_region_recurse(19), Ok(19));
        assert_eq!(codificar_info_submapa(5, false, 0x20, 12, &mut info), Some(12));
        assert_eq!(u64::from_le_bytes(info[12..20].try_into().unwrap()), 0x20);
        assert_eq!(info[31], SM_PRIVATE as u8);
        assert_eq!(codificar_info_submapa(5, true, 0, 19, &mut info), Some(19));
        assert_eq!(u64::from_le_bytes(info[12..20].try_into().unwrap()), 0);
        assert_eq!(info[47], SM_SHARED as u8);
        assert_eq!(u32::from_le_bytes(info[48..52].try_into().unwrap()), 0);
        assert_eq!(u64::from_le_bytes(info[68..76].try_into().unwrap()), 0);
    }
    #[test]
    fn errno_de_memoria_separa_open_y_pread() {
        assert_eq!(kern_de_errno_memoria(1), KERN_PROTECTION_FAILURE);
        assert_eq!(kern_de_errno_memoria(13), KERN_PROTECTION_FAILURE);
        assert_eq!(kern_de_errno_memoria(2), KERN_FAILURE);
        assert_eq!(kern_de_errno_memoria(3), KERN_INVALID_ARGUMENT);
        assert_eq!(kern_de_errno_memoria(14), KERN_INVALID_ADDRESS);
        assert_eq!(kern_de_errno_memoria(5), KERN_INVALID_ADDRESS);
        assert_eq!(kern_de_errno_memoria(22), KERN_INVALID_ADDRESS);
    }
    #[test]
    fn centinela_no_entrega_la_direccion_del_proceso_anterior() {
        use core::sync::atomic::Ordering;
        let r = RanuraDyld::vacia();
        assert!(r.publicar(0, 7, 0x1000, 0x20));
        assert_eq!(r.consultar(7), Some((0x1000, 0x20)));
        r.pid.store(-1, Ordering::Relaxed);
        assert!(r.consultar(7).is_none());
        assert!(r.olvidar(7) == false);
        r.pid.store(7, Ordering::Relaxed);
        assert!(r.olvidar(7));
        assert!(r.consultar(7).is_none());
        assert!(r.publicar(0, 7, 0x2000, 0x10));
        assert_eq!(r.consultar(7), Some((0x2000, 0x10)));
    }
    #[test] fn thread_state64_roundtrip_y_codificacion(){
        let mut g = [0u64; 18];
        for (i, slot) in g.iter_mut().enumerate() { *slot = 0x1000 + i as u64; }
        let st = gregs_a_x86_thread_state64(&g);
        assert_eq!(st[0], g[13]); // rax
        assert_eq!(st[7], g[15]); // rsp
        assert_eq!(st[16], g[16]); // rip
        assert_eq!(st[18], 0x2b); // cs
        let mut g2 = [0u64; 18];
        x86_thread_state64_a_gregs(&st, &mut g2);
        assert_eq!(g2, g);

        let mut raw = [0u8; 176];
        assert_eq!(codificar_thread_state(X86_THREAD_STATE64, &st, 41, &mut raw), None);
        assert_eq!(codificar_thread_state(X86_THREAD_STATE64, &st, 42, &mut raw), Some(42));
        assert_eq!(decodificar_thread_state(X86_THREAD_STATE64, &raw[..168]), Some(st));
        assert_eq!(codificar_thread_state(X86_THREAD_STATE, &st, 44, &mut raw), Some(44));
        assert_eq!(decodificar_thread_state(X86_THREAD_STATE, &raw), Some(st));
        assert_eq!(codificar_thread_state(X86_EXCEPTION_STATE64, &st, 4, &mut raw), Some(4));
    }
    #[test] fn pagemap_traduce_residente_sucia_y_swap(){
        assert_eq!(disposicion_desde_pagemap(0), 0);
        // Presente y mapeada a archivo (bit 63 + bit 61, sin soft-dirty) -> solo PRESENT
        assert_eq!(disposicion_desde_pagemap((1u64 << 63) | (1u64 << 61)), VM_PAGE_QUERY_PAGE_PRESENT);
        // Presente y anónima (bit 63, bit 61 = 0) -> PRESENT | DIRTY
        assert_eq!(disposicion_desde_pagemap(1u64 << 63), VM_PAGE_QUERY_PAGE_PRESENT | VM_PAGE_QUERY_PAGE_DIRTY);
        // Presente + archivo + soft-dirty (bit 55) -> PRESENT | DIRTY
        assert_eq!(disposicion_desde_pagemap((1u64 << 63) | (1u64 << 61) | (1u64 << 55)), VM_PAGE_QUERY_PAGE_PRESENT | VM_PAGE_QUERY_PAGE_DIRTY);
        // En swap (bit 62, bit 63 = 0) -> PAGED_OUT
        assert_eq!(disposicion_desde_pagemap(1u64 << 62), VM_PAGE_QUERY_PAGE_PAGED_OUT);
    }
    #[test] fn task_vm_info_codifica_campos_xnu(){
        let mut raw = [0u8; 372];
        assert_eq!(codificar_task_vm_info(0x2000_0000, 0x40_0000, 4096, 7, &mut raw), None);
        assert_eq!(codificar_task_vm_info(0x2000_0000, 0x40_0000, 4096, 93, &mut raw), Some(93));
        assert_eq!(u64::from_le_bytes(raw[0..8].try_into().unwrap()), 0x2000_0000);
        assert_eq!(u32::from_le_bytes(raw[12..16].try_into().unwrap()), 4096);
        assert_eq!(u64::from_le_bytes(raw[16..24].try_into().unwrap()), 0x40_0000);
        assert_eq!(u64::from_le_bytes(raw[48..56].try_into().unwrap()), 0x40_0000);
        assert_eq!(u64::from_le_bytes(raw[136..144].try_into().unwrap()), 0x40_0000);
    }
}
