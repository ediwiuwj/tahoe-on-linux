//! Lógica pura del subsistema `sysctl` de macOS 26 (tabla de OIDs, recorrido de metadatos,
//! SMBIOS JSON, `boot_session`/`sb_sentinel`, `kinfo_proc`, `loadavg`, `xsw_usage`, `vfsconf`,
//! y codificadores de mensajes `PF_ROUTE`).
//!
//! Este módulo prohíbe `unsafe`. El acceso a `/proc`, `getifaddrs`, memoria invitada y el
//! registro de la syscall 202 viven en `sysctl_ffi.rs`.
#![forbid(unsafe_code)]

pub const CTL_KERN: i32 = 1;
pub const CTL_HW: i32 = 6;
pub const STACK_TOP: i64 = 0x0000_7ff7_bff0_0000;
pub const KPROC_SIZE: usize = 648;
pub const KPROC_MAX: usize = 65536 * KPROC_SIZE;

pub const CTLTYPE_INT: u32 = 2;
pub const CTLTYPE_STRING: u32 = 3;
pub const CTLTYPE_QUAD: u32 = 4;
pub const CTLTYPE_STRUCT: u32 = 5;
pub const CTLFLAG_RD: u32 = 0x8000_0000;

pub const IFF_LOOPBACK: u32 = 0x8;
pub const IFF_BROADCAST: u32 = 0x2;
pub const IFF_POINTOPOINT: u32 = 0x10;
pub const IFF_MULTICAST: u32 = 0x1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Int,
    Quad,
    Str,
    Boot,
    Loadavg,
    Swap,
    Fsids,
}

#[derive(Clone, Copy)]
pub struct Entrada {
    pub name: &'static [u8],
    pub mib: [i32; 2],
    pub kind: Kind,
    /// Valores centinela: `-1` = ncpu, `-2` = memsize, `-3` = physicalcpu.
    pub ival: i64,
    pub sval: &'static [u8],
}

