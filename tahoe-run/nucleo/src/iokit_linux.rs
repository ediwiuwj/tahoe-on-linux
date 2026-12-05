//! Lógica pura del puente IOKit <-> Linux y reparto de espacio de volúmenes APFS (sin `unsafe`).
//!
//! Proporciona:
//! - análisis de `/etc/os-release`, `/proc/meminfo` y `/sys/class/power_supply/*` para poblar el
//!   árbol IOKit con datos vivos del anfitrión Linux (`TahoeLinuxHostBridge`, `AppleSmartBattery`);
//! - filtrado de dispositivos de bloque reales en `/sys/block`;
//! - extracción de `ProductBuildVersion` desde `SystemVersion.plist`;
//! - reparto proporcional alineado a 4 KiB de cuotas y consumo para los volúmenes APFS emulados
//!   (`System`, `Data`, `Preboot`), evitando que `diskutil apfs list` muestre `0 B`.
#![forbid(unsafe_code)]

/// Estado resumido de batería leído de `/sys/class/power_supply/BAT*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BateriaLinux {
    pub capacidad: u32,
    pub cargando: bool,
    pub llena: bool,
    pub externa: bool,
    pub ciclos: u32,
}

impl Default for BateriaLinux {
    fn default() -> Self {
        Self {
            capacidad: 100,
            cargando: false,
            llena: true,
            externa: true,
            ciclos: 1,
        }
    }
}

/// Extrae `PRETTY_NAME` (sin comillas) de `/etc/os-release`, o `NAME` si no existe.
pub fn parsear_os_release_nombre(texto: &[u8]) -> Option<&[u8]> {
    let mut fallback: Option<&[u8]> = None;
    for linea in texto.split(|&b| b == b'\n') {
        let l = recortar_espacios(linea);
        if let Some(v) = l.strip_prefix(b"PRETTY_NAME=") {
            return Some(quitar_comillas(v));
        }
        if fallback.is_none() {
            if let Some(v) = l.strip_prefix(b"NAME=") {
                fallback = Some(quitar_comillas(v));
            }
        }
    }
    fallback
}

/// Extrae una clave numérica en bytes desde `/proc/meminfo` (p. ej. `b"MemTotal:"` -> bytes).
pub fn parsear_meminfo_bytes(texto: &[u8], clave: &[u8]) -> Option<u64> {
    for linea in texto.split(|&b| b == b'\n') {
        let Some(resto) = linea.strip_prefix(clave) else {
            continue;
        };
        let mut i = 0usize;
        while i < resto.len() && (resto[i] == b' ' || resto[i] == b'\t') {
            i += 1;
        }
        let mut kb: u64 = 0;
        let mut hay = false;
        while i < resto.len() && resto[i].is_ascii_digit() {
            kb = kb.saturating_mul(10).saturating_add(u64::from(resto[i] - b'0'));
            hay = true;
            i += 1;
        }
        if hay {
            return Some(kb.saturating_mul(1024));
        }
    }
    None
}

/// Analiza un entero decimal sin signo ignorando espacios iniciales/finales.
pub fn parsear_u64_recortado(texto: &[u8]) -> Option<u64> {
    let s = recortar_espacios(texto);
    if s.is_empty() {
        return None;
    }
    let mut v: u64 = 0;
    let mut hay = false;
    for &b in s {
        if !b.is_ascii_digit() {
            break;
        }
        v = v.saturating_mul(10).saturating_add(u64::from(b - b'0'));
        hay = true;
    }
    if hay { Some(v) } else { None }
}

/// Interpreta archivos de `/sys/class/power_supply/BAT*` en un `BateriaLinux`.
pub fn parsear_bateria_sysfs(
    cap_txt: &[u8],
    status_txt: &[u8],
    cycles_txt: Option<&[u8]>,
    ac_online_txt: Option<&[u8]>,
) -> Option<BateriaLinux> {
    let cap = parsear_u64_recortado(cap_txt)?.min(100) as u32;
    let st = recortar_espacios(status_txt);
    let cargando = st.eq_ignore_ascii_case(b"Charging");
    let descargando = st.eq_ignore_ascii_case(b"Discharging");
    let llena = st.eq_ignore_ascii_case(b"Full") || (!cargando && !descargando && cap >= 99);
    let externa = match ac_online_txt.and_then(parsear_u64_recortado) {
        Some(v) => v != 0,
        None => !descargando,
    };
    let ciclos = cycles_txt.and_then(parsear_u64_recortado).unwrap_or(1) as u32;
    Some(BateriaLinux {
        capacidad: cap,
        cargando,
        llena,
        externa,
        ciclos,
    })
}

/// Indica si una entrada de `/sys/block` representa un disco físico/virtual relevante (omite `loop*`,
/// `ram*`, `zram*`, `dm-*` vacíos y `.`/`..`).
pub fn es_bloque_linux_visible(nombre: &[u8]) -> bool {
    if nombre.is_empty() || nombre == b"." || nombre == b".." {
        return false;
    }
    !(nombre.starts_with(b"loop") || nombre.starts_with(b"ram") || nombre.starts_with(b"zram"))
}

