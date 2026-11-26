//! Frontera por valor para las conversiones de apertura, fcntl y poll.
#![deny(unsafe_code)]

// SAFETY: el símbolo es único y coincide con `int darwin_open_flags(int)` en tahoe.h.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn darwin_open_flags(flags: core::ffi::c_int) -> core::ffi::c_int {
    super::archivos::opciones_apertura(flags)
}

// SAFETY: símbolos únicos con los prototipos de nucleo.h.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn nucleo_poll_a_linux(eventos: i16) -> i16 {
    super::archivos::poll_a_linux(eventos)
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn nucleo_poll_a_darwin(eventos: i16) -> i16 {
    super::archivos::poll_a_darwin(eventos)
}

// SAFETY: símbolo único con el prototipo de nucleo.h.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn nucleo_estado_fd_a_linux(flags: core::ffi::c_int) -> core::ffi::c_int {
    super::archivos::estado_fd_a_linux(flags)
}

// SAFETY: símbolo único con el prototipo de nucleo.h.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn nucleo_estado_fd_a_darwin(flags: core::ffi::c_int) -> core::ffi::c_int {
    super::archivos::estado_fd_a_darwin(flags)
}

// SAFETY: símbolo único con el prototipo de nucleo.h.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn nucleo_renombrar_a_linux(flags: u32) -> u32 {
    super::archivos::renombrar_a_linux(flags)
}

// SAFETY: símbolo único con prototipo por valor en nucleo.h.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn nucleo_dirfd_a_linux(valor: i32) -> i32 {
    super::archivos::dirfd_a_linux(valor)
}

// SAFETY: símbolo único con prototipo por valor en nucleo.h.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn nucleo_unlinkat_a_linux(valor: u32) -> i32 {
    super::archivos::unlinkat_a_linux(valor)
}

// SAFETY: símbolo único con prototipo por valor en nucleo.h.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn nucleo_nofollow_a_linux(flags: u32) -> i32 {
    super::archivos::nofollow_a_linux(flags)
}

// SAFETY: símbolo único con prototipo por valor en nucleo.h.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn nucleo_acceso_a_linux(flags: u32) -> i32 {
    super::archivos::acceso_a_linux(flags)
}

// SAFETY: símbolo único con prototipo por valor en nucleo.h.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn nucleo_pselect_microsegundos(nanosegundos: i64) -> i64 {
    super::archivos::pselect_microsegundos(nanosegundos)
}