pub const TABLA: &[Entrada] = &[
    Entrada { name: b"kern.ostype", mib: [CTL_KERN, 1], kind: Kind::Str, ival: 0, sval: b"Darwin" },
    Entrada { name: b"kern.osrelease", mib: [CTL_KERN, 2], kind: Kind::Str, ival: 0, sval: b"25.6.0" },
    Entrada { name: b"kern.version", mib: [CTL_KERN, 4], kind: Kind::Str, ival: 0, sval: b"Darwin Kernel Version 25.6.0: tahoe-run; root:xnu-12377.121.6~1/RELEASE_X86_64" },
    Entrada { name: b"kern.maxproc", mib: [CTL_KERN, 6], kind: Kind::Int, ival: 4000, sval: b"" },
    Entrada { name: b"kern.maxfiles", mib: [CTL_KERN, 7], kind: Kind::Int, ival: 245760, sval: b"" },
    Entrada { name: b"kern.argmax", mib: [CTL_KERN, 8], kind: Kind::Int, ival: 1048576, sval: b"" },
    Entrada { name: b"kern.hostname", mib: [CTL_KERN, 10], kind: Kind::Str, ival: 0, sval: b"localhost" },
    Entrada { name: b"kern.maxfilesperproc", mib: [CTL_KERN, 29], kind: Kind::Int, ival: 122880, sval: b"" },
    Entrada { name: b"kern.usrstack64", mib: [CTL_KERN, 59], kind: Kind::Quad, ival: STACK_TOP, sval: b"" },
    Entrada { name: b"kern.osversion", mib: [CTL_KERN, 65], kind: Kind::Str, ival: 0, sval: b"25G83" },
    Entrada { name: b"kern.boottime", mib: [CTL_KERN, 21], kind: Kind::Boot, ival: 0, sval: b"" },
    Entrada { name: b"vm.loadavg", mib: [2, 2], kind: Kind::Loadavg, ival: 0, sval: b"" },
    Entrada { name: b"vm.swapusage", mib: [2, 5], kind: Kind::Swap, ival: 0, sval: b"" },
    Entrada { name: b"sysctl.proc_cputype", mib: [0, 0x7300], kind: Kind::Int, ival: 0x0100_0007, sval: b"" },
    Entrada { name: b"kern.procname", mib: [CTL_KERN, 62], kind: Kind::Str, ival: 0, sval: b"" },
    Entrada { name: b"vfs.generic.vfsidlist", mib: [3, 0x7100], kind: Kind::Fsids, ival: 0, sval: b"" },
    Entrada { name: b"kern.bootargs", mib: [CTL_KERN, 0x7000], kind: Kind::Str, ival: 0, sval: b"" },
    Entrada { name: b"kern.osproductversion", mib: [CTL_KERN, 0x7001], kind: Kind::Str, ival: 0, sval: b"26.6.2" },
    Entrada { name: b"kern.osproductversionextra", mib: [CTL_KERN, 0x7002], kind: Kind::Str, ival: 0, sval: b"" },
    Entrada { name: b"kern.secure_kernel", mib: [CTL_KERN, 0x7003], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"kern.safeboot", mib: [CTL_KERN, 0x7004], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"kern.osvariant_status", mib: [CTL_KERN, 0x7005], kind: Kind::Quad, ival: 0, sval: b"" },
    Entrada { name: b"kern.wq_limit_cooperative_threads", mib: [CTL_KERN, 0x7006], kind: Kind::Int, ival: 4, sval: b"" },
    Entrada { name: b"kern.wq_max_threads", mib: [CTL_KERN, 0x7007], kind: Kind::Int, ival: 512, sval: b"" },
    Entrada { name: b"kern.wq_stalled_window_usecs", mib: [CTL_KERN, 0x7008], kind: Kind::Int, ival: 200, sval: b"" },
    Entrada { name: b"kern.wq_reduce_pool_window_usecs", mib: [CTL_KERN, 0x7009], kind: Kind::Int, ival: 5_000_000, sval: b"" },
    Entrada { name: b"kern.wq_max_timer_interval_usecs", mib: [CTL_KERN, 0x700a], kind: Kind::Int, ival: 50_000, sval: b"" },
    Entrada { name: b"kern.netboot", mib: [CTL_KERN, 0x700b], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"kern.dyld_flags", mib: [CTL_KERN, 0x700c], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"kern.bootuuid", mib: [201, 0x7200], kind: Kind::Str, ival: 0, sval: b"B0070000-0000-4000-8000-000000000001" },
    Entrada { name: b"kern.apfsprebootuuid", mib: [201, 0x7201], kind: Kind::Str, ival: 0, sval: b"B0070000-0000-4000-8000-000000000002" },
    Entrada { name: b"kern.bootobjectspath", mib: [201, 0x7202], kind: Kind::Str, ival: 0, sval: b"" },
    Entrada { name: b"kern.minimalboot", mib: [201, 0x7203], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"kern.serverperfmode", mib: [201, 0x7204], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"kern.osreleasetype", mib: [201, 0x7205], kind: Kind::Str, ival: 0, sval: b"User" },
    Entrada { name: b"kern.iossupportversion", mib: [201, 0x7206], kind: Kind::Str, ival: 0, sval: b"26.6" },
    Entrada { name: b"kern.osproductversioncompat", mib: [201, 0x7207], kind: Kind::Str, ival: 0, sval: b"26.6.2" },
    Entrada { name: b"kern.initproc_spawned", mib: [201, 0x7208], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"kern.netboot", mib: [201, 0x7209], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"kern.roots_installed", mib: [201, 0x720a], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"kern.willshutdown", mib: [201, 0x720b], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"kern.willuserspacereboot", mib: [201, 0x720c], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"kern.userspacerebootpurpose", mib: [201, 0x720d], kind: Kind::Str, ival: 0, sval: b"" },
    Entrada { name: b"kern.maxprocperuid", mib: [201, 0x720e], kind: Kind::Int, ival: 2666, sval: b"" },
    Entrada { name: b"hw.ephemeral_storage", mib: [201, 0x720f], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"security.mac.sandbox.sandcastle.enabled", mib: [201, 0x7210], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"security.mac.asp.willshutdown", mib: [201, 0x7211], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"security.mac.amfi.developer_mode_status", mib: [201, 0x7212], kind: Kind::Int, ival: 1, sval: b"" },
    Entrada { name: b"security.mac.amfi.allow_only_platform_code", mib: [201, 0x7213], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"vm.shared_region_pivot", mib: [201, 0x7214], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"hw.mempath", mib: [201, 0x7300], kind: Kind::Str, ival: 0, sval: b"" },
    Entrada { name: b"kern.bootsessionuuid", mib: [201, 0x7215], kind: Kind::Str, ival: 0, sval: b"" },
    Entrada { name: b"kern.hv_support", mib: [201, 0x7216], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"kern.hv_vmm_present", mib: [201, 0x7217], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"vm.darkwake_mode", mib: [201, 0x7218], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"net.inet6.send.opmode", mib: [201, 0x7219], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"security.mac.sandbox.sentinel", mib: [201, 0x721e], kind: Kind::Str, ival: 0, sval: b"" },
    Entrada { name: b"kern.hostid", mib: [CTL_KERN, 11], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"kern.safeboot", mib: [CTL_KERN, 66], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"hw.target", mib: [201, 0x721a], kind: Kind::Str, ival: 0, sval: b"J152fAP" },
    Entrada { name: b"hw.product", mib: [201, 0x721f], kind: Kind::Str, ival: 0, sval: b"MacBookPro16,1" },
    Entrada { name: b"hw.osenvironment", mib: [201, 0x721b], kind: Kind::Str, ival: 0, sval: b"" },
    Entrada { name: b"hw.use_kernelmanagerd", mib: [201, 0x721c], kind: Kind::Int, ival: 1, sval: b"" },
    Entrada { name: b"hw.willshutdown", mib: [201, 0x721d], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"kern.netboot", mib: [CTL_KERN, 40], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"security.mac.lockdown_mode_state", mib: [200, 1], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"hw.machine", mib: [CTL_HW, 1], kind: Kind::Str, ival: 0, sval: b"x86_64" },
    Entrada { name: b"hw.model", mib: [CTL_HW, 2], kind: Kind::Str, ival: 0, sval: b"MacBookPro16,1" },
    Entrada { name: b"hw.ncpu", mib: [CTL_HW, 3], kind: Kind::Int, ival: -1, sval: b"" },
    Entrada { name: b"hw.byteorder", mib: [CTL_HW, 4], kind: Kind::Int, ival: 1234, sval: b"" },
    Entrada { name: b"hw.physmem", mib: [CTL_HW, 5], kind: Kind::Int, ival: -2, sval: b"" },
    Entrada { name: b"hw.pagesize", mib: [CTL_HW, 7], kind: Kind::Int, ival: 4096, sval: b"" },
    Entrada { name: b"hw.cachelinesize", mib: [CTL_HW, 16], kind: Kind::Int, ival: 64, sval: b"" },
    Entrada { name: b"hw.memsize", mib: [CTL_HW, 24], kind: Kind::Quad, ival: -2, sval: b"" },
    Entrada { name: b"hw.availcpu", mib: [CTL_HW, 25], kind: Kind::Int, ival: -1, sval: b"" },
    Entrada { name: b"hw.activecpu", mib: [CTL_HW, 0x7100], kind: Kind::Int, ival: -1, sval: b"" },
    Entrada { name: b"hw.logicalcpu", mib: [CTL_HW, 0x7101], kind: Kind::Int, ival: -1, sval: b"" },
    Entrada { name: b"hw.logicalcpu_max", mib: [CTL_HW, 0x7102], kind: Kind::Int, ival: -1, sval: b"" },
    Entrada { name: b"hw.physicalcpu", mib: [CTL_HW, 0x7103], kind: Kind::Int, ival: -3, sval: b"" },
    Entrada { name: b"hw.physicalcpu_max", mib: [CTL_HW, 0x7104], kind: Kind::Int, ival: -3, sval: b"" },
    Entrada { name: b"hw.cpu64bit_capable", mib: [CTL_HW, 0x7105], kind: Kind::Int, ival: 1, sval: b"" },
    Entrada { name: b"hw.cputype", mib: [CTL_HW, 0x7106], kind: Kind::Int, ival: 7, sval: b"" },
    Entrada { name: b"hw.pagesize32", mib: [CTL_HW, 0x7107], kind: Kind::Int, ival: 4096, sval: b"" },
    Entrada { name: b"hw.optional.x86_64", mib: [CTL_HW, 0x7108], kind: Kind::Int, ival: 1, sval: b"" },
    Entrada { name: b"hw.optional.avx1_0", mib: [CTL_HW, 0x7109], kind: Kind::Int, ival: 1, sval: b"" },
    Entrada { name: b"hw.optional.avx2_0", mib: [CTL_HW, 0x710a], kind: Kind::Int, ival: 1, sval: b"" },
    Entrada { name: b"hw.optional.sse4_2", mib: [CTL_HW, 0x710b], kind: Kind::Int, ival: 1, sval: b"" },
    Entrada { name: b"hw.cpufrequency", mib: [CTL_HW, 15], kind: Kind::Quad, ival: 0, sval: b"" },
    Entrada { name: b"hw.tbfrequency", mib: [CTL_HW, 18], kind: Kind::Quad, ival: 0, sval: b"" },
    Entrada { name: b"hw.packages", mib: [CTL_HW, 0x710c], kind: Kind::Int, ival: 1, sval: b"" },
    Entrada { name: b"hw.cpufrequency_max", mib: [CTL_HW, 0x710d], kind: Kind::Quad, ival: 0, sval: b"" },
    Entrada { name: b"hw.cpufrequency_min", mib: [CTL_HW, 0x710e], kind: Kind::Quad, ival: 0, sval: b"" },
    Entrada { name: b"machdep.tsc.frequency", mib: [201, 0x7230], kind: Kind::Quad, ival: 0, sval: b"" },
    Entrada { name: b"net.necp.drop_dest_level", mib: [201, 0x7231], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"machdep.vectors.IPI", mib: [201, 0x7232], kind: Kind::Int, ival: 0, sval: b"" },
    Entrada { name: b"machdep.vectors.timer", mib: [201, 0x7233], kind: Kind::Int, ival: 0, sval: b"" },
];

