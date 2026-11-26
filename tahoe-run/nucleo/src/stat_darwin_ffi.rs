//! Adaptador C del serializador `stat` y `statfs`; no accede a la memoria invitada.
#![deny(unsafe_code)]

use super::stat_darwin::{self, StatDarwin, StatDatos, StatfsDarwin, StatfsDatos};

// SAFETY: símbolo único; ambos tipos tienen un espejo con layout comprobado en nucleo.h.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn nucleo_stat_codificar(datos: StatDatos) -> StatDarwin {
    stat_darwin::codificar(datos)
}

// SAFETY: símbolo único con tipos y prototipo espejo en nucleo.h.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn nucleo_statfs_codificar(datos: StatfsDatos) -> StatfsDarwin {
    stat_darwin::codificar_statfs(datos)
}
