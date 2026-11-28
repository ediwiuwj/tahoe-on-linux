# Regresiones de shell sobre Recovery

## Base verificada el 9 de noviembre de 2026

- Recovery original de Apple: macOS 26.6.2, build 25G83.
- Emulador: commit `92e03169fb8c11f9e59f31a5ad1535525b88d7eb`.
- GitHub Actions: ejecución `42582988131`, aprobada.
- Regresiones ejecutadas localmente con el binario compilado en Actions:
  19/19 casos de la suite existente en ese commit y prueba de PTY aprobados.
- Incluye auto-USR1, continuación después del trap y dos entregas consecutivas.
- No se compila localmente ni se distribuyen los binarios de Apple.

Esto NO demuestra shell completa, señales externas, entrega multihilo,
SIGCHLD asíncrono, Ctrl-C, conservación SIMD bajo todas las variantes ni
soporte completo de los servicios de Recovery. Nuevos casos de la suite
pueden seguir fallando: la cuenta anterior corresponde al commit indicado.

## Ampliación verificada

El emulador `80cb7ab` (Actions `42583758088`) pasó 23/24 regresiones y PTY.
El fallo es `trap_cruzado` de Bash, documentado separadamente; no se elimina ni
se cuenta como aprobado. El mismo script pasó con Dash original.

`signalprobe`, compilado en Actions `42584735861` desde `556734a`, se ejecutó
sobre ese emulador y Recovery con salida 0 y `SENALES_MASCARAS_SIGINFO_OK`.
Comprueba bloqueo de USR1/USR2, pendientes, desbloqueo selectivo, `siginfo`
y entrega anidada de USR2 desde el handler USR1. No prueba señales externas.

## Artefacto de integración reciente

- Commit emulador `1744198342befcab792223e91bf0eae9f231a0dc`, compilado en
  Actions `42666648197`; sin compilación local.
- `spawnprobe` imprimió `SPAWN_FD_ALTO_OK` y `SPAWN_SIN_TRUNCAR_OK`: acción
  normal, 33 acciones rechazadas con E2BIG, fd fuente alto duplicado a 1025
  y heredado bajo `CLOEXEC_DEFAULT` con escritura verificada por pipe.
- La suite shell: 23/24; sigue fallando únicamente `trap_cruzado` (Bash 3.2).
- PTY pasó Ctrl-C en el prompt y en sleep foreground, 1 y 10 repeticiones;
  Ctrl-Z/jobs/bg/fg también pasó. No cubre todos los grupos/carreras.
- `probar-senales-externas.py`: USR1 y USR2 aprobadas; `signalprobe` y
  `signaljumpprobe` también aprobaron metadata/máscaras y 24 saltos combinados.
- `launchctl list` en prueba aislada salió 0 con la extracción HFS completa;
  hubo servicios sin PID/errores, por lo que no se declara Recovery íntegra.

Esto aún NO demuestra shell completa: quedan EINTR/SA_RESTART en todas las
esperas, señales externas durante loops sin syscalls, multihilo, todos los
servicios, la compatibilidad cruzada de Bash, y más escenarios de spawn.

## Artefactos recientes SIGINT y spawn

- Emulador de Actions `42666648197`, commit
  `1744198342befcab792223e91bf0eae9f231a0dc`, Recovery Tahoe26.6.2:
  `spawnprobe` pasó E2BIG explícito y herencia de fd fuente alto a 1025 bajo
  `CLOEXEC_DEFAULT`, verificada escribiendo a pipe. Suite shell 23/24; solo
  `trap_cruzado` Bash3.2 falla (retorno139). PTY Ctrl-Z/jobs/bg/fg pasó.
  `launchctl list` salió0, aunque mostró servicios sin proceso y un estado de error.
- Emulador de Actions `42668468391`, commit
  `e728e3870d939359f5fa118bea9a40ad54aed3ba`: PTY diez Ctrl-C en prompt y diez
  en foreground pasaron; SIGINT, USR1 y USR2 externas pasaron. El probe adicional
  confirmó SI_USER y pid/uid de SIGINT coincidentes con el emisor.

