//! Prueba de compatibilidad de Syscall User Dispatch en Linux x86_64.

use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicI32, AtomicU8, Ordering::Relaxed};
use std::io;

const GETPID_DARWIN: i64 = 0x0200_0014;
const DESCONOCIDA: i64 = 0x0200_0000 | 99_999;
const PR_SET_SYSCALL_USER_DISPATCH: libc::c_int = 59;
const PR_SYS_DISPATCH_ON: libc::c_ulong = 1;
const SYS_USER_DISPATCH: libc::c_int = 2;
const SA_RESTORER: libc::c_ulong = 0x0400_0000;
const PERMITIR: u8 = 0;
const INTERCEPTAR: u8 = 1;

static SELECTOR: AtomicU8 = AtomicU8::new(PERMITIR);
static INTERCEPCIONES: AtomicI32 = AtomicI32::new(0);

// El kernel exige un restaurador cuya syscall esté en la región exenta.
// Los 16 bytes incluyen el código y relleno propio, no código vecino.
global_asm!(
    ".pushsection .text",
    ".balign 16",
    ".global tahoe_prueba_restaurar",
    ".type tahoe_prueba_restaurar,@function",
    "tahoe_prueba_restaurar:",
    "mov rax, 15",
    "syscall",
    "ud2",
    ".balign 16",
    ".size tahoe_prueba_restaurar, .-tahoe_prueba_restaurar",
    ".popsection",
);

extern "C" {
    fn tahoe_prueba_restaurar();
}

// Layout del kernel x86_64 para rt_sigaction, no el de libc::sigaction.
#[repr(C)]
struct AccionKernel {
    manejar: unsafe extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut libc::c_void),
    flags: libc::c_ulong,
    restaurar: unsafe extern "C" fn(),
    mascara: u64,
}

unsafe extern "C" fn manejar(
    _: libc::c_int,
    info: *mut libc::siginfo_t,
    contexto: *mut libc::c_void,
) {
    SELECTOR.store(PERMITIR, Relaxed);
    // SAFETY: SA_SIGINFO hace que Linux entregue ambos objetos en el marco de señal.
    if unsafe { (*info).si_code } != SYS_USER_DISPATCH {
        unsafe { libc::_exit(90) };
    }
    let rax = unsafe {
        &mut (*contexto.cast::<libc::ucontext_t>()).uc_mcontext.gregs[libc::REG_RAX as usize]
    };
    *rax = if *rax == GETPID_DARWIN {
        4242
    } else {
        -(libc::ENOSYS as i64)
    };
    INTERCEPCIONES.fetch_add(1, Relaxed);
    SELECTOR.store(INTERCEPTAR, Relaxed);
}

fn llamada(numero: i64) -> i64 {
    let resultado;
    // SAFETY: los números de prueba solo se invocan con SUD activado; la prueba
    // no usa sus argumentos. syscall destruye rcx y r11 según el ABI x86_64.
    unsafe {
        asm!("syscall", inlateout("rax") numero => resultado,
            lateout("rcx") _, lateout("r11") _, options(nostack));
    }
    resultado
}

fn main() -> io::Result<()> {
    let accion = AccionKernel {
        manejar,
        flags: libc::SA_SIGINFO as libc::c_ulong | libc::SA_NODEFER as libc::c_ulong | SA_RESTORER,
        restaurar: tahoe_prueba_restaurar,
        mascara: 0,
    };
    // SAFETY: la acción tiene el layout del kernel, y selector y restaurador
    // existen durante toda la vida del hilo que ejecuta las llamadas de prueba.
    unsafe {
        if libc::syscall(
            libc::SYS_rt_sigaction,
            libc::SIGSYS,
            &accion,
            core::ptr::null::<AccionKernel>(),
            8usize,
        ) != 0
        {
            return Err(io::Error::last_os_error());
        }
        if libc::prctl(
            PR_SET_SYSCALL_USER_DISPATCH,
            PR_SYS_DISPATCH_ON,
            tahoe_prueba_restaurar as *const (),
            16usize,
            SELECTOR.as_ptr(),
        ) != 0
        {
            return Err(io::Error::last_os_error());
        }
    }

    // No llamar a la biblioteca estándar mientras se intercepten las syscalls.
    SELECTOR.store(INTERCEPTAR, Relaxed);
    let a = llamada(GETPID_DARWIN);
    let b = llamada(DESCONOCIDA);
    SELECTOR.store(PERMITIR, Relaxed);
    let intercepciones = INTERCEPCIONES.load(Relaxed);
    println!("getpid Darwin: {a}; syscall desconocida: {b}; intercepciones: {intercepciones}");
    assert_eq!((a, b, intercepciones), (4242, -(libc::ENOSYS as i64), 2));
    Ok(())
}
