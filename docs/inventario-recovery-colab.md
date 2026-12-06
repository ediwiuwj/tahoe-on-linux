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

Con el binario 100 % Rust (`SHA-256: 69f9cdf613aea5721828bdea31278e21c0fc5bb11c3d635f89b46f7cd9a7eef2`, 0 avisos de compilación, log completo en `tools/colab/logs/revalidacion_rust_colab.out`) tras completar:
- ajuste de `tools/shell_survey.sh` (clasificación dinámica `NO DISP`, operaciones BSD reales en `sed`, `xargs`, `shutdown -k now` y `bless --getBoot`, y resumen final),
- auditoría BSM en `cred.rs`/`cred_ffi.rs` (`getaudit_addr` con `AU_IPv4` y `audit(350)`),
- syscalls y `sysctl` faltantes detectadas en el arranque de `launchd`: `chmod_extended(282)`, `fchmod_extended(283)`, `sync(36)`, `kdebug_trace(180)`, `sys_coalition_policy_set(556)` y `sysctl hw.product`,
- limpieza integral de `/dev/shm` (`ports_cleanup()` + `TAHOE_PORTS_CREATOR_PID` tras `execve`, `stop_launchd()` en `tools/macos-shell.sh`, y nueva herramienta `tools/diag/shm_fugas.py`):

- **`cargo test --lib` (`nucleo`):** **158/158 aprobadas**.
- **Memoria y `/dev/shm`:** RSS estable durante carga bajo `launchd` y **`tools/diag/shm_fugas.py --verificar-limpio`: 0 archivos activos, 0 huérfanos (0,0 MB)** tras detener `launchd`.
- **Sondas Mach-O (`tools/macos/bin/`):** **5/5 aprobadas** (`machprobe`, `signalprobe`, `signaljumpprobe`, `spawnprobe`, `decmpfs`).
- **Señales externas y PTY:** `probar-senales-externas.py` **3/3**, `probar-sigint-info.py` **APROBADO**, `probar-shell-pty.py` **4/4 modos aprobados**, `probar-shell.py` **23/24** (solo `trap_cruzado(139)` — bug upstream demostrado en Apple Bash 3.2.57).
- **Pruebas del anfitrión Rust:** `test/sud` (`intercepciones: 2`) y `test/run_add_arrays` (`1/1` unitaria + Vulkan `llvmpipe` `64/64 correctos`).
- **`tools/shell_survey.sh` completo (79 órdenes) con `launchd` PID 1 real y `mount_tmpfs` en `/System/Volumes/Data` y `/Volumes` (`DEPURAR=1`, `PLAZO=10`, `LISTO=90`):**
  - **61 OK de 62 disponibles (`0 ERR`, `0 colgadas`), 17 `NO DISP`, 1 `SEÑAL 6` (`uptime`).**
- **Comandos avanzados y salud de servicios (`SEC3_SISTEMA_LAUNCHD_OK`):**
  - **`launchctl list`:** **169 servicios registrados, 62 en ejecución y 0 caídas** (`apsd` dejó de caer con `139`; solo `com.apple.cmio.registerassistantservice` sale con `78`/`EX_CONFIG` al no haber cámara).
  - **`diskutil apfs list`:** `rc=0` con contenedor `disk1`, capacidades reales (`242.5 GB` techo / `4.8 GB` en uso) y volumen `disk1s1`.
  - **Llaveros (`security`):** llavero de usuario (`create-keychain`, `unlock-keychain`, `add-generic-password`, `find-generic-password`) y **llavero del sistema** (`/Library/Keychains/System.keychain` + `/var/db/SystemKey`: `unlock-keychain -u`, `add-generic-password` y `find-generic-password`) todos en **`rc=0`**.
  - **`log show --last 1m`:** `rc=0` en `real 1.28 s`.
  - **17 `NO DISP` (no instaladas en Recovery):** `top`, `du`, `file`, `vm_stat`, `memory_pressure`, `system_profiler`, `networksetup`, `dscacheutil`, `gzip`, `zip`, `python3`, `ruby`, `open`, `osascript`, `say`, `softwareupdate`, `startosinstall`.
  - **Única no-OK entre las 62 instaladas:** `uptime` (`SEÑAL 6`: `dyld: Library not loaded: /usr/lib/libsbuf.dylib`, ausente en la imagen oficial de Recovery).

## Validación de JavaScriptCore y JXA (28 de noviembre de 2026)

El fallo original en `7d404b9` era una trampa deliberada (`UD2`) de JavaScriptCore: el desensamblado muestra que la rama que toma un error de `task_info(TASK_DYLD_INFO)` conduce a la instrucción que disparó `SIGILL`. El commit `e01945e` implementa esa consulta y añade el soporte de puertos de excepción y suspensión/consulta de hilos necesario para JavaScriptCore.

El [registro de Colab](../tools/colab/logs/validacion_javascriptcore.out) muestra:

- **Núcleo:** 164 pruebas aprobadas.
- **macOS completo 26.7.3 (`25G342`):** `jsc` ejecutó JavaScript y WebAssembly; JXA devolvió `42`, importó Foundation y leyó `/Volumes/Linux`, con salida `0`. `bateria.sh` terminó sin fallos.
- **Recovery 26.6.2 (`25G83`):** `bateria.sh` terminó con código `1`. `discos.sh` pasó, pero `diskutil_completo.sh` agotó el plazo en `diskutil list` y no obtuvo el resultado esperado de `diskutil info /Volumes/Linux`. La repetición aislada de `diskutil_completo.sh` registró los mismos fallos. No corresponde dar toda la batería por aprobada.
- **Limpieza final:** 0 archivos activos y 0 huérfanos de Tahoe en `/dev/shm`.

