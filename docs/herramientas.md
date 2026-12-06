# Guía de herramientas de LiMac (`tahoe-on-linux`)

Todas las herramientas de terminal del repositorio aceptan **`-h` / `--help`** para mostrar su uso, argumentos y variables de entorno sin modificar archivos ni arrancar servicios. Además, el binario Rust **[`limac`](../limac/)** centraliza todos los flujos en un **CLI/TUI estilo Neovim bilingüe (EN/ES)**:

```sh
# Compilar y abrir el TUI estilo Neovim (pulsa L para cambiar EN/ES, ? para atajos)
cargo build --release --locked --manifest-path limac/Cargo.toml
./limac/target/release/limac

# O usar cualquier subcomando CLI directamente
./limac/target/release/limac doctor
./limac/target/release/limac shell --launchd -c 'sw_vers'
./limac/target/release/limac clt install

# Ver ayuda de cualquier herramienta individual
tools/macos-shell.sh --help
tools/diag/bateria.sh --help
tools/diag/shm_fugas.py --help
```

---

## 1. Compilar y abrir la shell de macOS

| Herramienta | Para qué sirve | Ejemplo |
|---|---|---|
| `tahoe-run/build.sh` | Compila el emulador 100 % Rust en un binario estático sin PIE usando las cabeceras de XNU. | `tahoe-run/build.sh /ruta/a/xnu` |
| `tools/macos-shell.sh` | Abre `/bin/bash` de macOS 26 sobre Linux (sin servicios o unido a `launchd` PID 1 con `--launchd`, con acceso a Linux en `/Volumes/Linux` por omisión en `ro`, `--linux-rw` o `--sin-linux`). | `tools/macos-shell.sh --launchd -c 'launchctl list'` |
| `tools/volsize.sh` | Mide el tamaño real de `Data` y `Preboot` en un macOS completo y lo guarda en `<TAHOE_ROOT>/.tahoe-volsize` para que `diskutil apfs list` muestre capacidades exactas. | `tools/volsize.sh "$TAHOE_ROOT"` |
| `tools/sync_red_macos.py` | Sincroniza o inspecciona (`--estado`, `--dns IP`, `--solo-resolv`) la configuración de red/DNS de Linux hacia `preferences.plist` y `resolv.conf` en `TAHOE_ROOT`. | `python3 tools/sync_red_macos.py --estado "$TAHOE_ROOT"` |
| `tools/smbios.sh` | Genera identidad de Mac (modelo, número de serie, UUID) para pruebas fuera del modelo ficticio. | `tools/smbios.sh --help` |
| `tools/preconfigurar.sh` / `.py` | Preconfigura usuario administrador e idioma en un macOS completo (salta el Asistente). | `tools/preconfigurar.sh --help` |

---

## 2. Extraer y preparar Recovery o macOS 26 completo

| Herramienta | Para qué sirve | Ejemplo |
|---|---|---|
| `tools/dmg2raw.py` | Convierte un `.dmg` comprimido de Apple (`BaseSystem.dmg`, `SharedSupport.dmg`) a imagen cruda. | `python3 tools/dmg2raw.py BaseSystem.dmg disco.raw` |
| `tools/extraer-hfs-tar.py` | Extrae el tar producido por `hfstar` y prepara el volumen `Data` con `--preparar-recovery`. | `python3 tools/extraer-hfs-tar.py --preparar-recovery Recovery.tar ./Recovery` |
| `tools/xar.py` | Extrae `SharedSupport.dmg` desde `InstallAssistant.pkg` (macOS completo). | `python3 tools/xar.py --help` |
| `tools/yaa.py` | Desempaqueta payloads `pbzx` + Apple Archive (`.zip` de actualización) para macOS completo. | `python3 tools/yaa.py --help` |
| `tools/datos_macos.py` | Inicializa el volumen `Data` y firmlinks en una extracción de macOS completo. | `python3 tools/datos_macos.py --help` |
| `tools/auto_setup.py` | Asistente automático completo: compila `tahoe-run` y `hfstar`, descarga `macrecovery.py` y Recovery macOS 26, detecta HFS+ (GPT/APM), extrae `Data` y guarda `~/.config/limac/config`. | `python3 tools/auto_setup.py --destino ~/macos26/recovery` |
| `tools/instalar-clt.py` | Descarga e instala las **Command Line Tools oficiales de Apple** (`clang`, `clang++`, `swiftc`, `python3`, `git`, `make`, `lldb`, SDKs) en `TAHOE_ROOT` (`--listar`, `--estado`, `--producto`, `--desinstalar`). | `python3 tools/instalar-clt.py "$TAHOE_ROOT"` |
| `tools/fix_symlinks.sh` | Lista o repara enlaces simbólicos absolutos rotos dentro de una raíz extraída. | `tools/fix_symlinks.sh "$TAHOE_ROOT"` |

