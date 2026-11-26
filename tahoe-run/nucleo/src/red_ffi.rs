//! Frontera por valor para las conversiones de sockets usadas desde C.
#![deny(unsafe_code)]

// SAFETY: símbolo único con el prototipo de nucleo.h.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn nucleo_red_familia_linux(darwin: core::ffi::c_int) -> core::ffi::c_int {
    super::red::familia_linux(darwin)
}

// SAFETY: símbolo único con el prototipo de nucleo.h.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn nucleo_red_opcion_linux(darwin: core::ffi::c_int) -> core::ffi::c_int {
    super::red::opcion_linux(darwin)
}
