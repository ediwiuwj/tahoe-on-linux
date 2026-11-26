//! Prueba Mach-O de la frontera `posix_spawn` (reemplazo de `spawnprobe.c`).
//!
//! Comprueba el rechazo explícito `E2BIG` (7) cuando se excede el límite de acciones de archivo
//! (nunca truncar silenciosamente) y la preservación de descriptores altos (`> 1025`, `< 10240`)
//! con `POSIX_SPAWN_CLOEXEC_DEFAULT` (`0x4000`).
#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::{c_char, c_int, c_short, c_ulong, c_void};
use core::panic::PanicInfo;
use core::ptr;

type AccionesT = *mut c_void;

extern "C" {
    fn posix_spawn_file_actions_init(fa: *mut AccionesT) -> c_int;
    fn posix_spawn_file_actions_destroy(fa: *mut AccionesT) -> c_int;
    fn posix_spawn_file_actions_adddup2(fa: *mut AccionesT, fildes: c_int, newfildes: c_int) -> c_int;
    fn posix_spawnattr_init(attr: *mut *mut c_void) -> c_int;
    fn posix_spawnattr_destroy(attr: *mut *mut c_void) -> c_int;
    fn posix_spawnattr_setflags(attr: *mut *mut c_void, flags: c_short) -> c_int;
    fn posix_spawn(
        pid: *mut c_int,
        path: *const c_char,
        fa: *const AccionesT,
        attr: *const *mut c_void,
        argv: *const *const c_char,
        envp: *const *const c_char,
    ) -> c_int;
    fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn dup2(oldfd: c_int, newfd: c_int) -> c_int;
    fn pipe(fds: *mut c_int) -> c_int;
    fn read(fd: c_int, buf: *mut c_void, n: c_ulong) -> isize;
    fn waitpid(pid: c_int, status: *mut c_int, options: c_int) -> c_int;
    fn printf(fmt: *const c_char, ...) -> c_int;
    fn abort() -> !;
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    // SAFETY: `abort` de `libSystem` termina el proceso.
    unsafe { abort() }
}

macro_rules! exigir {
    ($cond:expr) => {
        if !($cond) {
            printf(c"FALLO spawn linea %u\n".as_ptr(), line!());
            return 1;
        }
    };
}

/// Punto de entrada Mach-O: prueba `E2BIG` por exceso de acciones y `dup2` a fd 1025 con `CLOEXEC_DEFAULT`.
// SAFETY: símbolo `main` estándar de Mach-O.
#[unsafe(no_mangle)]
pub extern "C" fn main() -> c_int {
    let mut acciones: AccionesT = ptr::null_mut();
    let argv: [*const c_char; 2] = [c"/usr/bin/true".as_ptr(), ptr::null()];
    let envp: [*const c_char; 2] = [c"PATH=/usr/bin:/bin".as_ptr(), ptr::null()];
    let mut pid: c_int = 0;
    let mut status: c_int = -1;

    // SAFETY: todas las variables locales y matrices terminadas en NULL cumplen el ABI POSIX/Darwin.
    unsafe {
        exigir!(posix_spawn_file_actions_init(&mut acciones) == 0);
        exigir!(posix_spawn_file_actions_adddup2(&mut acciones, 1, 1) == 0);
        exigir!(posix_spawn(&mut pid, argv[0], &acciones, ptr::null(), argv.as_ptr(), envp.as_ptr()) == 0);
        exigir!(waitpid(pid, &mut status, 0) == pid && status == 0);

        for _ in 1..33 {
            exigir!(posix_spawn_file_actions_adddup2(&mut acciones, 1, 1) == 0);
        }
        let error = posix_spawn(&mut pid, argv[0], &acciones, ptr::null(), argv.as_ptr(), envp.as_ptr());
        if error == 0 {
            waitpid(pid, &mut status, 0);
        }
        exigir!(posix_spawn_file_actions_destroy(&mut acciones) == 0);
        exigir!(error == 7); // E2BIG explícito, nunca truncar acciones

        let mut extremos: [c_int; 2] = [0, 0];
        exigir!(pipe(extremos.as_mut_ptr()) == 0);
        let mut high = open(c"/dev/null".as_ptr(), 0);
        while (0..=1025).contains(&high) {
            high = open(c"/dev/null".as_ptr(), 0);
        }
        exigir!(high > 1025 && high < 10240);
        exigir!(dup2(extremos[1], high) == high);
        close(extremos[1]);

        let mut altas: AccionesT = ptr::null_mut();
        exigir!(posix_spawn_file_actions_init(&mut altas) == 0);
        exigir!(posix_spawn_file_actions_adddup2(&mut altas, high, 1025) == 0);
        let mut attr: *mut c_void = ptr::null_mut();
        exigir!(posix_spawnattr_init(&mut attr) == 0);
        exigir!(posix_spawnattr_setflags(&mut attr, 0x4000) == 0); // POSIX_SPAWN_CLOEXEC_DEFAULT

        let test_high: [*const c_char; 4] = [
            c"/bin/sh".as_ptr(),
            c"-c".as_ptr(),
            c"printf high >&1025".as_ptr(),
            ptr::null(),
        ];
        let mut highpid: c_int = 0;
        let error_high = posix_spawn(
            &mut highpid,
            test_high[0],
            &altas,
            &attr,
            test_high.as_ptr(),
            envp.as_ptr(),
        );
        status = -1;
        if error_high == 0 {
            waitpid(highpid, &mut status, 0);
        }
        posix_spawnattr_destroy(&mut attr);
        posix_spawn_file_actions_destroy(&mut altas);
        close(high);

        let mut recibido = [0u8; 4];
        let mut bytes: usize = 0;
        while bytes < 4 {
            let n = read(extremos[0], recibido.as_mut_ptr().add(bytes).cast(), (4 - bytes) as c_ulong);
            if n <= 0 {
                break;
            }
            bytes += n as usize;
        }
        close(extremos[0]);
        let mut fd = 3;
        while fd < high {
            close(fd);
            fd += 1;
        }
        if error_high != 0 || status != 0 || bytes != 4 {
            printf(
                c"SPAWN_FD_ALTO error=%d status=%d bytes=%d data=%c%c%c%c\n".as_ptr(),
                error_high,
                status,
                bytes as c_int,
                c_int::from(recibido[0]),
                c_int::from(recibido[1]),
                c_int::from(recibido[2]),
                c_int::from(recibido[3]),
            );
            return 1;
        }
        exigir!(recibido == *b"high");
        printf(c"SPAWN_FD_ALTO_OK\n".as_ptr());
        printf(c"SPAWN_SIN_TRUNCAR_OK\n".as_ptr());
    }
    0
}