---

## 3. Baterías de prueba y validación

| Herramienta | Qué valida | Ejemplo |
|---|---|---|
| `tools/diag/bateria.sh` | **Batería fija integral:** discos (`discos.sh` + `diskutil_completo.sh`), puente IOKit/Linux (`iokit_linux.sh`), llaveros (`llaveros.sh`), inventario con `launchd` (`shell_survey.sh`), Command Line Tools (`clt.sh` si están instaladas), shell/PTY/señales, memoria (`memoria.sh`), `cargo test --lib` y cero fugas en `/dev/shm`. | `TAHOE_ROOT="$ROOT" tools/diag/bateria.sh` |
| `tools/diag/clt.sh` | Valida Apple Command Line Tools (`xcode-select`, `xcrun`, `python3`, compilación/ejecución real con `clang`/`clang++`/`make`, `git`, binutils, `m4`/`flex`/`bison`/`swift`, más barrido de shims con `--barrido`). | `TAHOE_ROOT="$ROOT" tools/diag/clt.sh --barrido` |
| `tools/shell_survey.sh` | Ejecuta 82 órdenes reales de macOS bajo `launchd` y las clasifica en `OK`, `NO DISP`, `ERR`, `COLGADA` y `SEÑAL`. | `DEPURAR=1 tools/shell_survey.sh` |
| `tools/inventario_total.sh` | Recorre los ~1.167 ejecutables de `/bin`, `/sbin`, `/usr/bin` y `/usr/sbin` en macOS completo. | `tools/inventario_total.sh --help` |
| `tools/probar-shell.py` | Suite de 24 casos de regresión de Bash (tuberías, redirecciones, `wait`, `trap`, subshells, Perl). | `python3 tools/probar-shell.py --root "$ROOT" --run tahoe-run/tahoe-run --salida /tmp/out` |
| `tools/probar-shell-pty.py` | Pruebas interactivas en PTY real: prompt, Ctrl-C repetido, Ctrl-C en primer plano y `Ctrl-Z/jobs/bg/fg`. | `python3 tools/probar-shell-pty.py --help` |
| `tools/probar-senales-externas.py` | Verifica la entrega de señales externas (`SIGINT`, `SIGUSR1`, `SIGUSR2`) desde Linux al invitado. | `python3 tools/probar-senales-externas.py --help` |
| `tools/probar-sigint-info.py` | Verifica `SI_USER`, `si_pid` y `si_uid` de `siginfo_t` Darwin en señales externas. | `python3 tools/probar-sigint-info.py --help` |

---

## 4. Diagnóstico de servicios, memoria, discos y señales (`tools/diag/`)

