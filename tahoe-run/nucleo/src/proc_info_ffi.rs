//! Frontera FFI de `proc_info` / `libproc` sobre `/proc/<pid>` y `/proc/<pid>/net/*`.
//!
//! Implementa las consultas reales usadas por `lsof` y otras utilidades de macOS sobre el estado
//! vivo del kernel Linux, reutilizando la normalización de volúmenes/dispositivos/rutas de
//! [`super::fs_ffi`] y la traducción `NSpid` de [`super::cs_ffi`].
//!
//! Todas las lecturas de `/proc/<pid>/maps` y `/proc/<pid>/net/{tcp,tcp6,udp,udp6,unix}` se
//! realizan en streaming con un búfer fijo de 4 KiB arrastrando la línea parcial (compatible con
//! `no_std`, sin asignación dinámica y sin truncar bajo `--launchd`).
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::{c_char, c_int, c_long};

use super::cs_ffi::{proc_dir, proc_host_pid, proc_inner_pid, proc_ns_mismatch};
use super::fs::{darwin_dev_calc, linux_major, linux_minor};
use super::fs_ffi::{traducir_ruta_host_a_guest, vinfo_de_proc_link, vinfo_de_raiz_guest};
use super::proc_info::{
    AF_INET_DARWIN, AF_INET6_DARWIN, AF_UNIX_DARWIN, FdTarget, FileInfo, IPPROTO_TCP_DARWIN,
    IPPROTO_UDP_DARWIN, NetSockEntry, PROC_PIDFDCHANNELINFO, PROC_PIDFDKQUEUEINFO,
    PROC_PIDFDPIPEINFO, PROC_PIDFDPSEMINFO, PROC_PIDFDPSHMINFO, PROC_PIDFDSOCKETINFO,
    PROC_PIDFDVNODEINFO, PROC_PIDFDVNODEPATHINFO, PROC_PIDLISTFDS, PROC_PIDLISTFILEPORTS,
    PROC_PIDLISTTHREADS, PROC_PIDREGIONPATHINFO, PROC_PIDREGIONPATHINFO2, PROC_PIDREGIONPATHINFO3,
    PROC_PIDTASKALLINFO, PROC_PIDTASKINFO, PROC_PIDTHREADPATHINFO, PROC_PIDVNODEPATHINFO,
    PROX_FDTYPE_KQUEUE, PROX_FDTYPE_PIPE, PROX_FDTYPE_PSEM, PROX_FDTYPE_PSHM, PROX_FDTYPE_SOCKET,
    PROX_FDTYPE_VNODE, SOCK_DGRAM_DARWIN, SOCK_STREAM_DARWIN, SZ_CHANNEL_FDINFO, SZ_KQUEUE_FDINFO,
    SZ_PIPE_FDINFO, SZ_PROC_BSDINFO, SZ_PROC_REGIONWITHPATHINFO, SZ_PROC_TASKALLINFO,
    SZ_PROC_TASKINFO, SZ_PROC_THREADWITHPATHINFO, SZ_PROC_VNODEPATHINFO, SZ_PSEM_FDINFO,
    SZ_PSHM_FDINFO, SZ_SOCKET_FDINFO, SZ_VNODE_FDINFO, SZ_VNODE_FDINFOWITHPATH, SocketDatos,
    SocketProto, TaskMetrics, VinfoStat, clasificar_fd_target, fdtype_desde_target,
    linux_fdinfo_flags_a_xnu, parsear_fdinfo, parsear_linea_maps, parsear_linea_socket_inet,
    parsear_linea_socket_unix, parsear_proc_stat_completo, put_kqueue_fdinfo, put_pipe_fdinfo,
    put_proc_fileinfo, put_psem_fdinfo, put_pshm_fdinfo, put_region_pathinfo, put_socket_fdinfo,
    put_taskinfo, put_thread_pathinfo, put_vnode_fdinfo, put_vnode_fdinfowithpath,
    put_vnode_info_path,
};
use super::runtime::{ProcInfoSnap, put_bsdinfo};
use super::runtime_ffi::{
    D_EBADF, D_EFAULT, D_EINVAL, D_ENOENT, D_ESRCH, FD_INTERNAL_BASE, escribir_invitado, getpid,
};

const O_RDONLY: c_int = 0;
const O_DIRECTORY: c_int = 0x10000;
const O_CLOEXEC: c_int = 0x80000;
const SYS_READ: c_long = 0;
const SYS_GETDENTS64: c_long = 217;
const SC_CLK_TCK: c_int = 2;
const SC_PAGESIZE: c_int = 30;

extern "C" {
    fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
    fn readlink(path: *const c_char, buf: *mut c_char, bufsiz: usize) -> isize;
    fn close(fd: c_int) -> c_int;
    fn syscall(n: c_long, ...) -> c_long;
    fn sysconf(name: c_int) -> c_long;
    fn getsid(pid: c_int) -> c_int;
}

fn cstr_bytes(buf: &[u8]) -> &[u8] {
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    &buf[..n]
}

fn escribir_cstr(dst: &mut [u8], partes: &[&[u8]]) -> usize {
    if dst.is_empty() {
        return 0;
    }
    let max = dst.len() - 1;
    let mut pos = 0usize;
    for p in partes {
        let k = p.len().min(max - pos);
        dst[pos..pos + k].copy_from_slice(&p[..k]);
        pos += k;
    }
    dst[pos] = 0;
    pos
}

