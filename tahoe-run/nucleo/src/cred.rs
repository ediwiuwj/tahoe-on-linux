//! Credenciales de proceso emuladas (uid/gid real, efectivo y guardado, grupos),
//! sesión de auditoría BSM (`auditinfo_addr_t`) y reglas de `identitysvc` de XNU.
//!
//! Este módulo contiene exclusivamente lógica pura y serialización de estructuras Darwin
//! sin `unsafe`; el acceso a memoria invitada, el archivo compartido de sesiones en `/dev/shm`
//! y el registro de syscalls viven en `cred_ffi.rs`.
#![forbid(unsafe_code)]

pub const NGROUPS_MAX: usize = 16;
/// Primera sesión asignada por XNU (`ASSIGNED_ASID_MIN`).
pub const AU_DEFAULT_ASID: u32 = 100_000;
/// Tamaño de `auditinfo_addr_t` en Darwin x86_64.
pub const AUDITINFO_LEN: usize = 0x30;
/// Número de ranuras en la tabla hash lineal compartida de sesiones.
pub const SES_N: usize = 512;

pub const EPERM: i32 = 1;
pub const EINVAL: i32 = 22;

/// Acción a realizar por el adaptador FFI para `identitysvc(opcode, mensaje)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccionIdentitySvc {
    Devolver(i32),
    EscribirTamanosCache([u32; 2]),
    DormirTrabajador,
}

/// Estado por proceso de credenciales y sesión de auditoría.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EstadoCred {
    pub ruid: u32,
    pub euid: u32,
    pub svuid: u32,
    pub rgid: u32,
    pub egid: u32,
    pub svgid: u32,
    pub groups: [u32; NGROUPS_MAX],
    pub ngroups: usize,
    pub au_auid: u32,
    pub au_asid: u32,
    pub au_mask: [u32; 2],
    pub au_flags: u64,
    pub au_tid: [u8; 24],
    pub spawn_asid: u32,
}

