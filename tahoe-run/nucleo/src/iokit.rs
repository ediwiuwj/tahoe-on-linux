//! Lógica pura para IOKit y rutinas auxiliares de `emu_mach.c` / `emu_iokit.inc`.
//!
//! Este módulo prohíbe `unsafe` y concentra las conversiones deterministas,
//! parsers y cálculos de tamaños/layouts Darwin que no requieren syscalls ni
//! acceso directo a memoria invitada:
//! - conversión de GUID en texto al orden little-endian de EFI (16 bytes);
//! - generación del bloque EDID 1.4 de 128 bytes del panel virtual `TAH` (1280×800);
//! - parseo de `TAHOE_GPU=vvvv:dddd` y pares hexadecimales (ROM NVRAM);
//! - comprobación de herencia de clases IOKit, planos del registro y claves
//!   de coincidencia ignoradas;
//! - tabla de nombres MIG de `device.defs` (2800..2890);
//! - validación y tamaño del búfer compartido de cursor de `IOFramebufferUserClient`;
//! - extracción de cadenas legibles para trazas Mach (`msg_texts`);
//! - parsers de `/proc/<pid>/stat` y `/proc/self/maps` (`prot_of`);
//! - validación de rangos y solapamiento de `mach_vm_copy` / `mach_vm_read_overwrite`;
//! - mapeo de disposiciones de `mach_port_extract_right` y tabla `thread_policy_get`.
#![forbid(unsafe_code)]

/// Códigos `IOReturn` (`0xe0000000 | x`).
pub const K_IO_RETURN_ERROR: i32 = (0xe000_0000u32 | 0x2bc) as i32;
pub const K_IO_RETURN_NO_MEMORY: i32 = (0xe000_0000u32 | 0x2bd) as i32;
pub const K_IO_RETURN_NO_DEVICE: i32 = (0xe000_0000u32 | 0x2c0) as i32;
pub const K_IO_RETURN_BAD_ARGUMENT: i32 = (0xe000_0000u32 | 0x2c2) as i32;
pub const K_IO_RETURN_UNSUPPORTED: i32 = (0xe000_0000u32 | 0x2c7) as i32;
pub const K_IO_RETURN_NOT_FOUND: i32 = (0xe000_0000u32 | 0x2f0) as i32;

/// Planos del registro de E/S (máscara de bits).
pub const PL_SERVICE: u32 = 1;
pub const PL_DT: u32 = 2;
pub const PL_POWER: u32 = 4;

/// Parámetros de la pantalla emulada (1280×800 BGRX).
pub const FB_W: u32 = 1280;
pub const FB_H: u32 = 800;
pub const FB_BPR: u32 = FB_W * 4;
pub const FB_VRAM: u32 = 16u32 << 20;
pub const FB_MODE: u32 = 1;
pub const FB_SHMEM_SIZE: usize = 240;

/// Decodifica un dígito hexadecimal ASCII.
pub fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Decodifica dos caracteres hexadecimales ASCII en un byte.
pub fn parsear_hex_par(a: u8, b: u8) -> Option<u8> {
    Some((hex_nibble(a)? << 4) | hex_nibble(b)?)
}

fn parsear_hex_u32(s: &[u8]) -> Option<u32> {
    if s.is_empty() || s.len() > 8 {
        return None;
    }
    let mut v = 0u32;
    for &b in s {
        v = (v << 4) | u32::from(hex_nibble(b)?);
    }
    Some(v)
}

/// Convierte un GUID textual `XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX` a los 16 bytes
/// en orden EFI (los tres primeros campos en little-endian y los 8 últimos en orden de bytes).
pub fn efi_guid(s: &[u8]) -> Option<[u8; 16]> {
    if s.len() < 36 || s[8] != b'-' || s[13] != b'-' || s[18] != b'-' || s[23] != b'-' {
        return None;
    }
    let a = parsear_hex_u32(&s[0..8])?;
    let b = parsear_hex_u32(&s[9..13])? as u16;
    let c = parsear_hex_u32(&s[14..18])? as u16;
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a.to_le_bytes());
    out[4..6].copy_from_slice(&b.to_le_bytes());
    out[6..8].copy_from_slice(&c.to_le_bytes());
    out[8] = parsear_hex_par(s[19], s[20])?;
    out[9] = parsear_hex_par(s[21], s[22])?;
    for i in 0..6 {
        let p = 24 + i * 2;
        out[10 + i] = parsear_hex_par(s[p], s[p + 1])?;
    }
    Some(out)
}