### Comparación A/B en Recovery 26.6.2 (`25G83`)

Se preparó una nueva extracción verificada en Colab CPU x86_64 con RAM ampliada. Se compilaron `7d404b9` y `e01945e` con Rust 1.100.1 y la misma revisión de las tablas de XNU. Pasaron **161/161** y **164/164** pruebas del núcleo, respectivamente. No se incluyeron los cambios locales sin commit en ninguno de los binarios.

Se ejecutó el mismo `diskutil_completo.sh` con ambos binarios: espera de arranque de 18 s, plazo de 45 s por consulta y `/Volumes/Linux` en modo de solo lectura. Para medir `/dev/shm` se omitió el borrado de `clean.sh` en la copia de la sonda, sin alterar las comprobaciones de discos.

| Orden | Primer arranque | Segundo arranque |
|---|---|---|
| A → B | `7d404b9`: pasó | `e01945e`: plazo agotado en `diskutil list` y punto de montaje ausente en `diskutil info /Volumes/Linux` |
| B → A | `e01945e`: pasó | `7d404b9`: mismos fallos |

Los cuatro arranques terminaron con **0 procesos de Tahoe y 0 huérfanos en `/dev/shm`**. En las pasadas fallidas, `mount` y `df` seguían mostrando `/Volumes/Linux`. La prueba reproduce el fallo también **antes** de JXA: en estas dos secuencias coincidió con el segundo arranque, no con un commit específico. Eso no prueba cuál es la causa ni descarta un efecto más sutil del cambio. Esta imagen de Recovery tampoco incluye `/usr/bin/osascript`, por lo que no se puede probar JXA directamente allí.

### Batería completa del candidato

En la nueva extracción, `bateria.sh` con `e01945e` pasó las pruebas de discos, las 9 de IOKit, las 3 de señales externas y los 4 modos PTY. La suite de Bash obtuvo 23/24 (el fallo conocido `trap_cruzado`, código 139), la memoria anónima de WindowServer se mantuvo en 24,6 MB y no quedaron archivos huérfanos de Tahoe en `/dev/shm`.

La batería terminó con **código 1**. Los dos bloques fallidos fueron `llaveros.sh` (plazo agotado después de añadir la contraseña al llavero de prueba) y el inventario (`defaults read -g` devolvió 1). El inventario también registró el fallo conocido de `uptime` por la ausencia de `libsbuf.dylib`. Ya se observaron el agotamiento de plazo de llaveros y el error de preferencias en una [validación anterior a JXA](../tools/colab/logs/validacion_diskutil_iokit_linux.out); no se ha identificado la causa del bloqueo de llaveros.

La misma batería con `7d404b9` también terminó con código 1: `diskutil list` se quedó colgado en `discos.sh`, aunque el siguiente arranque con `diskutil_completo.sh` sí pasó. Llaveros e inventario pasaron según los criterios de la batería en esa pasada. Los dos binarios mantuvieron 23/24 en Bash, 3/3 en señales externas, 4/4 en PTY y cero huérfanos en `/dev/shm`.

Al repetir `llaveros.sh` por separado en Recovery, primero con `e01945e` y después con `7d404b9`, ambos devolvieron `0`: se verificó la lectura de las contraseñas de prueba y el desbloqueo del llavero del sistema. Al finalizar no quedaron procesos de Tahoe ni huérfanos en `/dev/shm`. El bloqueo de la batería no se reprodujo en esta prueba aislada; no se considera corregido.

El inventario ahora comprueba que `defaults` lee el valor que acaba de escribir, en lugar de depender de que exista el dominio global en una Recovery recién arrancada. Las dos operaciones pasaron bajo `launchd` en Colab con `e01945e`; también pasó `defaults read -g` en ese arranque. La batería completa anterior no se cuenta como aprobada a partir de esa prueba aislada.

## Validación de `lsof` en Recovery 26.6.2 (`25G83`)

La instantánea local basada en `e01945e` compiló en Colab x86_64 con RAM ampliada. El binario probado tiene SHA-256 `80bf708cf73c4dfa25e02fbfc7d7e5534589bae7cb042b1dee4d3a773b25ac2a`. Pasaron **171/171** pruebas del núcleo; `cargo test --lib` emitió los mismos 17 avisos de declaraciones FFI que la base, sin avisos nuevos.

- `lsof` mostró los descriptores del proceso con y sin `launchd`, un PTY `/dev/ttys000` y los archivos abiertos en `/etc/hosts` y `/Volumes/Linux/etc/hostname`.
- En loopback, enumeró sockets TCP IPv4/IPv6 en `LISTEN` y `ESTABLISHED`, y sockets UDP de ambas familias. La lista global incluyó a `launchd` como PID 1, con código 0 y 0 bytes en `stderr` de `lsof`.
- `exec` con un entorno vacío dejaba tres objetos huérfanos en `/dev/shm`: el nuevo ejecutable perdía la marca de quién debía limpiar la región. Tras conservarla en `execve`, la misma prueba dejó cero objetos nuevos y la prueba global de `lsof` terminó sin huérfanos.
- `bateria.sh` terminó con código 1: `diskutil list` agotó el plazo en el inventario, aunque las dos pruebas dedicadas de discos pasaron. También pasaron IOKit, llaveros, señales externas (3/3) y PTY (4/4); Bash mantuvo 23/24 (`trap_cruzado`). No hubo archivos huérfanos de Tahoe al final. El bloqueo de `diskutil list` ya se reprodujo con la base.

Consulta el [registro de Colab](../tools/colab/logs/validacion_lsof.out). La sección siguiente mide el mismo lote sobre macOS completo `25G342`.

