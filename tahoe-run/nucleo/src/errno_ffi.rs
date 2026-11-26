//! Frontera por valor para los consumidores C de `darwin_errno`.
#![deny(unsafe_code)]

// SAFETY: el símbolo es único y coincide con `int darwin_errno(int)` en tahoe.h.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn darwin_errno(e: core::ffi::c_int) -> core::ffi::c_int {
    super::errno::a_darwin(e)
}