fn fmt_u64(mut v: u64, buf: &mut [u8; 20]) -> &[u8] {
    let mut k = buf.len();
    loop {
        k -= 1;
        buf[k] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    &buf[k..]
}

fn fmt_i32(v: i32, buf: &mut [u8; 20]) -> &[u8] {
    if v >= 0 {
        return fmt_u64(v as u64, buf);
    }
    let mut tmp = [0u8; 20];
    let mag = fmt_u64(v.unsigned_abs() as u64, &mut tmp);
    let k = buf.len() - mag.len() - 1;
    buf[k] = b'-';
    buf[k + 1..].copy_from_slice(mag);
    &buf[k..]
}

fn parse_dec_i32(s: &[u8]) -> Option<i32> {
    if s.is_empty() || !s.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut v = 0i32;
    for &b in s {
        v = v.checked_mul(10)?.checked_add(i32::from(b - b'0'))?;
    }
    Some(v)
}

fn leer_todo_acotado(path: *const c_char, dst: &mut [u8]) -> Option<usize> {
    if dst.is_empty() {
        return None;
    }
    // SAFETY: `path` termina en NUL.
    let fd = unsafe { open(path, O_RDONLY | O_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    let mut total = 0usize;
    let lim = dst.len() - 1;
    while total < lim {
        // SAFETY: `total < lim < dst.len()` y `fd` es un descriptor abierto.
        let n = unsafe { syscall(SYS_READ, fd as c_long, dst.as_mut_ptr().add(total), lim - total) };
        if n <= 0 {
            break;
        }
        total += n as usize;
    }
    // SAFETY: cierra `fd`.
    unsafe { close(fd) };
    dst[total] = 0;
    Some(total)
}

/// Lee un archivo en streaming con un búfer fijo de 4 KiB arrastrando líneas parciales.
/// Invoca `cb(linea)` por cada línea (sin `'\n'`); se detiene en cuanto `cb` devuelve `false`.
fn iterar_lineas_streaming<F>(path: *const c_char, mut cb: F) -> bool
where
    F: FnMut(&[u8]) -> bool,
{
    // SAFETY: `path` termina en NUL.
    let fd = unsafe { open(path, O_RDONLY | O_CLOEXEC) };
    if fd < 0 {
        return false;
    }
    let mut buf = [0u8; 4096];
    let mut used = 0usize;
    let mut skip_rest_of_line = false;
    let mut stop = false;

    loop {
        if used == buf.len() {
            // Línea más larga de 4 KiB: entregar el prefijo y descartar hasta el siguiente '\n'.
            if !skip_rest_of_line && !cb(&buf[..used]) {
                stop = true;
                break;
            }
            used = 0;
            skip_rest_of_line = true;
        }
        // SAFETY: `used < buf.len()` y `fd` está abierto.
        let n = unsafe { syscall(SYS_READ, fd as c_long, buf.as_mut_ptr().add(used), buf.len() - used) };
        if n <= 0 {
            break;
        }
        used += n as usize;
        let mut start = 0usize;
        while let Some(rel) = buf[start..used].iter().position(|&b| b == b'\n') {
            let end = start + rel;
            if skip_rest_of_line {
                skip_rest_of_line = false;
            } else if !cb(&buf[start..end]) {
                stop = true;
                break;
            }
            start = end + 1;
        }
        if stop {
            break;
        }
        if start > 0 {
            let rem = used - start;
            buf.copy_within(start..used, 0);
            used = rem;
        }
    }

    if !stop && !skip_rest_of_line && used > 0 {
        let _ = cb(&buf[..used]);
    }
    // SAFETY: cierra `fd`.
    unsafe { close(fd) };
    true
}

fn iterar_dir<F>(path: *const c_char, mut cb: F) -> bool
where
    F: FnMut(c_int, &[u8]) -> bool,
{
    // SAFETY: `path` termina en NUL.
    let dfd = unsafe { open(path, O_RDONLY | O_DIRECTORY | O_CLOEXEC) };
    if dfd < 0 {
        return false;
    }
    let mut dbuf = [0u8; 4096];
    let mut seguir = true;
    while seguir {
        // SAFETY: `SYS_GETDENTS64` escribe registros `linux_dirent64` en `dbuf`.
        let got = unsafe { syscall(SYS_GETDENTS64, dfd as c_long, dbuf.as_mut_ptr(), dbuf.len()) };
        if got <= 0 {
            break;
        }
        let total = got as usize;
        let mut pos = 0usize;
        while pos + 19 <= total {
            let reclen = u16::from_ne_bytes([dbuf[pos + 16], dbuf[pos + 17]]) as usize;
            if reclen < 19 || pos + reclen > total {
                break;
            }
            let raw = &dbuf[pos + 19..pos + reclen];
            let nlen = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
            let nombre = &raw[..nlen];
            pos += reclen;
            if nombre.is_empty() || nombre == b"." || nombre == b".." {
                continue;
            }
            if !cb(dfd, nombre) {
                seguir = false;
                break;
            }
        }
    }
    // SAFETY: cierra `dfd`.
    unsafe { close(dfd) };
    true
}

fn obtener_proc_dir(pid: c_int, out: &mut [u8; 128]) -> Option<usize> {
    // SAFETY: `out` tiene 128 bytes escribibles.
    let rc = unsafe { proc_dir(pid, out.as_mut_ptr().cast(), out.len()) };
    if rc != 0 {
        return None;
    }
    Some(cstr_bytes(out).len())
}

fn es_pid_propio(pid: c_int) -> bool {
    // SAFETY: `getpid` no tiene precondiciones.
    pid <= 0 || pid == unsafe { getpid() }
}

/// Convierte el `tty_nr` de Linux (`/proc/<pid>/stat`) al `dev_t` Darwin (o `u32::MAX` si no hay TTY).
pub(crate) fn darwin_tdev_de_tty_nr(tty_nr: u32) -> u32 {
    if tty_nr == 0 {
        return u32::MAX;
    }
    let d = u64::from(tty_nr);
    darwin_dev_calc(linux_major(d), linux_minor(d))
}

/// Cuenta los descriptores abiertos del proceso con `fd < FD_INTERNAL_BASE` (excluyendo el `dfd`
/// propio del escaneo cuando se inspecciona el proceso actual) y suma un pequeño margen para
/// evitar truncamientos en `lsof` si otro hilo abre un descriptor entre dos llamadas.
pub(crate) fn contar_fds_visibles(pid: c_int) -> u32 {
    let mut dir = [0u8; 128];
    let Some(dlen) = obtener_proc_dir(pid, &mut dir) else {
        return 0;
    };
    let mut fddir = [0u8; 160];
    escribir_cstr(&mut fddir, &[&dir[..dlen], b"/fd"]);
    let propio = es_pid_propio(pid);
    let mut count = 0u32;
    let _ = iterar_dir(fddir.as_ptr().cast(), |dfd, nombre| {
        if let Some(fd) = parse_dec_i32(nombre) {
            if fd >= 0 && fd < FD_INTERNAL_BASE && (!propio || fd != dfd) {
                count = count.saturating_add(1);
            }
        }
        true
    });
    count.saturating_add(8)
}

/// Calcula `TaskMetrics` reales desde `<dir>/stat`.
pub(crate) fn leer_task_metrics(pid: c_int) -> Option<TaskMetrics> {
    let mut dir = [0u8; 128];
    let dlen = obtener_proc_dir(pid, &mut dir)?;
    let mut stat_p = [0u8; 160];
    escribir_cstr(&mut stat_p, &[&dir[..dlen], b"/stat"]);
    let mut raw = [0u8; 4096];
    let n = leer_todo_acotado(stat_p.as_ptr().cast(), &mut raw)?;
    let st = parsear_proc_stat_completo(&raw[..n])?;
    // SAFETY: `sysconf` no recibe punteros.
    let hz = unsafe { sysconf(SC_CLK_TCK) }.max(1) as u64;
    // SAFETY: `sysconf` no recibe punteros.
    let pgsz = unsafe { sysconf(SC_PAGESIZE) }.max(4096) as u64;
    let tick_ns = 1_000_000_000u64 / hz;
    Some(TaskMetrics {
        virtual_size: st.vsize,
        resident_size: st.rss_pages.saturating_mul(pgsz),
        total_user_ns: st.utime_ticks.saturating_mul(tick_ns),
        total_system_ns: st.stime_ticks.saturating_mul(tick_ns),
        policy: 1, // POLICY_TIMESHARE
        threadnum: st.num_threads,
        numrunning: i32::from(st.status_darwin == 2),
        priority: st.priority,
    })
}

/// Resuelve `PROC_PIDTASKALLINFO` (`flavor = 2`, 232 bytes) y `PROC_PIDTASKINFO` (`flavor = 4`, 96 bytes).
pub(crate) fn handle_task_info(
    pid: c_int,
    flavor: c_int,
    pi: &ProcInfoSnap,
    buf: u64,
    bufsz: usize,
) -> c_long {
    let tm = leer_task_metrics(pid).unwrap_or(TaskMetrics {
        policy: 1,
        threadnum: 1,
        ..Default::default()
    });
    if flavor == PROC_PIDTASKINFO {
        if bufsz < SZ_PROC_TASKINFO {
            return -D_EINVAL;
        }
        let mut out = [0u8; SZ_PROC_TASKINFO];
        put_taskinfo(&mut out, &tm);
        return if escribir_invitado(buf, &out).is_ok() {
            SZ_PROC_TASKINFO as c_long
        } else {
            -D_EFAULT
        };
    }
    if flavor == PROC_PIDTASKALLINFO {
        if bufsz < SZ_PROC_TASKALLINFO {
            return -D_EINVAL;
        }
        let mut out = [0u8; SZ_PROC_TASKALLINFO];
        // SAFETY: `getsid` no recibe punteros.
        let sleader = unsafe { getsid(pi.pid) == pi.pid };
        let mut bsd = [0u8; SZ_PROC_BSDINFO];
        put_bsdinfo(&mut bsd, pi, sleader);
        let mut tinfo = [0u8; SZ_PROC_TASKINFO];
        put_taskinfo(&mut tinfo, &tm);
        out[0..SZ_PROC_BSDINFO].copy_from_slice(&bsd);
        out[SZ_PROC_BSDINFO..SZ_PROC_TASKALLINFO].copy_from_slice(&tinfo);
        return if escribir_invitado(buf, &out).is_ok() {
            SZ_PROC_TASKALLINFO as c_long
        } else {
            -D_EFAULT
        };
    }
    -D_EINVAL
}

fn leer_fd_target(fd_link: &[u8], out: &mut [u8; 4096]) -> Option<usize> {
    let mut lp = [0u8; 256];
    escribir_cstr(&mut lp, &[fd_link]);
    // SAFETY: `lp` termina en NUL y `out` tiene 4096 bytes escribibles.
    let n = unsafe { readlink(lp.as_ptr().cast(), out.as_mut_ptr().cast(), out.len() - 1) };
    if n <= 0 {
        return None;
    }
    out[n as usize] = 0;
    Some(n as usize)
}

/// Resuelve `PROC_PIDLISTFDS` (`flavor = 1`): arreglo de `{ i32 fd; u32 fdtype }` (8 bytes c/u).
fn handle_listfds(pid: c_int, buf: u64, bufsz: usize) -> c_long {
    let mut dir = [0u8; 128];
    let Some(dlen) = obtener_proc_dir(pid, &mut dir) else {
        return -D_ESRCH;
    };
    let mut fddir = [0u8; 160];
    let fddir_len = escribir_cstr(&mut fddir, &[&dir[..dlen], b"/fd"]);
    let propio = es_pid_propio(pid);
    let cap = if buf == 0 { 0 } else { bufsz / 8 };
    let mut written = 0usize;
    let mut total = 0usize;
    let mut fault = false;

    let mut fd_link = [0u8; 200];
    let mut target_buf = [0u8; 4096];
    let mut gtmp = [0u8; 4200];

    let ok = iterar_dir(fddir.as_ptr().cast(), |dfd, nombre| {
        let Some(fd) = parse_dec_i32(nombre) else {
            return true;
        };
        if fd < 0 || fd >= FD_INTERNAL_BASE || (propio && fd == dfd) {
            return true;
        }
        total += 1;
        if buf == 0 || written >= cap {
            return true;
        }
        let llen = escribir_cstr(&mut fd_link, &[&fddir[..fddir_len], b"/", nombre]);
        let fdtype = if let Some(tlen) = leer_fd_target(&fd_link[..llen], &mut target_buf) {
            let tgt = clasificar_fd_target(&target_buf[..tlen]);
            let mode = match tgt {
                FdTarget::Path { .. } => vinfo_de_proc_link(&fd_link[..llen], b"", &mut gtmp)
                    .map(|(v, _, _)| v.mode)
                    .unwrap_or(0o10_0644),
                _ => 0,
            };
            fdtype_desde_target(tgt, mode)
        } else {
            PROX_FDTYPE_VNODE
        };
        let mut ent = [0u8; 8];
        ent[0..4].copy_from_slice(&fd.to_le_bytes());
        ent[4..8].copy_from_slice(&fdtype.to_le_bytes());
        if escribir_invitado(buf.wrapping_add((written * 8) as u64), &ent).is_err() {
            fault = true;
            return false;
        }
        written += 1;
        true
    });
    if !ok {
        return -D_ESRCH;
    }
    if fault {
        return -D_EFAULT;
    }
    if buf == 0 {
        ((total + 8) * 8) as c_long
    } else {
        (written * 8) as c_long
    }
}

/// Resuelve `PROC_PIDLISTTHREADS` (`flavor = 6`): arreglo de `u64` con los TIDs del proceso.
fn handle_listthreads(pid: c_int, buf: u64, bufsz: usize) -> c_long {
    let host = proc_host_pid(pid);
    if host <= 0 {
        return -D_ESRCH;
    }
    let mut num = [0u8; 20];
    let hs = fmt_i32(host, &mut num);
    let mut tdir = [0u8; 128];
    escribir_cstr(&mut tdir, &[b"/proc/", hs, b"/task"]);
    let mismatch = proc_ns_mismatch();
    let cap = if buf == 0 { 0 } else { bufsz / 8 };
    let mut written = 0usize;
    let mut total = 0usize;
    let mut fault = false;

    let ok = iterar_dir(tdir.as_ptr().cast(), |_, nombre| {
        let Some(raw_tid) = parse_dec_i32(nombre) else {
            return true;
        };
        let tid = if mismatch {
            let inner = proc_inner_pid(raw_tid);
            if inner > 0 { inner } else { raw_tid }
        } else {
            raw_tid
        };
        total += 1;
        if buf != 0 && written < cap {
            let bytes = (tid as u64).to_le_bytes();
            if escribir_invitado(buf.wrapping_add((written * 8) as u64), &bytes).is_err() {
                fault = true;
                return false;
            }
            written += 1;
        }
        true
    });
    if !ok {
        return -D_ESRCH;
    }
    if fault {
        return -D_EFAULT;
    }
    if buf == 0 {
        (total * 8) as c_long
    } else {
        (written * 8) as c_long
    }
}

/// Resuelve `PROC_PIDVNODEPATHINFO` (`flavor = 9`, 2352 B = `0x930`): `pvi_cdir` y `pvi_rdir`.
fn handle_vnodepathinfo(pid: c_int, buf: u64, bufsz: usize) -> c_long {
    if bufsz < SZ_PROC_VNODEPATHINFO {
        return -D_EINVAL;
    }
    let mut dir = [0u8; 128];
    let Some(dlen) = obtener_proc_dir(pid, &mut dir) else {
        return -D_ESRCH;
    };
    let mut out = [0u8; SZ_PROC_VNODEPATHINFO];

    // pvi_cdir (0..1176)
    let mut cwd_link = [0u8; 160];
    let clen = escribir_cstr(&mut cwd_link, &[&dir[..dlen], b"/cwd"]);
    let mut cwd_tgt = [0u8; 4096];
    let mut gpath = [0u8; 4200];
    if let Some(tlen) = leer_fd_target(&cwd_link[..clen], &mut cwd_tgt) {
        let host_cwd = match clasificar_fd_target(&cwd_tgt[..tlen]) {
            FdTarget::Path { path, .. } => path,
            _ => &cwd_tgt[..tlen],
        };
        if let Some((vinfo, fsid, glen)) = vinfo_de_proc_link(&cwd_link[..clen], host_cwd, &mut gpath) {
            let mut vip = [0u8; 1176];
            put_vnode_info_path(&mut vip, &vinfo, fsid, &gpath[..glen]);
            out[0..1176].copy_from_slice(&vip);
        }
    }

    // pvi_rdir (1176..2352): raíz lógica de macOS (`/`)
    let mut rpath = [0u8; 4200];
    if let Some((vinfo, fsid, rlen)) = vinfo_de_raiz_guest(&mut rpath) {
        let mut vip = [0u8; 1176];
        put_vnode_info_path(&mut vip, &vinfo, fsid, &rpath[..rlen]);
        out[1176..2352].copy_from_slice(&vip);
    }

    if escribir_invitado(buf, &out).is_ok() {
        SZ_PROC_VNODEPATHINFO as c_long
    } else {
        -D_EFAULT
    }
}

/// Resuelve `PROC_PIDTHREADPATHINFO` (`flavor = 10`, 1288 B = `0x508`).
fn handle_threadpathinfo(pid: c_int, tid: u64, buf: u64, bufsz: usize) -> c_long {
    if bufsz < SZ_PROC_THREADWITHPATHINFO {
        return -D_EINVAL;
    }
    let host_pid = proc_host_pid(pid);
    if host_pid <= 0 {
        return -D_ESRCH;
    }
    let host_tid = if tid > 0 {
        let ht = proc_host_pid(tid as c_int);
        if ht > 0 { ht } else { tid as c_int }
    } else {
        host_pid
    };
    let mut pnb = [0u8; 20];
    let mut tnb = [0u8; 20];
    let mut stat_p = [0u8; 160];
    escribir_cstr(
        &mut stat_p,
        &[b"/proc/", fmt_i32(host_pid, &mut pnb), b"/task/", fmt_i32(host_tid, &mut tnb), b"/stat"],
    );
    let mut raw = [0u8; 4096];
    let Some(n) = leer_todo_acotado(stat_p.as_ptr().cast(), &mut raw) else {
        return -D_ESRCH;
    };
    let (pri, rstate, name_len, comm) = match parsear_proc_stat_completo(&raw[..n]) {
        Some(st) => {
            let rs = if st.status_darwin == 2 { 1 } else { 3 }; // TH_STATE_RUNNING / WAITING
            (st.priority, rs, st.comm_len, st.comm)
        }
        None => (20, 3, 0, [0u8; 16]),
    };
    let mut out = [0u8; SZ_PROC_THREADWITHPATHINFO];
    put_thread_pathinfo(&mut out, pri, rstate, &comm[..name_len], None);
    if escribir_invitado(buf, &out).is_ok() {
        SZ_PROC_THREADWITHPATHINFO as c_long
    } else {
        -D_EFAULT
    }
}

/// Resuelve `PROC_PIDREGIONPATHINFO` (8), `PROC_PIDREGIONPATHINFO2` (22) y `PROC_PIDREGIONPATHINFO3` (25).
fn handle_regionpathinfo(pid: c_int, flavor: c_int, after_addr: u64, buf: u64, bufsz: usize) -> c_long {
    if bufsz < SZ_PROC_REGIONWITHPATHINFO {
        return -D_EINVAL;
    }
    let mut dir = [0u8; 128];
    let Some(dlen) = obtener_proc_dir(pid, &mut dir) else {
        return -D_ESRCH;
    };
    let mut maps_p = [0u8; 160];
    escribir_cstr(&mut maps_p, &[&dir[..dlen], b"/maps"]);
    let solo_con_ruta = flavor == PROC_PIDREGIONPATHINFO2 || flavor == PROC_PIDREGIONPATHINFO3;

    let mut found = false;
    let mut r_start = 0u64;
    let mut r_size = 0u64;
    let mut r_off = 0u64;
    let mut r_prot = 0u32;
    let mut r_ino = 0u64;
    let mut r_path = [0u8; 4096];
    let mut r_plen = 0usize;

    let opened = iterar_lineas_streaming(maps_p.as_ptr().cast(), |linea| {
        if let Some(reg) = parsear_linea_maps(linea, after_addr, solo_con_ruta) {
            found = true;
            r_start = reg.start;
            r_size = reg.end.saturating_sub(reg.start);
            r_off = reg.offset;
            r_prot = reg.prot;
            r_ino = reg.inode;
            r_plen = escribir_cstr(&mut r_path, &[reg.path]);
            return false;
        }
        true
    });
    if !opened || !found {
        return -D_ESRCH;
    }

    let mut gpath = [0u8; 4200];
    let (vinfo, fsid, glen) = if r_plen > 0 {
        if let Some(res) = vinfo_de_proc_link(&r_path[..r_plen], &r_path[..r_plen], &mut gpath) {
            res
        } else {
            let gl = traducir_ruta_host_a_guest(&r_path[..r_plen], &mut gpath);
            let st = VinfoStat {
                mode: 0o10_0755,
                ino: r_ino,
                ..Default::default()
            };
            (st, [0, 0], gl)
        }
    } else {
        (VinfoStat::default(), [0, 0], 0)
    };

    let mut out = [0u8; SZ_PROC_REGIONWITHPATHINFO];
    put_region_pathinfo(
        &mut out,
        r_start,
        r_size,
        r_off,
        r_prot,
        &vinfo,
        fsid,
        &gpath[..glen],
    );
    if escribir_invitado(buf, &out).is_ok() {
        SZ_PROC_REGIONWITHPATHINFO as c_long
    } else {
        -D_EFAULT
    }
}

/// Despacha los flavors extendidos de `PROC_INFO_CALL_PIDINFO` (`call = 2`).
/// Devuelve `Some(rc)` si el flavor fue manejado, o `None` si corresponde a `main_ffi.rs`.
pub(crate) fn handle_pidinfo_ext(
    pid: c_int,
    flavor: c_int,
    arg: u64,
    buf: u64,
    bufsz: usize,
) -> Option<c_long> {
    match flavor {
        PROC_PIDLISTFDS => Some(handle_listfds(pid, buf, bufsz)),
        PROC_PIDLISTTHREADS => Some(handle_listthreads(pid, buf, bufsz)),
        PROC_PIDVNODEPATHINFO => Some(handle_vnodepathinfo(pid, buf, bufsz)),
        PROC_PIDTHREADPATHINFO => Some(handle_threadpathinfo(pid, arg, buf, bufsz)),
        PROC_PIDLISTFILEPORTS => Some(0),
        PROC_PIDREGIONPATHINFO | PROC_PIDREGIONPATHINFO2 | PROC_PIDREGIONPATHINFO3 => {
            Some(handle_regionpathinfo(pid, flavor, arg, buf, bufsz))
        }
        _ => None,
    }
}

// =========================================================================
// `PROC_INFO_CALL_PIDFDINFO` (`call = 3`)
// =========================================================================

fn buscar_inet_streaming(proc_net_dir: &[u8], ino: u64) -> Option<NetSockEntry> {
    const TABLAS: [(&[u8], bool, bool); 4] = [
        (b"/tcp", false, true),
        (b"/tcp6", true, true),
        (b"/udp", false, false),
        (b"/udp6", true, false),
    ];
    let mut path = [0u8; 160];
    for &(suf, ipv6, es_tcp) in &TABLAS {
        escribir_cstr(&mut path, &[proc_net_dir, suf]);
        let mut encontrado: Option<NetSockEntry> = None;
        let opened = iterar_lineas_streaming(path.as_ptr().cast(), |linea| {
            if let Some(e) = parsear_linea_socket_inet(linea, ino, ipv6, es_tcp) {
                encontrado = Some(e);
                return false;
            }
            true
        });
        if !opened && proc_net_dir != b"/proc/net" {
            // Si el hilo líder del proceso es zombi (p. ej. PID 1 `launchd`), `/proc/<pid>/net`
            // no se abre; recurrimos a `/proc/net` (mismo espacio de nombres de red).
            escribir_cstr(&mut path, &[b"/proc/net", suf]);
            let _ = iterar_lineas_streaming(path.as_ptr().cast(), |linea| {
                if let Some(e) = parsear_linea_socket_inet(linea, ino, ipv6, es_tcp) {
                    encontrado = Some(e);
                    return false;
                }
                true
            });
        }
        if encontrado.is_some() {
            return encontrado;
        }
    }
    None
}

fn buscar_unix_streaming(
    proc_net_dir: &[u8],
    ino: u64,
    out_path: &mut [u8; 4096],
) -> Option<(u64, i32, usize)> {
    let mut path = [0u8; 160];
    escribir_cstr(&mut path, &[proc_net_dir, b"/unix"]);
    let mut found: Option<(u64, i32, usize)> = None;
    let opened = iterar_lineas_streaming(path.as_ptr().cast(), |linea| {
        if let Some(u) = parsear_linea_socket_unix(linea, ino) {
            let plen = escribir_cstr(out_path, &[u.path]);
            found = Some((u.pcb, u.sock_type, plen));
            return false;
        }
        true
    });
    if !opened && proc_net_dir != b"/proc/net" {
        escribir_cstr(&mut path, &[b"/proc/net/unix"]);
        let _ = iterar_lineas_streaming(path.as_ptr().cast(), |linea| {
            if let Some(u) = parsear_linea_socket_unix(linea, ino) {
                let plen = escribir_cstr(out_path, &[u.path]);
                found = Some((u.pcb, u.sock_type, plen));
                return false;
            }
            true
        });
    }
    found
}

fn extraer_nombre_shm(target: FdTarget<'_>, out: &mut [u8; 1024]) -> usize {
    match target {
        FdTarget::Memfd(name) => escribir_cstr(out, &[name]),
        FdTarget::Path { path, .. } => {
            if let Some(rest) = path.strip_prefix(b"/dev/shm/tahoe.") {
                if let Some(dot) = rest.iter().position(|&b| b == b'.') {
                    return escribir_cstr(out, &[&rest[dot + 1..]]);
                }
                return escribir_cstr(out, &[rest]);
            }
            escribir_cstr(out, &[path])
        }
        _ => escribir_cstr(out, &[b""]),
    }
}

/// Resuelve `PROC_INFO_CALL_PIDFDINFO` (`call = 3`) para todos los flavors usados por `lsof`.
pub(crate) fn handle_pidfdinfo(
    pid: c_int,
    flavor: c_int,
    fd_arg: u64,
    buf: u64,
    bufsz: usize,
) -> c_long {
    let fd = fd_arg as c_int;
    if fd < 0 || fd >= FD_INTERNAL_BASE {
        return -D_EBADF;
    }
    let mut dir = [0u8; 128];
    let Some(dlen) = obtener_proc_dir(pid, &mut dir) else {
        return -D_ESRCH;
    };
    let mut fnb = [0u8; 20];
    let fd_s = fmt_i32(fd, &mut fnb);

    let mut fd_link = [0u8; 192];
    let llen = escribir_cstr(&mut fd_link, &[&dir[..dlen], b"/fd/", fd_s]);
    let mut tgt_buf = [0u8; 4096];
    let Some(tlen) = leer_fd_target(&fd_link[..llen], &mut tgt_buf) else {
        return -D_ENOENT;
    };
    let target = clasificar_fd_target(&tgt_buf[..tlen]);

    let mut fdinfo_p = [0u8; 192];
    escribir_cstr(&mut fdinfo_p, &[&dir[..dlen], b"/fdinfo/", fd_s]);
    let mut fi_raw = [0u8; 4096];
    let fdinfo = leer_todo_acotado(fdinfo_p.as_ptr().cast(), &mut fi_raw)
        .map(|n| parsear_fdinfo(&fi_raw[..n]))
        .unwrap_or_default();
    let (openflags, status) = linux_fdinfo_flags_a_xnu(fdinfo.flags_linux);

    match flavor {
        PROC_PIDFDVNODEINFO | PROC_PIDFDVNODEPATHINFO => {
            let want = if flavor == PROC_PIDFDVNODEINFO {
                SZ_VNODE_FDINFO
            } else {
                SZ_VNODE_FDINFOWITHPATH
            };
            if bufsz < want {
                return -D_EINVAL;
            }
            let host_target = match target {
                FdTarget::Path { path, .. } => path,
                _ => b"".as_slice(),
            };
            let mut gpath = [0u8; 4200];
            let Some((vinfo, fsid, glen)) = vinfo_de_proc_link(&fd_link[..llen], host_target, &mut gpath) else {
                return -D_ENOENT;
            };
            let fi = FileInfo {
                openflags,
                status,
                offset: fdinfo.pos,
                ftype: PROX_FDTYPE_VNODE as i32,
                guardflags: 0,
            };
            if flavor == PROC_PIDFDVNODEINFO {
                let mut out = [0u8; SZ_VNODE_FDINFO];
                put_vnode_fdinfo(&mut out, &fi, &vinfo, fsid);
                if escribir_invitado(buf, &out).is_ok() { want as c_long } else { -D_EFAULT }
            } else {
                let mut out = [0u8; SZ_VNODE_FDINFOWITHPATH];
                put_vnode_fdinfowithpath(&mut out, &fi, &vinfo, fsid, &gpath[..glen]);
                if escribir_invitado(buf, &out).is_ok() { want as c_long } else { -D_EFAULT }
            }
        }
        PROC_PIDFDPIPEINFO => {
            if bufsz < SZ_PIPE_FDINFO {
                return -D_EINVAL;
            }
            let mut gtmp = [0u8; 64];
            let st = vinfo_de_proc_link(&fd_link[..llen], b"", &mut gtmp)
                .map(|(v, _, _)| v)
                .unwrap_or_default();
            let pipe_ino = match target {
                FdTarget::Pipe(i) => i,
                _ => if st.ino != 0 { st.ino } else { fdinfo.ino },
            };
            let handle = if pipe_ino != 0 {
                0xffff_0000_0000_0000u64 | pipe_ino
            } else {
                0
            };
            let fi = FileInfo {
                openflags,
                status,
                offset: fdinfo.pos,
                ftype: PROX_FDTYPE_PIPE as i32,
                guardflags: 0,
            };
            let mut out = [0u8; SZ_PIPE_FDINFO];
            put_pipe_fdinfo(&mut out, &fi, &st, handle, 0, 16384, 0);
            if escribir_invitado(buf, &out).is_ok() {
                SZ_PIPE_FDINFO as c_long
            } else {
                -D_EFAULT
            }
        }
        PROC_PIDFDKQUEUEINFO => {
            if bufsz < SZ_KQUEUE_FDINFO {
                return -D_EINVAL;
            }
            let mut gtmp = [0u8; 64];
            let st = vinfo_de_proc_link(&fd_link[..llen], b"", &mut gtmp)
                .map(|(v, _, _)| v)
                .unwrap_or_default();
            let fi = FileInfo {
                openflags,
                status,
                offset: fdinfo.pos,
                ftype: PROX_FDTYPE_KQUEUE as i32,
                guardflags: 0,
            };
            let mut out = [0u8; SZ_KQUEUE_FDINFO];
            put_kqueue_fdinfo(&mut out, &fi, &st, fdinfo.epoll_tfds as i64, 0);
            if escribir_invitado(buf, &out).is_ok() {
                SZ_KQUEUE_FDINFO as c_long
            } else {
                -D_EFAULT
            }
        }
        PROC_PIDFDPSHMINFO => {
            if bufsz < SZ_PSHM_FDINFO {
                return -D_EINVAL;
            }
            let mut gtmp = [0u8; 64];
            let st = vinfo_de_proc_link(&fd_link[..llen], b"", &mut gtmp)
                .map(|(v, _, _)| v)
                .unwrap_or_default();
            let mut name = [0u8; 1024];
            let nlen = extraer_nombre_shm(target, &mut name);
            let fi = FileInfo {
                openflags,
                status,
                offset: fdinfo.pos,
                ftype: PROX_FDTYPE_PSHM as i32,
                guardflags: 0,
            };
            let mut out = [0u8; SZ_PSHM_FDINFO];
            put_pshm_fdinfo(&mut out, &fi, &st, st.ino, &name[..nlen]);
            if escribir_invitado(buf, &out).is_ok() {
                SZ_PSHM_FDINFO as c_long
            } else {
                -D_EFAULT
            }
        }
        PROC_PIDFDPSEMINFO => {
            if bufsz < SZ_PSEM_FDINFO {
                return -D_EINVAL;
            }
            let mut gtmp = [0u8; 64];
            let st = vinfo_de_proc_link(&fd_link[..llen], b"", &mut gtmp)
                .map(|(v, _, _)| v)
                .unwrap_or_default();
            let mut name = [0u8; 1024];
            let nlen = extraer_nombre_shm(target, &mut name);
            let fi = FileInfo {
                openflags,
                status,
                offset: fdinfo.pos,
                ftype: PROX_FDTYPE_PSEM as i32,
                guardflags: 0,
            };
            let mut out = [0u8; SZ_PSEM_FDINFO];
            put_psem_fdinfo(&mut out, &fi, &st, &name[..nlen]);
            if escribir_invitado(buf, &out).is_ok() {
                SZ_PSEM_FDINFO as c_long
            } else {
                -D_EFAULT
            }
        }
        PROC_PIDFDSOCKETINFO => {
            if bufsz < SZ_SOCKET_FDINFO {
                return -D_EINVAL;
            }
            let mut gtmp = [0u8; 64];
            let st = vinfo_de_proc_link(&fd_link[..llen], b"", &mut gtmp)
                .map(|(v, _, _)| v)
                .unwrap_or_default();
            let sock_ino = match target {
                FdTarget::Socket(i) => i,
                _ => if st.ino != 0 { st.ino } else { fdinfo.ino },
            };
            let host_pid = proc_host_pid(pid);
            let mut pnb = [0u8; 20];
            let mut net_dir = [0u8; 128];
            let ndlen = if host_pid > 0 {
                escribir_cstr(&mut net_dir, &[b"/proc/", fmt_i32(host_pid, &mut pnb), b"/net"])
            } else {
                escribir_cstr(&mut net_dir, &[b"/proc/net"])
            };
            let fallback_id = if sock_ino != 0 {
                0xffff_0000_0000_0000u64 | sock_ino
            } else {
                0
            };

            let sd = if let Some(inet) = buscar_inet_streaming(&net_dir[..ndlen], sock_ino) {
                SocketDatos {
                    so_addr: fallback_id,
                    pcb_addr: fallback_id,
                    sock_type: if inet.es_tcp { SOCK_STREAM_DARWIN } else { SOCK_DGRAM_DARWIN },
                    protocol: if inet.es_tcp { IPPROTO_TCP_DARWIN } else { IPPROTO_UDP_DARWIN },
                    family: if inet.ipv6 { AF_INET6_DARWIN } else { AF_INET_DARWIN },
                    proto: SocketProto::Inet {
                        ipv6: inet.ipv6,
                        es_tcp: inet.es_tcp,
                        laddr: inet.laddr,
                        lport: inet.lport,
                        faddr: inet.faddr,
                        fport: inet.fport,
                        tcp_state_xnu: inet.tcp_state_xnu,
                        rcv_cc: inet.rx_queue,
                        snd_cc: inet.tx_queue,
                    },
                }
            } else {
                let mut upath_raw = [0u8; 4096];
                if let Some((pcb, stype, ulen)) =
                    buscar_unix_streaming(&net_dir[..ndlen], sock_ino, &mut upath_raw)
                {
                    let mut sun_path = [0u8; 104];
                    let sun_len = if ulen > 0 {
                        let raw = &upath_raw[..ulen];
                        if raw.first() == Some(&b'@') {
                            let n = raw.len().min(103);
                            sun_path[..n].copy_from_slice(&raw[..n]);
                            n
                        } else {
                            let mut gp = [0u8; 4200];
                            let gl = traducir_ruta_host_a_guest(raw, &mut gp);
                            let n = gl.min(103);
                            sun_path[..n].copy_from_slice(&gp[..n]);
                            n
                        }
                    } else {
                        0
                    };
                    let id = if pcb != 0 { pcb } else { fallback_id };
                    SocketDatos {
                        so_addr: id,
                        pcb_addr: id,
                        sock_type: stype,
                        protocol: 0,
                        family: AF_UNIX_DARWIN,
                        proto: SocketProto::Unix {
                            conn_pcb: 0,
                            path: sun_path,
                            path_len: sun_len,
                        },
                    }
                } else {
                    SocketDatos {
                        so_addr: fallback_id,
                        pcb_addr: fallback_id,
                        sock_type: SOCK_STREAM_DARWIN,
                        protocol: 0,
                        family: AF_UNIX_DARWIN,
                        proto: SocketProto::Generic,
                    }
                }
            };

            let fi = FileInfo {
                openflags,
                status,
                offset: fdinfo.pos,
                ftype: PROX_FDTYPE_SOCKET as i32,
                guardflags: 0,
            };
            let mut out = [0u8; SZ_SOCKET_FDINFO];
            put_socket_fdinfo(&mut out, &fi, &st, &sd);
            if escribir_invitado(buf, &out).is_ok() {
                SZ_SOCKET_FDINFO as c_long
            } else {
                -D_EFAULT
            }
        }
        PROC_PIDFDCHANNELINFO => {
            if bufsz < SZ_CHANNEL_FDINFO {
                return -D_EINVAL;
            }
            let fi = FileInfo {
                openflags,
                status,
                offset: fdinfo.pos,
                ftype: 10,
                guardflags: 0,
            };
            let mut out = [0u8; SZ_CHANNEL_FDINFO];
            let mut pfi = [0u8; 24];
            put_proc_fileinfo(&mut pfi, &fi);
            out[0..24].copy_from_slice(&pfi);
            if escribir_invitado(buf, &out).is_ok() {
                SZ_CHANNEL_FDINFO as c_long
            } else {
                -D_EFAULT
            }
        }
        _ => -D_EINVAL,
    }
}
