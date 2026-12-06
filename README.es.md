<p align="center">
  <img src="docs/assets/limac-banner.jpg" alt="LiMac — Userland real de macOS 26 sobre Linux, sin XNU" width="760" />
</p>

<p align="center">
  <strong>Idioma:</strong> <a href="README.md">English</a> | <strong>Español</strong> · <em>Antes <code>tahoe-on-linux</code></em>
</p>

<p align="center">
  <a href="https://github.com/ediwiuwj/limac/actions/workflows/nucleo-tests.yml"><img src="https://img.shields.io/github/actions/workflow/status/ediwiuwj/limac/nucleo-tests.yml?branch=main&label=Nucleo%20Rust%20Tests&color=FFB300&labelColor=111111" alt="Nucleo Rust Unit Tests" /></a>
  <a href="https://github.com/ediwiuwj/limac/actions/workflows/limac-cli.yml"><img src="https://img.shields.io/github/actions/workflow/status/ediwiuwj/limac/limac-cli.yml?branch=main&label=LiMac%20CLI%2FTUI&color=FFB300&labelColor=111111" alt="LiMac CLI/TUI (Rust)" /></a>
  <a href="https://github.com/ediwiuwj/limac/actions/workflows/metal2vulkan.yml"><img src="https://img.shields.io/github/actions/workflow/status/ediwiuwj/limac/metal2vulkan.yml?branch=main&label=Metal2Vulkan&color=FFB300&labelColor=111111" alt="Metal2Vulkan &amp; Emulator Integration" /></a>
  <a href="tahoe-run/nucleo"><img src="https://img.shields.io/badge/Emulador-100%25%20Rust-FFB300?labelColor=111111" alt="Emulador: 100% Rust" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/Licencia-MIT-9E6600?labelColor=111111" alt="Licencia: MIT" /></a>
</p>

Ejecuta **binarios reales de Apple macOS 26 (Tahoe) `x86_64`** de forma nativa sobre Linux — **sin máquina virtual, sin módulos de kernel y sin XNU**.

**LiMac** (**Li**nux + **Mac**OS) combina una capa de compatibilidad en espacio de usuario **100 % Rust** (`tahoe-run`, basada en `PR_SET_SYSCALL_USER_DISPATCH` de Linux ≥ 5.11) con un **CLI/TUI unificado estilo Neovim/LazyVim (`limac`, bilingüe EN/ES)**. Carga el `dyld` real de Apple, mapea la caché compartida `dyld_shared_cache_x86_64h` de 5,5 GB, arranca el `launchd` original de Apple como PID 1 dentro de espacios de nombres de Linux, ejecuta las **Apple Command Line Tools (`clang`/`clang++` 21, `swiftc` 6.3.3, `python3`, `git`, `make`)**, levanta red y DNS reales al arranque (`curl https://example.com` → `HTTP/2 200`), expone Linux en `/Volumes/Linux` vía IOKit y traduce shaders Metal 2 AIR a Vulkan SPIR-V (`tahoe-gpu` / `tahoe-metal`).

---

## Salida verificada en macOS 26.7.3 (`25G342`) — Commit `eace6bb`

Salida literal extraída de [`tools/colab/logs/validacion_clt.out`](tools/colab/logs/validacion_clt.out) (Linux `6.6.159+` `x86_64`, `rustc 1.100.1`, cero binarios de Apple almacenados en este repositorio):