/// Busca `"<key>": "<valor>"` en un JSON plano de SMBIOS (equivalente exacto a `smbios()`).
pub fn smbios_buscar<'a>(json: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    if key.is_empty() || key.len() > 60 {
        return None;
    }
    let mut pat = [0u8; 64];
    pat[0] = b'"';
    pat[1..1 + key.len()].copy_from_slice(key);
    pat[1 + key.len()] = b'"';
    let pat_slice = &pat[..key.len() + 2];

    let pos = json.windows(pat_slice.len()).position(|w| w == pat_slice)?;
    let despues = &json[pos + pat_slice.len()..];
    let colon = despues.iter().position(|&b| b == b':')?;
    let tras_colon = &despues[colon + 1..];
    let q1 = tras_colon.iter().position(|&b| b == b'"')?;
    let contenido = &tras_colon[q1 + 1..];
    let q2 = contenido.iter().position(|&b| b == b'"')?;
    if q2 >= 127 {
        return None;
    }
    Some(&contenido[..q2])
}

/// Tipo de placa (`target-type` / `hw.target`) según el modelo Intel admitido por macOS 26.
pub fn smbios_target_por_modelo(modelo: &[u8], ap: bool) -> &'static [u8] {
    const MAPA: &[(&[u8], &[u8], &[u8])] = &[
        (b"MacBookPro16,1", b"J152F", b"J152fAP"),
        (b"MacBookPro16,4", b"J152F", b"J152fAP"),
        (b"MacBookPro16,2", b"J214K", b"J214kAP"),
        (b"MacBookPro16,3", b"J223", b"J223AP"),
        (b"iMac20,1", b"J185", b"J185AP"),
        (b"iMac20,2", b"J185F", b"J185fAP"),
        (b"MacPro7,1", b"J160", b"J160AP"),
    ];
    for &(m, t, tap) in MAPA {
        if m == modelo {
            return if ap { tap } else { t };
        }
    }
    if ap { b"J152fAP" } else { b"J152F" }
}

