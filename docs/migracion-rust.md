# Migración incremental a Rust

Objetivo: reducir accesos inseguros, errores de límites y estado compartido sin
cambiar accidentalmente la semántica BSD/Mach. No es una reescritura de una sola
vez ni una garantía automática de estabilidad.

## Primera unidad: banderas de sockets

`nucleo/src/red.rs` sustituye la traducción `msg_flags` de `emu_net.c`.
La función exportada recibe y devuelve `uint32_t`, sin punteros, asignaciones
ni `unsafe`. Conserva las ocho conversiones anteriores, los bits ignorados y
la supresión de SIGPIPE en el anfitrión. La entrega de SIGPIPE al invitado sigue
pendiente: esta refactorización no la implementa.

Las constantes Linux se comprueban mediante `_Static_assert` en C contra las
cabeceras reales. Dos pruebas Rust cubren las 256 combinaciones conocidas y
cada bit restante. El workflow compila el emulador y ejecuta las pruebas de
biblioteca en GitHub Actions. Para el trabajo de esta rama, el procedimiento de
[compilación y pruebas en Colab](../CLAUDE.md#compilación-y-pruebas-del-emulador)
indica cómo validar la revisión local exacta sin incluir binarios de Apple.

## Conversiones BSD migradas en `work/migracion-rust`

| Entrada que conserva C | Implementación Rust | Qué sigue en C |
|---|---|---|
| `darwin_errno(int)` | [`errno.rs`](../tahoe-run/nucleo/src/errno.rs): traduce los valores conocidos de Linux x86_64 y deja intactos los demás. | Los llamadores obtienen `errno` y aplican la convención de retorno de cada syscall. |
| `darwin_open_flags(int)` | [`archivos.rs`](../tahoe-run/nucleo/src/archivos.rs): conserva el modo de acceso, traduce las banderas conocidas y descarta los bits no reconocidos. | Abrir archivos y reintentar con `O_PATH` cuando corresponde a `O_SYMLINK`. |

Los adaptadores `errno_ffi.rs` y `archivos_ffi.rs` conservan los símbolos y
prototipos de `tahoe.h`. Reciben y devuelven valores, sin punteros. Esto no migra
las operaciones de archivos completas ni el despachador de syscalls.

**Validación del lote:** 93 pruebas del núcleo en Colab x86_64, 8.195 comparaciones
contra C para `errno` y 65.536 para las banderas de apertura. La shell de Recovery
obtuvo 23/24 tanto antes como después; `trap_cruzado` sigue fallando con código 139.
El arranque básico pasó, pero los servicios no quedaron validados en Colab.
Véase el [informe de Recovery](inventario-recovery-colab.md).

## Familias y opciones de sockets en `work/migracion-rust`

`red.rs` traduce `AF_INET6` de Darwin a Linux y las 13 opciones de
`SOL_SOCKET` que ya reconocía `emu_net.c`. Las familias restantes pasan sin
cambios y las opciones desconocidas conservan el valor de rechazo `-1`.
`red_ffi.rs` expone ambas conversiones por valor; C conserva las syscalls,
la copia de memoria invitada y la política de errores. Las constantes Linux
se comprueban contra las cabeceras del anfitrión durante la compilación.

**Validación:** Colab x86_64 con RAM ampliada compiló el emulador completo y
aprobó 95 pruebas del núcleo. En Recovery 26.6.2 sin `launchd`, una prueba con
los operadores integrados de Perl abrió un socket IPv6, escribió
`SO_REUSEADDR` y comprobó el valor leído. La variante inicial con `Socket.pm`
no pudo ejecutarse porque ese módulo no estaba disponible en la imagen.
El lote parte de `f83ce2d`; SHA-256 del paquete probado:
`a9800fa761cec02319f33374fac0709e855b13d6aae1fc0b9b0b2062ad131cbf`.
Esta prueba no cubre toda la red ni los servicios de `launchd`.

## Máscaras de eventos de `poll`

`archivos.rs` traduce los eventos solicitados de Darwin a Linux y los eventos
recibidos en el sentido inverso. Conserva la diferencia entre `POLLWRNORM` y
`POLLWRBAND`. Los valores de Linux se verifican al compilar.

`poll_ffi.rs` ya realiza la espera y gestiona el búfer de descriptores en Rust.
`emu_fs2.c` aún registra las syscalls `poll` y `poll_nocancel` y pasa sus
argumentos por valor. La lectura y escritura de memoria invitada se siguen
haciendo mediante `safe_read` y `safe_write` de C. Con esta revisión, Colab
compiló el emulador, pasó 103 pruebas del núcleo y confirmó `POLLIN` en una
prueba de tubería. Recovery mantuvo 23/24 (`trap_cruzado`, código 139).

**Validación:** el emulador compiló en Colab x86_64 con RAM ampliada y pasaron
96 pruebas del núcleo. La comparación ABI con el C anterior coincidió para
las 65.536 máscaras posibles en cada sentido (131.072 conversiones). La suite
con Recovery 26.6.2 dio 23/24: `trap_cruzado` sigue siendo el único fallo
(código 139). Una prueba adicional en Recovery comprobó que `poll` con plazo
cero no notificaba una tubería vacía y devolvía `POLLIN` al escribir un byte.
No quedaron cubiertos todos los escenarios de espera ni los servicios con `launchd`.

## Estado de descriptores con `fcntl`

`archivos.rs` convierte `O_NONBLOCK` y `O_APPEND` para `F_GETFL` y `F_SETFL`.
El modo de acceso se devuelve en `F_GETFL` y no se envía a `F_SETFL`.
`emu_fs.c` sigue ejecutando `fcntl` y procesando sus errores.

**Validación:** Colab x86_64 compiló el emulador; pasaron 97 pruebas del
núcleo. La comparación contra C coincidió en 262.144 conversiones, y la suite
con Recovery mantuvo 23/24 (el fallo conocido, `trap_cruzado`). Una prueba
adicional dentro de Recovery activó `O_NONBLOCK` con `F_SETFL`, confirmó el
valor con `F_GETFL` y recibió `EAGAIN` (35 en Darwin) al leer de una tubería
vacía. Esto no cubre todas las operaciones de `fcntl`.

## Formato de salida de `stat`

`stat_darwin.rs` codifica los 144 bytes del ABI Darwin x86_64. C sigue
obteniendo los metadatos, traduciendo usuarios y dispositivos y copiando la
respuesta al invitado. Se conservan los bytes reservados a cero y el uso de
`ctime` como sustituto de `birthtime`; no es una fecha de creación real.

**Validación:** Colab compiló el emulador y pasaron 98 pruebas del núcleo.
Las 8.192 estructuras comparadas coincidieron byte a byte con el formato
anterior. En Recovery, `stat` y `fstat` devolvieron el mismo inodo y tamaño
para un archivo temporal, `stat` confirmó el modo `0600` y `lstat` identificó
el enlace simbólico sin seguirlo. La suite de Recovery mantuvo 23/24
(`trap_cruzado`, código 139).

## Formato de salida de `statfs`

`stat_darwin.rs` serializa los 2.168 bytes de Darwin x86_64. El adaptador C
sigue resolviendo el volumen, consultando Linux, calculando el `fsid` y
acotando los nombres. Rust recibe esos valores sin punteros, conserva los
terminadores NUL y deja en cero los campos que no se emulan.

**Validación:** Colab x86_64 compiló el emulador y pasaron 99 pruebas del núcleo.
Las 8.192 estructuras comparadas coincidieron byte a byte con el formato anterior.
En Recovery sin `launchd`, `df -h /` y `mount` mostraron `/dev/disk1s1` como
volumen raíz APFS emulado. La suite de shell con el mismo binario mantuvo
23/24; solo falló `trap_cruzado`, con código 139. Esto no valida Disk
Arbitration ni `diskutil`.

## Opciones de `renameatx_np`

`archivos.rs` traduce `RENAME_SWAP` a `RENAME_EXCHANGE` y `RENAME_EXCL` a
`RENAME_NOREPLACE`. C sigue resolviendo las rutas, ejecutando `renameat2` y
traduciendo el resultado. Los bits no emulados se ignoran igual que antes.

**Validación:** Colab x86_64 compiló el emulador y pasaron 100 pruebas del
núcleo. En Recovery, `RENAME_EXCL` rechazó un destino existente con `EEXIST`
sin alterar los dos archivos, y `RENAME_SWAP` intercambió sus contenidos.
La suite de shell con el binario del lote acumulado quedó en 23/24; el único
fallo fue `trap_cruzado` (código 139), igual que en la revisión base. Los dos
primeros intentos de ejecutar la suite se interrumpieron por desconexión de
Colab CLI; el tercer intento completó los 24 casos.

## Descriptor de directorio y opciones de `unlinkat`

Rust traduce `AT_FDCWD` de Darwin (`-2`) a Linux (`-100`) y convierte
`AT_REMOVEDIR` y `AT_REMOVEDIR_DATALESS` en `AT_REMOVEDIR` de Linux. C conserva
la resolución de rutas y ejecuta las syscalls. Las constantes de Linux se
comprueban al compilar.

**Validación:** el emulador compiló en Colab y pasaron 101 pruebas del núcleo.
La suite de Recovery obtuvo 23/24; el único fallo fue el conocido
`trap_cruzado` (código 139).

## Opciones de acceso y enlaces simbólicos

`archivos.rs` traduce `AT_EACCESS` para `faccessat` y aproxima las dos variantes
Darwin de `NOFOLLOW` al mismo bit de Linux para `faccessat`, `fstatat64` y
`fchownat`, igual que el código anterior. La resolución de rutas y el
tratamiento especial de los firmlinks siguen en C.

**Validación:** compilación completa en Colab x86_64, 102 pruebas del núcleo
aprobadas (incluida la comparación de las 4.096 máscaras de 12 bits) y 23/24
regresiones de shell de Recovery. El único fallo siguió siendo `trap_cruzado`
(código 139). La validación no cubre los servicios con `launchd`.

## Conversión del plazo de `pselect`

Rust convierte los nanosegundos de Darwin a microsegundos para `timeval`,
conservando el redondeo anterior, incluso para entradas fuera de rango.
C sigue leyendo los argumentos del invitado y ejecutando `select`; este
cambio no modifica la espera ni añade soporte para la máscara de señales.

**Validación:** compilación completa en Colab x86_64, 103 pruebas del núcleo
aprobadas y 23/24 casos de shell en Recovery. El único fallo siguió siendo
`trap_cruzado` (código 139).

## Descifrado Apple Protect (`emu_dsmos.c` retirado)

[`dsmos.rs`](../tahoe-run/nucleo/src/dsmos.rs) implementa en Rust puro
(`#![forbid(unsafe_code)]`) Blowfish-CBC por página de 4 KiB con IV cero, las
1.042 constantes iniciales de pi y la inspección del desplazamiento protegido
(`0x3000`) y de la marca `0x2e69cf40`. [`dsmos_ffi.rs`](../tahoe-run/nucleo/src/dsmos_ffi.rs)
exporta `dsmos_unprotect` con el mismo símbolo y prototipo de `tahoe.h`, lee
`TAHOE_OSK_FILE`, borra la clave y el estado expandido con escrituras volátiles
y mantiene los mismos mensajes de registro. Se eliminó `tahoe-run/emu_dsmos.c`
y se retiró de `tahoe-run/build.sh` (`gen_bf.py` se conserva porque lo lee
`tools/diag/dsmos.py`).

**Validación:** Colab x86_64 con RAM ampliada (commit base `3754d8e`, paquete
SHA-256 `fcd91a31e25e0ee585a4c573a2b931edc4379f52852c09470e9f2defeffc3ba2`,
binario SHA-256 `f44c27039741028876d30a5c133fd742f92cf3517969b49812c4be1b1dbc3d40`):
compilación completa sin avisos de Rust, 107 pruebas del núcleo aprobadas y
comparación directa contra el `emu_dsmos.c` original en 20 combinaciones de
`fileoff`/tamaño (incluidas varias páginas y restos `< 8` bytes), más marca
desconocida y clave OSK truncada, con coincidencia exacta de bytes y registros.
En Recovery 26.6.2 (25G83) sin `launchd`, `sw_vers` e `id` respondieron y la
suite de shell mantuvo 23/24 (`trap_cruzado`, código 139). Limitación: no se
probó en Colab un binario de Apple cifrado real porque no se transfieren claves
OSK ni binarios protegidos del equipo local.

## Credenciales, auditoría e `identitysvc` (`emu_cred.c` retirado)

[`cred.rs`](../tahoe-run/nucleo/src/cred.rs) implementa en Rust puro
(`#![forbid(unsafe_code)]`) las reglas XNU de `setuid`/`seteuid`/`setgid`/`setegid`/
`setreuid`/`setregid`, grupos suplementarios (`NGROUPS_MAX = 16`), codificación y
actualización de `auditinfo_addr_t` (48 bytes), formato/lectura de `TAHOE_CRED` y
despacho de `identitysvc`. [`cred_ffi.rs`](../tahoe-run/nucleo/src/cred_ffi.rs)
exporta todos los símbolos de `tahoe.h`, registra las 21 syscalls BSD y gestiona
el registro compartido `/dev/shm/tahoe.<owner>.sesiones` apoyándose en
[`runtime_ffi.rs`](../tahoe-run/nucleo/src/runtime_ffi.rs) (espejo ABI de
`struct ctx` comprobado en C y Rust, accesos seguros a memoria invitada y
`Cerrojo` basado en `candado`). Se eliminó `tahoe-run/emu_cred.c` y se retiró
de `tahoe-run/build.sh`.

**Validación:** Colab x86_64 con RAM ampliada (commit base `adc93b5`, paquete
SHA-256 `190849539f1278dffc54c343f24d970f20ac5693b942d253594003ab2d3c3ebf`,
binario SHA-256 `1cab8335e96b5bfe970cd2123e87ef56558cae0a2c0e7b823e7e2845dfd3df83`):
compilación completa sin avisos de Rust, 112 pruebas del núcleo aprobadas y
comparación directa contra `emu_cred.c` sobre las 21 syscalls, `cred_env`,
auditoría (`AU_ASSIGN_ASID`, `audit_session_join`), `identitysvc` y rechazos
`EPERM`/`EINVAL`. En Recovery 26.6.2 (25G83) sin `launchd`, `id`, `whoami` y una
prueba en Perl comprobaron `seteuid` reversible, `setuid(501)` irreversible con
`EPERM` (1) al reintentar escalar a 0, `getaudit_addr` (`asid=100000`) y
`audit_session_self`; la suite de shell mantuvo 23/24 (`trap_cruzado`, código
139). Limitación: el intercambio de sesiones gráficas entre `launchd` y
`securityd`/`opendirectoryd` no quedó validado en Colab porque el entorno
bloquea el montaje necesario para `launchd`.

## Transferencia de descriptores `fileport` (`emu_fileport.c` retirado)

[`fileport.rs`](../tahoe-run/nucleo/src/fileport.rs) implementa en Rust puro
(`#![forbid(unsafe_code)]`) la tabla circular local de 512 entradas y el formato
del nombre de socket Unix abstracto `\0tahoe.<owner>.fp.<pid>` con truncado
seguro. [`fileport_ffi.rs`](../tahoe-run/nucleo/src/fileport_ffi.rs) exporta
`emu_fileport_init` y `fileport_forked_child`, registra `fileport_makeport`
(430) y `fileport_makefd` (431), y opera el servidor `SOCK_SEQPACKET` con
`SCM_RIGHTS` para servir descriptores a otros procesos. Se eliminó
`tahoe-run/emu_fileport.c` y se retiró de `tahoe-run/build.sh`.

**Validación:** Colab x86_64 con RAM ampliada (commit base `f69ff60`, paquete
SHA-256 `7f0908bf78af264d0de689cad8914c2438cfa1844b0d2fcac53621476e3f9358`,
binario SHA-256 `3fa69c796b556339d1bc7583d054656840b8a10c867aedaabab973cce57f75e4`):
compilación completa sin avisos de Rust, 114 pruebas del núcleo aprobadas y
verificación `_Static_assert` de todos los layouts y constantes Linux
(`sockaddr_un`, `msghdr`, `cmsghdr`, `CMSG_SPACE`, `pthread_attr_t`). En
Recovery 26.6.2 (25G83) sin `launchd`, una prueba en Perl creó un fileport
(430), cerró el descriptor original, recuperó el descriptor localmente (431) y
desde un proceso hijo tras `fork()` (validando el servidor `SOCK_SEQPACKET` +
`SCM_RIGHTS` y la descripción compartida de archivo), y verificó los errores
`EINVAL` (22) con puerto inválido y `EBADF` (9) con descriptor inválido; la
suite de shell mantuvo 23/24 (`trap_cruzado`, código 139). Limitación: no se
probó la entrega de sockets desde `launchd` a servicios en Colab.

## Semáforos Mach/POSIX y sincronización `psynch` (`emu_sem.c` y `emu_psynch.c` retirados)

Se completó la migración de ambos módulos sobre la lógica ya existente en
[`mach_semaforo.rs`](../tahoe-run/nucleo/src/mach_semaforo.rs) y
[`rwlock.rs`](../tahoe-run/nucleo/src/rwlock.rs):

- [`sem_ffi.rs`](../tahoe-run/nucleo/src/sem_ffi.rs) exporta `sem_create`,
  `machsem_destroy` y `emu_sem_init`, registra las 6 trampas Mach (`33..39`) y
  las 8 syscalls BSD (`__semwait_signal` 334/423 y `sem_*` POSIX 268..273), y
  reemplaza `pthread_mutex`/`pthread_cond` por las esperas futex de
  [`candado.rs`](../tahoe-run/nucleo/src/candado.rs) (`CLOCK_MONOTONIC`,
  inmunes a `fork` directo). La normalización del nombre POSIX (`/tahoe-*`) y
  las banderas `O_CREAT`/`O_EXCL` viven en `mach_semaforo.rs` sin `unsafe`.
- [`psynch.rs`](../tahoe-run/nucleo/src/psynch.rs) (`#![forbid(unsafe_code)]`)
  implementa la tabla hash de 4.096 ranuras y la máquina de entregas/señales de
  `psynch_mutex*` y `psynch_cv*`. [`psynch_ffi.rs`](../tahoe-run/nucleo/src/psynch_ffi.rs)
  exporta `emu_psynch_init`, registra las 11 syscalls BSD (`297, 298, 301..308,
  312`), despacha `psynch_rw_*` directamente sobre `rwlock::Tabla` y usa
  esperas futex locales en pila.
- Se eliminaron `tahoe-run/emu_sem.c` y `tahoe-run/emu_psynch.c` y se retiraron
  de `tahoe-run/build.sh`.

**Validación:** Colab x86_64 con RAM ampliada (commit base `af8b766`, paquete
SHA-256 `1408cb43519a3d2f196389d022cc19e5bef220d335d03d11b116359dc4365c86`,
binario SHA-256 `4d7c30562900c7150e8bb52aa1c10d1bd81d066281cfc3afae6d413f95c22fd3`):
compilación completa sin avisos de Rust, 118 pruebas del núcleo aprobadas y
verificación ABI de `SEM_FAILED`, `O_CREAT`/`O_EXCL` y relojes Linux. En
Recovery 26.6.2 (25G83) sin `launchd`: `tools/macos/machprobe` compilado en
Colab aprobó (`MACH_PUERTOS_SEMAFOROS_OK`), una sonda Mach-O probó
`psynch_cvwait` de 8 argumentos con plazo de 10 ms devolviendo `-60`
(`ETIMEDOUT`), y una prueba en Perl validó `sem_open`/`sem_trywait` (`EAGAIN`
35)/`sem_post`/`sem_wait`/`sem_close`/`sem_unlink`, `EINVAL` (22) con handle
inválido, `psynch_mutexdrop`/`mutexwait`, `psynch_cvclrprepost` y `ESRCH` (3).
La suite de shell mantuvo 23/24 (`trap_cruzado`, código 139). Limitación: no se
probó contención multihilo intensa de `psynch_rw_*` bajo `WindowServer`/`launchd`
en Colab (bloqueado por montaje).

## Firma de código Mach-O y utilidades `/proc` (`emu_cs.c` retirado)

[`cs.rs`](../tahoe-run/nucleo/src/cs.rs) (`#![forbid(unsafe_code)]`) implementa
los parsers con comprobación de límites para binarios universales (rebanada
`x86_64`), cabeceras Mach-O 64 bits, `LC_CODE_SIGNATURE`, `LC_UUID`, `SuperBlob`,
`CodeDirectory` (estado `CS_OPS_STATUS`, plataforma Apple, `identity`/`teamID`),
`SHA-1`/`SHA-256` (FIPS 180-4) para `cdhash`, y análisis de `/proc/<pid>/stat` y
`cmdline`. [`cs_ffi.rs`](../tahoe-run/nucleo/src/cs_ffi.rs) exporta `proc_dir`
(recorriendo `/proc/<pid>/task` vía `SYS_getdents64` cuando el líder es zombi),
`exe_host_path`, `cs_file_platform`, `exe_uuid` y `emu_cs_init`, registrando
`csops` (169) y `csops_audittoken` (170). Se eliminó `tahoe-run/emu_cs.c` y se
retiró de `tahoe-run/build.sh`.

**Validación:** Colab x86_64 con RAM ampliada (commit base `38941a8`, paquete
SHA-256 `e6b3f755abbddb9940fb5fa7e83430ed8c17bebccd9ab800b9fddff4ff9ac8ed`,
binario SHA-256 `24764308d330f178a771979ddcd7d0b0061499ce91e8afc7e9a11059461186a7`):
compilación completa sin avisos de Rust, 122 pruebas del núcleo aprobadas y
comparación directa frente a `emu_cs.c` para `proc_dir` y `cs_file_platform`
sobre 5 archivos reales de Recovery (`/bin/bash`, `/bin/ls`, `/usr/bin/sw_vers`,
`/usr/bin/perl`, `/etc/hosts`). En Recovery 26.6.2 (25G83) sin `launchd`,
`codesign -dv /bin/ls` devolvió la firma y una prueba en Perl comprobó `csops`
para `STATUS` (`0x26000001`), `CDHASH`, `IDENTITY` (`com.apple.perl`), `BLOB`
(`ERANGE` 34 con búfer corto y lectura íntegra de 4.970 bytes), `PIDOFFSET` y
`EINVAL` (22) con operación desconocida. La suite de shell mantuvo 23/24
(`trap_cruzado`, código 139). Limitación: no se probó `csops_audittoken` desde
`securityd` bajo `launchd` en Colab.

## Modificación de archivos, `setattrlist`, `select` y E/S (`emu_fs2.c` retirado)

[`fs2.rs`](../tahoe-run/nucleo/src/fs2.rs) (`#![forbid(unsafe_code)]`) implementa
el parser completo de `setattrlist` (los 16 bits comunes en orden Darwin,
rechazando atributos no modificables o búferes cortos con `EINVAL`), la
decodificación de `utimes`/`select`/`pselect`, la traducción de `flock`, el
recorte de prefijos `/.resolve/<n>/` y el formato UUIDv4 de `gethostuuid`.
[`fs2_ffi.rs`](../tahoe-run/nucleo/src/fs2_ffi.rs) exporta `emu_fs2_init` y
registra las 35 syscalls BSD del módulo (`poll`, variantes `*at`, `setattrlist*`,
`mkdir`/`rmdir`/`unlink`/`rename`/`link`/`symlink`/`chmod`/`chown`, `chflags`,
`truncate`, `mkfifo`, `fsync`, `flock`, `readv`/`writev` con lectura segura de
`iovec` para diagnóstico, `utimes`, `select`/`pselect`, `gethostuuid`,
`getdtablesize`). Se eliminó `tahoe-run/emu_fs2.c` y se retiró de
`tahoe-run/build.sh`.

**Validación:** Colab x86_64 con RAM ampliada (commit base `005e987`, paquete
SHA-256 `0a5fc8ab88e6a89947bedadfb719144ff317e482e29680acf7b442dc5c5e690d`,
binario SHA-256 `87b16fb2c7a44022987258ae4df8581281e557e81794684ce99986e3e96aa064`):
compilación completa, 125 pruebas del núcleo aprobadas y verificación
`_Static_assert` de las constantes y layouts Linux (`stat`, `UTIME_OMIT`,
`LOCK_*`, `AT_*`, `SYS_newfstatat`, `SYS_renameat2`). En Recovery 26.6.2 (25G83)
sin `launchd`, una prueba integral en Perl validó `mkdir`, `chmod`, `utimes`,
`symlink`/`readlink`, `flock`, `renameatx_np` (`RENAME_EXCL` -> `EEXIST` 17 y
`RENAME_SWAP` intercambiando contenidos), `setattrlist` (cambio de modo y
rechazo `EINVAL` 22 con atributo no modificable), `gethostuuid` (bits UUIDv4),
`getdtablesize` (`10240`), `poll` y `select` sobre tubería y `unlinkat` con
`AT_REMOVEDIR`. La suite de shell mantuvo 23/24 (`trap_cruzado`, código 139).
Limitación: no se probó `setattrlist` sobre volúmenes APFS/FinderInfo bajo
servicios de `launchd` en Colab.

## Red, sockets, terminales (`termios`/`ioctl`), FSEvents y `coalition` (`emu_net.c` retirado)

[`net.rs`](../tahoe-run/nucleo/src/net.rs) (`#![forbid(unsafe_code)]`) implementa
la traducción de direcciones `sockaddr` (`AF_UNIX` con prefijo/recorte de
`TAHOE_ROOT`, `AF_INET`, `AF_INET6`), los mapas bidireccionales `DarwinTermios`
(72 bytes) ↔ `LinuxTermios` (60 bytes), la suma de comprobación y cabecera IPv4
de ICMP sin privilegios, la tabla `kev_vendor`, `pathconf` y las banderas de
retorno de `recvmsg`. [`net_ffi.rs`](../tahoe-run/nucleo/src/net_ffi.rs) exporta
`fsevents_open` y `emu_net_init`, registra las 27 syscalls BSD del módulo,
gestiona `SO_NOSIGPIPE` por descriptor de forma atómica y reserva búferes ICMP
de 64 KiB solo cuando el descriptor es un socket ICMP emulado (evitando TLS de
131 KiB por hilo). Se eliminó `tahoe-run/emu_net.c` y se retiró de
`tahoe-run/build.sh`.

**Validación:** Colab x86_64 con RAM ampliada (commit base `95b6c59`, paquete
SHA-256 `e48f018a82de7059c1cac30ce5010b4abc813a48c5813d8aa02c8a227d103ff3`,
binario SHA-256 `534050f2134a4391b0060d842ae52836fd97fccd88fc6e6c25210683a4e87d8f`):
compilación completa sin avisos de Rust, 128 pruebas del núcleo aprobadas y
verificación `_Static_assert` de todas las constantes y layouts Linux (`termios`,
banderas `iflag`/`oflag`/`cflag`/`lflag`, índices `c_cc`, `ioctl` TTY/red y
constantes de sockets). En Recovery 26.6.2 (25G83) sin `launchd`: una prueba en
Perl validó `AF_INET6` + `SO_REUSEADDR` + `SO_NOSIGPIPE` + `ENOPROTOOPT` (42),
`AF_UNIX` (`bind`/`listen`/`connect`/`accept`/`getsockname` con flujo de datos),
`AF_INET` UDP loopback (`sendto`/`recvfrom`), `PF_SYSTEM`/`SYSPROTO_EVENT` +
`SIOCGKEVVENDOR`, `FIONREAD` sobre tubería, `pathconf` (`32767` y `EINVAL` 22) y
`coalition` CREATE; una segunda prueba sobre PTY real validó `TIOCGETA`
(`38400 baud`), `FIODTYPE` (`3`) y `TIOCSWINSZ`/`TIOCGWINSZ` (`30x100`). La
suite de shell mantuvo 23/24 (`trap_cruzado`, código 139). Limitación: no se
probó `ping` ICMP real (requiere red/permisos ICMP) ni FSEvents/`configd` bajo
`launchd` en Colab.

## Consultas del sistema (`sysctl`), SMBIOS, procesos y rutas (`emu_sysctl.c` retirado)

[`sysctl.rs`](../tahoe-run/nucleo/src/sysctl.rs) (`#![forbid(unsafe_code)]`)
implementa la tabla estática de 87 OIDs de Darwin, la resolución y recorrido
ordenado de MIBs (`CTL_SYSCTL` `NEXT`/`NAME`/`OIDFMT`/`NAME2OID`), el lector
JSON plano de SMBIOS y tabla de placas (`smbios_target_por_modelo`), el
derivado FNV-1a de `kern.bootsessionuuid`, `struct vfsconf` (`devfs`/`apfs`/`tmpfs`),
`struct loadavg`, `struct xsw_usage`, el empaquetado de `struct kinfo_proc`
(648 bytes) y el parser de `/proc/net/route`.
[`sysctl_ffi.rs`](../tahoe-run/nucleo/src/sysctl_ffi.rs) exporta
`emu_sysctl_init`, `bsd_sysctl`, `smbios`, `smbios_target` y
`net_name_to_linux`, y registra la syscall BSD 202 (`sysctl`), incluyendo
`KERN_PROC_*`, `KERN_PROCARGS2`, `NET_RT_IFLIST`/`IFLIST2` (`getifaddrs`) y
`NET_RT_DUMP`. Se eliminó `tahoe-run/emu_sysctl.c` y se retiró de
`tahoe-run/build.sh`.

**Validación:** Colab x86_64 con RAM ampliada (commit base `bdaa219`, paquete
SHA-256 `9b068219d6f1c478ca923e6fce903e1aefca4d9acf3ce4cb101ebd1064b61564`,
binario SHA-256 `37a5151eeb8f806be5e47a8f515cc8731f5c5f29cb9ff6d7d5c0cd6c15f5ea89`):
compilación completa sin avisos de Rust, 131 pruebas del núcleo aprobadas y
verificación `_Static_assert` de `struct ifaddrs`, `struct sockaddr_ll`,
`AF_PACKET`, `IFF_*`, `_SC_*` y `CLOCK_BOOTTIME`. En Recovery 26.6.2 (25G83) sin
`launchd`: se ejecutaron `sw_vers`, `sysctl` (10 claves + `-a` + error en nombre
inexistente), `ps ax`, `ifconfig -a` (`lo0` y `en0`), `netstat -rn` y una sonda
directa en Perl de `syscall(202)` verificando `kern.ostype`, `name2oid`, búfer
corto (`ENOMEM` 12), nombre desconocido (`ENOENT` 2), `namelen=0` (`EINVAL` 22),
`KERN_PROC_PID` (648 bytes), `NET_RT_IFLIST` (476 bytes), `NET_RT_DUMP` (284
bytes) y `VFS_CONF` (`apfs` 40 bytes y tipo desconocido -> `ENOTSUP` 45). La
suite de shell mantuvo 23/24 (`trap_cruzado`, código 139). Limitación: no se
probó `kern.osvariant_status` escrito por `launchd` PID 1 ni `TAHOE_SMBIOS_FILE`
externo en Colab.

## Cola de eventos (`kqueue`/`kevent`) y workloops (`emu_kqueue.c` retirado)

[`kqueue.rs`](../tahoe-run/nucleo/src/kqueue.rs) (`#![forbid(unsafe_code)]`)
implementa los codecs de los tres layouts ABI de `struct kevent` (`kevent` 32 B,
`kevent64_s` 48 B y `kevent_qos_s` 72 B), la conversión de unidades/relojes de
`EVFILT_TIMER`, la validación y saturación de plazos `timespec`, las tablas de
señales de `EVFILT_SIGNAL`/`EVFILT_PROC`, la lógica de `EVFILT_USER`
(`NOTE_FFAND`/`FFOR`/`FFCOPY`), el rebote de `EVFILT_WORKLOOP` y la validación
de `kqueue_workloop_ctl`. [`kqueue_ffi.rs`](../tahoe-run/nucleo/src/kqueue_ffi.rs)
exporta `emu_kqueue_init`, `kq_workloop_fd`, `kq_workloop_try_free`, `kq_drain`
y `kq_apply_changes`, registra las 7 syscalls BSD (`362, 363, 369, 374, 375,
443, 530`), sustituye los `pthread_mutex`/`pthread_cond` y listas enlazadas
manuales por `Cerrojo`, esperas futex de `candado` y pools indexados, y elimina
el estado `__thread` pasando las opciones de `kevent` por valor. Se eliminó
`tahoe-run/emu_kqueue.c` y se retiró de `tahoe-run/build.sh`.

**Validación:** Colab x86_64 con RAM ampliada (commit base `ad6c075`, paquete
SHA-256 `3fe48bd8ba8e555d7e505fd1d523cefeefbd10d7f16e5596592fe0f7e780395a`,
binario SHA-256 `79c053ef2e9be61ab8ca632a5edcf467798a17300e0713ff848f230b00cd130a`):
compilación completa sin avisos de Rust, 134 pruebas del núcleo aprobadas y
verificación `_Static_assert` de `struct epoll_event` (12 B empaquetado),
`itimerspec`, `siginfo_t` (128 B) y constantes Linux (`EPOLL_*`, `EFD_*`,
`TFD_*`, `FIONREAD`, `waitid`, `SA_*`, `SYS_*`). En Recovery 26.6.2 (25G83) sin
`launchd`, una prueba en Perl (`RECOVERY_KQUEUE_OK`) validó `kqueue`, plazo
inválido (`EINVAL` 22), `EV_DELETE` inexistente (`EV_ERROR` + `ENOENT` 2),
`EVFILT_READ` sobre tubería (`FIONREAD = 5`), `EVFILT_USER` con disparo pegajoso
mientras estaba deshabilitado entregado al hacer `EV_ENABLE` (`fflags = 0x55`),
`EVFILT_TIMER` de 20 ms, `EVFILT_PROC` (`NOTE_EXIT|NOTE_EXITSTATUS`, salida 7),
`EVFILT_SIGNAL` (`SIGUSR1` vía `sig_forward`) y `kqueue_workloop_ctl` (`CREATE`,
`EEXIST` 17, `ENOTSUP` 45, `DESTROY`, `ENOENT` 2). La suite de shell mantuvo
23/24 (`trap_cruzado`, código 139). Limitación: no se ejercitó `EVFILT_FS` ni
`EVFILT_WORKLOOP` bajo `launchd`/`WindowServer` en Colab.

## Herramientas Mach-O invitadas (`tools/macos/*.c` retirados) y prueba Vulkan (`test/run_add_arrays.c` retirado)

- Las 5 herramientas y sondas Mach-O invitadas de `tools/macos/` se reescribieron
  en Rust `#![no_std]` `#![no_main]` ([`machprobe.rs`](../tools/macos/machprobe.rs),
  [`signalprobe.rs`](../tools/macos/signalprobe.rs),
  [`signaljumpprobe.rs`](../tools/macos/signaljumpprobe.rs),
  [`spawnprobe.rs`](../tools/macos/spawnprobe.rs) y
  [`decmpfs.rs`](../tools/macos/decmpfs.rs)). [`tools/macos/build.sh`](../tools/macos/build.sh)
  y el trabajo `pruebas-invitadas` de [`.github/workflows/metal2vulkan.yml`](../.github/workflows/metal2vulkan.yml)
  compilan ahora con `rustc --target x86_64-apple-darwin -O -C panic=abort` y el
  enlazador `rust-lld` (`ld64.lld`) sobre los mismos stubs `.tbd` mínimos sin SDK
  de Apple. En `signaljumpprobe.rs`, `_sigsetjmp` se invoca directamente desde el
  marco de pila activo mediante ensamblador en línea con estado en atómicos
  estáticos. Se eliminaron los 5 archivos `.c` de `tools/macos/`.
- La prueba de cómputo Vulkan `test/run_add_arrays.c` se reemplazó por el paquete
  Rust [`test/run_add_arrays/`](../test/run_add_arrays/src/main.rs) usando `ash`
  (carga dinámica de `libvulkan.so.1`, sin cabeceras C de Vulkan) y se actualizó
  [`README.md`](../README.md). Se eliminó `test/run_add_arrays.c`.

**Validación:** Colab x86_64 con RAM ampliada (commit base `0765b96`, paquete
SHA-256 `51cfd29ec3c80ace04392d5690bc33c4df5889a10b49f05f68b3af148057d94b`,
binario `tahoe-run` SHA-256 `79c053ef2e9be61ab8ca632a5edcf467798a17300e0713ff848f230b00cd130a`):
`bash tools/macos/build.sh` generó los 5 ejecutables `Mach-O 64-bit x86_64` y
todos se ejecutaron en Recovery 26.6.2 (25G83) sin `launchd` con resultado exacto:
`MACH_PUERTOS_SEMAFOROS_OK`, `SENALES_MASCARAS_SIGINFO_OK`,
`SIGLONGJMP_REPETIDO_OK veces=24 internas=12`, `SPAWN_FD_ALTO_OK` /
`SPAWN_SIN_TRUNCAR_OK`, y `decmpfs` (`descomprimidos 3, con error 0` cubriendo
tipo 1 sin comprimir, tipo 3 zlib real vía `compression_decode_buffer` de
`libcompression.dylib` y tipo 7 LZVN crudo `0x06`, más cabecera inválida con
salida `1` y `con error 1`). En `test/run_add_arrays`: `cargo test` (1/1) y
`cargo build --release` sin avisos, y ejecución real sobre `test/add_arrays.vulkan1.2.spv`
con Mesa `llvmpipe` (Vulkan 1.4, `mesa-vulkan-drivers`):
`pipeline de cómputo creado` y `OK: 64/64 correctos (c[0]=1000 c[1]=1003 c[63]=1189)`.
También aprobó `test/sud` (`getpid Darwin: 4242; syscall desconocida: -38; intercepciones: 2`),
134 pruebas de `nucleo` y 23/24 en la suite de shell (`trap_cruzado`, código 139).
Limitación: `run-add-arrays` se validó sobre `llvmpipe` por software en Colab
(sin GPU física Intel/AMD) y `signalprobe e` (SIGINT externa desde proceso padre)
no se ejecutó en este lote.

## Sistema de archivos, memoria, `xattr`, `getattrlist` y volúmenes (`emu_fs.c` retirado)

[`fs.rs`](../tahoe-run/nucleo/src/fs.rs) (`#![forbid(unsafe_code)]`) implementa
la conversión de números de dispositivo (`darwin_dev`), alias `/dev/ttysNNN` y
discos emulados `/dev/[r]diskN[sM]`, rutas del driver Metal (`TAHOE_METAL`),
resolución canónica de *firmlinks*, traducción de banderas `mmap`/`lseek`
(`SEEK_HOLE` ↔ `SEEK_DATA`), `access_extended`, `flock` (`fcntl`) y `xattr`,
parser de `/proc/self/mountinfo` con escapes octales, codificador de entradas
`getdirentries64`, empaquetado de atributos de objeto y volumen para
`getattrlist`/`fgetattrlist`/`getattrlistbulk`, decodificación de fixups de
`map_with_linking_np` y dispersión `fid_hash`.
[`fs_ffi.rs`](../tahoe-run/nucleo/src/fs_ffi.rs) exporta los 16 símbolos de
frontera (`emu_fs_init`, `emu_fs_xattr_init`, `darwin_dev`, `guest_uid`/`gid`,
`tahoe_host_passthrough`, `tahoe_dev_alias`, `sys_volume_present`,
`sys_volumes_mount`, `tahoe_metal_path`/`guest`, `tahoe_flags_fd`/`path`,
`vfs_fsids`, `populate_data_volume`, `data_log_storage`), registra las 43
syscalls BSD del módulo y reemplaza los arreglos globales sin sincronización y
recorridos `opendir`/`readdir` por `Cerrojo` y `SYS_getdents64`. Se eliminó
`tahoe-run/emu_fs.c` (1.638 líneas) y se retiró de `tahoe-run/build.sh`.

**Validación:** Colab x86_64 con RAM ampliada (commit base `0204103`, paquete
SHA-256 `f3ebec0721161f243a7afbe0c6b70f161c864cf0db6b15a3342b5e2bc3f691b8`,
binario SHA-256 `05aaf0f1efe3014d4493f3c5b52ebe3e332388e5cd56e77b3049a077e5bd4a1c`):
compilación completa sin avisos de Rust, 137 pruebas del núcleo aprobadas y
verificación `_Static_assert` de `struct stat` (144 B), `struct statfs` (120 B),
`struct statx` (256 B), `struct flock` (32 B) y constantes/syscalls Linux. En
Recovery 26.6.2 (25G83) sin `launchd`: `ls -la /dev`, `df -h /` (`/dev/disk1s1`),
`stat / /dev/disk1s1 /bin/ls` y sonda en Perl (`RECOVERY_FS_OK`) validando
`pread`/`pwrite`, `lseek` (`SEEK_HOLE=3` / `SEEK_DATA=4`), `fcntl` (`F_GETPATH`,
`F_DUPFD_CLOEXEC`, `F_DUPFD 10240 -> EINVAL`, `F_SETLK`/`F_GETLK`), `dup2 10240 -> EBADF`,
`fsetxattr`/`fgetxattr`/`flistxattr`/`fremovexattr` (`ENOATTR` 93),
`getattrlist`/`fgetattrlist`/volumen (`fstype=0x1c`, atributo no soportado ->
`ENOTSUP` 45), `fsgetpath(2) -> "/"`, `faccessat`, `mount` (`MNT_UPDATE /` -> 0,
desconocido -> `ENOTSUP` 45) y `unmount / -> EBUSY` (16). La suite de shell
mantuvo 23/24 (`trap_cruzado`, código 139). Limitación: `sys_volumes_mount`,
`mount(tmpfs)` y `populate_data_volume` con montajes reales bajo `launchd` no
pudieron ejercitarse en Colab por bloqueo de montajes.

## Puertos Mach compartidos, colas, notificaciones, `kobj`, `rmap` y `mk_timer` (`emu_port.c` retirado)

[`port.rs`](../tahoe-run/nucleo/src/port.rs) (`#![forbid(unsafe_code)]`) completa
la lógica pura de `emu_port.c` junto a `mach_puerto.rs`, `mach_cola.rs`,
`mach_derechos.rs`, `mach_notificacion.rs` y `mensaje.rs`: constantes del diseño
de la región compartida, dispersión por cubetas, bits `MACH_PORT_TYPE_*`, cálculo
de referencias (`port_get_refs`), empaquetado de atributos (`port_get_attributes`),
análisis de `/proc/<pid>/stat` y `/proc/<pid>/status`, filtrado imprimible de
`/var/run/syslog`, herencia `TAHOE_SP*`/`TAHOE_REG`, reserva alineada `rmap`,
recorrido de descriptores OOL (conservando la compatibilidad documentada de
`PuertoConGuarda`), mensajes `mk_timer`/`vfs_event_signal` y nombres abstractos
de sockets. [`port_ffi.rs`](../tahoe-run/nucleo/src/port_ffi.rs) exporta los 50
símbolos de frontera y registra las 27 trampas Mach y la syscall BSD
`task_read_for_pid` (539). Conserva la invariante de
[`migracion-mach-rust.md`](migracion-mach-rust.md): nunca forma referencias Rust
`&`/`&mut` sobre la región `MAP_SHARED` `Shm` (solo punteros crudos bajo
`candado::tomar`/`soltar` y snapshots por valor), elimina el TLS `__thread` de
notificaciones y reemplaza `glob` por `SYS_getdents64`. Se eliminó
`tahoe-run/emu_port.c` (1.743 líneas) y se retiró de `tahoe-run/build.sh`.

**Validación:** Colab x86_64 con RAM ampliada (commit base `9eb21f0`, paquete
SHA-256 `6ba2c7b0baf91a3c8880197b5f289d6af1f873cb8753fe58eabd767021034e48`,
binario SHA-256 `bde9eda32659553a53cec8d7cde5a916848868f1dddb966cff0d263e9c16461f`):
compilación completa sin avisos de Rust, 142 pruebas del núcleo aprobadas y
verificación `_Static_assert` de `sockaddr_un`, `itimerspec`, `pthread_t`,
`pthread_key_t` y constantes/syscalls Linux. En Recovery 26.6.2 (25G83) sin
`launchd`: `machprobe` (`MACH_PUERTOS_SEMAFOROS_OK`), `spawnprobe`
(`SPAWN_FD_ALTO_OK`/`SPAWN_SIN_TRUNCAR_OK`), `ps ax`, `sw_vers` y una sonda
Mach-O adicional (`RECOVERY_PORT_EXTRA_OK`) validando `mach_port_construct`,
`mach_port_get_attributes` (`LIMITS_INFO` y `GUARD_INFO`), `mach_port_unguard`
(guarda errónea -> `4` y válida -> `0`), `mach_port_type` (`0x30000` y nombre
inválido -> `KERN_INVALID_NAME` `15`), conjuntos (`allocate`/`insert_member`/
duplicado `KERN_INVALID_RIGHT` `17`/`extract_member`), `task_for_pid` (propio
`0x103` y PID inválido -> `5`), `pid_for_task`, `thread_get_special_reply_port`,
`mach_generate_activity_id`, `mk_timer_create`/`cancel`/`destroy` y
`mach_port_destruct`. La suite de shell mantuvo 23/24 (`trap_cruzado`, código
139). Limitación: el recolector entre procesos en carga prolongada,
`PORT_DESTROYED` con `launchd` PID 1 y `EVFILT_FS` bajo servicios de `launchd`
no pudieron ejercitarse en Colab por bloqueo de montajes.

## Procesos, hilos, señales diferidas, `posix_spawn`, workqueues y diagnóstico (`emu_proc.c` retirado)

[`proc.rs`](../tahoe-run/nucleo/src/proc.rs) (`#![forbid(unsafe_code)]`) reúne
la lógica pura de `emu_proc.c` junto a `senales.rs`, `marco_senal.rs`,
`entrega_senal.rs`, `marcos_activos.rs` y `spawn.rs`: traducción de opciones
`wait4`, recursos `RLIMIT_*` y valores `RLIM_INFINITY`, conversión de
`itimerval`, `ptrace` permitido (`PT_DENY_ATTACH`/`PT_SIGEXC`), parseo de
`#!` (*shebang*), inspección de binarios universales Mach-O (`x86_64`),
saneamiento de nombres `/dev/shm`, prioridades de *workqueues* y *workloops*,
análisis de `/proc/meminfo` (`memorystatus`) y coincidencia de nombres de
procesos para trazas selectivas. [`proc_ffi.rs`](../tahoe-run/nucleo/src/proc_ffi.rs)
exporta los 19 símbolos de frontera (`emu_proc_init`, `darwin_sig_to_linux`,
`emu_signal_mask`, `emu_signal_epilogue`, `emu_signal_thread_enter`/`done`,
`trace_file_on`, `diag_*`, `msg_trace`, `wq_*_workloop`, `dispatch_queue_offset`),
registra todas las syscalls BSD de procesos, hilos (`bsdthread_*`), *workqueues*
(`workq_*`), `posix_spawn`/`execve`, `fork`/`wait4`, `sigaction`/`sigreturn`/
`sigaltstack`, `shm_*` y diagnóstico, gestiona el estado por hilo mediante
`pthread_key_create` y `Cerrojo`/`candado`, y sustituye `sigsetjmp` por la
invocación directa a `__sigsetjmp` en ensamblador en línea desde el marco
activo del hilo. Se eliminó `tahoe-run/emu_proc.c` (2.053 líneas) y se retiró
de `tahoe-run/build.sh`.

**Validación:** Colab x86_64 con RAM ampliada (commit base `38bc7f8`, paquete
SHA-256 `8341453c01eb72be663efd08fde0d351b381b6be81cc4468d7ffd2be8d3aea80`,
binario SHA-256 `cce49f14f18cf874eb06c6937de967c09a662b9f5d556356a9bbc75ba7e6d90b`):
compilación completa sin avisos de Rust, 145 pruebas del núcleo aprobadas y
verificación `_Static_assert` de `ucontext_t` (`gregs` +40, `fpregs` +224,
`uc_sigmask` +296), `struct rusage` (144 B), `struct rlimit` (16 B),
`struct itimerval` (32 B), `posix_spawn_file_actions_t`, `posix_spawnattr_t` y
`sigjmp_buf`. En Recovery 26.6.2 (25G83) sin `launchd`: las 4 sondas Mach-O
(`signalprobe`, `signaljumpprobe`, `spawnprobe`, `machprobe`) aprobaron, y una
sonda en Perl (`RECOVERY_PROC_OK pid=80954 cur=10240 max=1048576`) validó
`pipe` + `fork` + `wait4` (estado 42), `getrlimit` (`RLIMIT_NOFILE` y recurso
inválido -> `EINVAL` 22), `getrusage`, `setitimer`/`getitimer`, `sigaction(9)`
-> `EINVAL` (22), `kill(0)` y señal inválida -> `EINVAL` (22), `ptrace`
(`PT_DENY_ATTACH` -> 0 y operación no permitida -> `EPERM` 1), `umask` y
`posix_spawn` (`/bin/echo`). La suite de shell mantuvo 23/24 (`trap_cruzado`,
código 139). Limitación: el *pool* de *workqueues*/*workloops* bajo carga
multihilo de `launchd`/`WindowServer` no pudo ejercitarse en Colab por bloqueo
de montajes.

## Mach IPC (`mach_msg2`) e IOKit (`emu_mach.c` y `emu_iokit.inc` retirados)

[`iokit.rs`](../tahoe-run/nucleo/src/iokit.rs) (`#![forbid(unsafe_code)]`) reúne
la lógica pura de IOKit y los auxiliares sin FFI de `emu_mach.c`: conversión de
GUID a orden EFI, generación del bloque EDID 1.4 de 128 bytes, parseo de
`TAHOE_GPU=vvvv:dddd`, herencia de clases IOKit, planos del registro, tabla MIG
de `device.defs` (2800..2890), validación y cálculo de tamaño del búfer de
cursor de `IOFramebufferUserClient`, extracción de textos XPC (`msg_texts`),
parsers de `/proc/<pid>/stat` y `/proc/self/maps`, validación de rangos de
`mach_vm_copy`, disposiciones de `mach_port_extract_right` y tabla de
`thread_policy_get`. [`iokit_ffi.rs`](../tahoe-run/nucleo/src/iokit_ffi.rs)
implementa el registro completo de E/S (`IOService`, `IODeviceTree`, `IOPower`),
codecs binario y XML de `OSSerialize`, diccionarios de coincidencia, iteradores,
notificaciones, discos virtuales APFS/NVRAM EFI, pantalla `IONDRVFramebuffer` y
los 10 *user clients* (`AppleSMC`, `IOHIDSystem`, `IOHIDEventDriver`,
`AppleLIFSUserClient`, `IOWatchdog`, `EndpointSecurityDriver`,
`AppleAPFSContainer`, `AppleGPUWrangler`, `IONDRVFramebuffer`, `IOSurfaceRoot`)
junto con `iokit_user_client_trap` (trampa 100), protegiendo el registro y las
colas HID con `Cerrojo` y sin dereferenciar direcciones del invitado.
[`mach_ffi.rs`](../tahoe-run/nucleo/src/mach_ffi.rs) exporta `emu_mach_init` y
`mach_rx_message`, atiende `mach_msg2` (trampa 47) y todas las rutinas MIG de
`host`, `task`, `thread`, `mach_port`, `mach_vm`, `clock`, `processor_set` y
`semaphore` reutilizando directamente `mach_mig`, `mach_recepcion`,
`mach_planificacion` y `mensaje`, con búferes TLS por hilo mediante
`pthread_key_create`. Se eliminaron `tahoe-run/emu_mach.c` (1.239 líneas) y
`tahoe-run/emu_iokit.inc` (2.302 líneas) y se retiraron de `tahoe-run/build.sh`.

**Validación:** Colab x86_64 con RAM ampliada (commit base `bdf5515`, paquete
SHA-256 `f00395c8e94698d4b681f7590e0eb794d04caa67f8112fe142af9a1cf0ff3a57`,
binario SHA-256 `83c9fede6d3985bc8fb6b13c59b1d392b5429b96f36b53beab08a5f11d4d7758`,
log en [`tools/colab/logs/mach_iokit.out`](../tools/colab/logs/mach_iokit.out)):
compilación completa sin avisos de Rust, 148 pruebas del núcleo aprobadas y
verificación `_Static_assert` de `struct stat`, `struct statfs`, `sockaddr_un`,
`mremap`, `sysconf` y syscalls Linux (más `const _` en Rust de `FbShmem`,
`FbPixInfo`, `FbModeDesc` y `SfResult`). En Recovery 26.6.2 (25G83) sin
`launchd`: `sw_vers`, `ps ax`, `machprobe` (`MACH_PUERTOS_SEMAFOROS_OK`),
`spawnprobe`, `/usr/sbin/ioreg` real (`IODeviceTree` y `IOService -c
AppleAPFSVolume`) y una sonda Mach-O dedicada (`RECOVERY_MACH_IOKIT_OK`) que
verificó `host_info` (normal e inválido -> `4`), `host_statistics`/`64`,
`clock_get_time`, `task_info(TASK_AUDIT_TOKEN)`, `mach_vm_copy` (solapado y
dirección inválida -> `1`), `mach_vm_read`/`read_overwrite`,
`mach_port_extract_right` (válido e inválido -> `15`), `thread_policy_set/get`,
`MIG_BAD_ID` (`-303`), `io_server_version`, `io_registry_get_root_entry`,
`from_path` (existente y `kIOReturnNotFound`), `AppleSMC` selector 2 (`0x84`) e
`IOSurfaceRoot` selector `0xd` + trampa 100 (válida y no soportada ->
`0xe00002c7`). La suite de shell mantuvo 23/24 (`trap_cruzado`, código 139).
Limitación: los *user clients* gráficos (`IONDRVFramebuffer`, `IOHIDSystem`,
`IOHIDEventDriver`, `AppleGPUWrangler`) y `IOSurface` entre procesos bajo
`WindowServer`/`launchd` no pudieron ejercitarse en Colab por bloqueo de
montajes y ausencia de entorno gráfico interactivo.

## Núcleo principal, cargador y despachador `SIGSYS` (`tahoe_run.c` retirado — 100 % Rust)

[`runtime.rs`](../tahoe-run/nucleo/src/runtime.rs) (`#![forbid(unsafe_code)]`)
implementa en Rust puro toda la lógica determinista del cargador y del
despachador principal: reubicación `dyld_cache_slide_info2` (`rebase_chain_v2` y
`apply_slide_v2_buf`), decodificación de `SGDT`/`SIDT` bajo UMIP, coincidencia
de patrones `sidt [rsp-0x10]`/`[rbp-0x10]` para el parcheo de CPU, serialización
de `proc_bsdinfo` (136 B) y `proc_bsdshortinfo` (64 B), análisis de
`/proc/<pid>/stat`, `/proc/<pid>/status` y `/etc/passwd`, lectura de cabeceras
Mach-O (FAT + `mach_header_64`), limpieza de prefijos `/.resolve/` y
`TAHOE_ROOT`, los 32 alias `*_nocancel` y el filtro `tahoe-watch-path`.

[`main_ffi.rs`](../tahoe-run/nucleo/src/main_ffi.rs) (`#![deny(unsafe_op_in_unsafe_fn)]`)
reemplaza por completo `tahoe-run/tahoe_run.c` (1.398 líneas):
- `global_asm!` (sintaxis AT&T x86_64) implementa el bloque TLS por hilo en
  `.tbss` (`tahoe_core_tls`, seguro dentro de manejadores de señal), la función
  variádica `logf_` conforme a la ABI SysV (enteros en registros/pila y
  flotantes XMM en `tahoe_vlogf`), el restaurador exento de 16 bytes
  `tahoe_restorer` y los saltos `tahoe_enter_asm`/`tahoe_jump_guest_thread`.
- Mapea `dyld_shared_cache`, su región dinámica v3 y sus subcachés mediante
  `SYS_getdents64` (sin `glob` ni `getpwuid`, eliminando el aviso de NSS en
  enlace estático), parchea `sidt`, construye el `commpage`, carga `dyld` y el
  ejecutable Mach-O, arma la pila inicial, inicializa todos los subsistemas de
  `nucleo`, instala `PR_SET_SYSCALL_USER_DISPATCH` y atiende `on_sigsys`,
  `on_sigsegv` y `on_sigill`.
- [`gen_sysnames.py`](../tahoe-run/gen_sysnames.py) añade `--rust` para emitir
  `tahoe-run/sysnames.rs`, que [`nucleo/build.rs`](../tahoe-run/nucleo/build.rs)
  copia a `OUT_DIR` (o sustituye por un respaldo cuando se ejecuta
  `cargo test --lib` sin XNU).
- [`tahoe-run/build.sh`](../tahoe-run/build.sh) compila `nucleo` y enlaza
  `tahoe-run` como ELF estático sin PIE (`Type: EXEC`, `0x4023b0`) sin ningún
  archivo `.c`. Se eliminó `tahoe-run/tahoe_run.c`, con lo que **no queda
  ningún archivo `.c` ni `.inc` activo en todo el repositorio** (los parches
  archivados bajo `docs/parches-sin-validar/` permanecen inactivos;
  `tahoe-run/tahoe.h` y `tahoe-run/nucleo.h` se conservan únicamente como
  referencia documental de la ABI histórica y no participan en la compilación).

**Validación:** Colab x86_64 con RAM ampliada (commit base `92e456d`, paquete
SHA-256 `fb7d4aa0847a777e365ddd6944227b118c656b239330e6df9abebe2ec6345292`,
binario SHA-256 `0f0503ef2f922c41d8f96ccea1674bb94dad454f4fdb3731841a4cc8245f692c`,
sonda en [`tools/colab/sondas/runtime_rust.sh`](../tools/colab/sondas/runtime_rust.sh),
log en [`tools/colab/logs/runtime_rust.out`](../tools/colab/logs/runtime_rust.out)):
- Compilación completa con 0 avisos de Rust, 0 avisos de Clang y 0 avisos de
  enlace estático; ELF verificado (`EXEC`, `Entry point address: 0x4023b0`,
  `statically linked`).
- `cargo test --lib` en `tahoe-run/nucleo`: **154/154 pruebas aprobadas**
  (incluidas 5 pruebas puras en `runtime.rs` y `tls_restorer_y_logf_variadica`
  en `main_ffi.rs` con >6 argumentos enteros/cadena y flotantes).
- Verificación ABI `RUNTIME_ABI_OK` (`PR_SET_SYSCALL_USER_DISPATCH`,
  `ADDR_NO_RANDOMIZE`, `RLIMIT_NOFILE`, `stack_t`, `ucontext_t`, `siginfo_t`,
  `struct stat`, `struct rusage`, `makedev(1, 3) == 259`, syscalls y `sysconf`).
- En Recovery 26.6.2 (25G83) sin `launchd`: aprobaron las 5 sondas Mach-O de
  `tools/macos/bin/` (`machprobe`, `signalprobe`, `signaljumpprobe`,
  `spawnprobe`, `decmpfs`), `sw_vers` (`macOS 26.6.2 25G83`), `ps ax`,
  `/usr/sbin/ioreg -p IODeviceTree -d 2` y la sonda dedicada de 25 comprobaciones
  `RECOVERY_RUNTIME_RUST_OK` (`getpid`, `thread_selfid`, `issetugid`, `getlogin`
  normal y `ERANGE`, `getentropy`, `shared_region_check_np`, `reboot` fuera de
  PID 1 -> `EPERM`, `open("/dev/console")`, `close(10240)` -> `EBADF`,
  `proc_info` en sabores `LISTPIDS`/`BSDINFO`/`SHORTBSDINFO`/`UNIQ`/`BSDINFOWITHUNIQID`/
  `COALITION`/`EINVAL`, y trampas Mach `task`/`thread`/`host_self`,
  `mach_timebase_info`, `mach_vm_allocate`/`purgable`/`protect`/`deallocate`).
- Pruebas del anfitrión en Rust: `test/sud` (`getpid Darwin: 4242; syscall
  desconocida: -38; intercepciones: 2`) y `test/run_add_arrays` (`cargo test`
  1/1 y cómputo Vulkan sobre `llvmpipe`: `OK: 64/64 correctos`).
- Suite de shell (`tools/probar-shell.py`): **23/24 aprobados**, fallo conocido
  `trap_cruzado(139)`, 0 regresiones nuevas.
- Limitación: `launchd` como PID 1, `tools/shell_survey.sh` con servicios y el
  arranque gráfico completo no se ejecutaron en Colab porque el entorno bloquea
  los montajes requeridos; para repetirlo en un anfitrión Linux compatible:
  `TAHOE_ROOT=/ruta/a/Recovery-extraida tools/macos-shell.sh --launchd -c 'launchctl list'`
  y `TAHOE_ROOT=/ruta/a/Recovery-extraida tools/shell_survey.sh`.

## Política de seguridad

Rust seguro por defecto. `unsafe` se admite únicamente en componentes concretos
que lo necesiten para FFI, memoria invitada o contexto de CPU, con precondiciones
`SAFETY` documentadas y una interfaz segura hacia el resto. No extenderlo por
comodidad ni presentar la frontera C restante como memoria segura.
La prioridad actual es shell y servicios, sin desarrollo gráfico.

## Orden de trabajo

1. Funciones puras de conversión y validación, con pruebas de equivalencia.
2. Parsers de estructuras invitadas sobre slices comprobados, dejando el acceso
   a memoria en una frontera explícita y pequeña.
3. Propiedad de recursos y limpieza de errores, migrando un subsistema cada vez.
4. Concurrencia y servicios Mach/IOKit, después de fijar sus invariantes y pruebas.

Cada cambio debe pasar CI y repetir shell/launchctl con Recovery antes de
considerarse validado funcionalmente. No trasladar `unsafe` de C a Rust sin
reducir ni documentar sus precondiciones. Mantener la ABI estable durante la
transición y no mezclar la migración con cambios funcionales no relacionados.
