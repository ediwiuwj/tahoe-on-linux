//! `decmpfs`: reconstruye archivos con compresión transparente de APFS/HFS+ (reemplazo de `decmpfs.c`).
//!
//! Lee rutas desde la entrada estándar (una por línea), combina `archivo:com.apple.decmpfs` y
//! `archivo:com.apple.ResourceFork` mediante `compression_decode_buffer` de `libcompression.dylib`
//! (incluyendo LZBITMAP), escribe el archivo descomprimido en su lugar y borra ambas piezas.
#![no_std]
#![no_main]
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::{c_char, c_int, c_long, c_void};
use core::panic::PanicInfo;
use core::{ptr, slice};

const ALG_ZLIB: c_int = 0x205;
const ALG_LZFSE: c_int = 0x801;
const ALG_LZVN: c_int = 0x900;
const ALG_LZBITMAP: c_int = 0x702;

const O_WRONLY: c_int = 1;
const O_TRUNC: c_int = 0x400;
const CHUNK: usize = 65536;

extern "C" {
    #[link_name = "__stdinp"]
    static STDINP: *mut c_void;

    fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
    fn read(fd: c_int, buf: *mut c_void, n: usize) -> isize;
    fn write(fd: c_int, buf: *const c_void, n: usize) -> isize;
    fn close(fd: c_int) -> c_int;
    fn lseek(fd: c_int, off: c_long, whence: c_int) -> c_long;
    fn malloc(size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    fn unlink(path: *const c_char) -> c_int;
    fn printf(fmt: *const c_char, ...) -> c_int;
    fn snprintf(buf: *mut c_char, cap: usize, fmt: *const c_char, ...) -> c_int;
    fn getline(linep: *mut *mut c_char, linecapp: *mut usize, stream: *mut c_void) -> isize;
    fn compression_decode_buffer(
        dst: *mut u8,
        dst_size: usize,
        src: *const u8,
        src_size: usize,
        scratch: *mut c_void,
        alg: c_int,
    ) -> usize;
    fn abort() -> !;
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    // SAFETY: `abort` de `libSystem` termina el proceso.
    unsafe { abort() }
}

struct BufMalloc {
    ptr: *mut u8,
    len: usize,
}

impl BufMalloc {
    fn nuevo(len: usize) -> Option<Self> {
        let alloc = if len == 0 { 1 } else { len };
        // SAFETY: `malloc(alloc)` con `alloc >= 1` devuelve NULL o bloque escribible.
        let p = unsafe { malloc(alloc) }.cast::<u8>();
        if p.is_null() { None } else { Some(Self { ptr: p, len }) }
    }

    fn as_slice(&self) -> &[u8] {
        if self.len == 0 {
            &[]
        } else {
            // SAFETY: `self.ptr` es válido para `self.len` bytes.
            unsafe { slice::from_raw_parts(self.ptr, self.len) }
        }
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        if self.len == 0 {
            &mut []
        } else {
            // SAFETY: acceso exclusivo `&mut self` sobre `self.len` bytes.
            unsafe { slice::from_raw_parts_mut(self.ptr, self.len) }
        }
    }
}

impl Drop for BufMalloc {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: `self.ptr` proviene de `malloc` y se libera una única vez.
            unsafe { free(self.ptr.cast()) };
        }
    }
}

fn slurp(path: *const c_char) -> Option<BufMalloc> {
    // SAFETY: `path` es una cadena C válida NUL-terminada.
    let fd = unsafe { open(path, 0) };
    if fd < 0 {
        return None;
    }
    // SAFETY: `fd` está abierto; `SEEK_END == 2`, `SEEK_SET == 0`.
    let sz = unsafe { lseek(fd, 0, 2) };
    unsafe { lseek(fd, 0, 0) };
    if sz < 0 {
        // SAFETY: cierra el descriptor abierto arriba.
        unsafe { close(fd) };
        return None;
    }
    let sz = sz as usize;
    let Some(buf) = BufMalloc::nuevo(sz) else {
        // SAFETY: cierra el descriptor abierto arriba.
        unsafe { close(fd) };
        return None;
    };
    let mut got = 0usize;
    while got < sz {
        // SAFETY: `got < sz` y `buf` tiene `sz` bytes válidos.
        let r = unsafe { read(fd, buf.ptr.add(got).cast(), sz - got) };
        if r <= 0 {
            break;
        }
        got += r as usize;
    }
    // SAFETY: cierra el descriptor abierto arriba.
    unsafe { close(fd) };
    if got == sz { Some(buf) } else { None }
}

