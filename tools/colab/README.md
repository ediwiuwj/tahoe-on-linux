# Validación en Colab

Arnés, sondas y evidencia de las validaciones que se ejecutaron en Google Colab
durante la migración a Rust. Se conserva aquí para que el procedimiento y los
resultados no dependan de una sesión local ni de un historial de chat.

Procede de la sesión "Migrate C Code To Rust" (26 de noviembre de 2026). Los
logs son la salida literal de `colab exec`; no se reescribieron.

## Contenido

| Ruta | Qué es |
|---|---|
| `validar_colab.sh` | Empaqueta la revisión local, la sube a Colab, compila, prueba y valida. |
| `sondas/*.sh` | Comandos por lote que se ejecutan dentro de Recovery (ABI, equivalencia C/Rust y servicios). |
| `logs/*.out` | Salida completa de cada lote: compilación, `cargo test`, sonda y suite de shell. |
| `borradores/iokit.rs` | Borrador no integrado de lógica pura para IOKit y `emu_mach.c`. |
| `diagnostico/*.py` | Comprobaciones del entorno de Colab (arquitectura, RAM, Recovery, toolchain). |

## Requisitos

- `colab` CLI configurada y una sesión con runtime CPU x86_64 y RAM ampliada
  (`colab new --high-mem`).
- Recovery oficial y, cuando se pruebe el sistema completo, macOS 26 extraídos
  en la VM, más las cabeceras de XNU.
- Toolchain de Rust (`cargo`) en la VM.

El arnés no descarga Recovery ni instala herramientas: reutiliza lo que ya esté
en `/content`. Ajustá las rutas con las variables de entorno.

**Extraé siempre macOS 26 (y Recovery) directo en el overlay nativo de `/content`.**
No lo descomprimas dentro de una imagen ext4 montada con `fuse2fs`: ese montaje
falsea tiempos, `st_dev` y el arranque en frío (`diskarbitrationd` / `diskutil`).
Prepará el volumen Data con `tools/datos_macos.py` y `tools/volsize.sh` sobre ese
árbol nativo. No corras dos compilaciones ni dos pruebas a la vez en el mismo
kernel de Colab ni sobre el mismo `/content/work`.

## Uso

```bash
# Lote con una sonda del repositorio
tools/colab/validar_colab.sh fs tools/colab/sondas/fs.sh

# Lote sin sonda (solo compilación, pruebas de nucleo y suite de shell)
tools/colab/validar_colab.sh base

# Rutas y sesión distintas
COLAB_SESSION=mi-sesion \
COLAB_ROOT=/content/recovery \
COLAB_XNU=/content/xnu \
tools/colab/validar_colab.sh proc tools/colab/sondas/proc.sh
```

Variables: `REPO`, `SCRATCH`, `COLAB_SESSION`, `COLAB_WORK`, `COLAB_ROOT`,
`COLAB_XNU`. Por defecto el paquete y la salida quedan en `.colab/` (ignorado
por Git).

El script hace, en este orden:

1. `tar` de `tahoe-run`, `tools/macos`, `test/sud`, `test/run_add_arrays` y
   `tools/probar-shell.py`, sin `.git`, `target`, binarios ni cabeceras de Apple.
   Imprime commit, cantidad de cambios locales y SHA-256 del paquete.
2. `colab upload` y `colab exec` con reintento ante cortes de websocket.
3. En la VM: `tahoe-run/build.sh`, `cargo test --lib`, la sonda opcional dentro
   de Recovery y la suite de 24 casos de `tools/probar-shell.py`.
4. Guarda la salida en `.colab/colab_exec_<lote>.out`.

## Sondas y resultados registrados