/// Parsea `TAHOE_GPU=vvvv:dddd` en `(vendor_id, device_id)` en hexadecimal.
pub fn parsear_gpu_env(s: &[u8]) -> Option<(u32, u32)> {
    let colon = s.iter().position(|&b| b == b':')?;
    let lhs = s[..colon].strip_prefix(b"0x").or_else(|| s[..colon].strip_prefix(b"0X")).unwrap_or(&s[..colon]);
    let rhs = s[colon + 1..].strip_prefix(b"0x").or_else(|| s[colon + 1..].strip_prefix(b"0X")).unwrap_or(&s[colon + 1..]);
    Some((parsear_hex_u32(lhs)?, parsear_hex_u32(rhs)?))
}

/// Parsea un entero sin signo en base 10 o hexadecimal (`0x...`) ignorando espacios iniciales.
pub fn parsear_u64_auto(s: &[u8]) -> u64 {
    let mut i = 0;
    while i < s.len() && matches!(s[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    let rest = &s[i..];
    if let Some(hex) = rest.strip_prefix(b"0x").or_else(|| rest.strip_prefix(b"0X")) {
        let mut acc = 0u64;
        for &b in hex {
            let Some(d) = hex_nibble(b) else { break };
            acc = acc.wrapping_mul(16).wrapping_add(u64::from(d));
        }
        return acc;
    }
    let mut acc = 0u64;
    for &b in rest {
        if !b.is_ascii_digit() {
            break;
        }
        acc = acc.wrapping_mul(10).wrapping_add(u64::from(b - b'0'));
    }
    acc
}

/// Parsea un entero decimal con signo opcional (devuelve `None` si no hay dígitos).
pub fn parsear_i64_dec(s: &[u8]) -> Option<(i64, usize)> {
    let mut i = 0;
    while i < s.len() && s[i] == b' ' {
        i += 1;
    }
    if i >= s.len() {
        return None;
    }
    let neg = if s[i] == b'-' {
        i += 1;
        true
    } else if s[i] == b'+' {
        i += 1;
        false
    } else {
        false
    };
    let start = i;
    let mut acc = 0i64;
    while i < s.len() && s[i].is_ascii_digit() {
        acc = acc.saturating_mul(10).saturating_add(i64::from(s[i] - b'0'));
        i += 1;
    }
    if i == start {
        return None;
    }
    Some((if neg { -acc } else { acc }, i))
}

/// Genera el bloque EDID 1.4 de 128 bytes del panel interno virtual `TAH` (1280×800 @ 60 Hz).
pub fn edid_make() -> [u8; 128] {
    const HEAD: [u8; 38] = [
        0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00,
        0x50, 0x28, 0x80, 0x12, 0, 0, 0, 0, 1, 35, 1, 4,
        0xa5, 29, 18, 120, 0x02,
        0xee, 0x91, 0xa3, 0x54, 0x4c, 0x99, 0x26, 0x0f, 0x50, 0x54,
        0, 0, 0,
    ];
    const DTD: [u8; 18] = [
        0xbc, 0x1b, 0x00, 0xa0, 0x50, 0x20, 0x17, 0x30, 0x30, 0x20, 0x36, 0x00,
        0x1e, 0xb3, 0x10, 0, 0, 0x1a,
    ];
    const NAME: [u8; 18] = [
        0, 0, 0, 0xfc, 0, b'T', b'a', b'h', b'o', b'e', b' ', b'L', b'C', b'D', b'\n', b' ', b' ', b' ',
    ];
    const DUMMY: [u8; 18] = [0, 0, 0, 0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

    let mut e = [0u8; 128];
    e[..38].copy_from_slice(&HEAD);
    e[38..54].fill(0x01);
    e[54..72].copy_from_slice(&DTD);
    e[72..90].copy_from_slice(&NAME);
    e[90..108].copy_from_slice(&DUMMY);
    e[108..126].copy_from_slice(&DUMMY);
    let mut sum = 0u8;
    for &b in &e[..127] {
        sum = sum.wrapping_add(b);
    }
    e[127] = sum.wrapping_neg();
    e
}

/// Comprueba si una entrada de clase `cls` con superclases separadas por espacio `supers`
/// cumple `IOObjectConformsTo(want)`.
pub fn ent_conforms_str(cls: &[u8], supers: &[u8], want: &[u8]) -> bool {
    if cls == want {
        return true;
    }
    for tok in supers.split(|&b| b == b' ') {
        if !tok.is_empty() && tok == want {
            return true;
        }
    }
    false
}

/// Devuelve la máscara de plano del registro IOKit (`PL_SERVICE`, `PL_DT`, `PL_POWER`) o 0.
pub fn plane_of_bytes(name: &[u8]) -> u32 {
    if name == b"IODeviceTree" {
        PL_DT
    } else if name == b"IOService" {
        PL_SERVICE
    } else if name == b"IOPower" {
        PL_POWER
    } else {
        0
    }
}

/// Claves de control de diccionarios de coincidencia IOKit que no restringen la búsqueda.
pub fn es_clave_match_ignorada(key: &[u8]) -> bool {
    matches!(
        key,
        b"IOMatchCategory"
            | b"IOProbeScore"
            | b"IOUserClientClass"
            | b"IOUserClass"
            | b"CFBundleIdentifier"
            | b"IOKitDebug"
            | b"IOPCIMatch"
            | b"IOPCIPrimaryMatch"
            | b"IOPCISecondaryMatch"
            | b"IOPCIClassMatch"
            | b"IOProviderClassMatch"
            | b"IOPassiveMatch"
            | b"IOMatchedAtBoot"
            | b"IOPersonalityPublisher"
            | b"IOSupportedConnect"
    )
}

/// Nombre legible de una rutina MIG de `device.defs` (para trazas `TAHOE_IOKIT`).
pub fn io_name_of(id: i32) -> &'static [u8] {
    match id {
        2800 => b"object_get_class\0",
        2801 => b"object_conforms_to\0",
        2802 => b"iterator_next\0",
        2803 => b"iterator_reset\0",
        2804 => b"service_get_matching_services\0",
        2805 => b"registry_entry_get_property\0",
        2806 => b"registry_create_iterator\0",
        2807 => b"registry_iterator_enter_entry\0",
        2808 => b"registry_iterator_exit_entry\0",
        2809 => b"registry_entry_from_path\0",
        2810 => b"registry_entry_get_name\0",
        2811 => b"registry_entry_get_properties\0",
        2812 => b"registry_entry_get_property_bytes\0",
        2813 => b"registry_entry_get_child_iterator\0",
        2814 => b"registry_entry_get_parent_iterator\0",
        2815 => b"connect_map_shared_memory\0",
        2816 => b"service_close\0",
        2817 => b"connect_get_service\0",
        2820 => b"connect_add_client\0",
        2821 => b"connect_set_properties\0",
        2826 => b"registry_entry_get_path\0",
        2827 => b"registry_get_root_entry\0",
        2828 => b"registry_entry_set_properties\0",
        2829 => b"registry_entry_in_plane\0",
        2830 => b"object_get_retain_count\0",
        2831 => b"service_get_busy_state\0",
        2832 => b"service_wait_quiet\0",
        2833 => b"registry_entry_create_iterator\0",
        2834 => b"iterator_is_valid\0",
        2836 => b"catalog_send_data\0",
        2837 => b"catalog_terminate\0",
        2838 => b"catalog_get_data\0",
        2839 => b"catalog_get_gen_count\0",
        2840 => b"catalog_module_loaded\0",
        2841 => b"catalog_reset\0",
        2842 => b"service_request_probe\0",
        2843 => b"registry_entry_get_name_in_plane\0",
        2844 => b"service_match_property_table\0",
        2852 => b"connect_get_notification_semaphore\0",
        2854 => b"registry_entry_get_location_in_plane\0",
        2855 => b"registry_entry_get_property_recursively\0",
        2856 => b"service_get_state\0",
        2857 => b"service_get_matching_services_ool\0",
        2858 => b"service_match_property_table_ool\0",
        2860 => b"object_get_superclass\0",
        2861 => b"object_get_bundle_identifier\0",
        2862 => b"service_open_extended\0",
        2863 => b"connect_map_memory_into_task\0",
        2864 => b"connect_unmap_memory_from_task\0",
        2865 => b"connect_method\0",
        2866 => b"connect_async_method\0",
        2867 => b"connect_set_notification_port\0",
        2868 => b"service_add_notification\0",
        2869 => b"service_add_interest_notification\0",
        2870 => b"service_add_notification_ool\0",
        2871 => b"registry_entry_get_registry_entry_id\0",
        2872 => b"connect_method_var_output\0",
        2873 => b"service_get_matching_service\0",
        2874 => b"service_get_matching_service_ool\0",
        2875 => b"service_get_authorization_id\0",
        2876 => b"service_set_authorization_id\0",
        2877 => b"server_version\0",
        2878 => b"registry_entry_get_properties_bin\0",
        2879 => b"registry_entry_get_property_bin\0",
        2880 => b"service_get_matching_service_bin\0",
        2881 => b"service_get_matching_services_bin\0",
        2882 => b"service_match_property_table_bin\0",
        2884 => b"service_add_notification_bin\0",
        2885 => b"registry_entry_get_path_ool\0",
        2886 => b"registry_entry_from_path_ool\0",
        2887 => b"device_tree_entry_exists_with_name\0",
        2888 => b"registry_entry_get_properties_bin_buf\0",
        2889 => b"registry_entry_get_property_bin_buf\0",
        2890 => b"service_wait_quiet_with_options\0",
        _ => b"?\0",
    }
}

/// Valida los argumentos de `createSharedCursor` (`IOFramebufferUserClient` selector 0)
/// y devuelve `(tamano_shmem, frames)` o un código `kIOReturn*`.
pub fn fb_cursor_shmem_size(ver: u32, mw: u32, mww: u32) -> Result<(usize, u32), i32> {
    if mw > 256 || mww > 256 {
        return Err(K_IO_RETURN_NO_MEMORY);
    }
    if mw == 0 || mww == 0 {
        return Err(K_IO_RETURN_BAD_ARGUMENT);
    }
    let frames = match ver & 0xff {
        3 => {
            let f = (ver >> 16) & 0xff;
            if f > 32 {
                return Err(K_IO_RETURN_NO_MEMORY);
            }
            if f == 0 {
                return Err(K_IO_RETURN_BAD_ARGUMENT);
            }
            f
        }
        2 => 4,
        _ => return Err(K_IO_RETURN_UNSUPPORTED),
    };
    let img = (mw as usize) * (mw as usize) * 4;
    let wimg = (mww as usize) * (mww as usize) * 4;
    let size = FB_SHMEM_SIZE + img + img.max(wimg) + ((frames - 1) as usize) * wimg;
    Ok((size, frames))
}

/// Decodifica un carácter Base64 en su valor de 6 bits (`0..63`), o `None` si se ignora.
pub fn base64_decode_byte(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Extrae secuencias ASCII imprimibles de al menos 6 bytes a partir del offset 24 de un
/// mensaje Mach, separadas por `'|'`, para trazas XPC (`msg_texts` en `emu_mach.c`).
pub fn msg_texts_extraer(req: &[u8], out: &mut [u8]) -> usize {
    if out.is_empty() {
        return 0;
    }
    let lim = out.len().saturating_sub(2);
    let mut k = 0usize;
    let mut run = 0usize;
    for &ch in req.iter().skip(24) {
        if k >= lim {
            break;
        }
        if (0x20..0x7f).contains(&ch) {
            out[k] = ch;
            k += 1;
            run += 1;
        } else {
            if run >= 6 {
                out[k] = b'|';
                k += 1;
            } else {
                k -= run;
            }
            run = 0;
        }
    }
    if run < 6 {
        k -= run;
    }
    out[k] = 0;
    k
}

/// Parsea `/proc/<pid>/stat` a partir del último `") "`, devolviendo `(estado, campos[1..24], n)`.
pub fn parsear_proc_stat(buf: &[u8]) -> Option<(u8, [i64; 24], usize)> {
    let rp = buf.iter().rposition(|&b| b == b')')?;
    if rp + 2 >= buf.len() || buf[rp + 1] != b' ' {
        return None;
    }
    let state = buf[rp + 2];
    let mut f = [0i64; 24];
    let mut k = 1usize;
    let mut pos = rp + 3;
    while k < 24 && pos < buf.len() {
        while pos < buf.len() && buf[pos] == b' ' {
            pos += 1;
        }
        if pos >= buf.len() {
            break;
        }
        let Some((v, used)) = parsear_i64_dec(&buf[pos..]) else {
            break;
        };
        f[k] = v;
        k += 1;
        pos += used;
    }
    Some((state, f, k))
}

/// Parsea `/proc/self/maps` buscando el mapeo que contiene `addr` y devuelve sus bits `PROT_*`
/// (`r=1, w=2, x=4`) o `-1` si no está mapeada.
pub fn parsear_proc_maps_prot(buf: &[u8], addr: u64) -> i32 {
    for line in buf.split(|&b| b == b'\n') {
        let Some(dash) = line.iter().position(|&b| b == b'-') else { continue };
        let rest = &line[dash + 1..];
        let Some(sp) = rest.iter().position(|&b| b == b' ') else { continue };
        let lo = parsear_hex_u64_estricto(&line[..dash]);
        let hi = parsear_hex_u64_estricto(&rest[..sp]);
        let (Some(lo), Some(hi)) = (lo, hi) else { continue };
        if addr < lo || addr >= hi {
            continue;
        }
        let pr = &rest[sp + 1..];
        if pr.len() < 3 {
            continue;
        }
        let mut prot = 0;
        if pr[0] == b'r' { prot |= 1; }
        if pr[1] == b'w' { prot |= 2; }
        if pr[2] == b'x' { prot |= 4; }
        return prot;
    }
    -1
}

fn parsear_hex_u64_estricto(s: &[u8]) -> Option<u64> {
    if s.is_empty() || s.len() > 16 {
        return None;
    }
    let mut acc = 0u64;
    for &b in s {
        acc = (acc << 4) | u64::from(hex_nibble(b)?);
    }
    Some(acc)
}

/// Valida los rangos de `mach_vm_copy` / `mach_vm_read_overwrite`.
/// Devuelve `Ok(backwards)` (`true` si `dst` solapa hacia delante sobre `src`),
/// o `Err(1)` (`KERN_INVALID_ADDRESS`) en desbordamiento o cruce de 48 bits.
pub fn vm_copy_validar(src: u64, dst: u64, size: u64) -> Result<bool, i32> {
    if size == 0 {
        return Ok(false);
    }
    let Some(src_end) = src.checked_add(size) else { return Err(1) };
    let Some(dst_end) = dst.checked_add(size) else { return Err(1) };
    if (((src ^ src_end) | (dst ^ dst_end)) >> 48) != 0 {
        return Err(1);
    }
    Ok(dst > src && (dst - src) < size)
}

/// Mapea `msgt_name` (`how`) en `mach_port_extract_right` (MIG 3215) a disposición de salida,
/// comprobando pertenencia cuando la extracción exige derecho de recepción.
pub fn extract_right_disp(how: u32, same_pid: bool) -> Result<u8, i32> {
    if matches!(how, 16 | 20 | 21) && !same_pid {
        return Err(17); // KERN_INVALID_RIGHT
    }
    match how {
        18 | 21 => Ok(18),
        16 => Ok(16),
        17 | 19 | 20 => Ok(17),
        _ => Err(4), // KERN_INVALID_ARGUMENT
    }
}

/// Número de palabras `u32` por defecto de cada sabor de `thread_policy_get` (MIG 3618).
pub fn thread_policy_defc(flavor: u32) -> u32 {
    const DEFC: [u32; 9] = [0, 1, 4, 1, 1, 0, 0, 1, 1];
    DEFC.get(flavor as usize).copied().unwrap_or(0)
}

/// Busca el valor numérico entero tras `clave:` o `clave ` en un volcado tipo `/proc/meminfo`
/// o `/proc/vmstat`.
pub fn proc_kv_en_texto(buf: &[u8], key: &[u8]) -> u64 {
    for line in buf.split(|&b| b == b'\n') {
        if line.len() > key.len() && &line[..key.len()] == key {
            let sep = line[key.len()];
            if sep == b':' || sep == b' ' {
                return parsear_u64_auto(&line[key.len() + 1..]);
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_efi_edid_y_gpu_env() {
        let g = efi_guid(b"B0070000-0000-4000-8000-0000000000D1").unwrap();
        assert_eq!(&g[0..4], &[0x00, 0x00, 0x07, 0xb0]);
        assert_eq!(&g[4..8], &[0x00, 0x00, 0x00, 0x40]);
        assert_eq!(&g[8..16], &[0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xd1]);
        assert!(efi_guid(b"corto").is_none());
        assert!(efi_guid(b"ZZZZ0000-0000-4000-8000-0000000000D1").is_none());

        let edid = edid_make();
        assert_eq!(&edid[0..8], &[0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00]);
        let sum: u8 = edid.iter().fold(0u8, |a, &b| a.wrapping_add(b));
        assert_eq!(sum, 0);

        assert_eq!(parsear_gpu_env(b"1234:1111"), Some((0x1234, 0x1111)));
        assert_eq!(parsear_gpu_env(b"0x8086:0x0a16"), Some((0x8086, 0x0a16)));
        assert_eq!(parsear_gpu_env(b"sin_dos_puntos"), None);
    }

    #[test]
    fn herencia_planos_cursor_y_claves() {
        assert!(ent_conforms_str(b"AppleAPFSVolume", b"IORegistryEntry IOService IOMedia", b"AppleAPFSVolume"));
        assert!(ent_conforms_str(b"AppleAPFSVolume", b"IORegistryEntry IOService IOMedia", b"IOMedia"));
        assert!(!ent_conforms_str(b"AppleAPFSVolume", b"IORegistryEntry IOService IOMedia", b"IOBlock"));
        assert_eq!(plane_of_bytes(b"IOService"), PL_SERVICE);
        assert_eq!(plane_of_bytes(b"IODeviceTree"), PL_DT);
        assert_eq!(plane_of_bytes(b"IOPower"), PL_POWER);
        assert_eq!(plane_of_bytes(b"Otro"), 0);
        assert!(es_clave_match_ignorada(b"IOMatchCategory"));
        assert!(!es_clave_match_ignorada(b"BSD Name"));

        assert_eq!(fb_cursor_shmem_size(2, 16, 16), Ok((240 + 1024 + 1024 + 3 * 1024, 4)));
        assert_eq!(fb_cursor_shmem_size(3 | (8 << 16), 32, 16), Ok((240 + 4096 + 4096 + 7 * 1024, 8)));
        assert_eq!(fb_cursor_shmem_size(3, 16, 16), Err(K_IO_RETURN_BAD_ARGUMENT));
        assert_eq!(fb_cursor_shmem_size(3 | (33 << 16), 16, 16), Err(K_IO_RETURN_NO_MEMORY));
        assert_eq!(fb_cursor_shmem_size(2, 257, 16), Err(K_IO_RETURN_NO_MEMORY));
        assert_eq!(fb_cursor_shmem_size(9, 16, 16), Err(K_IO_RETURN_UNSUPPORTED));
    }

    #[test]
    fn mach_auxiliares_stat_maps_vm_copy_y_extract_right() {
        let mut msg = [0u8; 64];
        msg[24..34].copy_from_slice(b"com.apple!");
        msg[35..38].copy_from_slice(b"abc"); // < 6 -> ignorada
        msg[40..47].copy_from_slice(b"service");
        let mut out = [0u8; 64];
        let n = msg_texts_extraer(&msg, &mut out);
        assert_eq!(&out[..n], b"com.apple!|service|");

        let stat_line = b"123 (foo (bar)) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 20 0 1 0 99 40960 12";
        let (st, f, cnt) = parsear_proc_stat(stat_line).unwrap();
        assert_eq!(st, b'S');
        assert!(cnt >= 22);
        assert_eq!(f[11], 11);
        assert_eq!(f[12], 12);
        assert_eq!(f[20], 40960);
        assert_eq!(f[21], 12);

        let maps = b"00400000-00405000 r-xp 00000000 08:01 1 /bin/x\n7ff00000-7ff02000 rw-p 00000000 00:00 0\n";
        assert_eq!(parsear_proc_maps_prot(maps, 0x401000), 5);
        assert_eq!(parsear_proc_maps_prot(maps, 0x7ff01000), 3);
        assert_eq!(parsear_proc_maps_prot(maps, 0x1000), -1);

        assert_eq!(vm_copy_validar(0x1000, 0x1000, 0), Ok(false));
        assert_eq!(vm_copy_validar(0x1000, 0x1100, 0x200), Ok(true));
        assert_eq!(vm_copy_validar(0x1100, 0x1000, 0x200), Ok(false));
        assert_eq!(vm_copy_validar(u64::MAX - 10, 0x1000, 20), Err(1));
        assert_eq!(vm_copy_validar(0x0000_ffff_ffff_fff0, 0x1000, 0x20), Err(1));

        assert_eq!(extract_right_disp(21, true), Ok(18));
        assert_eq!(extract_right_disp(21, false), Err(17));
        assert_eq!(extract_right_disp(17, false), Ok(17));
        assert_eq!(extract_right_disp(99, true), Err(4));
        assert_eq!(thread_policy_defc(2), 4);
        assert_eq!(thread_policy_defc(5), 0);
        assert_eq!(proc_kv_en_texto(b"MemTotal:   16384 kB\npgfault 9876\n", b"MemTotal"), 16384);
        assert_eq!(proc_kv_en_texto(b"MemTotal:   16384 kB\npgfault 9876\n", b"pgfault"), 9876);
    }
}