## Validación de `lsof` en macOS 26.7.3 (`25G342`)

Colab CPU x86_64 con RAM ampliada (50 GiB), Linux `6.6.159+`, `rustc 1.100.1`, Clang 18.1.3. El sistema es el instalador oficial 26.7.3 (`25G342`), extraído en `/content/macos26-nativo` sobre el overlay nativo de la VM. El binario medido pesa 9 759 304 bytes y su SHA-256 es `de92c9b1f363f22943b7c40ff0cbd27b8640567ecf06179b230d2541a5b25165`.

`cargo test --lib` terminó con **171/171** pruebas en 0,30 s. Emitió 17 avisos `suspicious definition` de `read` y `write`, los mismos de la base, y la línea de resumen `generated 17 warnings`. Ninguno sale de `proc_info`.

`sw_vers` imprimió `ProductVersion: 26.7.3` y `BuildVersion: 25G342`.

- Sin `launchd` y con `launchd`, `lsof -n -P -p $$` mostró el descriptor 7 en `/private/etc/hosts` y el 8 en `/Volumes/Linux/etc/hostname`. Las dos rutas, consultadas por nombre, devolvieron esas mismas líneas. Código 0 en los tres casos.
- En un PTY, los descriptores 0, 1 y 2 de bash y de `lsof` eran `/dev/ttys000`.
- `lsof -n -P -i` sobre un proceso perl en loopback mostró, en IPv4 y en IPv6, un TCP `LISTEN`, dos TCP `ESTABLISHED` y un UDP.
- El `lsof -n -P` global bajo `launchd` terminó con código 0 y 0 bytes en su `stderr`. La salida incluye a `launchd` con PID 1 (59 líneas) y las siete piezas de `dyld_shared_cache_x86_64h`.

`bateria.sh` en modo completo (`OMITIR_CARGO=1`, `REPETICIONES=2`, `MEM_T1=60`, `MEM_T2=120`) terminó con **`fallos=0`**. `discos.sh` dio `salida 0` y `VEREDICTO: correcto`. `diskutil_completo.sh` quedó en 11/11 (`fallos=0`), con capacidades consumidas 23 520 038 912, 1 112 170 496 y 5 790 617 600 bytes. `iokit_linux.sh` quedó en 9/9. `llaveros.sh` terminó con `System unlock is working`. Cada inventario dio `OK=77`, `NO_DISP=2` (`startosinstall`, `resetpassword`), `ERR=2` (`python3` y `open -h`, sin Xcode) y `COLGADA=0`. `lsof -n -P -p $$` fue `OK` en las dos pasadas. La suite de Bash quedó 23/24 (`trap_cruzado(139)`); señales externas 3/3 y PTY 4/4. `WindowServer` mantuvo 31,1 MB anónimos entre los 60 y los 120 s (regiones 524 → 525). Al final, `/dev/shm` tenía 0 archivos activos y 0 huérfanos (`shm_fugas.py --verificar-limpio`, código 0).

En un `discos.sh` anterior, con el arranque todavía frío (`ESPERA=15`, `kickstart -k` y plazo de 40 s), `@@registro` no salió vacío: `diskarbitrationd -d` arrancó y sondeó los tres volúmenes APFS, pero no envió `idle` a `storagekitd` y `diskutil list` seguía vivo al vencer el plazo. El mismo script, en el arranque siguiente, anunció los ocho discos, envió `idle` y `diskutil list` salió con código 0. La batería registrada arriba es la de ese sistema ya asentado.

El registro está en [validacion_lsof_macos26.out](../tools/colab/logs/validacion_lsof_macos26.out).

## Validación de `vmmap` en macOS 26.7.3 (`25G342`)

Colab CPU x86_64 con RAM ampliada (~50 GiB), Linux `6.6.159+`, `rustc 1.100.1`, Clang 18.1.3. El sistema 26.7.3 (`25G342`) completo se extrajo directamente en `/content/macos26-completo` sobre el overlay nativo de la VM (226 GiB, 15,07 M inodos, sin `fuse2fs`). El binario medido pesa 9 881 768 bytes y su SHA-256 es `eb0dd40181c4d380d59c7cdc5cf42aa639938753f0786c95a8cf9277f0889da4`.

`cargo test --lib` terminó con **176/176** pruebas en 0,30 s, con los mismos 17 avisos `suspicious definition` de `read`/`write` y ningún aviso nuevo.

Además de la base del PR #11 (`Sdyld` compartida en `/dev/shm`, `leer_memoria_pid`/`escribir_memoria_pid`, `mach_vm_region` `4816` y `mach_vm_region_recurse` `4815`), la validación en vivo reveló y corrigió los bloqueos restantes de `vmmap` inter-proceso:

- `task_suspend2` (`3436`) con derecho `MACH_MSG_TYPE_PORT_SEND_ONCE` (`18`), `task_resume2` (`3437`), `task_suspend`/`task_resume` (`3407`/`3408`), `task_dyld_process_info_notify_{register,deregister}` (`3456`/`3459`), `task_map_corpse_info_64` (`3450` -> `KERN_INVALID_ARGUMENT`), `mach_task_is_self` (`3455`) por PID real y `task_threads` (`3402`) sobre `PORT_TASK_SELF`.
- `task_info` sabor `28` (`TASK_FLAGS_INFO` = `TF_LP64 | TF_64B_DATA`) y `mach_vm_page_range_query` (`4820`) leyendo `/proc/<dir>/pagemap` real.
- `mach_vm_remap_new` (`4821`) con remapeo de solo lectura/copia entre tareas y `leer_memoria_pid`/`escribir_memoria_pid` usando `proc_dir(pid)` (necesario para PID 1 `launchd`, cuyo hilo líder termina).
- Ruta invitada (`guest_b`) en la región dinámica `dyld_data v3` de `dyld_shared_cache` en lugar de la ruta del anfitrión, desbloqueando `CSSymbolicatorRef` y la resolución de segmentos (`__TEXT`, `__DATA`, `__OBJC_RO/RW`, `__LINKEDIT`) y zonas `malloc`.