impl EstadoCred {
    pub const fn nuevo() -> Self {
        Self {
            ruid: 0,
            euid: 0,
            svuid: 0,
            rgid: 0,
            egid: 0,
            svgid: 0,
            groups: [0; NGROUPS_MAX],
            ngroups: 1, // como root: grupo 0
            au_auid: u32::MAX,
            au_asid: AU_DEFAULT_ASID,
            au_mask: [0, 0],
            au_flags: 0,
            // `au_tid_addr_t`: `at_port` (0..4), `at_type = AU_IPv4 (4)` (4..8), `at_addr` (8..24).
            au_tid: [
                0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
            spawn_asid: 0,
        }
    }

    /// `setuid`: root cambia los tres; sin privilegio, solo `euid` hacia `ruid` o `svuid`.
    pub fn setuid(&mut self, u: u32) -> Result<(), i32> {
        if self.euid == 0 {
            self.ruid = u;
            self.euid = u;
            self.svuid = u;
            return Ok(());
        }
        if u == self.ruid || u == self.svuid {
            self.euid = u;
            return Ok(());
        }
        Err(EPERM)
    }

    pub fn seteuid(&mut self, u: u32) -> Result<(), i32> {
        if self.euid != 0 && u != self.ruid && u != self.svuid {
            return Err(EPERM);
        }
        self.euid = u;
        Ok(())
    }

    pub fn setgid(&mut self, g: u32) -> Result<(), i32> {
        if self.euid == 0 {
            self.rgid = g;
            self.egid = g;
            self.svgid = g;
            return Ok(());
        }
        if g == self.rgid || g == self.svgid {
            self.egid = g;
            return Ok(());
        }
        Err(EPERM)
    }

    pub fn setegid(&mut self, g: u32) -> Result<(), i32> {
        if self.euid != 0 && g != self.rgid && g != self.svgid {
            return Err(EPERM);
        }
        self.egid = g;
        Ok(())
    }

    /// `setreuid(real, efectivo)`: `u32::MAX` (`-1`) deja el campo sin cambios.
    pub fn setreuid(&mut self, r: u32, e: u32) -> Result<(), i32> {
        if self.euid != 0
            && ((r != u32::MAX && r != self.ruid && r != self.euid)
                || (e != u32::MAX && e != self.ruid && e != self.euid && e != self.svuid))
        {
            return Err(EPERM);
        }
        if r != u32::MAX {
            self.ruid = r;
        }
        if e != u32::MAX {
            self.euid = e;
        }
        if r != u32::MAX || (e != u32::MAX && e != self.ruid) {
            self.svuid = self.euid;
        }
        Ok(())
    }

    /// `setregid(real, efectivo)`: `u32::MAX` (`-1`) deja el campo sin cambios.
    pub fn setregid(&mut self, r: u32, e: u32) -> Result<(), i32> {
        if self.euid != 0
            && ((r != u32::MAX && r != self.rgid && r != self.egid)
                || (e != u32::MAX && e != self.rgid && e != self.egid && e != self.svgid))
        {
            return Err(EPERM);
        }
        if r != u32::MAX {
            self.rgid = r;
        }
        if e != u32::MAX {
            self.egid = e;
        }
        if r != u32::MAX || (e != u32::MAX && e != self.rgid) {
            self.svgid = self.egid;
        }
        Ok(())
    }

    pub fn setgroups(&mut self, lista: &[u32]) -> Result<(), i32> {
        if self.euid != 0 {
            return Err(EPERM);
        }
        if lista.len() > NGROUPS_MAX {
            return Err(EINVAL);
        }
        self.groups[..lista.len()].copy_from_slice(lista);
        self.ngroups = lista.len();
        Ok(())
    }

    /// Serializa `auditinfo_addr_t` (48 bytes).
    ///
    /// Se conserva la diferencia histórica del C original: `getaudit_addr` dejaba los 24 bytes
    /// de terminal a cero (`incluir_tid = false`), mientras que el registro compartido de
    /// sesiones (`ses_mine` / `auditon`) incluye `au_tid` (`incluir_tid = true`).
    pub fn codificar_auditinfo(&self, incluir_tid: bool) -> [u8; AUDITINFO_LEN] {
        let mut a = [0u8; AUDITINFO_LEN];
        a[0..4].copy_from_slice(&self.au_auid.to_ne_bytes());
        a[4..8].copy_from_slice(&self.au_mask[0].to_ne_bytes());
        a[8..12].copy_from_slice(&self.au_mask[1].to_ne_bytes());
        if incluir_tid {
            a[12..36].copy_from_slice(&self.au_tid);
            // XNU garantiza `at_type` válido (`AU_IPv4 = 4`) para que `libbsm::au_to_me()` no falle.
            if u32::from_ne_bytes([a[16], a[17], a[18], a[19]]) == 0 {
                a[16..20].copy_from_slice(&4u32.to_ne_bytes());
            }
        }
        a[36..40].copy_from_slice(&self.au_asid.to_ne_bytes());
        a[40..48].copy_from_slice(&self.au_flags.to_ne_bytes());
        a
    }

    /// Aplica `setaudit_addr` sobre un búfer de 48 bytes leído del invitado y escribe el `asid`
    /// asignado de vuelta en `buf[36..40]` (como hace XNU).
    pub fn aplicar_setaudit_addr(&mut self, buf: &mut [u8; AUDITINFO_LEN], pid: u32) -> Result<(), i32> {
        if self.euid != 0 {
            return Err(EPERM);
        }
        let auid = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]);
        let m0 = u32::from_ne_bytes([buf[4], buf[5], buf[6], buf[7]]);
        let m1 = u32::from_ne_bytes([buf[8], buf[9], buf[10], buf[11]]);
        let asid = u32::from_ne_bytes([buf[36], buf[37], buf[38], buf[39]]);
        let fl = u64::from_ne_bytes([
            buf[40], buf[41], buf[42], buf[43], buf[44], buf[45], buf[46], buf[47],
        ]);
        self.au_auid = auid;
        self.au_mask = [m0, m1];
        self.au_flags = fl;
        self.au_asid = if asid == u32::MAX {
            AU_DEFAULT_ASID.wrapping_add(pid)
        } else {
            asid
        };
        buf[36..40].copy_from_slice(&self.au_asid.to_ne_bytes());
        self.au_tid.copy_from_slice(&buf[12..36]);
        Ok(())
    }

    pub fn setauid(&mut self, v: u32) -> Result<(), i32> {
        if self.euid != 0 {
            return Err(EPERM);
        }
        self.au_auid = v;
        Ok(())
    }

    /// Decide la respuesta de `identitysvc(op, msg)`.
    pub fn identitysvc(&self, op: u32) -> AccionIdentitySvc {
        if op == 0 {
            return if self.euid == 0 {
                AccionIdentitySvc::Devolver(0)
            } else {
                AccionIdentitySvc::Devolver(-EPERM)
            };
        }
        if op & 4 != 0 {
            return AccionIdentitySvc::Devolver(0);
        }
        if op & 8 != 0 {
            return AccionIdentitySvc::EscribirTamanosCache([100, 100]);
        }
        if op & (16 | 32) != 0 {
            return if self.euid == 0 {
                AccionIdentitySvc::Devolver(0)
            } else {
                AccionIdentitySvc::Devolver(-EPERM)
            };
        }
        if op & 2 != 0 {
            return AccionIdentitySvc::DormirTrabajador;
        }
        if op & 1 != 0 {
            return AccionIdentitySvc::Devolver(0);
        }
        AccionIdentitySvc::Devolver(-EINVAL)
    }

    /// Carga `TAHOE_CRED=ruid,euid,svuid,rgid,egid,svgid[,g1,...][/auid,asid[,m0[,m1[,flags]]]]`.
    /// Conserva la semántica de `strtoul` + `sscanf` del C original.
    pub fn cargar_env(&mut self, valor: &[u8]) {
        let mut x = [0u64; 6 + NGROUPS_MAX];
        let mut n = 0usize;
        let mut pos = 0usize;
        while pos < valor.len() && n < x.len() {
            let (v, next) = parsear_u64_decimal(valor, pos);
            x[n] = v;
            n += 1;
            if next < valor.len() && valor[next] == b',' {
                pos = next + 1;
            } else {
                break;
            }
        }
        if n < 6 {
            return;
        }
        self.ruid = x[0] as u32;
        self.euid = x[1] as u32;
        self.svuid = x[2] as u32;
        self.rgid = x[3] as u32;
        self.egid = x[4] as u32;
        self.svgid = x[5] as u32;
        self.ngroups = n - 6;
        for i in 0..self.ngroups {
            self.groups[i] = x[6 + i] as u32;
        }

        if let Some(slash) = valor.iter().position(|&b| b == b'/') {
            let resto = &valor[slash + 1..];
            if let Some((u, s, m0, m1, f)) = parsear_auditoria(resto) {
                self.au_auid = u;
                self.au_asid = s;
                self.au_mask = [m0, m1];
                self.au_flags = f;
            }
        }
    }

    /// Formatea `TAHOE_CRED=...` terminado en NUL en `out`. Si `spawn_asid` difiere de `au_asid`,
    /// aplica los campos de `sesion_spawn` (cuando existe en el registro compartido).
    pub fn formatear_env(
        &self,
        sesion_spawn: Option<&[u8; AUDITINFO_LEN]>,
        out: &mut [u8],
    ) -> usize {
        if out.is_empty() {
            return 0;
        }
        let mut w = EscritorC::nuevo(out);
        w.str(b"TAHOE_CRED=");
        w.u32(self.ruid);
        for v in [self.euid, self.svuid, self.rgid, self.egid, self.svgid] {
            w.byte(b',');
            w.u32(v);
        }
        for &g in &self.groups[..self.ngroups] {
            w.byte(b',');
            w.u32(g);
        }

        let mut auid = self.au_auid;
        let mut asid = self.au_asid;
        let mut m0 = self.au_mask[0];
        let mut m1 = self.au_mask[1];
        let mut fl = self.au_flags;
        if self.spawn_asid != 0 && self.spawn_asid != self.au_asid {
            asid = self.spawn_asid;
            if let Some(a) = sesion_spawn {
                auid = u32::from_ne_bytes([a[0], a[1], a[2], a[3]]);
                m0 = u32::from_ne_bytes([a[4], a[5], a[6], a[7]]);
                m1 = u32::from_ne_bytes([a[8], a[9], a[10], a[11]]);
                fl = u64::from_ne_bytes([
                    a[40], a[41], a[42], a[43], a[44], a[45], a[46], a[47],
                ]);
            }
        }
        w.byte(b'/');
        w.u32(auid);
        w.byte(b',');
        w.u32(asid);
        w.byte(b',');
        w.u32(m0);
        w.byte(b',');
        w.u32(m1);
        w.byte(b',');
        w.u64(fl);
        w.terminar()
    }
}

