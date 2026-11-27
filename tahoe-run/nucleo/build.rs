//! Script de compilación de `nucleo`: copia `../sysnames.rs` (generado por
//! `tahoe-run/gen_sysnames.py --rust <xnu>`) hacia `OUT_DIR/sysnames.rs`.
//! Si aún no existe (por ejemplo al ejecutar `cargo test --lib` sin XNU),
//! genera un respaldo mínimo con los mismos tamaños de tabla.

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let src = manifest.join("..").join("sysnames.rs");
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("sysnames.rs");

    println!("cargo:rerun-if-changed={}", src.display());

    if src.is_file() {
        fs::copy(&src, &out).expect("no se pudo copiar ../sysnames.rs a OUT_DIR");
    } else {
        let stub = "\
// Respaldo generado por build.rs cuando falta ../sysnames.rs.
pub const BSD_NAMES_N: usize = 600;
pub const MACH_NAMES_N: usize = 128;

pub fn bsd_name(_num: usize) -> Option<&'static core::ffi::CStr> {
    None
}

pub fn mach_name(_num: usize) -> Option<&'static core::ffi::CStr> {
    None
}
";
        fs::write(&out, stub).expect("no se pudo escribir sysnames.rs de respaldo");
    }
}