Resultados medidos:

- `vmmap -summary $$` (propio): `rc=0`, `Load Address: 0x100000000`, `2.8G` virtual / `122.1M` residente / `5652` regiones, `DefaultMallocZone` (`13567` asignaciones) y `MallocHelperZone` (`820` asignaciones).
- `vmmap -summary $$ ; true` (inter-proceso sobre `bash`, sin `--launchd`): `rc=0`, `Load Address: 0x100000000`, `Identifier: bash`, `Version: 144`, `2.0G` virtual / `182.0M` residente / `4095` regiones, `MallocHelperZone` (`28` asignaciones, `144K`).
- `vmmap -summary 1` (inter-proceso sobre `launchd` PID 1 con `--launchd`): `rc=0`, `Load Address: 0x100000000`, `Identifier: launchd`, `Version: 7.0.0 (3102.160.5.700.1)`, `2.2G` virtual / `202.4M` residente / `4663` regiones, `MallocHelperZone` (`1908` asignaciones, `1674K`). (El remapeo de regiones de 512 MiB de `DefaultMallocZone` queda acotado por el límite de 256 MiB de `mach_vm_remap_new`.)
- `bateria.sh` en modo completo (`REPETICIONES=2`, `MEM_T1=60`, `MEM_T2=120`) cerró con **`fallos=0`**: `discos.sh` `VEREDICTO: correcto`, `diskutil_completo.sh` 11/11 (capacidades APFS `24124149760`, `1112170496`, `5790617600` B), `iokit_linux.sh` 9/9, `llaveros.sh` OK (`System unlock is working`), `shell_survey.sh` (82 órdenes, ya con `vmmap -summary 1` y `lsof -n -P -p $$`, ambos `OK` en las dos pasadas; pasada 1 `77 OK / 2 NO_DISP / 2 ERR / 1 COLGADA` por `diskutil list` bajo carga de arranque; pasada 2 **`78 OK / 2 NO_DISP / 2 ERR / 0 COLGADA / 0 SEÑAL`**), shell 23/24 (`trap_cruzado(139)`), señales externas 3/3, PTY 4/4, `WindowServer` estable (`Anonymous 16.1 → 16.2 MB`, `Pss 45 MB`) y 0 archivos activos/huérfanos en `/dev/shm` (`shm_fugas.py --verificar-limpio`, código 0).

El registro está en [validacion_vmmap.out](../tools/colab/logs/validacion_vmmap.out).

## Inventario total de 1 167 programas y pila de shell/red en macOS 26.7.3 (`25G342`)

Colab CPU x86_64 con RAM ampliada (~50 GiB), Linux `6.6.159+`, `rustc 1.100.1`, Clang 18.1.3, sobre macOS 26.7.3 (`25G342`) completo en overlay nativo `/content/macos26-completo` (sin `fuse2fs`). Binario medido con SHA-256 `d5933fc03aed35f9d47ac644bc57e861f2d6994aeb831b1eecf4dd44760881b2`.

`cargo test --lib` terminó con **176/176** pruebas en 0,30 s, con los mismos 17 avisos `suspicious definition` de `read`/`write` y ningún aviso nuevo.

### Cambios incluidos en este lote

- **`sysctl` dinámico de versión y reloj (`sysctl.rs`, `sysctl_ffi.rs`, `iokit_linux.rs`):** lectura real de `ProductVersion` desde `SystemVersion.plist` para `kern.osproductversion` (`26.7.3`), `kern.osproductversioncompat` (`26.7.3`) y `kern.iossupportversion` (`26.7`), además de `machdep.tsc.frequency`/`hw.{cpu,tb}frequency` desde `tsc_hz` y `net.necp.drop_dest_level`.
- **Señales síncronas y cancelación POSIX (`proc_ffi.rs`):** `bsd 330 __sigwait`, `bsd 422 __sigwait_nocancel`, `bsd 333 __pthread_canceled` y desvío vía `tgkill` en `bsd_kill` hacia el hilo en `sigwait`, eliminando la muerte por `SIGTERM (143)` de `dig`/`nslookup`/`nsupdate`.
- **Sistema de archivos (`fs2_ffi.rs`):** `bsd 78 mincore`, `bsd 245 ffsctl` (`-ENOTSUP`), `bsd 455 vfs_purge` (`sync`) y `bsd 462 clonefileat` (`FICLONE` con respaldo de copia, soporte de enlaces simbólicos, `O_EXCL` y protección `ro` de `/Volumes/Linux`).
- **Mach de host, procesadores, zonas y puertos (`mach_ffi.rs`):** trampa `59 swtch_pri`, `host_info` sabores `2` (`HOST_LOAD_INFO`) y `12` (`HOST_PREFERRED_USER_ARCH`), y MIG `201` (`host_kernel_version`), `213` (`processor_set_default`), `227` (`mach_memory_info`), `407` (`host_processors`), `412` (`host_get_special_port`), `425` (`kext_request`), `3002` (`processor_info`), `3223` (`mach_port_space_info`), `3230` (`mach_port_kobject` 48 B), `3460`/`3630` (`{task,thread}_get_exception_ports_info`), `3625` (`thread_get_special_port`), `4000` (`processor_set_statistics`) y `4009` (`processor_set_info` sabores `1|5` y `4`).
- **IOKit de red (`iokit_ffi.rs`, `iokit_linux.rs`):** árbol `IONetworkStack` + `IOPCIDevice(GIGE)` + `IOEthernetController` + `IOEthernetInterface` (`en0`) con la dirección MAC real leída de `/sys/class/net/<if>/address`, desbloqueando `InterfaceNamer` de `configd` y `networksetup -listallhardwareports`.
- **NECP y descriptores protegidos (`net_ffi.rs`):** `bsd 501 necp_open`, `bsd 502 necp_client_action` (verificando ruta por defecto real en `/proc/net/route`), `bsd 522/523 necp_session_{open,action}` y `bsd 444 change_fdguard_np`.