/// Extrae `<key>clave</key>` -> `<string>...</string>` de un plist XML simple.
pub fn extraer_clave_plist<'a>(xml: &'a [u8], clave: &[u8]) -> Option<&'a [u8]> {
    let mut aguja = [0u8; 96];
    let n = 5 + clave.len() + 6;
    if clave.is_empty() || n > aguja.len() {
        return None;
    }
    aguja[..5].copy_from_slice(b"<key>");
    aguja[5..5 + clave.len()].copy_from_slice(clave);
    aguja[5 + clave.len()..n].copy_from_slice(b"</key>");
    let pos = buscar_subslice(xml, &aguja[..n])?;
    let tras = &xml[pos + n..];
    let ini = buscar_subslice(tras, b"<string>")? + b"<string>".len();
    let cuerpo = &tras[ini..];
    let fin = buscar_subslice(cuerpo, b"</string>")?;
    let val = recortar_espacios(&cuerpo[..fin]);
    if val.is_empty() || val.len() > 32 {
        None
    } else {
        Some(val)
    }
}

/// Extrae `<key>ProductBuildVersion</key>` -> `<string>...</string>` de `SystemVersion.plist`.
pub fn extraer_build_version_plist(xml: &[u8]) -> Option<&[u8]> {
    extraer_clave_plist(xml, b"ProductBuildVersion")
}

/// Extrae `<key>ProductVersion</key>` -> `<string>...</string>` de `SystemVersion.plist`.
pub fn extraer_product_version_plist(xml: &[u8]) -> Option<&[u8]> {
    extraer_clave_plist(xml, b"ProductVersion")
}

/// Recorta una versión `A.B.C` a `A.B` (p. ej. `26.7.3` -> `26.7`); si tiene menos puntos la deja igual.
pub fn version_mayor_menor(ver: &[u8]) -> &[u8] {
    let mut puntos = 0usize;
    for (i, &b) in ver.iter().enumerate() {
        if b == b'.' {
            puntos += 1;
            if puntos == 2 {
                return &ver[..i];
            }
        }
    }
    ver
}

/// Analiza una dirección MAC en formato `aa:bb:cc:dd:ee:ff` desde `/sys/class/net/<if>/address`.
pub fn parsear_mac_linux(txt: &[u8]) -> Option<[u8; 6]> {
    let s = recortar_espacios(txt);
    let mut out = [0u8; 6];
    let mut i = 0usize;
    for parte in s.split(|&b| b == b':') {
        if i >= 6 || parte.is_empty() || parte.len() > 2 {
            return None;
        }
        let mut v = 0u8;
        for &b in parte {
            let d = match b {
                b'0'..=b'9' => b - b'0',
                b'a'..=b'f' => b - b'a' + 10,
                b'A'..=b'F' => b - b'A' + 10,
                _ => return None,
            };
            v = (v << 4) | d;
        }
        out[i] = v;
        i += 1;
    }
    if i == 6 && out != [0; 6] { Some(out) } else { None }
}

/// Analiza un archivo `volsize` (`data <bytes>\npreboot <bytes>\n`).
pub fn parsear_volsize_texto(texto: &[u8]) -> Option<(u64, u64)> {
    let mut data: Option<u64> = None;
    let mut preboot: Option<u64> = None;
    for linea in texto.split(|&b| b == b'\n') {
        let l = recortar_espacios(linea);
        if l.is_empty() || l[0] == b'#' {
            continue;
        }
        let Some(sp) = l.iter().position(|&b| b == b' ' || b == b'\t') else {
            continue;
        };
        let clave = &l[..sp];
        let Some(val) = parsear_u64_recortado(&l[sp + 1..]) else {
            continue;
        };
        if clave == b"data" {
            data = Some(val);
        } else if clave == b"preboot" {
            preboot = Some(val);
        }
    }
    Some((data?, preboot?))
}

/// Reparte `used` y `size` del contenedor APFS entre los 3 volúmenes `[System, Data, Preboot]`.
///
/// - `medido_data` y `medido_preboot` son el uso conocido (medido por `volsize` o estimado rápido).
/// - Alinea a 4 KiB y garantiza que `vused[0] + vused[1] + vused[2] == used_alineado` y que ningún
///   volumen exceda `size`.
pub fn repartir_espacio_apfs(
    size: u64,
    used: u64,
    medido_data: u64,
    medido_preboot: u64,
) -> ([u64; 3], [u64; 3]) {
    let size_a = size & !4095u64;
    let used_a = (used & !4095u64).min(size_a);
    let mut up = (medido_preboot & !4095u64).min(used_a);
    let mut ud = (medido_data & !4095u64).min(used_a.saturating_sub(up));

    // Si los volúmenes medidos consumen todo y el sistema quedaría en 0 habiendo espacio usado,
    // reservamos al menos una porción al sistema o ajustamos proporcionalmente.
    if used_a > 0 && ud.saturating_add(up) > used_a {
        let tot = ud.saturating_add(up);
        ud = ((u128::from(ud) * u128::from(used_a)) / u128::from(tot)) as u64 & !4095u64;
        up = used_a.saturating_sub(ud);
    }
    let us = used_a.saturating_sub(ud.saturating_add(up));
    let vused = [us, ud, up];
    // Sin cuotas artificiales restrictivas: en APFS real los volúmenes comparten el contenedor,
    // así que `fs_quota = 0` (ilimitado dentro del contenedor) y `fs_used` muestra el consumo real.
    let quotas = [0u64, 0u64, 0u64];
    (vused, quotas)
}