```text
=== 1. CARGO TEST --LIB ===
test result: ok. 178 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.30s

=== 3. tools/diag/clt.sh --barrido (Apple Command Line Tools for Xcode 26.6) ===
  [OK] xcode-select -p -> /Library/Developer/CommandLineTools
  [OK] xcrun --show-sdk-path encuentra el SDK de macOS
  [OK] python3 (Apple CLT) ejecuta stdlib (ssl, sqlite3, json)        # PY3_OK (3, 9) 3.51.0
  [OK] clang compila, enlaza y ejecuta binario Mach-O C real          # CLT_C_OK 42 9 (Apple clang 21.0.0)
  [OK] git init/add/commit/log funciona                               # git version 2.50.1 (Apple Git-155)
  [OK] clang++ compila, enlaza y ejecuta binario Mach-O C++17 real    # CLT_CXX_OK 6
  [OK] otool, nm, lipo, size, strings, ar y strip -> rc=0
  [OK] make compila y ejecuta objetivo Makefile                       # CLT_C_OK 42 9
  [OK] m4, flex, bison, swift y open -h -> OK
barrido_resumen: total=51 ok=50 solo_xcode=1 shim_err=0 sig=0
=== RESUMEN CLT: fallos=0 ===

=== 4. COMPILACION Y EJECUCION REAL DE SWIFT 6.3.3 ===
swift-driver version: 1.148.6 Apple Swift version 6.3.3 (swiftlang-6.3.3.1.3 clang-2100.1.1.101)
Target: x86_64-apple-macosx26.0
SWIFT_OK 4

=== 5. BATERIA COMPLETA (tools/diag/bateria.sh, modo=completo) ===
recorrido 1: OK=79 NO_DISP=2 ERR=1 COLGADA=0 SEÑAL=0
recorrido 2: OK=79 NO_DISP=2 ERR=1 COLGADA=0 SEÑAL=0
WindowServer Anonymous: 35.2 MB -> 35.3 MB (0.0 MB más)
/dev/shm huérfanos: 0 archivos | real=0.0 MB
=== RESUMEN BATERÍA: fallos=0 ===
```

---

## Arquitectura

```mermaid
flowchart TB
    CLI["limac (CLI/TUI Rust estilo LazyVim, EN/ES)\nShell · Apple CLT · Red · Doctor · Baterías · /dev/shm"]

    subgraph Guest["Userland real de macOS 26 (Tahoe) x86_64"]
        Launchd["launchd (PID 1)\n408 servicios registrados"]
        Tools["Apple CLT y Shell\nclang 21 · swiftc 6.3 · python3 · git · bash · zsh"]
        Daemons["Demonios del sistema\nconfigd · securityd · diskarbitrationd · WindowServer"]
    end

    subgraph Emu["tahoe-run (ELF estático 100 % Rust, sin PIE)"]
        SUD["PR_SET_SYSCALL_USER_DISPATCH\nDespachador SIGSYS"]
        BSD["BSD / VFS / APFS / Firmlinks\nPolítica AMFI dyld · Señales POSIX"]
        Mach["Mach IPC y VM\nPuertos · Memoria compartida · proc_info · vmmap"]
        IOKit["IOKit y Red\nTahoeLinuxHostBridge · /dev/bpf* ARP · NECP"]
    end

    subgraph Linux["Kernel Linux del anfitrión (>= 5.11, sin modificar)"]
        NS["Espacios de nombres PID y montaje\n/proc · /dev/shm"]
        HostFS["Sistema de archivos anfitrión\n/Volumes/Linux (ro / rw / off)"]
        Vulkan["Servidor GPU Vulkan\ntahoe-gpu + tahoe-metal (AIR -> SPIR-V)"]
    end

    CLI --> Guest
    Guest -->|"Syscalls Darwin BSD / Mach"| SUD
    SUD --> BSD
    SUD --> Mach
    SUD --> IOKit
    BSD --> NS
    BSD --> HostFS
    Mach --> NS
    IOKit --> HostFS
    IOKit --> Vulkan

    style CLI fill:#14120d,stroke:#FFB300,stroke-width:2px,color:#FFB300
    style Emu fill:#14120d,stroke:#FFB300,stroke-width:2px,color:#FFD166
    style Guest fill:#121212,stroke:#9E6600,stroke-width:1.5px
    style Linux fill:#121212,stroke:#9E6600,stroke-width:1.5px
```

---

## CLI y TUI unificado estilo LazyVim (`limac`)

[`limac/`](limac/) centraliza los 63 flujos del repositorio en un único binario rápido en **Rust** (`ratatui` + `crossterm` + `clap`) con soporte **Español / Inglés** en vivo (`--lang es|en`, `$LIMAC_LANG`, o pulsa `L` / `:lang es|en` dentro del TUI):