### Resultados medidos

- **Inventario total de 1 167 programas (`tools/inventario_total.sh`, antes → después):**
  - `funciona`: **335 → 340**
  - `pide argumentos`: **354 → 353**
  - `otro error`: **368 → 361**
  - `error del emulador`: **5 → 3** (`zprint` y `purge` corregidos; solo quedan `apfs_unlockfv`, `nfsstat` y `accton`, dependientes de syscalls/servicios de kernel ausentes en Linux)
  - `se cae`: **5 → 2** (`avbdiagnose`, `nslookup`, `nsupdate` y `wish8.5` dejaron de caer; solo quedan `powermetrics` —ahora tras pasar `machdep.tsc.frequency`— y `snmptrapd`)
  - `cuelga`: **40 → 48** (herramientas interactivas/daemons/red sin argumentos, incluido `avbdiagnose` al dejar de caer)
  - `saltada`: **60 → 60**
- **Pruebas dedicadas (registradas en el log):**
  - Sin `--launchd`, `rc=0`: `sysctl` (`26.7.3` / `25G342` / `26.7` / `2200000519`), `hostinfo` (8 CPUs, `50.99 gigabytes`), `cpuctl` (`CPU0..CPU7 online`), `zprint`, `purge`, `lsmp -p $$`, `cp -c` (`CLONE_OK`), `scutil -r 8.8.8.8` (`Reachable`), `dig @8.8.8.8 +short example.com`, `nslookup example.com 8.8.8.8`, `nsupdate < /dev/null`, `zsh` y `sqlite3`. (`textutil` sin `--launchd` salió con `rc=134`.)
  - Con `--launchd`: `networksetup -listallhardwareports` mostró `Ethernet / en0 / 02:42:ac:1c:00:0c`, `scutil -r 8.8.8.8` devolvió `Reachable`, `perl` DNS resolvió `104.20.23.154` y `host example.com` resolvió registros A y AAAA. En el guion automático `curl https://example.com` agotó el plazo de resolución (`rc=28`) mientras `mDNSResponder` aún no recibía la propagación automática de `configd`/`IPMonitor` (pendiente de automatizar en el arranque de red).
- **`bateria.sh` en modo completo (`REPETICIONES=2`, `MEM_T1=60`, `MEM_T2=120`):** **`fallos=0`**:
  - `discos.sh`: `salida 0`, `VEREDICTO: correcto`.
  - `diskutil_completo.sh`: **11/11** (`fallos=0`, capacidades APFS `23852486656`, `1112174592`, `5790617600` B).
  - `iokit_linux.sh`: **9/9** (`fallos=0`).
  - `llaveros.sh`: OK (`System unlock is working`).
  - `shell_survey.sh` (82 órdenes x2): **78 OK / 2 NO_DISP / 2 ERR / 0 COLGADA / 0 SEÑAL en ambas pasadas**.
  - Shell 23/24 (`trap_cruzado(139)`), señales externas 3/3, PTY 4/4.
  - `WindowServer`: `Anonymous 35.0 → 35.0 MB` (`-0.1 MB`, regiones `505 → 498`, `Pss 66 MB`).
  - `cargo test --lib`: **176/176** (`0.30 s`).
  - `/dev/shm`: **0 procesos, 0 archivos activos, 0 huérfanos** (`SHM_RC=0`).

El registro está en [validacion_shell_red.out](../tools/colab/logs/validacion_shell_red.out).

## Red y DNS automáticos, BPF ARP y `powermetrics` en macOS 26.7.3 (`25G342`)

Colab CPU x86_64 con RAM ampliada (~50 GiB), Linux `6.6.159+`, `rustc 1.100.1`, Clang 18.1.3, sobre macOS 26.7.3 (`25G342`) completo en overlay nativo `/content/macos26-completo` (sin `fuse2fs`). Binario medido de 10 126 288 bytes con SHA-256 `4f31e495bd783a3a235d0d7dac0461161c0a6277b5ffb4bb20ea29af2d63f104`.

`cargo test --lib` terminó con **177/177** pruebas en 0,30 s, con los mismos 17 avisos `suspicious definition` de `read`/`write` y ningún aviso nuevo.

### Cambios incluidos