fn recortar_espacios(mut s: &[u8]) -> &[u8] {
    while let Some(&b) = s.first() {
        if b == b' ' || b == b'\t' || b == b'\r' || b == b'\n' {
            s = &s[1..];
        } else {
            break;
        }
    }
    while let Some(&b) = s.last() {
        if b == b' ' || b == b'\t' || b == b'\r' || b == b'\n' {
            s = &s[..s.len() - 1];
        } else {
            break;
        }
    }
    s
}

fn quitar_comillas(s: &[u8]) -> &[u8] {
    if s.len() >= 2 && ((s[0] == b'"' && s[s.len() - 1] == b'"') || (s[0] == b'\'' && s[s.len() - 1] == b'\'')) {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn buscar_subslice(pajar: &[u8], aguja: &[u8]) -> Option<usize> {
    if aguja.is_empty() || aguja.len() > pajar.len() {
        return None;
    }
    pajar.windows(aguja.len()).position(|w| w == aguja)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_release_y_meminfo() {
        let osr = b"NAME=\"Ubuntu\"\nPRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\nID=ubuntu\n";
        assert_eq!(parsear_os_release_nombre(osr), Some(&b"Ubuntu 24.04.1 LTS"[..]));
        assert_eq!(parsear_os_release_nombre(b"NAME='Arch Linux'\n"), Some(&b"Arch Linux"[..]));

        let mem = b"MemTotal:       53477376 kB\nMemFree:        30000000 kB\nMemAvailable:   45000000 kB\n";
        assert_eq!(parsear_meminfo_bytes(mem, b"MemTotal:"), Some(53_477_376 * 1024));
        assert_eq!(parsear_meminfo_bytes(mem, b"MemAvailable:"), Some(45_000_000 * 1024));
        assert_eq!(parsear_meminfo_bytes(mem, b"NoExiste:"), None);
    }

    #[test]
    fn bateria_y_bloques() {
        let b = parsear_bateria_sysfs(b"87\n", b"Discharging\n", Some(b"142\n"), Some(b"0\n")).unwrap();
        assert_eq!(b.capacidad, 87);
        assert!(!b.cargando);
        assert!(!b.llena);
        assert!(!b.externa);
        assert_eq!(b.ciclos, 142);

        let b2 = parsear_bateria_sysfs(b"100", b"Full", None, Some(b"1")).unwrap();
        assert!(b2.llena && b2.externa);

        assert!(es_bloque_linux_visible(b"nvme0n1"));
        assert!(es_bloque_linux_visible(b"sda"));
        assert!(!es_bloque_linux_visible(b"loop0"));
        assert!(!es_bloque_linux_visible(b"zram0"));
    }

    #[test]
    fn plist_build_y_volsize_apfs() {
        let plist = br#"<dict>
            <key>ProductBuildVersion</key>
            <string>25G342</string>
            <key>ProductVersion</key>
            <string>26.7.3</string>
        </dict>"#;
        assert_eq!(extraer_build_version_plist(plist), Some(&b"25G342"[..]));
        assert_eq!(extraer_product_version_plist(plist), Some(&b"26.7.3"[..]));
        assert_eq!(version_mayor_menor(b"26.7.3"), b"26.7");
        assert_eq!(version_mayor_menor(b"26.6"), b"26.6");
        assert_eq!(parsear_mac_linux(b"02:42:ac:1c:00:0c\n"), Some([0x02, 0x42, 0xac, 0x1c, 0x00, 0x0c]));
        assert_eq!(parsear_mac_linux(b"00:00:00:00:00:00\n"), None);

        let vs = b"# medido\ndata 4294967296\npreboot 5905580032\n";
        assert_eq!(parsear_volsize_texto(vs), Some((4_294_967_296, 5_905_580_032)));

        let size = 240u64 << 30;
        let used = 35u64 << 30;
        let (vused, quotas) = repartir_espacio_apfs(size, used, 4u64 << 30, 6u64 << 30);
        assert_eq!(vused[0] + vused[1] + vused[2], used);
        assert_eq!(vused[0], 25u64 << 30);
        assert_eq!(vused[1], 4u64 << 30);
        assert_eq!(vused[2], 6u64 << 30);
        assert_eq!(quotas, [0, 0, 0]);
    }
}
