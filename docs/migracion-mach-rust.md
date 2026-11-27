# Migración completa del subsistema Mach a Rust

## Objetivo solicitado

Migrar toda la implementación de compatibilidad Mach, no sólo parsers. Linux
continúa siendo el kernel; no se ejecuta XNU. La migración no se declara
terminada mientras C conserve lógica Mach propia. Durante la transición se
mantienen el ABI Darwin, el formato de la región compartida y las llamadas
existentes para poder comparar regresiones.

## Inventario de alcance

- `emu_port.c`: tabla/índice de puertos, derechos send/receive/send-once,
  conjuntos, guardas, contextos, colas, traslado de derechos/descriptores,
  notificaciones, recolector al morir procesos, kobjects, puertos especiales,
  vigilancia de exec/VFS y temporizadores Mach.
- `emu_mach.c`: mach_msg2, recepción y trailers, codecs MIG, políticas y
  consultas host/task/thread, memoria virtual/entradas de memoria, clock y
  creación de semáforos.
- `emu_sem.c`: semáforos y sus esperas/señalización.
- `emu_psynch.c`: sincronización que implementa las primitivas del userland;
  revisar la frontera BSD/Mach sin omitirla del inventario.
- `tahoe_run.c` y `emu_proc.c` (ambos ya migrados a `runtime.rs`/`main_ffi.rs` y `proc_ffi.rs`): traps Mach registrados allí y soporte de
  tareas/hilos. La recepción Linux de SIGSYS y el contexto CPU se separan de la
  lógica de trap en Rust.
- `nucleo/src`: revisar también el Rust ya existente (`mensaje`, `candado`,
  `desborde`, `rwlock`), no asumir que sus bloques unsafe son necesarios o
  correctos sólo por existir.

IOKit/MIG que consume puertos sigue como subsistema consumidor: sus adaptadores
no justifican dejar la lógica de derechos/colas en C. No se desarrolla interfaz
gráfica en esta tarea.

## Política de unsafe

Rust seguro por defecto. Los módulos de lógica/estado/codecs prohíben unsafe.
Si una frontera requiere punteros FFI, atomics en mmap compartido, syscall Linux
o contexto CPU, se documentan tamaño, alineación, validez, propiedad, exclusión
mutua y duración. No crear referencias Rust aliasadas a memoria que otro proceso
puede modificar: primero diseñar el protocolo de exclusión y el layout.
Los atributos de exportación de símbolos se aíslan y justifican por ABI.

## Criterio de cierre

- Inventario completo de funciones migradas; cero lógica Mach propia restante
  en C, o excepciones de frontera enumeradas y justificadas.
- Pruebas Rust de estados, límites, derechos, errores, concurrencia y mensajes
  malformados; comparación de layouts C/Rust durante la transición.