/// Parsea un entero sin signo en base 10 como `strtoul(s, &end, 10)` (acepta espacios iniciales).
fn parsear_u64_decimal(s: &[u8], mut i: usize) -> (u64, usize) {
    while i < s.len() && s[i].is_ascii_whitespace() {
        i += 1;
    }
    let inicio = i;
    if i < s.len() && s[i] == b'+' {
        i += 1;
    }
    let dig_inicio = i;
    let mut val = 0u64;
    while i < s.len() && s[i].is_ascii_digit() {
        val = val.wrapping_mul(10).wrapping_add(u64::from(s[i] - b'0'));
        i += 1;
    }
    if i == dig_inicio {
        (0, inicio)
    } else {
        (val, i)
    }
}

/// Equivalente a `sscanf(s, "%u,%u,%u,%u,%llu", ...) >= 2`.
fn parsear_auditoria(s: &[u8]) -> Option<(u32, u32, u32, u32, u64)> {
    let mut vals = [0u64; 5];
    let mut pos = 0usize;
    let mut count = 0usize;
    for slot in &mut vals {
        let mut p = pos;
        while p < s.len() && s[p].is_ascii_whitespace() {
            p += 1;
        }
        let neg = if p < s.len() && s[p] == b'-' {
            p += 1;
            true
        } else {
            if p < s.len() && s[p] == b'+' {
                p += 1;
            }
            false
        };
        let dig = p;
        let mut v = 0u64;
        while p < s.len() && s[p].is_ascii_digit() {
            v = v.wrapping_mul(10).wrapping_add(u64::from(s[p] - b'0'));
            p += 1;
        }
        if p == dig {
            break;
        }
        *slot = if neg { v.wrapping_neg() } else { v };
        count += 1;
        if count == 5 {
            break;
        }
        if p < s.len() && s[p] == b',' {
            pos = p + 1;
        } else {
            break;
        }
    }
    if count >= 2 {
        Some((vals[0] as u32, vals[1] as u32, vals[2] as u32, vals[3] as u32, vals[4]))
    } else {
        None
    }
}