pub fn inicializar_boot_session(boot_id: &[u8], boot_session: &mut [u8; 40], sb_sentinel: &mut [u8; 16]) {
    if boot_id.len() < 36 {
        return;
    }
    for i in 0..36 {
        let b = boot_id[i];
        boot_session[i] = if (b'a'..=b'f').contains(&b) { b - 32 } else { b };
    }
    boot_session[36] = 0;
    sb_sentinel[..4].copy_from_slice(b".sb-");
    sb_sentinel[4..12].copy_from_slice(&boot_id[..8]);
    sb_sentinel[12] = 0;
}

/// Mezcla `TAHOE_PORTS_OWNER` con FNV-1a de 64 bits en los últimos 12 caracteres hex de `boot_session`.
pub fn mezclar_boot_session(boot_session: &mut [u8; 40], owner: &[u8]) {
    if owner.is_empty() || boot_session[..36].contains(&0) {
        return;
    }
    let mut h: u64 = 1469598103934665603;
    for &b in owner {
        h ^= u64::from(b);
        h = h.wrapping_mul(1099511628211);
    }
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let nodo = h & 0xffff_ffff_ffff;
    for i in 0..12 {
        let shift = (11 - i) * 4;
        boot_session[24 + i] = HEX[((nodo >> shift) & 0xf) as usize];
    }
}

pub fn buscar_por_nombre(name: &[u8]) -> Option<&'static Entrada> {
    TABLA.iter().find(|e| e.name == name)
}

pub fn buscar_por_mib(m0: i32, m1: i32) -> Option<&'static Entrada> {
    TABLA.iter().find(|e| e.mib[0] == m0 && e.mib[1] == m1)
}

/// Devuelve el menor `[m0, m1]` de `TABLA` estrictamente mayor que `oid` (para `{0, 2, ...}`).
pub fn siguiente_mib(oid: &[i32]) -> Option<[i32; 2]> {
    let from = match oid.len() {
        0 => None,
        1 => Some((oid[0], -1)),
        _ => Some((oid[0], oid[1])),
    };
    let mut best: Option<[i32; 2]> = None;
    for e in TABLA {
        let cur = (e.mib[0], e.mib[1]);
        if let Some(f) = from {
            if cur <= f {
                continue;
            }
        }
        if best.is_none_or(|b| cur < (b[0], b[1])) {
            best = Some(e.mib);
        }
    }
    best
}