- **`sysctl` y Mach de energía (`sysctl.rs`, `sysctl_ffi.rs`, `mach_ffi.rs`):** `hw.packages`, `hw.cpufrequency_max`, `hw.cpufrequency_min`, `machdep.vectors.IPI`, `machdep.vectors.timer`, helper `en0_info()`, `task_info(TASK_POWER_INFO_V2 = 26)` (nanosegundos CPU desde `/proc/<pid>/stat`) y `host_statistics64(HOST_EXPIRED_TASK_INFO = 6)`, desbloqueando `powermetrics -n 1 -i 100`.
- **IOKit Ethernet y NECP reales (`iokit_ffi.rs`, `net_ffi.rs`):** `io_network()` lee primero la MAC real de `en0` desde `en0_info()`, y NECP (`COPY_RESULT` y `COPY_INTERFACE`) usa el índice Linux real de `en0` junto a `IFRTYPE_FUNCTIONAL_WIRED = 2`.
- **`/dev/bpf*` virtual y respuesta ARP real (`fs.rs`, `fs_ffi.rs`, `main_ffi.rs`, `fs2_ffi.rs`, `net.rs`, `net_ffi.rs`):** detección pura `es_dev_bpf` (`/dev/bpf*`), descriptor emulado `bpf_open()` con ioctls `BIOC*`, enganche en `bsd_write`/`bsd_writev` (`bpf_post_write`) y lógica pura en `net.rs` (`parsear_mac_proc_arp`, `construir_respuesta_arp_bpf`) que consulta `/proc/net/arp` e inyecta la respuesta ARP con cabecera BPF de 18 bytes cuando `IPConfiguration` verifica la puerta de enlace (sin responder sondas RFC 5227 ni ARP gratuitos).
- **`SIOC*` de interfaz y `PF_ROUTE` mínimo (`net_ffi.rs`):** traducción real de `SIOCGIFFLAGS`, `SIOCGIFADDR`, `SIOCGIFNETMASK`, `SIOCGIFMTU`, `SIOCGIFMEDIA`, `SIOCGIFDEVMTU`, `SIOCGIFTYPE` (`IFT_ETHER`/`IFT_LOOP`), `SIOCGIFEFLAGS`, `SIOCGIFXFLAGS`, `SIOCGIFGENERATIONID`, `SIOCAIFADDR`, `SIOCAUTOADDR`, `SIOCLL_START`, `SIOCSIFCONSTRAINED`, etc., más `route_socket()` para `AF_ROUTE (17)`.
- **Sincronización automática de red (`tools/sync_red_macos.py`, `tools/macos-shell.sh`):** detecta IPv4/máscara/puerta/DNS de Linux y actualiza `preferences.plist` (`ConfigMethod = Manual` en `en0`) antes de `launchd`, así como `/private/var/run/resolv.conf` (`--solo-resolv` sin `launchd`).

### Resultados medidos

- **Sin `--launchd`:** `powermetrics -n 1 -i 100` (`PM_RC=0`), `snmptrapd -v` (`SNMP_V_RC=0`; sin argumentos sigue cayendo con `SIGILL` en `__chk_fail_overlap` dentro de `libsystem_c.dylib` por bug del propio Net-SNMP 5.6.2.1), `dig +short example.com` (`DIG_RC=0`) y `host example.com` (`HOST_RC=0`).
- **Arranque limpio con `--launchd` (`TAHOE_BOOT_WAIT=24`, habiendo borrado antes `preferences.plist`, `NetworkInterfaces.plist` y `/private/var/run/resolv.conf`):**
  - `networksetup -listallhardwareports`: `Ethernet / en0 / 02:42:ac:1c:00:0c`.
  - `ipconfig getsummary en0`: `ConfigMethod : Manual`, **`IsPublished : TRUE`**, **`RouterARPVerified : TRUE`** (`172.28.0.12`, máscara `255.255.0.0`, puerta `172.28.0.1`).
  - `scutil list`: presentes `State:/Network/Global/IPv4`, `State:/Network/Global/DNS`, `State:/Network/Global/Proxies` y `State:/Network/Service/<UUID>/IPv4`.
  - `scutil --dns`: `resolver #1` con `nameserver[0] : 127.0.0.11`, dominios de búsqueda de Linux y `reach : 0x00000002 (Reachable)`.
  - `scutil -r example.com` (`Reachable`), `dscacheutil -q host -a name example.com` (`104.20.23.154` / `172.66.147.243`), `dig +short example.com`, **`curl -fsSLI https://example.com` -> `HTTP/2 200` (`CURL_RC=0`)**, y `powermetrics -n 1 -i 100` (`PM_L_RC=0`). (`perl -MSocket -e 'inet_aton(...)'` devolvió `PERL_FAIL` en ese instante de la prueba combinada, aunque había resuelto `PERL_OK=172.66.147.243` en la comprobación dedicada previa a los 25 s.)
- **`bateria.sh` completo (`modo=completo`, `OMITIR_CARGO=1`, `REPETICIONES=2`, `MEM_T1=60`, `MEM_T2=120`):** **`fallos=0`** (`BATERIA_RC=0`):
  - `discos.sh`: `salida 0`, `VEREDICTO: correcto`.
  - `diskutil_completo.sh`: **11/11** (`fallos=0`, capacidades APFS `26604544000`, `1112174592`, `5790617600` B).
  - `iokit_linux.sh`: **9/9** (`fallos=0`).
  - `llaveros.sh`: OK (`System unlock is working`).
  - `shell_survey.sh` (82 órdenes x2): **78 OK / 2 NO_DISP / 2 ERR (`python3`, `open -h`) / 0 COLGADA / 0 SEÑAL en ambas pasadas**.
  - Shell 23/24 (`trap_cruzado(139)`), señales externas 3/3, PTY 4/4.
  - `WindowServer`: `Anonymous 35.7 → 35.7 MB` (`0.0 MB más`, regiones `506 → 505`, `Pss 67 MB`).
  - `/dev/shm`: **0 procesos, 0 archivos activos, 0 huérfanos** (`SHM_RC=0`).

El registro está en [validacion_red_auto.out](../tools/colab/logs/validacion_red_auto.out).

## Command Line Tools de Apple (Xcode 26.6), AMFI `dyld` y Swift 6.3.3 en macOS 26.7.3 (`25G342`)

