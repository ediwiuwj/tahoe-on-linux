//! Tabla local de fileports y formato de nombre del socket Unix abstracto del dueño.
//!
//! `fileport_makeport` (430) y `fileport_makefd` (431) permiten transferir descriptores
//! de archivo como puertos Mach (`KO_FILEPORT`). Este módulo contiene la lógica pura sin
//! `unsafe`; las syscalls Linux, el hilo servidor `SCM_RIGHTS` y el registro BSD viven en
//! `fileport_ffi.rs`.
#![forbid(unsafe_code)]

/// Capacidad máxima de la tabla circular de fileports por proceso.
pub const FP_MAX: usize = 512;
/// Longitud del campo `sun_path` en `struct sockaddr_un` de Linux.
pub const SUN_PATH_LEN: usize = 108;

/// Tabla de pares `(nombre_puerto, fd_duplicado)` con reemplazo circular FIFO al llenarse.
pub struct TablaFileport {
    entradas: [(u32, i32); FP_MAX],
    siguiente: usize,
}

impl TablaFileport {
    pub const fn nueva() -> Self {
        Self {
            entradas: [(0, 0); FP_MAX],
            siguiente: 0,
        }
    }

    /// Busca el descriptor duplicado asociado a `name` (`name == 0` nunca coincide).
    pub fn buscar(&self, name: u32) -> Option<i32> {
        if name == 0 {
            return None;
        }
        for &(n, fd) in &self.entradas {
            if n == name {
                return Some(fd);
            }
        }
        None
    }

    /// Inserta `(name, fd)` en el primer hueco libre o desplaza la entrada más antigua
    /// (orden circular), devolviendo la entrada desplazada para que el llamador cierre
    /// su descriptor y libere su `kobj`.
    pub fn insertar(&mut self, name: u32, fd: i32) -> Option<(u32, i32)> {
        if let Some(hueco) = self.entradas.iter_mut().find(|e| e.0 == 0) {
            *hueco = (name, fd);
            return None;
        }
        let idx = self.siguiente;
        self.siguiente = (idx + 1) % FP_MAX;
        let previo = self.entradas[idx];
        self.entradas[idx] = (name, fd);
        Some(previo)
    }

    /// Limpia la tabla tras `fork` (el hijo no hereda los fileports propios del padre).
    pub fn reiniciar(&mut self) {
        self.entradas = [(0, 0); FP_MAX];
        self.siguiente = 0;
    }
}

/// Rellena `sun_path` con el nombre de socket Unix abstracto `\0tahoe.<tag>.fp.<pid>`
/// (acotado como `snprintf(sun_path + 1, 107, ...)` para nunca exceder `sun_path`)
/// y devuelve la longitud `socklen_t` total (`offsetof(sockaddr_un, sun_path) + 1 + n`).
pub fn formatear_sockname(tag: &[u8], pid: i32, sun_path: &mut [u8; SUN_PATH_LEN]) -> usize {
    sun_path.fill(0);
    // `sun_path[0] == 0` marca el espacio de nombres abstracto de Linux.
    // Reservamos el último byte para NUL igual que `snprintf(..., sizeof sun_path - 1, ...)`,
    // por lo que la longitud útil máxima es `SUN_PATH_LEN - 2` (106 bytes).
    let max_util = SUN_PATH_LEN - 2;
    let mut n = 0usize;
    let mut escribir = |bytes: &[u8]| {
        for &b in bytes {
            if n >= max_util {
                break;
            }
            sun_path[1 + n] = b;
            n += 1;
        }
    };
    escribir(b"tahoe.");
    escribir(tag);
    escribir(b".fp.");

    let mut dig = [0u8; 16];
    let mut k = dig.len();
    let neg = pid < 0;
    let mut v = pid.unsigned_abs();
    loop {
        k -= 1;
        dig[k] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    if neg {
        k -= 1;
        dig[k] = b'-';
    }
    escribir(&dig[k..]);
    // `offsetof(struct sockaddr_un, sun_path) == 2` + byte NUL inicial + `n`.
    2 + 1 + n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insercion_busqueda_y_reemplazo_circular() {
        let mut t = TablaFileport::nueva();
        assert_eq!(t.buscar(0), None);
        assert_eq!(t.buscar(1), None);

        for i in 0..FP_MAX {
            let nombre = (i as u32) + 1;
            let fd = 10240 + i as i32;
            assert_eq!(t.insertar(nombre, fd), None);
            assert_eq!(t.buscar(nombre), Some(fd));
        }
        // Al llenar las 512 entradas, la siguiente reemplaza la 0, luego la 1.
        assert_eq!(t.insertar(9999, 20000), Some((1, 10240)));
        assert_eq!(t.buscar(1), None);
        assert_eq!(t.buscar(9999), Some(20000));
        assert_eq!(t.insertar(10000, 20001), Some((2, 10241)));

        t.reiniciar();
        assert_eq!(t.buscar(9999), None);
        assert_eq!(t.insertar(7, 10240), None);
    }

    #[test]
    fn formato_socket_abstracto_y_truncado() {
        let mut path = [0xffu8; SUN_PATH_LEN];
        let len = formatear_sockname(b"abc", 1234, &mut path);
        assert_eq!(path[0], 0);
        assert_eq!(&path[1..18], b"tahoe.abc.fp.1234");
        assert_eq!(path[18], 0);
        assert_eq!(len, 2 + 1 + 17);

        // Etiqueta enorme: se acota a 106 bytes útiles sin salir de `sun_path`.
        let largo = [b'z'; 200];
        let len_largo = formatear_sockname(&largo, 42, &mut path);
        assert_eq!(len_largo, 2 + 1 + (SUN_PATH_LEN - 2));
        assert_eq!(path[0], 0);
        assert_eq!(path[SUN_PATH_LEN - 1], 0);
    }
}