pub fn codificar_formato_meta(kind: Kind) -> ([u8; 32], usize) {
    let (ty, fmt): (u32, &[u8]) = match kind {
        Kind::Int => (CTLTYPE_INT, b"I\0"),
        Kind::Quad => (CTLTYPE_QUAD, b"Q\0"),
        Kind::Str => (CTLTYPE_STRING, b"A\0"),
        Kind::Loadavg => (CTLTYPE_STRUCT, b"S,loadavg\0"),
        Kind::Swap => (CTLTYPE_STRUCT, b"S,xsw_usage\0"),
        Kind::Fsids => (CTLTYPE_STRUCT, b"S,fsid\0"),
        Kind::Boot => (CTLTYPE_STRUCT, b"S,timeval\0"),
    };
    let mut b = [0u8; 32];
    b[0..4].copy_from_slice(&(CTLFLAG_RD | ty).to_ne_bytes());
    b[4..4 + fmt.len()].copy_from_slice(fmt);
    (b, 4 + fmt.len())
}

pub fn valor_entero_resuelto(e: &Entrada, ncpu: i64, mem: i64) -> i64 {
    match e.ival {
        -1 => ncpu,
        -2 => mem,
        -3 => if ncpu > 1 { ncpu / 2 } else { 1 },
        v => v,
    }
}

/// Codifica `struct vfsconf` (40 bytes) para `vfs.generic` (`devfs=0x13`, `apfs=0x18`, `tmpfs=0x1d`).
pub fn vfsconf_por_tipo(typenum: i32) -> Option<[u8; 40]> {
    let nombre: &[u8] = match typenum {
        0x13 => b"devfs",
        0x18 => b"apfs",
        0x1d => b"tmpfs",
        _ => return None,
    };
    let mut vc = [0u8; 40];
    vc[4..4 + nombre.len()].copy_from_slice(nombre);
    vc[20..24].copy_from_slice(&typenum.to_ne_bytes());
    vc[24..28].copy_from_slice(&1i32.to_ne_bytes());
    Some(vc)
}