Colab CPU x86_64 con RAM ampliada (~50 GiB), Linux `6.6.159+`, `rustc 1.100.1`, Clang 18.1.3, sobre macOS 26.7.3 (`25G342`) completo en overlay nativo `/content/macos26-completo` (sin `fuse2fs`) con **Command Line Tools for Xcode 26.6** (`140-17812`, 845,5 MB, 137 binarios, `MacOSX26.5.sdk`) instaladas mediante `tools/instalar-clt.py`. Binario medido de 10 153 304 bytes con SHA-256 `efa865f5934774a727983eedb79e869bdbc0dc14c65c9546a8e7f8c42dcc377e`.

`cargo test --lib` terminó con **178/178** pruebas en 0,30 s, con los mismos 17 avisos `suspicious definition` de `read`/`write` y ningún aviso nuevo.

### Bloqueadores reales del emulador descubiertos y corregidos

- **Política AMFI de `dyld` (`fs.rs`, `fs_ffi.rs`):** `bsd_mac_syscall` devolvía `0` sin rellenar la salida de `__mac_syscall("AMFI", 90, arg)` (`AMFI_SYSCALL_CHECK_DYLD_POLICY_SELF`). Al no escribir `*out_ptr`, `dyld` conservaba su centinela `0xAAAAAAAAAAAAAAAA` (cuyo bit 0 `AMFI_DYLD_OUTPUT_ALLOW_AT_PATH` es `0`) y rechazaba `@executable_path`/`@rpath` con `(security policy does not allow @ path expansion)` en `python3`, `ld` y `libtool`. Se implementó `amfi_dyld_policy_flags` con su prueba unitaria y escritura de `out_flags` (`0x00ff` normal, `0x0009` si el binario declara restricción).
- **Detección virtual de `Data`/`Preboot` sin `--launchd` (`fs.rs`, `fs_ffi.rs`):** sin `mount --bind` de PID 1, `System/Volumes/{Data,Preboot}` compartían `st_dev = 0x1000003` con `/`, haciendo que CarbonCore abortara en `swift-driver` con `FileIDTree: volume for device id 0x1000003 already exists`. `sysvol_mnt`/`vol_fix`/`vol_fix_host` detectan ahora ambos volúmenes también sin `launchd` (con el mismo camino rápido por `mnt_id` bajo `launchd`).
- **Herramientas nuevas y batería (`tools/instalar-clt.py`, `tools/diag/clt.sh`, `tools/diag/bateria.sh`, `tools/sync_red_macos.py`, `tools/mem_guard.sh`):** instalador automático de Apple CLT desde el catálogo oficial `swscan.apple.com`, suite `clt.sh` integrada automáticamente en `bateria.sh` (sección `4b`), `--estado`/`--dns IP` en `sync_red_macos.py` y `TAHOE_GUARD_PROC_MB` opcional en `mem_guard.sh` (700 MB por omisión).

### Resultados medidos

- **`tools/diag/clt.sh --barrido` (sin `--launchd`):** **`fallos=0`** (`CLT_BARRIDO_RC=0`):
  - **9/9 pruebas funcionales `[OK]`:** `xcode-select -p` (`/Library/Developer/CommandLineTools`), `xcrun --show-sdk-path` (`MacOSX.sdk`), `python3` (`PY3_OK (3, 9) 3.51.0` con `ssl`/`sqlite3`/`json`), `clang` (Apple clang 21.0.0 compilando, enlazando con `ld` y ejecutando Mach-O C `CLT_C_OK 42 9`), `clang++` (C++17 `CLT_CXX_OK 6`), `git` (`2.50.1`, `init`/`add`/`commit`/`log`), binutils (`otool -L`, `nm`, `lipo -info`, `size`, `strings`, `ar`, `strip` todos `rc=0`), `make` (`Makefile` real `CLT_C_OK 42 9`) y utilidades (`m4`, `flex`, `bison`, `swift --version`, `open -h`).
  - **Barrido de 51 shims `xcode-select` en `/usr/bin`:** **`ok=50`, `solo_xcode=1` (`yacc`, que en Apple CLT pide Xcode completo para invocar `$XCODE/bison`), `shim_err=0`, `sig=0`**.
- **Compilación y ejecución real de Swift 6.3.3 (sin `--launchd`):** `swift-driver version: 1.148.6 Apple Swift version 6.3.3` compiló y ejecutó `SWIFT_OK 4` (`SWIFTC_RC=0`).
- **`bateria.sh` completo (`modo=completo`, `OMITIR_CARGO=1`, `REPETICIONES=2`, `MEM_T1=60`, `MEM_T2=120`, CLT activo):** **`fallos=0`** (`BATERIA_RC=0`):
  - `discos.sh`: `VEREDICTO: correcto`; `diskutil_completo.sh`: **11/11** (`fallos=0`).
  - `iokit_linux.sh`: **9/9** (`fallos=0`); `llaveros.sh`: OK (`System unlock is working`).
  - `shell_survey.sh` (82 órdenes x2): **`recorrido 1: OK=79 NO_DISP=2 ERR=1 COLGADA=0 SEÑAL=0`** y **`recorrido 2: OK=79 NO_DISP=2 ERR=1 COLGADA=0 SEÑAL=0`** (`python3` ahora `OK`; el único `ERR 1` es `open -h` sin nombre de cabecera).
  - `clt.sh` (sección `4b`): **9/9 OK** (`fallos=0`).
  - Shell 23/24 (`trap_cruzado(139)`), señales externas 3/3, PTY 4/4.
  - `WindowServer`: `Anonymous 35.2 → 35.3 MB` (`0.0 MB más`, regiones `513 → 512`, `Pss 66 MB`).
  - `/dev/shm`: **0 procesos, 0 archivos activos, 0 huérfanos** (`SHM_RC=0`).