const fn alg_of(t: u32) -> c_int {
    match t {
        3 | 4 => ALG_ZLIB,
        7 | 8 => ALG_LZVN,
        11 | 12 => ALG_LZFSE,
        13 | 14 => ALG_LZBITMAP,
        _ => -1,
    }
}

fn r_u32_le(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn r_u64_le(b: &[u8], off: usize) -> Option<u64> {
    let s = b.get(off..off + 8)?;
    Some(u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

fn chunk(alg: c_int, input: &[u8], out: &mut [u8]) -> isize {
    if input.is_empty() {
        return 0;
    }
    let sin_comprimir = (alg == ALG_LZVN && input[0] == 0x06)
        || (alg != ALG_LZVN && alg != ALG_ZLIB && input[0] == 0xff)
        || (alg == ALG_ZLIB && (input[0] & 0x0f) == 0x0f);
    if sin_comprimir {
        let n = input.len() - 1;
        if n > out.len() {
            return -1;
        }
        out[..n].copy_from_slice(&input[1..]);
        return n as isize;
    }
    let src = if alg == ALG_ZLIB {
        if input.len() < 2 {
            return -1;
        }
        &input[2..]
    } else {
        input
    };
    // SAFETY: `out` y `src` son slices válidos; `scratch` NULL indica búfer interno a `libcompression`.
    unsafe { compression_decode_buffer(out.as_mut_ptr(), out.len(), src.as_ptr(), src.len(), ptr::null_mut(), alg) as isize }
}

fn one(path: *const c_char) -> c_int {
    let mut hp = [0 as c_char; 4096];
    let mut rp = [0 as c_char; 4096];
    // SAFETY: `hp` y `rp` tienen 4.096 bytes y `path` es una cadena C válida.
    unsafe {
        snprintf(hp.as_mut_ptr(), hp.len(), c"%s:com.apple.decmpfs".as_ptr(), path);
        snprintf(rp.as_mut_ptr(), rp.len(), c"%s:com.apple.ResourceFork".as_ptr(), path);
    }
    let Some(hbuf) = slurp(hp.as_ptr()) else {
        // SAFETY: formato literal con `path` NUL-terminado.
        unsafe { printf(c"cabecera mala: %s\n".as_ptr(), path) };
        return 1;
    };
    let h = hbuf.as_slice();
    if h.len() < 16 || &h[0..4] != b"fpmc" {
        // SAFETY: formato literal con `path` NUL-terminado.
        unsafe { printf(c"cabecera mala: %s\n".as_ptr(), path) };
        return 1;
    }
    let tipo = r_u32_le(h, 4).unwrap_or(0);
    let size_u64 = r_u64_le(h, 8).unwrap_or(0);
    let size = size_u64 as usize;
    let alg = alg_of(tipo);
    let Some(mut out_buf) = BufMalloc::nuevo(size) else {
        return 1;
    };
    let mut done: isize = 0;

    if tipo == 1 {
        if h.len() < 16 + size {
            done = -1;
        } else {
            out_buf.as_mut_slice().copy_from_slice(&h[16..16 + size]);
            done = size as isize;
        }
    } else if alg < 0 {
        // SAFETY: formato literal con `u32` y `path`.
        unsafe { printf(c"tipo %u no soportado: %s\n".as_ptr(), tipo, path) };
        return 1;
    } else if tipo % 2 == 1 {
        done = chunk(alg, &h[16..], out_buf.as_mut_slice());
    } else {
        let Some(rbuf) = slurp(rp.as_ptr()) else {
            // SAFETY: formato literal con `path`.
            unsafe { printf(c"sin resource fork: %s\n".as_ptr(), path) };
            return 1;
        };
        let r = rbuf.as_slice();
        if tipo == 4 {
            if r.len() < 4 {
                done = -1;
            } else {
                let doff = u32::from_be_bytes([r[0], r[1], r[2], r[3]]) as usize;
                let base = doff.saturating_add(4);
                let cnt = r_u32_le(r, base).unwrap_or(0) as usize;
                let out = out_buf.as_mut_slice();
                for i in 0..cnt {
                    if done < 0 {
                        break;
                    }
                    let Some(o) = r_u32_le(r, base + 4 + i * 8) else { done = -1; break; };
                    let Some(l) = r_u32_le(r, base + 8 + i * 8) else { done = -1; break; };
                    let Some(src) = r.get(base + o as usize..base + o as usize + l as usize) else {
                        done = -1;
                        break;
                    };
                    let k = chunk(alg, src, &mut out[done as usize..]);
                    if k < 0 { done = -1; } else { done += k; }
                }
            }
        } else {
            let first = r_u32_le(r, 0).unwrap_or(0) as usize;
            let cnt = (first / 4).saturating_sub(1);
            let out = out_buf.as_mut_slice();
            for i in 0..cnt {
                if done < 0 {
                    break;
                }
                let Some(a) = r_u32_le(r, i * 4) else { done = -1; break; };
                let Some(b) = r_u32_le(r, i * 4 + 4) else { done = -1; break; };
                let a = a as usize;
                let b = b as usize;
                let Some(src) = r.get(a..b) else { done = -1; break; };
                let rem = size.saturating_sub(done as usize);
                let cap = rem.min(CHUNK);
                let k = chunk(alg, src, &mut out[done as usize..done as usize + cap]);
                if k <= 0 && cap > 0 { done = -1; } else { done += k; }
            }
        }
    }

    if done != size as isize {
        // SAFETY: formato literal con tipos coincidentes.
        unsafe {
            printf(
                c"tamaño %ld en vez de %llu (tipo %u): %s\n".as_ptr(),
                done as c_long,
                size_u64,
                tipo,
                path,
            );
        }
        return 1;
    }

    // SAFETY: `path` es una cadena C válida; abre para sobrescribir con los bytes descomprimidos.
    let fd = unsafe { open(path, O_WRONLY | O_TRUNC) };
    if fd < 0 {
        // SAFETY: formato literal con `path`.
        unsafe { printf(c"no puedo escribir: %s\n".as_ptr(), path) };
        return 1;
    }
    let mut w = 0usize;
    while w < size {
        // SAFETY: `w < size` y `out_buf` contiene `size` bytes legibles.
        let k = unsafe { write(fd, out_buf.ptr.add(w).cast(), size - w) };
        if k <= 0 {
            break;
        }
        w += k as usize;
    }
    // SAFETY: cierra `fd`.
    unsafe { close(fd) };
    if w != size {
        // SAFETY: formato literal con `path`.
        unsafe { printf(c"escritura corta: %s\n".as_ptr(), path) };
        return 1;
    }
    // SAFETY: elimina las piezas ya reconstruidas.
    unsafe {
        unlink(hp.as_ptr());
        unlink(rp.as_ptr());
    }
    0
}

/// Punto de entrada Mach-O: lee rutas desde stdin, descomprime cada archivo e informa totales.
// SAFETY: símbolo `main` estándar de Mach-O.
#[unsafe(no_mangle)]
pub extern "C" fn main() -> c_int {
    let mut line: *mut c_char = ptr::null_mut();
    let mut cap: usize = 0;
    let (mut ok, mut mal): (c_int, c_int) = (0, 0);
    loop {
        // SAFETY: `STDINP` es la entrada estándar de `libSystem`; `getline` gestiona `line` y `cap`.
        let n = unsafe { getline(&mut line, &mut cap, STDINP) };
        if n <= 0 {
            break;
        }
        let mut len = n as usize;
        // SAFETY: `len >= 1` y `line` apunta a `len + 1` bytes válidos asignados por `getline`.
        if unsafe { *line.add(len - 1) as u8 } == b'\n' {
            len -= 1;
            // SAFETY: escribimos NUL sobre el salto de línea final.
            unsafe { *line.add(len) = 0 };
        }
        if len > 0 {
            if one(line) != 0 {
                mal += 1;
            } else {
                ok += 1;
            }
        }
    }
    if !line.is_null() {
        // SAFETY: `line` fue asignado por `getline`.
        unsafe { free(line.cast()) };
    }
    // SAFETY: literal C válido con dos `c_int`.
    unsafe { printf(c"descomprimidos %d, con error %d\n".as_ptr(), ok, mal) };
    c_int::from(mal != 0)
}