Ninguna compilación local. Ninguno de estos resultados implica que todos los
servicios de Recovery funcionen.

7zip dejó archivos HFS vacíos; no usar esa extracción como referencia completa.
Se compiló `hfsdump`/`hfstar` en GitHub desde `0x09/hfsfuse`, revisión
`eed780cbe0445893de6f4aa8d74461da00756984`. El archivo tar producido se extrajo
en un directorio nuevo con `tools/extraer-hfs-tar.py`. Los enlaces absolutos
se confinan a la raíz y se rechazan escapes; no se extraen dispositivos.
El volumen Data vacío se preparó desde `System/Library/Templates/Data`,
copiando enlaces sin seguirlos. El `rm` original quedó recuperado y se probó
la creación/borrado real de archivos. Los datos Apple permanecen fuera del repo.

## Repetición

```sh
python3 -I tools/probar-shell.py --root "$TAHOE_ROOT" --run "$TAHOE_RUN" --salida "$RESULTADOS/shell"
python3 -I tools/probar-shell-pty.py --root "$TAHOE_ROOT" --run "$TAHOE_RUN" --salida "$RESULTADOS/pty"
```

Las suites usan límites temporales y grupos propios para la limpieza. PTY
comprueba prompt/órdenes y trabajo con espera; no equivale a validar todo el
control de trabajos y señales de terminal.

## Diagnóstico de `trap_cruzado` y ampliación de señales y control de trabajos (27 de noviembre de 2026)

### Causa raíz demostrada de `trap_cruzado` (código 139)

El desensamblado de `/bin/bash` (Apple Bash 3.2.57, x86_64) en Recovery 26.6.2
(`25G83`) mediante `llvm-objdump-18` sobre `run_pending_traps` (`0x10003e6c0`)
demostró que `trap_cruzado` **es un bug de Apple Bash 3.2.57 y no del emulador**:

- En `0x10003e70e`, `run_pending_traps` recorre `pending_traps[sig]` (`1..31`).
- En `0x10003e846`, ejecuta `parse_and_execute(trap_list[sig], "trap", 5)`.
- Solo **después** de volver (`0x10003e85b`) pone `pending_traps[sig] = 0`.
- Cuando el trap de `USR1` dispara `kill -USR2 $$` (o viceversa, `USR2 -> USR1`),
  el manejador activa `catch_flag = 1`, `execute_command_internal` reentra en
  `run_pending_traps` y encuentra `pending_traps[primera_señal]` todavía en `1`,
  produciendo recursión infinita hasta agotar la pila de 8 MiB (`SIGSEGV` en
  `0x7ff7bf6fffc8`, retorno 139). Dash y Bash 5.x (Linux) limpian
  `pending_traps[sig]` antes de evaluar el trap y no sufren este fallo.
- Se conserva `trap_cruzado` en `tools/probar-shell.py` sin debilitarlo (23/24)
  y se verifica la entrega cruzada del emulador directamente con la sonda Mach-O
  (`USR1 -> USR2`, suma `11`).

### Mejoras implementadas en el emulador (100 % Rust)

- **Señales atrapables generales (`senales.rs`, `entrega_senal.rs`, `proc_ffi.rs`,
  `main_ffi.rs`, `kqueue_ffi.rs`):** soporte completo para todas las señales
  atrapables de Darwin (`SIGHUP`, `SIGINT`, `SIGQUIT`, `SIGTRAP`, `SIGABRT`,
  `SIGFPE`, `SIGPIPE`, `SIGALRM`, `SIGTERM`, `SIGURG`, `SIGTSTP`, `SIGCONT`,
  `SIGCHLD`, `SIGTTIN`, `SIGTTOU`, `SIGIO`, `SIGXCPU`, `SIGXFSZ`, `SIGVTALRM`,
  `SIGPROF`, `SIGWINCH`, `SIGINFO`, `SIGUSR1`, `SIGUSR2`) con espejo atómico sin
  candado de `SIGTAB`, cola externa de 32 ranuras y convivencia con
  `EVFILT_SIGNAL` de `kqueue` (`kq_signal_notify`).
