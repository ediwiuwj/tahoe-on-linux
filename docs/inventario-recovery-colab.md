# Inventario de la shell de Recovery en Colab

- Recovery oficial x86_64: macOS 26.6.2 (25G83), descargada y verificada con `macrecovery.py`.
- Colab CPU con RAM ampliada (51 GiB). Emulador compilado desde `f83ce2d` más los cambios locales que migran `darwin_errno` y `darwin_open_flags` a Rust. SHA-256 del binario: `4408fba5da1167e1ee910e5f88dc7468580d9345934829c691d97a163e473e0c`.
- `tools/shell_survey.sh` no pudo completar el arranque con `launchd`: Colab denegó `--mount-proc`. Sin esa opción, y conservando el espacio de nombres PID, `launchd` arrancó pero terminó tras `mount_tmpfs: Unsuccessful mount: Operation not permitted` al preparar `/System/Volumes/Data`.
- Segunda medición: mismas 79 órdenes, ejecutadas individualmente sin `launchd`, con un límite de seis segundos. El resultado no sustituye el inventario con servicios. La prueba se hizo sobre la imagen extraída, sin preparar Data desde la plantilla de Apple.

## Resultados

**39 OK, 36 con error, 4 omitidas, 0 plazos agotados.** `OK` solo significa código de salida cero.

- **16 no encontradas:** `top`, `du`, `file`, `vm_stat`, `memory_pressure`, `system_profiler`, `networksetup`, `dscacheutil`, `gzip`, `zip`, `python3`, `ruby`, `open`, `osascript`, `say` y `startosinstall`. También se comprobó que `softwareupdate` no está en el `PATH` estándar de la imagen, aunque no se ejecutó.
- **Dependencia faltante:** `uptime` sí existe, pero `dyld` no pudo cargar `/usr/lib/libsbuf.dylib`. No se ha determinado si la biblioteca tampoco existe en una Recovery nativa equivalente.
- **Pruebas con opciones no admitidas:** `sed --version` y `xargs --version`. Hay que probar operaciones reales con su sintaxis BSD.
- **Servicios o estado de usuario:** fallaron `launchctl list`, `launchctl print system`, las dos órdenes `diskutil`, `log show`, `dscl`, `security list-keychains`, `caffeinate` y `ssh -V`. `defaults read -g` indicó que el dominio global no existía. Estos resultados no se deben atribuir a un fallo del emulador sin repetirlos con los servicios y el volumen Data disponibles.
- **Rutas y volúmenes:** fallaron `tar`, `sort`, `touch`/`rm`, `mkdir`/`rm`, `ln`/`rm` y `xattr` al usar `/tmp` o `/etc/hosts`. `bless --info` indicó que no había volumen Preboot para ese contenedor.
- **Omitidas:** `chmod` y `chown` sobre `/etc/hosts`, `shutdown` y `softwareupdate -l`. No se ejecutaron acciones administrativas en el inventario sin servicios.

## Verificación con Data preparado

Se confirmó que Data estaba vacío y que `/private`, `/etc`, `/tmp` y `/var` apuntaban a rutas que aún no existían. Tras copiar la plantilla original `System/Library/Templates/Data` en el Data de la extracción de Colab, esas rutas quedaron disponibles. Con el mismo binario y sin `launchd`:

- Pasaron `tar` (crear y listar), `sort`, `touch`/`rm`, `mkdir`/`rm`, `ln -s`, `xattr` (escribir y leer), `chmod` (verificar permisos) y `chown` (verificar UID). No se modificó `/etc/hosts`.
- Pasaron `sed` y `xargs` con operaciones reales y sintaxis BSD, y `ssh -V` ahora encontró al usuario.
- Se buscaron las 16 herramientas no encontradas, más `softwareupdate`, en los directorios estándar de binarios y de aplicaciones de la imagen: ninguna apareció.
- `uptime` siguió fallando (134): no se encontró `libsbuf.dylib` suelta ni su ruta en la caché `dyld` x86_64 descargada. Esto describe la imagen probada, no todas las instalaciones de Recovery.
- `bless --info` siguió informando que el contenedor no tiene Preboot (código 5).

## Validación del extractor automático

En el runtime de Colab con RAM ampliada, `tools/extraer-hfs-tar.py --preparar-recovery` procesó el tar oficial de Recovery 26.6.2 en un directorio nuevo. Terminó correctamente y se comprobó desde Linux que `tmp` era un directorio y `etc/hosts` un archivo. El primer intento de comprobar Bash sobre esa nueva extracción perdió la conexión con Colab CLI. El reintento terminó correctamente: la shell sin `launchd` ejecutó `sw_vers` e `id` y comprobó la escritura, lectura y eliminación de un archivo temporal en `/tmp`.