- **Ergonomía modal estilo LazyVim / Neovim + soporte completo de ratón:** Dashboard ASCII centrado sin cajas, pestañas reales de búferes estilo `bufferline.nvim` con botón de cierre (`×`), árbol `Neo-tree` plegable (`e`), buscador difuso flotante `Telescope` (`/` o `f`), menú líder `<Space>` (`Which-Key`), línea de comandos flotante estilo `Noice` (`:`), cambio de idioma EN/ES en vivo (`L` / `:lang es|en`), hover + clic + rueda de ratón y cesión limpia de PTY para la shell interactiva de macOS.
- **Asistente interactivo de configuración (Automático en 1 clic o Manual):** `limac setup` / `:setup` (respaldado por [`tools/auto_setup.py`](tools/auto_setup.py)) ofrece un modo automático fácil (descarga `macrecovery.py`, baja la Recovery oficial de Apple macOS 26, compila `tahoe-run` y `hfstar`, detecta particiones HFS+ GPT/APM, extrae `Data` y guarda `~/.config/limac/config`) o modo manual paso a paso.
- **Subcomandos CLI para terminal y scripts (todos admiten `-h` / `--help`):** `limac` (TUI), `limac setup [--auto]`, `limac status`, `limac doctor`, `limac shell`, `limac clt`, `limac net`, `limac shm`, `limac battery`, `limac diag`, `limac build`, `limac tools`.

---

## Qué funciona hoy (validado en macOS 26.7.3 `25G342`)

| Subsistema | Estado verificado | Evidencia |
|---|---|---|
| **Apple Command Line Tools** | **Apple `clang`/`clang++` 21.0.0**, **Apple Swift 6.3.3 (`swiftc`)**, **Python 3.9** (`ssl`/`sqlite3`/`json`), **Git 2.50.1**, `make`, `lldb`, `otool`/`nm`/`lipo`/`size`/`strings`/`ar`/`strip`, `m4`, `flex`, `bison` compilan y ejecutan binarios Mach-O reales (`clt.sh --barrido`: **50/50 shims CLT OK**, `0 sig`, `0 shim_err`, `fallos=0`). | [`validacion_clt.out`](tools/colab/logs/validacion_clt.out) |
| **Emulador núcleo (`tahoe-run/nucleo`)** | **100 % Rust** (0 archivos `.c` activos), ELF estático sin PIE, **178/178 pruebas unitarias** (`cargo test --lib`, `0,30 s`), corre incluso dentro de contenedores Linux estándar (incluido Google Colab). | [`nucleo-tests.yml`](.github/workflows/nucleo-tests.yml) |
| **CLI/TUI unificado (`limac`)** | Binario único en Rust de ~1,5 MB (`ratatui` + `crossterm` + `clap`) con ergonomía LazyVim, cambio EN/ES en vivo, `doctor` del anfitrión, asistente automático y envoltorio completo de `tools/`. | [`limac-cli.yml`](.github/workflows/limac-cli.yml) |
| **`launchd` PID 1 y shell completa** | Arranca el `launchd` real de Apple como PID 1 (**408 servicios registrados, 120 activos**). `shell_survey.sh` (82 órdenes × 2 pasadas): **79/80 disponibles OK**, `0 COLGADA`, `0 SEÑAL` (el único `ERR 1` esperado es `open -h` sin nombre de cabecera). Barrido completo de 1.167 binarios en `tools/inventario_total.sh`. | [`validacion_clt.out`](tools/colab/logs/validacion_clt.out) |
| **Red y DNS automáticos al arranque** | `configd` (`IPConfiguration` + `IPMonitor`) + `/dev/bpf*` virtual con respuestas ARP reales + `SIOC*` de XNU + `PF_ROUTE` + NECP: en arranque limpio alcanza `IsPublished: TRUE`, `RouterARPVerified: TRUE`, `scutil --dns` `Reachable`, `dig`/`dscacheutil` resuelven IPv4 y **`curl -fsSLI https://example.com` → `HTTP/2 200`**. | [`validacion_red_auto.out`](tools/colab/logs/validacion_red_auto.out) |
| **Introspección y scripting** | `lsof` (archivos, PTY, sockets IPv4/IPv6, listado global con `launchd`), `vmmap -summary` (propio e inter-proceso sobre `bash` y `launchd` PID 1), `powermetrics -n 1 -i 100`, `JavaScriptCore` (`jsc` JIT + Wasm), `osascript` (AppleScript y JXA + Foundation), `ruby 2.6.10`, `sqlite3`, `zsh`. | [`validacion_vmmap.out`](tools/colab/logs/validacion_vmmap.out) |
| **Puente IOKit Linux, discos y llaveros** | `TahoeLinuxHostBridge` (kernel/CPU/RAM/distro de Linux en vivo), `AppleSmartBattery`, `disk2`/`disk2s1` montado en `/Volumes/Linux` (`ro` por omisión, `--linux-rw`, `--sin-linux`). `diskutil_completo.sh` **11/11** (`APFS Capacity Consumed` con tamaños reales), `iokit_linux.sh` **9/9**, desbloqueo de `System.keychain` OK y `0` huérfanos en `/dev/shm`. | [`validacion_clt.out`](tools/colab/logs/validacion_clt.out) |
| **Metal 2 → Vulkan (Rust)** | Traductor AIR → SPIR-V `tahoe-gpu` (QuartzCore **156/156 válidos** con `spirv-val`) + driver `tahoe-metal`: cómputo y render de triángulo verificados de punta a punta en Intel HD 4400 (`hasvk`) y `llvmpipe`. Compositor Metal de WindowServer (`IOPresentment`) en progreso. | [`tahoe-metal/LEEME.md`](tahoe-metal/LEEME.md) |