| Sonda | Qué comprueba | Pruebas de nucleo | Shell |
|---|---|---|---|
| `sysctl.sh` | ABI de `sysctl`, OID desconocido y valores en Recovery. | 131 | 23/24 |
| `kqueue.sh` | `kqueue`, pipes, usuario, temporizador, proceso, señal y workloop. | 134 | 23/24 |
| `tools_tests.sh` | Sondas `tools/macos/*.rs` y `test/run_add_arrays`. | 134 + 1 | 23/24 |
| `fs.sh` | ABI de archivos, `xattr`, tipos y `vfstype`. | 137 | 23/24 |
| `port.sh` | Puertos y semáforos Mach, `spawn` con fd alto y sin truncar. | 142 | 23/24 |
| `proc.sh` | `proc`, hilos, señales, `posix_spawn`, `rlimit`, `rusage`, `ptrace` y `umask`. | 145 | 23/24 |
| `mach_iokit.sh` | ABI Mach/IOKit, `ioreg` real, `machprobe`, `spawnprobe` y 29 comprobaciones MIG/IOKit. | 148 | 23/24 |
| `runtime_rust.sh` | Binario 100 % Rust (`EXEC` estático), ABI Linux, 5 sondas `tools/macos/`, 25 comprobaciones del núcleo, `sw_vers`, `ps`, `ioreg`, `test/sud` y `test/run_add_arrays` (`llvmpipe`). | 154 + 1 | 23/24 |
| `senales_trabajos.sh` | Señales atrapables generales, entrega en bucle CPU sin syscalls, `EINTR`/`SA_RESTART`, `SIGCHLD`/`SIGPIPE`, `SA_ONSTACK`/`SA_RESETHAND`, `sigsuspend`/`pselect`, `setsid`, `probar-senales-externas.py` y los 4 modos de `probar-shell-pty.py`. | 156 | 23/24 + 4/4 PTY |
| `revalidacion_rust_colab.sh` | Revalidación integral 100 % Rust en Colab: 5 sondas `tools/macos/`, `probar-senales-externas.py`, `probar-sigint-info.py`, `probar-shell-pty.py` (4 modos), **`launchd` PID 1 real (169 servicios, 62 activos, 0 caídas) + `tools/shell_survey.sh` (`61/62 disponibles`, `17 NO DISP`, `0 ERR`, `0 colgadas`) + `SEC3_SISTEMA_LAUNCHD_OK` (`diskutil apfs list`, `System.keychain`, `log show`) + `shm_fugas.py --verificar-limpio` (0 huérfanos)**, `test/sud` y `test/run_add_arrays` (`llvmpipe`). | 158 + 1 | 23/24 + 4/4 PTY + `launchd` 61/62 |
| `baterias_diag.sh` | Batería integral `tools/diag/bateria.sh` (`discos.sh`, `llaveros.sh` con `System unlock is working`, `shell_survey.sh`, `probar-shell.py`, `probar-shell-pty.py`, `probar-senales-externas.py`, `memoria.sh WindowServer` con `0.0 MB` de crecimiento anónimo, `shm_fugas.py --verificar-limpio`) + perfil de arranque `tools/diag/arranque.sh`. | 158 | 23/24 + 4/4 PTY + `launchd` 61/62 |

`trap_cruzado` falla con código 139 en todos los lotes; ya fallaba antes de la
migración. El 23/24 es el resultado esperado, no una regresión.

Los SHA-256 del binario validado están en la cabecera de cada log. El lote
`proc` corresponde a `8906b85`; el commit posterior `3c40c42` solo actualiza
comentarios, por lo que no cambia el comportamiento validado.

## Límites conocidos

- Con la traducción de PID/TID en `/proc` sin `--mount-proc` y el respaldo `unshare --pid --fork --mount` en `tools/macos-shell.sh`, **`launchd` PID 1 y `tools/shell_survey.sh` sí corren y validan servicios en Colab** sobre Recovery (`61/62 disponibles OK`, `17 NO DISP`, `0 ERR`, `0 colgadas`).
- Siguen fuera de alcance en Colab el **macOS completo** (instalador completo), el **escritorio gráfico** (`WindowServer` + `loginwindow`), la **GPU Intel real** (solo se valida cómputo Vulkan por software con `llvmpipe`) y pruebas de carga prolongada de varias horas.
- Las sondas de equivalencia (`dsmos.sh`, `cred.sh`, `fileport.sh`,
  `sem_psynch.sh`, `cs.sh`, `fs2.sh`, `net.sh`) comparan contra el C original.
  Son material de archivo: para repetirlas hace falta la revisión donde ese
  archivo C todavía existía.

## Borrador de IOKit

`borradores/iokit.rs` fue el borrador inicial de lógica pura (`#![forbid(unsafe_code)]`)
que posteriormente se integró en `tahoe-run/nucleo/src/iokit.rs` al retirar
`emu_mach.c` y `emu_iokit.inc`; se conserva aquí solo como registro histórico.