- **Entrega asíncrona en bucles CPU sin syscalls y multihilo:** `CoreTls.ts_ptr`
  en `.tbss` permite que `signal_collect_guest` detecte interrupciones directas
  de código invitado (`selector == 1`) y construya el marco Darwin directamente
  sobre `ucontext_t` sin esperar a la siguiente syscall. Se retiró la restricción
  monohilo y se soportó `kill(0/-pg, sig)` y `pthread_kill` con manejador
  instalado (incluyendo `KO_THREAD` vía `SYS_tgkill`).
- **`EINTR` y `SA_RESTART` coherentes (`main_ffi.rs`, `proc_ffi.rs`, `senales.rs`):**
  las señales del anfitrión se registran sin `SA_RESTART` Linux para despertar
  syscalls bloqueantes; en `on_sigsys`, si la señal pendiente tiene `SA_RESTART`
  y la syscall es reiniciable (`read`/`write`/`wait4`/etc.), se retrocede
  `RIP -= 2` y se restaura `RAX` original antes del epílogo para que `sigreturn`
  reejecute la syscall transparentemente. `poll`, `select`, `pselect`,
  `sigsuspend` y `kevent*` siempre devuelven `EINTR`.
- **Banderas y esperas POSIX:** `SA_ONSTACK` (pila alterna vía `sigaltstack`),
  `SA_RESETHAND`, `SA_NODEFER`, `SA_NOCLDSTOP`/`SA_NOCLDWAIT` para `SIGCHLD`,
  `sigsuspend(mask)` sin carrera (`SYS_rt_sigprocmask` + `SYS_rt_sigsuspend`),
  `pselect` con máscara temporal y atributos `posix_spawn`
  (`POSIX_SPAWN_SETSIGDEF`, `POSIX_SPAWN_SETSIGMASK`, `POSIX_SPAWN_SETSID`),
  más herencia de `SIG_IGN` y máscara de señales a través de `execve`.

### Validación en Colab (Recovery 26.6.2 `25G83`, binario 100 % Rust)

- **Huellas:** paquete SHA-256 `b67f920f63535014eb38cb80b1dafe2bc7504d52588b8bf10a5dd8dd267c6f9e`,
  binario SHA-256 `23d1f66fc6ce41e8fec2ccc1b99f36ae2dd34e5a2bd9bf2261c3db3ec333038a`,
  sonda [`tools/colab/sondas/senales_trabajos.sh`](../tools/colab/sondas/senales_trabajos.sh),
  log [`tools/colab/logs/senales_trabajos.out`](../tools/colab/logs/senales_trabajos.out).
- **Aprobadas:** 0 avisos de compilación, **156/156** pruebas de `nucleo`, las 4
  sondas base (`signalprobe`, `signaljumpprobe`, `spawnprobe`, `machprobe`),
  `tools/probar-senales-externas.py` (`INT`/`USR1`/`USR2`), los 4 modos de
  `tools/probar-shell-pty.py` (espera interactiva, Ctrl-C × 5 en prompt,
  Ctrl-C × 3 en primer plano y `Ctrl-Z/jobs/bg/fg`), la sonda Mach-O de 15
  comprobaciones `RECOVERY_SENALES_TRABAJOS_OK` (señales cruzadas, bucle CPU sin
  syscalls interrumpido por `SIGALRM`, `EINTR`/`SA_RESTART` en `read` y `poll`,
  `SIGCHLD`, `SIGPIPE`, `SA_ONSTACK`, `SA_RESETHAND`, `SIGHUP`/`SIGTERM`/
  `SIGWINCH`, `sigsuspend`, `kill(0)`, `pthread_kill`, `pselect` y `setsid`) y
  `BASH_SENALES_EXTRA_OK` (`trap HUP/TERM`, `set -m`, herencia `SIG_IGN` y
  tubería de 4 etapas).
- **Fallo conocido:** `trap_cruzado(139)` (23/24 en `tools/probar-shell.py`, bug
  de Apple Bash 3.2.57 documentado arriba). **0 regresiones nuevas.**
- **No ejecutadas:** servicios bajo `launchd` PID 1 (`tools/shell_survey.sh`) por
  bloqueo de montajes en Colab.