---

## Inicio rápido

> **Aviso legal:** este repositorio **no** distribuye binarios de Apple, imágenes de macOS ni SDKs. Debes aportar tu propia Recovery de macOS 26 o instalación completa extraída.

### Requisitos
- Linux `x86_64` con kernel ≥ 5.11 (`PR_SET_SYSCALL_USER_DISPATCH`)
- Rust (`cargo` / `rustc`), Clang, Python 3, `curl`, `cpio`
- Descarga parcial (*sparse checkout*) de las 2 tablas de syscalls de XNU (`bsd/kern/syscalls.master` y `osfmk/kern/syscall_sw.c`)

### 1. Clonar, correr pruebas unitarias y compilar `limac` + `tahoe-run`

```bash
git clone https://github.com/ediwiuwj/limac.git
cd limac

# Ejecutar las 178 pruebas unitarias del núcleo Rust (sin imagen de macOS ni fuentes XNU)
cargo test --lib --locked --manifest-path tahoe-run/nucleo/Cargo.toml

# Compilar el CLI/TUI unificado estilo LazyVim (`limac`)
cargo build --release --locked --manifest-path limac/Cargo.toml
./limac/target/release/limac --lang es doctor

# Obtener solo las 2 tablas de syscalls de XNU y compilar el emulador estático Rust
git clone --depth 1 --no-checkout --filter=blob:none https://github.com/apple-oss-distributions/xnu.git /tmp/xnu
git -C /tmp/xnu sparse-checkout set /bsd/kern/syscalls.master /osfmk/kern/syscall_sw.c
git -C /tmp/xnu checkout
./limac/target/release/limac build /tmp/xnu
```

### 2. Abrir el TUI o lanzar la shell de macOS 26 sobre Linux