| Herramienta | Qué inspecciona | Ejemplo |
|---|---|---|
| `tools/diag/shm_fugas.py` | Mide **PSS real** y VmRSS de `tahoe-run`, detecta archivos huérfanos en `/dev/shm/tahoe*`, los limpia (`--limpiar`) o vigila fugas (`--vigilar 60`). | `python3 tools/diag/shm_fugas.py --verificar-limpio` |
| `tools/diag/memoria.sh` / `memoria.py` | Captura dos fotos de `/proc/<pid>/smaps` de un demonio de macOS y señala qué regiones crecieron. | `tools/diag/memoria.sh WindowServer 20 40` |
| `tools/diag/discos.sh` / `da_log.py` | Depura `diskutil` + `diskarbitrationd -d` y emite un veredicto de discos anunciados y avisos `idle`. | `DEPURAR=1 tools/diag/discos.sh` |
| `tools/diag/diskutil_completo.sh` | Valida el 100 % de `diskutil` (`list`, `apfs list` sin volúmenes en `0 B`, `info`, `listFilesystems`), `mount` y `df -h` incluyendo `/Volumes/Linux`. | `TAHOE_ROOT="$ROOT" tools/diag/diskutil_completo.sh` |
| `tools/diag/iokit_linux.sh` | Valida `TahoeLinuxHostBridge`, `AppleSmartBattery`, `disk2`/`disk2s1` y el acceso unificado `/Volumes/Linux` en modos `ro`, `--linux-rw` y `--sin-linux`. | `TAHOE_ROOT="$ROOT" tools/diag/iokit_linux.sh` |
| `tools/diag/llaveros.sh` | Valida llaveros de usuario y el desbloqueo/escritura/lectura de `/Library/Keychains/System.keychain`. | `DEPURAR=1 tools/diag/llaveros.sh` |
| `tools/diag/arranque.sh` | Mide cuántos procesos se cargan cada 10 s y detecta demonios que se relanzan en bucle. | `DEPURAR=1 tools/diag/arranque.sh 30` |
| `tools/diag/clean.sh` | Detiene cualquier `tahoe-run` vivo y borra todos los residuos de `/dev/shm/tahoe*`. | `tools/diag/clean.sh` |
| `tools/diag/caidas.py` | Resume `SIGSEGV`/`SIGILL`/`abort` y `__crash_info` desde el registro de `tahoe-run`. | `python3 tools/diag/caidas.py --help` |
| `tools/diag/hang.sh` / `pendientes.py` / `mensajes.py` | Diagnostica bloqueos IPC entre procesos Mach/XPC (quién espera respuesta de quién). | `python3 tools/diag/pendientes.py --help` |
| `tools/diag/iokit.py` / `llamadas.py` / `sym.py` / `dis.py` / `stub.py` | Traza IOKit, syscalls BSD/Mach y simboliza/desensambla direcciones de la caché compartida de `dyld`. | `python3 tools/diag/sym.py --help` |

---

## 5. Validación remota en Google Colab (opcional)

Las utilidades específicas de Colab viven separadas en [`tools/colab/`](../tools/colab/README.md) para no mezclar el flujo normal de un PC Linux con el arnés en la nube:

| Herramienta | Para qué sirve | Ejemplo |
|---|---|---|
| `tools/colab/validar_colab.sh` | Empaqueta la revisión local, compila en Colab, ejecuta `cargo test`, una sonda en Recovery y la suite de shell. | `tools/colab/validar_colab.sh baterias_diag tools/colab/sondas/baterias_diag.sh` |

---

## 6. Variables de entorno frecuentes

- `TAHOE_ROOT`: carpeta con la Recovery o el macOS completo extraído.
- `TAHOE_RUN`: ruta al binario `tahoe-run` (por omisión `tahoe-run/tahoe-run`).
- `TAHOE_CACHE_DIR`: caché del desplazamiento (*slide*) de `dyld_shared_cache` (por omisión `~/.cache/tahoe-run`).
- `TAHOE_LOGFILE`: archivo de registro del emulador (por omisión `/tmp/tahoe-shell-$USER.log`).
- `TAHOE_LINUX_ROOT`: controla el acceso unificado a la raíz de Linux en `/Volumes/Linux` (`ro` por omisión, `rw` para lectura/escritura o `off` para desactivarlo).
- `TAHOE_VOLFILE`: archivo opcional con tamaños precalculados (`data` y `preboot`) generados por `tools/volsize.sh`.
- `DEPURAR=1`: pasa `--depurar` a `macos-shell.sh` para que `recoveryosd` no reinicie ante fallos.
- `TAHOE_BOOT_WAIT`: segundos de espera inicial tras arrancar `launchd` (por omisión 10–16 s).