El registro está en [validacion_clt.out](../tools/colab/logs/validacion_clt.out).

## Estabilidad y velocidad bajo `launchd` (puertos O(1), futex workqueues y `F_PREALLOCATE`) en macOS 26.7.3 (`25G342`)

Colab CPU x86_64 con RAM ampliada (~50 GiB), Linux `6.6.159+`, `rustc 1.100.1`, Clang 18.1.3, sobre macOS 26.7.3 (`25G342`) completo en overlay nativo `/content/macos26-completo`. Binario medido de 10 186 080 bytes con SHA-256 `5cb4ac9a873a2fdf6bea0d437398de09cda6a1d1e303e1187237b4c0e06b6cbe`.

`cargo test --lib` terminó con **181/181** pruebas en 0,30 s, con los mismos 17 avisos `suspicious definition` de `read`/`write` y ningún aviso nuevo.

### Cambios incluidos

- **Workqueues sin `nanosleep(20 ms)` (`runtime_ffi.rs`, `candado.rs`, `proc_ffi.rs`):** `GuardiaCerrojo::esperar_hasta` sobre futex `CLOCK_MONOTONIC` en `wq_main` y `wl_owner_poll` (reemplazando esperas ciegas de 20 ms / 10 ms por despertares inmediatos), subida de `WQ_MAX_HILOS` de `48` a `128`, verificación de `(*w).owned` en `wl_watch`, entrega de 3 estados (`Ready` / `Owned` / `Withdrawn`) en `wq_run_job` y aviso a `WL_OWNER_CV` desde `wl_finished`/`wq_cancel_workloop`.
- **Puertos Mach y derechos `Shold` en O(1) (`port_ffi.rs`):** lista libre O(1) (`port_free_head`) en `port_create`/`destroy_locked`, `find_locked` sin copiar los 208 B de `Sport`, `make_wake_socket` movido fuera de `shm->lk`, índice hash O(1) (`sh_bucket`/`sh_next`/`sh_free_head`) para `Shold`, barrido de conjuntos en `destroy_locked` restringido a `is_set != 0`, marcas `dn_hw`/`so_hw`, `NS_TRACE_CACHE` y `logf_` de destrucción bajo `msg_trace()`.
- **Preferencias, `fcntl` y `task_info` (`fs.rs`, `fs_ffi.rs`, `mach_mig.rs`, `mach_ffi.rs`):** `fcntl` `F_PREALLOCATE` (42), `F_SETSIZE` (43), `F_RDADVISE` (44), `F_SETCONFINED` (95) y `F_GETCONFINED` (96); `task_info` sabores `22` (`TASK_VM_INFO`), `23` (`TASK_VM_INFO_PURGEABLE`) y `25` (`TASK_WAIT_STATE_INFO`); trazas de `bsd_fsctl` y `bsd_mac_syscall` condicionadas a `trace_all != 0`.

### Resultados medidos

- **`tools/diag/arranque.sh 60`:** `ARRANQUE_RC=0`, `boot_log_bytes=909104` (`11274` líneas), `wq_cap_count=0`, `mac_syscall_spam=0`, `fsctl_spam=0`, `fcntl95_err=0`, `task_info_23_25=0`.
- **5 arranques en frío consecutivos (`TAHOE_BOOT_WAIT=18`):**
  - **5/5 (`100 %`)** `id root = 0`, **`diskutil list = 0` (`0–1 s`)**, **`diskutil apfs list = 0` (`0–1 s`)**, **`systemkeychain -v -t = 0` (`0–1 s`)**, `defaults write/read` OK y **`zero_plists=0`** (cero `.plist` vacíos en `/Library/Preferences` y `/var/root/Library/Preferences`).
  - **4/5** `curl -fsSLI https://example.com` -> `HTTP/2 200` (el 5.º agotó plazo DNS en el reenviador de Colab tras 15 s).
- **`bateria.sh` completo (`modo=completo`, `OMITIR_CARGO=1`, `REPETICIONES=2`, `MEM_T1=60`, `MEM_T2=120`):** **`fallos=0`** (`BATERIA_RC=0`):
  - `discos.sh`: `salida 0`, `VEREDICTO: correcto`; `diskutil_completo.sh`: **11/11** (`fallos=0`).
  - `iokit_linux.sh`: **9/9** (`fallos=0`); `llaveros.sh`: OK (`System unlock is working`).
  - `shell_survey.sh` (82 órdenes x2): `recorrido 1: OK=77 NO_DISP=2 ERR=2 COLGADA=1 (say -v ?) SEÑAL=0`, `recorrido 2: OK=78 NO_DISP=2 ERR=2 COLGADA=0 SEÑAL=0`.
  - Shell 23/24 (`trap_cruzado(139)`), señales externas 3/3, PTY 4/4.
  - `WindowServer`: `Anonymous 35.0 → 35.0 MB` (`0.0 MB más`, regiones `515 → 514`, `Pss 66 MB`).
  - `/dev/shm`: **0 procesos, 0 archivos activos, 0 huérfanos** (`SHM_RC=0`).

El registro está en [validacion_estabilidad_launchd.out](../tools/colab/logs/validacion_estabilidad_launchd.out).

## Pendiente

Determinar por qué el estado de los discos anunciado a `diskutil` varía entre arranques consecutivos y diagnosticar el bloqueo intermitente de llaveros. La comparación A/B no reproduce una regresión exclusiva del commit de JXA, pero tampoco permite dar la batería de Recovery por estable.