/// Parsea `/proc/loadavg` (`0.12 0.34 0.56 ...`) en `struct loadavg` de Darwin (24 bytes).
pub fn parsear_loadavg(texto: &[u8]) -> [u8; 24] {
    let mut vals = [0u32; 3];
    let mut pos = 0usize;
    let mut ok = 0usize;
    for slot in &mut vals {
        while pos < texto.len() && texto[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let Some((f, next)) = parsear_f64_simple(texto, pos) else {
            break;
        };
        *slot = (f * 2048.0) as u32;
        pos = next;
        ok += 1;
    }
    if ok != 3 {
        vals = [0; 3];
    }
    let mut la = [0u8; 24];
    for i in 0..3 {
        la[i * 4..i * 4 + 4].copy_from_slice(&vals[i].to_ne_bytes());
    }
    la[16..24].copy_from_slice(&2048i64.to_ne_bytes());
    la
}

fn parsear_f64_simple(s: &[u8], mut i: usize) -> Option<(f64, usize)> {
    let inicio = i;
    let mut int_part = 0u64;
    let mut tiene_dig = false;
    while i < s.len() && s[i].is_ascii_digit() {
        int_part = int_part.saturating_mul(10).saturating_add(u64::from(s[i] - b'0'));
        tiene_dig = true;
        i += 1;
    }
    let mut frac = 0.0f64;
    let mut escala = 0.1f64;
    if i < s.len() && s[i] == b'.' {
        i += 1;
        while i < s.len() && s[i].is_ascii_digit() {
            frac += f64::from(s[i] - b'0') * escala;
            escala *= 0.1;
            tiene_dig = true;
            i += 1;
        }
    }
    if !tiene_dig || i == inicio {
        None
    } else {
        Some((int_part as f64 + frac, i))
    }
}

/// Parsea `SwapTotal:` y `SwapFree:` de `/proc/meminfo` en `struct xsw_usage` (32 bytes).
pub fn parsear_meminfo_swap(texto: &[u8]) -> [u8; 32] {
    let mut tot: u64 = 0;
    let mut fr: u64 = 0;
    for linea in texto.split(|&b| b == b'\n') {
        if let Some(rest) = linea.strip_prefix(b"SwapTotal:") {
            if let Some((v, _)) = parsear_u64_espacios(rest) {
                tot = v;
            }
        } else if let Some(rest) = linea.strip_prefix(b"SwapFree:") {
            if let Some((v, _)) = parsear_u64_espacios(rest) {
                fr = v;
            }
        }
    }
    let mut x = [0u8; 32];
    x[0..8].copy_from_slice(&(tot.saturating_mul(1024)).to_ne_bytes());
    x[8..16].copy_from_slice(&(fr.saturating_mul(1024)).to_ne_bytes());
    x[16..24].copy_from_slice(&(tot.saturating_sub(fr).saturating_mul(1024)).to_ne_bytes());
    x[24..28].copy_from_slice(&4096u32.to_ne_bytes());
    x[28..32].copy_from_slice(&1u32.to_ne_bytes());
    x
}

fn parsear_u64_espacios(s: &[u8]) -> Option<(u64, usize)> {
    let mut i = 0usize;
    while i < s.len() && s[i].is_ascii_whitespace() {
        i += 1;
    }
    let d0 = i;
    let mut v = 0u64;
    while i < s.len() && s[i].is_ascii_digit() {
        v = v.wrapping_mul(10).wrapping_add(u64::from(s[i] - b'0'));
        i += 1;
    }
    if i == d0 { None } else { Some((v, i)) }
}

fn parsear_i32_espacios(s: &[u8]) -> Option<(i32, usize)> {
    let mut i = 0usize;
    while i < s.len() && s[i].is_ascii_whitespace() {
        i += 1;
    }
    let neg = if i < s.len() && s[i] == b'-' {
        i += 1;
        true
    } else {
        false
    };
    let d0 = i;
    let mut v = 0i64;
    while i < s.len() && s[i].is_ascii_digit() {
        v = v.wrapping_mul(10).wrapping_add(i64::from(s[i] - b'0'));
        i += 1;
    }
    if i == d0 {
        None
    } else {
        Some((if neg { -v } else { v } as i32, i))
    }
}

/// Extrae `euid` de `TAHOE_CRED=ruid,euid,...` dentro de `/proc/<pid>/environ`.
pub fn extraer_euid_environ(env: &[u8]) -> u32 {
    for entry in env.split(|&b| b == 0) {
        if let Some(rest) = entry.strip_prefix(b"TAHOE_CRED=") {
            if let Some((_, next)) = parsear_u64_espacios(rest) {
                if rest.get(next) == Some(&b',') {
                    if let Some((euid, _)) = parsear_u64_espacios(&rest[next + 1..]) {
                        return euid as u32;
                    }
                }
            }
        }
    }
    0
}

/// Extrae los argumentos del invitado (`argv[3..]`) de `/proc/<pid>/cmdline`, quitando `root`
/// al principio de `argv[3]`, y los escribe separados por NUL en `out`. Devuelve `(argc, len)`.
pub fn extraer_guest_argv(cmdline: &[u8], root: &[u8], out: &mut [u8]) -> (i32, usize) {
    let mut idx = 0usize;
    let mut argc = 0i32;
    let mut o = 0usize;
    let mut pos = 0usize;
    while pos < cmdline.len() {
        let rel = cmdline[pos..].iter().position(|&b| b == 0).unwrap_or(cmdline.len() - pos);
        let arg = &cmdline[pos..pos + rel];
        if idx >= 3 {
            let mut g = arg;
            if idx == 3 && !root.is_empty() && arg.starts_with(root) && arg.get(root.len()) == Some(&b'/') {
                g = &arg[root.len()..];
            }
            if o + g.len() + 1 > out.len() {
                break;
            }
            out[o..o + g.len()].copy_from_slice(g);
            out[o + g.len()] = 0;
            o += g.len() + 1;
            argc += 1;
        }
        pos += rel + 1;
        idx += 1;
    }
    (argc, o)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcStatInfo {
    pub comm_stat: [u8; 16],
    pub state: u8,
    pub ppid: i32,
    pub pgrp: i32,
    pub sess: i32,
    pub tty: i32,
    pub tpgid: i32,
    pub start_ticks: u64,
}

/// Parsea `/proc/<pid>/stat` extrayendo `comm`, estado, `ppid`, `pgrp`, `sess`, `tty`, `tpgid`
/// y el campo 22 (`starttime` en ticks).
pub fn parsear_proc_stat(buf: &[u8]) -> Option<ProcStatInfo> {
    let lp = buf.iter().position(|&b| b == b'(')?;
    let rp = buf.iter().rposition(|&b| b == b')')?;
    if rp <= lp || rp + 2 >= buf.len() {
        return None;
    }
    let mut comm_stat = [0u8; 16];
    let cslice = &buf[lp + 1..rp];
    let clen = cslice.len().min(16);
    comm_stat[..clen].copy_from_slice(&cslice[..clen]);

    let rest = &buf[rp + 2..];
    let state = *rest.first()?;
    let mut p = 1usize;
    let (ppid, d1) = parsear_i32_espacios(&rest[p..]).unwrap_or((0, 0));
    p += d1;
    let (pgrp, d2) = parsear_i32_espacios(&rest[p..]).unwrap_or((0, 0));
    p += d2;
    let (sess, d3) = parsear_i32_espacios(&rest[p..]).unwrap_or((0, 0));
    p += d3;
    let (tty, d4) = parsear_i32_espacios(&rest[p..]).unwrap_or((0, 0));
    p += d4;
    let (tpgid, _) = parsear_i32_espacios(&rest[p..]).unwrap_or((-1, 0));

    let mut start_ticks = 0u64;
    let mut fi = 3;
    for (idx, &b) in rest.iter().enumerate() {
        if b == b' ' {
            fi += 1;
            if fi == 22 {
                if let Some((v, _)) = parsear_u64_espacios(&rest[idx + 1..]) {
                    start_ticks = v;
                }
                break;
            }
        }
    }

    Some(ProcStatInfo {
        comm_stat,
        state,
        ppid,
        pgrp,
        sess,
        tty,
        tpgid,
        start_ticks,
    })
}

/// Codifica los 648 bytes de `struct kinfo_proc` de Darwin x86_64.
#[allow(clippy::too_many_arguments)]
pub fn codificar_kinfo_proc(
    pid: i32,
    info: &ProcStatInfo,
    comm: &[u8; 16],
    uid: u32,
    tdev: i32,
    start_sec: i64,
    start_usec: i32,
) -> [u8; KPROC_SIZE] {
    let mut o = [0u8; KPROC_SIZE];
    o[0..8].copy_from_slice(&start_sec.to_ne_bytes());
    o[8..12].copy_from_slice(&start_usec.to_ne_bytes());
    let mut p_flag: i32 = 0x4 | 0x2; // P_LP64 | P_CONTROLT
    if info.tty == 0 {
        p_flag &= !0x2;
    }
    let stat: u8 = match info.state {
        b'Z' => 5,
        b'T' => 4,
        b'S' | b'D' => 3,
        _ => 2,
    };
    o[32..36].copy_from_slice(&p_flag.to_ne_bytes());
    o[36] = stat;
    o[40..44].copy_from_slice(&pid.to_ne_bytes());
    o[243..259].copy_from_slice(comm);
    // e_pcred: ruid, svuid, rgid, svgid
    o[392..396].copy_from_slice(&uid.to_ne_bytes());
    o[396..400].copy_from_slice(&uid.to_ne_bytes());
    // rgid/svgid = 0
    // e_ucred.cr_uid
    o[420..424].copy_from_slice(&uid.to_ne_bytes());
    o[560..564].copy_from_slice(&info.ppid.to_ne_bytes());
    o[564..568].copy_from_slice(&info.pgrp.to_ne_bytes());
    o[572..576].copy_from_slice(&tdev.to_ne_bytes());
    o[576..580].copy_from_slice(&info.tpgid.to_ne_bytes());
    if info.sess == pid {
        o[612..616].copy_from_slice(&2i32.to_ne_bytes()); // EPROC_SLEADER
    }
    o
}

#[inline]
pub fn sa_rlen(l: usize) -> usize {
    (l + 3) & !3
}

pub fn dflags(linux_flags: u32) -> u32 {
    let mut d = linux_flags & 0x3ff;
    if linux_flags & IFF_MULTICAST != 0 {
        d |= 0x8000;
    }
    d |= 0x800; // IFF_SIMPLEX
    d
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RutaProc<'a> {
    pub iface: &'a [u8],
    pub dst: u32,
    pub gw: u32,
    pub flags: u32,
    pub mask: u32,
}

/// Parsea una línea de `/proc/net/route`: `Iface Dest Gateway Flags RefCnt Use Metric Mask ...`.
pub fn parsear_ruta_proc(linea: &[u8]) -> Option<RutaProc<'_>> {
    let mut cols = linea.split(|&b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n').filter(|c| !c.is_empty());
    let iface = cols.next()?;
    let dst = parsear_hex_u32(cols.next()?)?;
    let gw = parsear_hex_u32(cols.next()?)?;
    let flags = parsear_hex_u32(cols.next()?)?;
    let _refc = cols.next()?;
    let _use = cols.next()?;
    let _met = cols.next()?;
    let mask = parsear_hex_u32(cols.next()?)?;
    Some(RutaProc { iface, dst, gw, flags, mask })
}

fn parsear_hex_u32(s: &[u8]) -> Option<u32> {
    if s.is_empty() {
        return None;
    }
    let mut v = 0u32;
    for &b in s {
        let d = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => return None,
        };
        v = v.wrapping_mul(16).wrapping_add(u32::from(d));
    }
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smbios_y_boot_session() {
        let json = br#"{"modelo": "iMac20,2", "serie": "C02XYZ"}"#;
        assert_eq!(smbios_buscar(json, b"modelo"), Some(b"iMac20,2".as_slice()));
        assert_eq!(smbios_buscar(json, b"serie"), Some(b"C02XYZ".as_slice()));
        assert_eq!(smbios_buscar(json, b"falta"), None);
        assert_eq!(smbios_target_por_modelo(b"iMac20,2", false), b"J185F");
        assert_eq!(smbios_target_por_modelo(b"iMac20,2", true), b"J185fAP");
        assert_eq!(smbios_target_por_modelo(b"Desconocido", true), b"J152fAP");

        let mut bs = [0u8; 40];
        let mut sb = [0u8; 16];
        inicializar_boot_session(b"abcdef01-2345-4678-9abc-def012345678\n", &mut bs, &mut sb);
        assert_eq!(&bs[..36], b"ABCDEF01-2345-4678-9ABC-DEF012345678");
        assert_eq!(&sb[..12], b".sb-abcdef01");

        let antes = bs;
        mezclar_boot_session(&mut bs, b"12345");
        assert_eq!(&bs[..24], &antes[..24]);
        assert_ne!(&bs[24..36], &antes[24..36]);
    }

    #[test]
    fn recorrido_completo_de_mib_en_orden_estricto() {
        let mut cur: Option<[i32; 2]> = siguiente_mib(&[]);
        let mut vistos = 0usize;
        while let Some(m) = cur {
            vistos += 1;
            let sig = siguiente_mib(&m);
            if let Some(s) = sig {
                assert!((s[0], s[1]) > (m[0], m[1]));
            }
            cur = sig;
        }
        assert_eq!(vistos, TABLA.len());
        assert!(buscar_por_nombre(b"hw.memsize").is_some());
        assert!(buscar_por_mib(CTL_HW, 24).is_some());
        assert!(vfsconf_por_tipo(0x1d).is_some());
        assert!(vfsconf_por_tipo(0x99).is_none());
    }

    #[test]
    fn parsers_proc_loadavg_swap_y_route() {
        let la = parsear_loadavg(b"1.50 0.25 0.00 1/200 999\n");
        assert_eq!(u32::from_ne_bytes([la[0], la[1], la[2], la[3]]), 3072);
        assert_eq!(u32::from_ne_bytes([la[4], la[5], la[6], la[7]]), 512);
        assert_eq!(i64::from_ne_bytes(la[16..24].try_into().unwrap()), 2048);

        let sw = parsear_meminfo_swap(b"MemTotal: 1000 kB\nSwapTotal: 100 kB\nSwapFree: 40 kB\n");
        assert_eq!(u64::from_ne_bytes(sw[0..8].try_into().unwrap()), 102400);
        assert_eq!(u64::from_ne_bytes(sw[8..16].try_into().unwrap()), 40960);
        assert_eq!(u64::from_ne_bytes(sw[16..24].try_into().unwrap()), 61440);

        assert_eq!(extraer_euid_environ(b"A=1\0TAHOE_CRED=0,501,0,0,0,0\0B=2\0"), 501);

        let cmd = b"tahoe-run\0/c\0/d\0/root/bin/ls\0-la\0";
        let mut av = [0u8; 64];
        let (argc, len) = extraer_guest_argv(cmd, b"/root", &mut av);
        assert_eq!(argc, 2);
        assert_eq!(&av[..len], b"/bin/ls\0-la\0");

        let st_line = b"42 (mi (app)) S 1 42 42 0 -1 4194304 1 0 0 0 0 0 0 0 20 0 1 0 123456 0 0";
        let info = parsear_proc_stat(st_line).unwrap();
        assert_eq!((info.state, info.ppid, info.pgrp, info.sess, info.start_ticks), (b'S', 1, 42, 42, 123456));
        let kinfo = codificar_kinfo_proc(42, &info, &info.comm_stat, 501, -1, 1700000000, 500);
        assert_eq!(i32::from_ne_bytes(kinfo[40..44].try_into().unwrap()), 42);
        assert_eq!(u32::from_ne_bytes(kinfo[420..424].try_into().unwrap()), 501);
        assert_eq!(i32::from_ne_bytes(kinfo[612..616].try_into().unwrap()), 2);

        let rt = parsear_ruta_proc(b"eth0\t00000000\t0102A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n").unwrap();
        assert_eq!((rt.iface, rt.dst, rt.gw, rt.flags, rt.mask), (b"eth0".as_slice(), 0, 0x0102_a8c0, 3, 0));
    }
}