- Compilación y pruebas del núcleo en CI; para los cambios locales, validación en
  [Colab x86_64](../CLAUDE.md#compilación-y-pruebas-del-emulador).
- Regresión real shell, spawn, señales, launchctl y servicios con Recovery.
- No sustituir funciones por stubs de éxito ni presentar un refactor parcial
  como implementación completa.

Estado actual: **código 100 % migrado a Rust (0 archivos `.c`/`.inc` activos)**;
validado en Colab con 154 pruebas del núcleo, las 5 sondas Mach-O de
`tools/macos/`, `RECOVERY_MACH_IOKIT_OK`, `RECOVERY_RUNTIME_RUST_OK`,
`/usr/sbin/ioreg` real y 23/24 en la suite de shell (`trap_cruzado`, código 139).
La validación de servicios bajo `launchd` PID 1 sigue pendiente de un entorno
Linux que permita los montajes bloqueados en Colab.

### Corte de notificaciones (sin compilación ni ejecución local)

`mach_notificacion.rs` prohíbe unsafe y decide registro, reemplazo, cancelación,
armado/rearmado de SEND_POSSIBLE, sync/qlimit, DEAD_NAME inmediato, consumo de
NO_SENDERS y devolución PORT_DESTROYED (incluida la guarda de servicio).
`mach_notificacion_ffi.rs` exporta exclusivamente valores; no recibe punteros.
Usa `deny(unsafe_code)` con excepciones sólo para `unsafe(no_mangle)`, justificadas
por símbolos únicos y ABI espejo; no hay bloques unsafe nuevos.
Se reutiliza `Sport` y se copian entradas dnreq/spreq sin cambiar el ABI shm.
Assertions C/Rust fijan los layouts del plan y de las entradas.

Se conserva explícitamente la conducta previa: NO_SENDERS no se dispara al
registrarlo (sync se conserva como argumento); tabla de peticiones llena y
variante desconocida siguen devolviendo éxito; los avisos se consumen aunque
la pila TLS esté llena; flush sigue siendo LIFO. No se pretende corregir estas
diferencias con XNU en este corte. El contador spn usa saturación defensiva en
Rust (no afecta estados válidos: su máximo es MAXSP=1024).

Tests añadidos: armado, consumo único, rearmado/reemplazo/cancelación, sync con
cola llena/disponible, no-senders con/sin holders, devolución con guarda,
nombres muertos, errores y límites de las colas. Se añade un codec seguro de
mensajes de notificación (SEND_ONCE, DEAD_NAME, NO_SENDERS, SEND_POSSIBLE y
PORT_DESTROYED), con pruebas de bytes y layout. Estas pruebas nuevas no se han
ejecutado localmente: quedan compilación y regresiones en Actions.

C pendiente en `emu_port.c`: lock, lookup y recorridos de tablas, snapshots y
commit de campos, pila TLS/flush y serialización de mensajes, copyin/copyout,
poke/syscalls, destrucción de mensajes/derechos, recolector, kobjects, puertos
especiales y temporizadores. La selección de cuándo hay bloqueo de envío o
hueco de recepción sigue en la integración con los planes de cola. No es el
cierre de todas las funciones C ni de la migración Mach.

### Recepción y validación externa

`mach_recepcion.rs` migra la transformación de cabecera, RCV_LARGE_IDENTITY y
los trailers LP64 (credenciales, audit token y contexto). El core prohíbe unsafe;
la FFI trabaja por valor. Copyout, descriptores y efectos de derechos siguen en C.
Este corte nuevo aún requiere Actions y prueba del artefacto resultante.

El artefacto del commit `f21c75d`, compilado en Actions `42862094692`, se ejecutó
con Recovery Tahoe: `MACH_PUERTOS_SEMAFOROS_OK` (incluye envío/recepción, timeout y
destrucción), `SENALES_MASCARAS_SIGINFO_OK`, `SIGLONGJMP_REPETIDO_OK` (24 saltos)
y ambas pruebas de spawn aprobadas. Shell: 23/24; `trap_cruzado` sigue fallando
con retorno 139. No se atribuye ese fallo a Bash ni se declara resuelto sin prueba
independiente. Estos resultados no validan todavía notificaciones ni recepción
recién migradas. PTY con el mismo artefacto: diez Ctrl-C y
Ctrl-Z/jobs/bg/fg aprobados.

La inicialización/reutilización de `Sport` también se decide en Rust: elimina
el estado anterior y conserva exclusivamente la secuencia `cv`, para que un
waiter antiguo vuelva a comprobar el puerto.

### Retiro completo de `emu_port.c`, `emu_mach.c` y `emu_iokit.inc`

- El subsistema de puertos compartidos (`emu_port.c`, 1.743 líneas) quedó
  completamente migrado a [`port.rs`](../tahoe-run/nucleo/src/port.rs)
  (`#![forbid(unsafe_code)]`) y [`port_ffi.rs`](../tahoe-run/nucleo/src/port_ffi.rs),
  conservando el formato de la región `Shm`, los accesos por puntero crudo sin
  referencias Rust aliasadas sobre `MAP_SHARED` y la serialización mediante
  `candado::tomar`/`soltar`.
- El despachador Mach IPC (`emu_mach.c`, 1.239 líneas) y el servidor MIG de
  IOKit (`emu_iokit.inc`, 2.302 líneas) quedaron completamente migrados a
  [`iokit.rs`](../tahoe-run/nucleo/src/iokit.rs) (`#![forbid(unsafe_code)]`),
  [`iokit_ffi.rs`](../tahoe-run/nucleo/src/iokit_ffi.rs) y
  [`mach_ffi.rs`](../tahoe-run/nucleo/src/mach_ffi.rs), validados en Colab con
  148 pruebas del núcleo, `/usr/sbin/ioreg` real, `machprobe`,
  `RECOVERY_MACH_IOKIT_OK` y 23/24 en la suite de shell.
- Las trampas Mach básicas (`task_self`, `thread_self`, `host_self`,
  `reply_port`, `mach_vm_*`, `mach_timebase_info`) y el cargador/despachador de
  `tahoe_run.c` (1.398 líneas) también quedaron migrados a
  [`runtime.rs`](../tahoe-run/nucleo/src/runtime.rs) y
  [`main_ffi.rs`](../tahoe-run/nucleo/src/main_ffi.rs) (154 pruebas del núcleo,
  `RECOVERY_RUNTIME_RUST_OK`, 23/24 shell). **Cero lógica Mach, IOKit o del
  cargador permanece en C.** Queda pendiente únicamente validar el arranque con
  `launchd` PID 1 y servicios en un anfitrión Linux con permisos de montaje.