struct EscritorC<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl<'a> EscritorC<'a> {
    fn nuevo(buf: &'a mut [u8]) -> Self {
        Self { buf, len: 0 }
    }

    fn cap_util(&self) -> usize {
        self.buf.len().saturating_sub(1)
    }

    fn byte(&mut self, b: u8) {
        if self.len < self.cap_util() {
            self.buf[self.len] = b;
            self.len += 1;
        }
    }

    fn str(&mut self, s: &[u8]) {
        for &b in s {
            self.byte(b);
        }
    }

    fn u32(&mut self, v: u32) {
        self.u64(u64::from(v));
    }

    fn u64(&mut self, mut v: u64) {
        let mut tmp = [0u8; 20];
        let mut k = tmp.len();
        loop {
            k -= 1;
            tmp[k] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        self.str(&tmp[k..]);
    }

    fn terminar(self) -> usize {
        if !self.buf.is_empty() {
            self.buf[self.len] = 0;
        }
        self.len
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transiciones_setuid_seteuid_y_setreuid() {
        let mut c = EstadoCred::nuevo();
        // Como root: setuid cambia real, efectivo y guardado.
        assert_eq!(c.setuid(501), Ok(()));
        assert_eq!((c.ruid, c.euid, c.svuid), (501, 501, 501));
        // Sin privilegio: rechaza otro uid con EPERM.
        assert_eq!(c.setuid(0), Err(EPERM));
        assert_eq!(c.seteuid(0), Err(EPERM));
        assert_eq!(c.setuid(501), Ok(()));

        // Root cambia solo euid -> puede volver a root porque ruid=0.
        let mut c2 = EstadoCred::nuevo();
        assert_eq!(c2.seteuid(501), Ok(()));
        assert_eq!((c2.ruid, c2.euid, c2.svuid), (0, 501, 0));
        assert_eq!(c2.seteuid(0), Ok(()));
        assert_eq!(c2.euid, 0);

        // setreuid con -1 preserva el campo y actualiza svuid cuando corresponde.
        let mut c3 = EstadoCred::nuevo();
        assert_eq!(c3.setreuid(u32::MAX, 501), Ok(()));
        assert_eq!((c3.ruid, c3.euid, c3.svuid), (0, 501, 501));
        assert_eq!(c3.setreuid(501, u32::MAX), Ok(()));
        assert_eq!((c3.ruid, c3.euid, c3.svuid), (501, 501, 501));
        assert_eq!(c3.setreuid(0, u32::MAX), Err(EPERM));
    }

    #[test]
    fn transiciones_gid_y_grupos() {
        let mut c = EstadoCred::nuevo();
        assert_eq!(c.setgroups(&[0, 20, 80]), Ok(()));
        assert_eq!(c.ngroups, 3);
        assert_eq!(&c.groups[..3], &[0, 20, 80]);
        assert_eq!(c.setgroups(&[0; NGROUPS_MAX + 1]), Err(EINVAL));

        assert_eq!(c.setgid(20), Ok(()));
        assert_eq!((c.rgid, c.egid, c.svgid), (20, 20, 20));
        assert_eq!(c.setregid(u32::MAX, 80), Ok(()));
        assert_eq!((c.rgid, c.egid, c.svgid), (20, 80, 80));

        // Al perder root (euid != 0), setgroups devuelve EPERM y setgid solo permite rgid/svgid.
        assert_eq!(c.setuid(501), Ok(()));
        assert_eq!(c.setgroups(&[0]), Err(EPERM));
        assert_eq!(c.setgid(99), Err(EPERM));
        assert_eq!(c.setgid(20), Ok(()));
        assert_eq!(c.setegid(80), Ok(()));
    }

    #[test]
    fn roundtrip_tahoe_cred_y_spawn_asid() {
        let mut c = EstadoCred::nuevo();
        c.cargar_env(b"501,502,503,20,21,22,20,80,12/501,100042,7,8,999");
        assert_eq!((c.ruid, c.euid, c.svuid), (501, 502, 503));
        assert_eq!((c.rgid, c.egid, c.svgid), (20, 21, 22));
        assert_eq!(c.ngroups, 3);
        assert_eq!(&c.groups[..3], &[20, 80, 12]);
        assert_eq!((c.au_auid, c.au_asid, c.au_mask, c.au_flags), (501, 100_042, [7, 8], 999));

        let mut out = [0u8; 256];
        let n = c.formatear_env(None, &mut out);
        assert_eq!(&out[..n], b"TAHOE_CRED=501,502,503,20,21,22,20,80,12/501,100042,7,8,999");

        // Con spawn_asid diferente, adopta los datos de esa sesión.
        c.spawn_asid = 100_777;
        let mut ses = [0u8; AUDITINFO_LEN];
        ses[0..4].copy_from_slice(&505u32.to_ne_bytes());
        ses[4..8].copy_from_slice(&11u32.to_ne_bytes());
        ses[8..12].copy_from_slice(&12u32.to_ne_bytes());
        ses[36..40].copy_from_slice(&100_777u32.to_ne_bytes());
        ses[40..48].copy_from_slice(&0x1020u64.to_ne_bytes());
        let n2 = c.formatear_env(Some(&ses), &mut out);
        assert_eq!(&out[..n2], b"TAHOE_CRED=501,502,503,20,21,22,20,80,12/505,100777,11,12,4128");

        // Búfer pequeño trunca sin desbordar y deja NUL final.
        let mut corto = [0xffu8; 16];
        let nc = c.formatear_env(None, &mut corto);
        assert_eq!(nc, 15);
        assert_eq!(corto[15], 0);
        assert_eq!(&corto[..15], b"TAHOE_CRED=501,");

        // Cadena incompleta (< 6 números) no altera el estado.
        let mut c_mal = EstadoCred::nuevo();
        c_mal.cargar_env(b"1,2,3");
        assert_eq!(c_mal, EstadoCred::nuevo());
    }

    #[test]
    fn auditoria_layout_y_permisos() {
        let mut c = EstadoCred::nuevo();
        // Por omisión, `at_type` (bytes 16..20) es `AU_IPv4 = 4` para que `au_to_me()` funcione.
        let inicial = c.codificar_auditinfo(true);
        assert_eq!(u32::from_ne_bytes([inicial[16], inicial[17], inicial[18], inicial[19]]), 4);
        let mut buf = [0u8; AUDITINFO_LEN];
        buf[0..4].copy_from_slice(&501u32.to_ne_bytes());
        buf[4..8].copy_from_slice(&0x11u32.to_ne_bytes());
        buf[8..12].copy_from_slice(&0x22u32.to_ne_bytes());
        buf[12..36].fill(0x5a);
        buf[36..40].copy_from_slice(&u32::MAX.to_ne_bytes()); // AU_ASSIGN_ASID
        buf[40..48].copy_from_slice(&0x1234_5678u64.to_ne_bytes());

        assert_eq!(c.aplicar_setaudit_addr(&mut buf, 42), Ok(()));
        assert_eq!(c.au_asid, AU_DEFAULT_ASID + 42);
        assert_eq!(u32::from_ne_bytes([buf[36], buf[37], buf[38], buf[39]]), AU_DEFAULT_ASID + 42);

        // getaudit_addr deja el campo tid (12..36) a cero; ses_mine lo conserva.
        let sin_tid = c.codificar_auditinfo(false);
        assert_eq!(&sin_tid[12..36], &[0u8; 24]);
        let con_tid = c.codificar_auditinfo(true);
        assert_eq!(&con_tid[12..36], &[0x5au8; 24]);

        // Sin root: setaudit_addr y setauid fallan con EPERM.
        assert_eq!(c.setuid(501), Ok(()));
        assert_eq!(c.aplicar_setaudit_addr(&mut buf, 42), Err(EPERM));
        assert_eq!(c.setauid(0), Err(EPERM));
    }

    #[test]
    fn identitysvc_opcodes_y_permisos() {
        let mut c = EstadoCred::nuevo();
        assert_eq!(c.identitysvc(0), AccionIdentitySvc::Devolver(0));
        assert_eq!(c.identitysvc(4), AccionIdentitySvc::Devolver(0));
        assert_eq!(c.identitysvc(8), AccionIdentitySvc::EscribirTamanosCache([100, 100]));
        assert_eq!(c.identitysvc(16), AccionIdentitySvc::Devolver(0));
        assert_eq!(c.identitysvc(32), AccionIdentitySvc::Devolver(0));
        assert_eq!(c.identitysvc(2), AccionIdentitySvc::DormirTrabajador);
        assert_eq!(c.identitysvc(1), AccionIdentitySvc::Devolver(0));
        assert_eq!(c.identitysvc(64), AccionIdentitySvc::Devolver(-EINVAL));

        assert_eq!(c.setuid(501), Ok(()));
        assert_eq!(c.identitysvc(0), AccionIdentitySvc::Devolver(-EPERM));
        assert_eq!(c.identitysvc(16), AccionIdentitySvc::Devolver(-EPERM));
        assert_eq!(c.identitysvc(8), AccionIdentitySvc::EscribirTamanosCache([100, 100]));
    }
}