## Revalidación completa 100 % Rust con `launchd` real en Colab (27 de noviembre de 2026)

Se identificó por qué fallaba el arranque previo con `launchd` en Colab:

1. En la VM de Colab (`uid=0`, `CapEff=00000000a82c25fb`, con `CAP_SYS_ADMIN`), **`unshare --pid --fork --mount` y `mount -t tmpfs` sí están permitidos**; únicamente falla `--mount-proc` (`Permission denied`) por las rutas enmascaradas de Docker sobre `/proc`.
2. Sin `--mount-proc`, `/proc` seguía exponiendo los PID/TID del espacio de nombres exterior mientras `getpid()`/`gettid()` devolvían los internos (`1`, `2`, …), haciendo que `candado::zombi`, `port_ffi::proc_start`, `cs_ffi::proc_dir`, `sysctl_ffi`, `mach_ffi` y `main_ffi` abrieran `/proc/<pid_interno>` inexistente y recolectaran procesos vivos.
3. Se añadió traducción transparente de PID/TID cuando `readlink("/proc/self") != getpid()` (`tahoe-run/nucleo/src/cs.rs`, `cs_ffi.rs`, `port_ffi.rs` con mapa atómico sin candados en `Shm`, `candado.rs`, `sysctl_ffi.rs`, `mach_ffi.rs`, `main_ffi.rs`, sin cambio ni coste en Linux normal con `--mount-proc`) y respaldo automático `unshare --pid --fork --mount` / `nsenter --mount --pid` en `tools/macos-shell.sh`.

Con el binario 100 % Rust (`SHA-256: 020a9f1abd285af599f4ff7f587f6f4cb920d65cfd6dc446f62645046360b400`, 0 avisos de compilación, log completo en `tools/colab/logs/revalidacion_rust_colab.out`):

- **`cargo test --lib` (`nucleo`):** **157/157 aprobadas**.
- **Sondas Mach-O (`tools/macos/bin/`):** **5/5 aprobadas** (`machprobe`, `signalprobe`, `signaljumpprobe`, `spawnprobe`, `decmpfs`).
- **Señales externas y PTY:** `probar-senales-externas.py` **3/3**, `probar-sigint-info.py` **APROBADO**, `probar-shell-pty.py` **4/4 modos aprobados**, `probar-shell.py` **23/24** (solo `trap_cruzado(139)` — bug upstream demostrado en Apple Bash 3.2.57).
- **Pruebas del anfitrión Rust:** `test/sud` (`intercepciones: 2`) y `test/run_add_arrays` (`1/1` unitaria + Vulkan `llvmpipe` `64/64 correctos`).
- **`tools/shell_survey.sh` completo (79 órdenes) con `launchd` PID 1 real y `mount_tmpfs` en `/System/Volumes/Data` y `/Volumes` (`DEPURAR=1`, `PLAZO=6`, `LISTO=90`):**
  - **57 OK, 0 colgadas, 21 con error, 1 señal (`SIGABRT` en `uptime`).**
  - **Servicios validados en OK:** `launchctl list`, `launchctl print system`, `defaults read -g`, `defaults write com.tahoe.survey k v`, `diskutil list`, `diskutil info /`, `hdiutil info`, `log show --last 1m`, `dscl . -list /Users`, `security list-keychains`, `scutil --get ComputerName`, `caffeinate -t 1`, `codesign -dv /bin/ls`, `spctl --status`, `ioreg -l -w0 -d2`, `pmset -g`, `nvram -p`, `csrutil status`, `installer -help`, `resetpassword -h`.
  - **Desglose de las 22 no-OK (0 atribuibles al emulador):**
    - **17 no instaladas en Recovery (`ERR 127`):** `top`, `du`, `file`, `vm_stat`, `memory_pressure`, `system_profiler`, `networksetup`, `dscacheutil`, `gzip`, `zip`, `python3`, `ruby`, `open`, `osascript`, `say`, `softwareupdate`, `startosinstall`.
    - **3 banderas GNU/Linux incompatibles con BSD (`ERR 1`):** `sed --version`, `xargs --version`, `shutdown -h +60 && shutdown -c`.
    - **1 biblioteca faltante en la imagen oficial de Recovery (`SEÑAL 6`):** `uptime` (`dyld: Library not loaded: /usr/lib/libsbuf.dylib`).
    - **1 volumen ausente en Recovery (`ERR 5`):** `bless --info` (sin volumen Preboot APFS).

## Pendiente

Ajustar `tools/shell_survey.sh` para separar las 17 utilidades ausentes en Recovery como «no disponibles» y usar sintaxis BSD real en `sed`, `xargs` y `shutdown` (Sección 4 del plan), y revalidar el instalador completo + escritorio cuando se disponga de un entorno con macOS completo y GPU.