Apunta `LIMAC_ROOT` (o `TAHOE_ROOT`) a tu raíz de macOS 26 extraída, o usa el asistente automático (`limac setup --auto`; consulta [`docs/guia-completa.md`](docs/guia-completa.md#probarlo) para los pasos manuales de extracción):

```bash
export LIMAC_ROOT=/ruta/a/macos26

# Abrir el TUI interactivo estilo LazyVim (pulsa L para ES/EN, ? para ayuda)
./limac/target/release/limac --lang es

# O invocar cualquier flujo directamente desde la CLI:
./limac/target/release/limac shell -c 'sw_vers && uname -a'
./limac/target/release/limac shell --launchd -c 'launchctl list | head && curl -fsSLI https://example.com'
./limac/target/release/limac clt install
./limac/target/release/limac clt test --barrido
./limac/target/release/limac battery
```

---

## Estructura del repositorio

| Ruta | Descripción |
|---|---|
| [`limac/`](limac/) | CLI/TUI unificado estilo LazyVim en Rust (`ratatui` + `crossterm` + `clap`, EN/ES). |
| [`tahoe-run/nucleo/`](tahoe-run/nucleo/) | Capa de compatibilidad 100 % Rust en espacio de usuario (`no_std` staticlib + 178 pruebas unitarias): syscalls BSD, Mach IPC/VM, IOKit, BPF/NECP, AMFI, CodeSign y APFS/firmlinks. |
| [`tahoe-gpu/`](tahoe-gpu/) | Servidor GPU Vulkan en Rust y traductor de shaders Apple Metal AIR → SPIR-V. |
| [`tahoe-metal/`](tahoe-metal/) | Bundle driver Metal 2 invitado (`TahoeMetal.bundle`) que conecta Metal de macOS con `tahoe-gpu`. |
| [`tools/`](tools/) | 63 utilidades CLI subyacentes (todas admiten `-h` / `--help`) orquestadas por `limac`. |
| [`docs/`](docs/) | Documentación técnica detallada, guía completa histórica ([`docs/guia-completa.md`](docs/guia-completa.md)), informes de validación y registros literales de Colab (`tools/colab/logs/`). |

> **Nota sobre la documentación:** los comentarios del código y las notas técnicas detalladas en [`docs/`](docs/) están en español. Consulta [`README.md`](README.md) (versión en inglés), la [guía técnica completa (`docs/guia-completa.md`)](docs/guia-completa.md), la [referencia de herramientas (`docs/herramientas.md`)](docs/herramientas.md) y los [informes de validación (`docs/inventario-recovery-colab.md`)](docs/inventario-recovery-colab.md).

---

## Primer hito gráfico (objetivo a largo plazo)

La meta a largo plazo es un escritorio gráfico completo de macOS dentro de una ventana de Linux con composición Metal sobre Vulkan. `WindowServer` ya arranca sin caerse (memoria `Anonymous` estable en ~35 MB), mapea el framebuffer emulado (`IONDRVFramebuffer` / `IOSurface`) y dibuja el cursor por software (teclado y ratón HID conectados vía `tools/tahoe-view`):

![Primera imagen: el cursor de macOS 26 dibujado por WindowServer en el framebuffer emulado](docs/capturas/2026-10-11-primer-cursor.png)

*Prioridad actual: estabilizar la shell completa, la cadena de herramientas de desarrollo y las regresiones de Recovery/macOS antes de completar la composición Metal `IOPresentment` y el escritorio gráfico. Consulta los [Issues abiertos en GitHub](https://github.com/ediwiuwj/limac/issues) y [`docs/pendientes.md`](docs/pendientes.md).*

---

## Contribuir

¡Las contribuciones, reportes de errores y registros de prueba en distintas distribuciones de Linux y GPUs son muy bienvenidos! Consulta [`CONTRIBUTING.md`](CONTRIBUTING.md) antes de abrir un issue o pull request.

Licencia: **MIT** para todo el código original de este repositorio ([`LICENSE`](LICENSE)). [Darling](https://github.com/darlinghq/darling) se usa estrictamente como referencia.

---

## Autor y contacto

**Eduardo** — desarrollador y mantenedor de **LiMac** (`tahoe-on-linux`)

- **X:** [@EduardoMir43137](https://x.com/EduardoMir43137)
- **GitHub:** [github.com/ediwiuwj](https://github.com/ediwiuwj)
- **Correo:** [eduardoyfirulais@gmail.com](mailto:eduardoyfirulais@gmail.com)
