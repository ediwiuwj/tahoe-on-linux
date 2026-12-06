<p align="center">
  <img src="docs/assets/limac-banner.jpg" alt="LiMac — Real macOS 26 userland on Linux, without XNU" width="760" />
</p>

<p align="center">
  <strong>Language:</strong> <strong>English</strong> | <a href="README.es.md">Español</a> · <em>Formerly <code>tahoe-on-linux</code></em>
</p>

<p align="center">
  <a href="https://github.com/ediwiuwj/limac/actions/workflows/nucleo-tests.yml"><img src="https://img.shields.io/github/actions/workflow/status/ediwiuwj/limac/nucleo-tests.yml?branch=main&label=Nucleo%20Rust%20Tests&color=FFB300&labelColor=111111" alt="Nucleo Rust Unit Tests" /></a>
  <a href="https://github.com/ediwiuwj/limac/actions/workflows/limac-cli.yml"><img src="https://img.shields.io/github/actions/workflow/status/ediwiuwj/limac/limac-cli.yml?branch=main&label=LiMac%20CLI%2FTUI&color=FFB300&labelColor=111111" alt="LiMac CLI/TUI (Rust)" /></a>
  <a href="https://github.com/ediwiuwj/limac/actions/workflows/metal2vulkan.yml"><img src="https://img.shields.io/github/actions/workflow/status/ediwiuwj/limac/metal2vulkan.yml?branch=main&label=Metal2Vulkan&color=FFB300&labelColor=111111" alt="Metal2Vulkan &amp; Emulator Integration" /></a>
  <a href="tahoe-run/nucleo"><img src="https://img.shields.io/badge/Emulator-100%25%20Rust-FFB300?labelColor=111111" alt="Emulator: 100% Rust" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-9E6600?labelColor=111111" alt="License: MIT" /></a>
</p>

Run **real Apple macOS 26 (Tahoe) x86_64 binaries** natively on Linux — **no VM, no kernel module, no XNU kernel**.

**LiMac** (**Li**nux + **Mac**OS) pairs a **100% Rust** userspace compatibility layer (`tahoe-run`, powered by Linux `PR_SET_SYSCALL_USER_DISPATCH` ≥ 5.11) with a **unified Neovim-style CLI/TUI (`limac`, bilingual EN/ES)**. It loads Apple's real `dyld`, maps the 5.5 GB `dyld_shared_cache_x86_64h`, boots Apple's real `launchd` as PID 1 inside Linux namespaces, runs **Apple Command Line Tools (`clang`/`clang++` 21, `swiftc` 6.3.3, `python3`, `git`, `make`)**, brings up live networking & DNS (`curl https://example.com` → `HTTP/2 200`), bridges Linux into `/Volumes/Linux` via IOKit, and translates Metal 2 AIR shaders to Vulkan SPIR-V (`tahoe-gpu` / `tahoe-metal`).

---

## Verified Output on macOS 26.7.3 (`25G342`) — Commit `eace6bb`

Real output from [`tools/colab/logs/validacion_clt.out`](tools/colab/logs/validacion_clt.out) (Linux `6.6.159+` x86_64, `rustc 1.100.1`, zero Apple binaries stored in this repo):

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

## Architecture

```mermaid
flowchart TB
    CLI["limac (Rust Neovim-style CLI/TUI, EN/ES)\nShell · Apple CLT · Net · Doctor · Batteries · /dev/shm"]

    subgraph Guest["macOS 26 (Tahoe) Real x86_64 Userland"]
        Launchd["launchd (PID 1)\n408 registered services"]
        Tools["Apple CLT & Shell\nclang 21 · swiftc 6.3 · python3 · git · bash · zsh"]
        Daemons["System Daemons\nconfigd · securityd · diskarbitrationd · WindowServer"]
    end

    subgraph Emu["tahoe-run (100% Rust Static ELF, no-PIE)"]
        SUD["PR_SET_SYSCALL_USER_DISPATCH\nSIGSYS Trap Dispatcher"]
        BSD["BSD / VFS / APFS / Firmlinks\nAMFI dyld Policy · POSIX Signals"]
        Mach["Mach IPC & VM\nPorts · Shared Memory · proc_info · vmmap"]
        IOKit["IOKit & Networking\nTahoeLinuxHostBridge · /dev/bpf* ARP · NECP"]
    end

    subgraph Linux["Linux Host Kernel (>= 5.11, Unmodified)"]
        NS["PID & Mount Namespaces\n/proc · /dev/shm"]
        HostFS["Host Filesystem\n/Volumes/Linux (ro / rw / off)"]
        Vulkan["Vulkan GPU Server\ntahoe-gpu + tahoe-metal (AIR -> SPIR-V)"]
    end

    CLI --> Guest
    Guest -->|"Darwin BSD / Mach syscalls"| SUD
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

## Unified Neovim-Style CLI & TUI (`limac`)

[`limac/`](limac/) centralizes all 63 repository workflows into a single fast **Rust** binary (`ratatui` + `crossterm` + `clap`) with live **English / Spanish** support (`--lang en|es`, `$LIMAC_LANG`, or press `L` / `:lang es|en` inside the TUI):

- **LazyVim / Neovim modal ergonomics + full mouse support:** borderless centered ASCII Dashboard, multi-buffer `bufferline.nvim` tabs with close (`×`), collapsible tree-structured Neo-tree (`e`), floating Telescope fuzzy finder (`/` or `f`), `<Space>` Which-Key leader menu, Noice-style centered `:cmdline` (`:`), live EN/ES toggle (`L` / `:lang en|es`), hover + click + wheel navigation, and clean PTY handoff for interactive macOS shells.
- **Interactive Setup Wizard (Automatic 1-click or Manual):** `limac setup` / `:setup` (backed by [`tools/auto_setup.py`](tools/auto_setup.py)) offers a 1-click automatic mode (fetches `macrecovery.py`, downloads Apple macOS 26 Recovery, compiles `tahoe-run` & `hfstar`, auto-detects HFS+ GPT/APM partitions, extracts Data, and persists `~/.config/limac/config`) or manual step-by-step path prompts.
- **Scriptable CLI subcommands (every command supports `-h` / `--help`):** `limac` (TUI), `limac setup [--auto]`, `limac status`, `limac doctor`, `limac shell`, `limac clt`, `limac net`, `limac shm`, `limac battery`, `limac diag`, `limac build`, `limac tools`.

---

## What Works Today (Validated on macOS 26.7.3 `25G342`)

| Subsystem | Verified Status | Evidence |
|---|---|---|
| **Apple Command Line Tools** | **Apple clang/clang++ 21.0.0**, **Apple Swift 6.3.3 (`swiftc`)**, **Python 3.9** (`ssl`/`sqlite3`/`json`), **Git 2.50.1**, `make`, `lldb`, `otool`/`nm`/`lipo`/`size`/`strings`/`ar`/`strip`, `m4`, `flex`, `bison` compile and execute real Mach-O binaries (`clt.sh --barrido`: **50/50 CLT shims OK**, `0 sig`, `0 shim_err`, `fallos=0`). | [`validacion_clt.out`](tools/colab/logs/validacion_clt.out) |
| **Core Emulator (`tahoe-run/nucleo`)** | **100% Rust** (0 active `.c` files), static non-PIE ELF, **178/178 unit tests** (`cargo test --lib`, `0.30 s`), runs even inside standard Linux containers (including Google Colab). | [`nucleo-tests.yml`](.github/workflows/nucleo-tests.yml) |
| **Unified CLI/TUI (`limac`)** | Single 1.5 MB Rust binary (`ratatui` + `crossterm` + `clap`) with Neovim modal ergonomics, live EN/ES switching, host `doctor`, and full wrapping of `tools/`. | [`limac-cli.yml`](.github/workflows/limac-cli.yml) |
| **`launchd` PID 1 & Full Shell** | Boots Apple's `launchd` PID 1 (**408 services registered, 120 active**). `shell_survey.sh` (82 commands × 2 passes): **79/80 available OK**, `0 COLGADA`, `0 SEÑAL` (only expected `ERR 1` is `open -h` without a header argument). Full 1,167-binary sweep in `tools/inventario_total.sh`. | [`validacion_clt.out`](tools/colab/logs/validacion_clt.out) |
| **Automatic Boot Networking & DNS** | `configd` (`IPConfiguration` + `IPMonitor`) + virtual `/dev/bpf*` real ARP replies + XNU `SIOC*` + `PF_ROUTE` + NECP: clean boot reaches `IsPublished: TRUE`, `RouterARPVerified: TRUE`, `scutil --dns` `Reachable`, `dig`/`dscacheutil` resolve IPv4, **`curl -fsSLI https://example.com` → `HTTP/2 200`**. | [`validacion_red_auto.out`](tools/colab/logs/validacion_red_auto.out) |
| **Introspection & Scripting** | `lsof` (files, PTYs, IPv4/IPv6 sockets, global `launchd` listing), `vmmap -summary` (self + inter-process on `bash` & `launchd` PID 1), `powermetrics -n 1 -i 100`, `JavaScriptCore` (`jsc` JIT + Wasm), `osascript` (AppleScript & JXA + Foundation), `ruby 2.6.10`, `sqlite3`, `zsh`. | [`validacion_vmmap.out`](tools/colab/logs/validacion_vmmap.out) |
| **IOKit Linux Bridge, Disks & Keychains** | `TahoeLinuxHostBridge` (live Linux kernel/CPU/RAM/distro), `AppleSmartBattery`, `disk2`/`disk2s1` mounted at `/Volumes/Linux` (`ro` default, `--linux-rw`, `--sin-linux`). `diskutil_completo.sh` **11/11** (`APFS Capacity Consumed` real sizes), `iokit_linux.sh` **9/9**, `System.keychain` unlock OK, `0` `/dev/shm` leaks. | [`validacion_clt.out`](tools/colab/logs/validacion_clt.out) |
| **Metal 2 → Vulkan (Rust)** | `tahoe-gpu` AIR → SPIR-V translator (QuartzCore **156/156 valid** with `spirv-val`) + `tahoe-metal` driver: compute kernels and triangle rendering verified end-to-end on Intel HD 4400 (`hasvk`) and `llvmpipe`. WindowServer Metal compositor (`IOPresentment`) in progress. | [`tahoe-metal/LEEME.md`](tahoe-metal/LEEME.md) |

---

## Quick Start

> **Legal notice:** This repository does **not** distribute Apple binaries, macOS images, or SDKs. You must supply your own extracted macOS 26 Recovery or full macOS 26 installation.

### Requirements
- Linux `x86_64` with kernel ≥ 5.11 (`PR_SET_SYSCALL_USER_DISPATCH`)
- Rust (`cargo` / `rustc`), Clang, Python 3, `curl`, `cpio`
- Sparse checkout of Apple's open-source XNU syscall tables (`bsd/kern/syscalls.master` and `osfmk/kern/syscall_sw.c`)

### 1. Clone, Run Unit Tests & Build `limac` + `tahoe-run`

```bash
git clone https://github.com/ediwiuwj/limac.git
cd limac

# Run the 178 Rust core unit tests standalone (no macOS image or XNU tree needed)
cargo test --lib --locked --manifest-path tahoe-run/nucleo/Cargo.toml

# Build the unified Neovim-style CLI/TUI (`limac`)
cargo build --release --locked --manifest-path limac/Cargo.toml
./limac/target/release/limac doctor

# Fetch only the 2 XNU syscall table files and build the static Rust emulator
git clone --depth 1 --no-checkout --filter=blob:none https://github.com/apple-oss-distributions/xnu.git /tmp/xnu
git -C /tmp/xnu sparse-checkout set /bsd/kern/syscalls.master /osfmk/kern/syscall_sw.c
git -C /tmp/xnu checkout
./limac/target/release/limac build /tmp/xnu
```

### 2. Launch the TUI or Open a macOS 26 Shell on Linux

Point `LIMAC_ROOT` (or `TAHOE_ROOT`) to your extracted macOS 26 root, or use the automatic wizard (`limac setup --auto`; see [`docs/guia-completa.md`](docs/guia-completa.md#probarlo) for manual extraction steps):

```bash
export LIMAC_ROOT=/path/to/macos26

# Launch the interactive Neovim-style TUI (press L to toggle EN/ES, ? for help)
./limac/target/release/limac

# Or invoke any workflow directly from the CLI:
./limac/target/release/limac shell -c 'sw_vers && uname -a'
./limac/target/release/limac shell --launchd -c 'launchctl list | head && curl -fsSLI https://example.com'
./limac/target/release/limac clt install
./limac/target/release/limac clt test --barrido
./limac/target/release/limac battery
```

---

## Repository Structure

| Path | Description |
|---|---|
| [`limac/`](limac/) | Unified Neovim-style CLI/TUI in Rust (`ratatui` + `crossterm` + `clap`, EN/ES). |
| [`tahoe-run/nucleo/`](tahoe-run/nucleo/) | 100% Rust userspace compatibility layer (`no_std` staticlib + 178 unit tests): BSD syscalls, Mach IPC/VM, IOKit, BPF/NECP, AMFI, CodeSign, APFS/firmlinks. |
| [`tahoe-gpu/`](tahoe-gpu/) | Rust Vulkan GPU server and Apple Metal AIR → SPIR-V shader translator. |
| [`tahoe-metal/`](tahoe-metal/) | Guest Metal 2 driver bundle (`TahoeMetal.bundle`) bridging macOS Metal calls to `tahoe-gpu`. |
| [`tools/`](tools/) | 63 underlying CLI utilities (all support `-h` / `--help`) wrapped by `limac`. |
| [`docs/`](docs/) | Detailed engineering documentation, full historical guide ([`docs/guia-completa.md`](docs/guia-completa.md)), validation reports, and raw Colab logs (`tools/colab/logs/`). |

> **Documentation language note:** Inline code comments and detailed engineering notes under [`docs/`](docs/) are written in Spanish. See [`README.es.md`](README.es.md) (Spanish mirror), [`docs/guia-completa.md`](docs/guia-completa.md), the [tool reference (`docs/herramientas.md`)](docs/herramientas.md), and the [validation reports (`docs/inventario-recovery-colab.md`)](docs/inventario-recovery-colab.md).

---

## Early Graphical Milestone (Long-Term Goal)

The long-term goal is a full graphical macOS desktop inside a Linux window with Metal-on-Vulkan compositing. `WindowServer` already boots without crashing (`Anonymous` memory steady at ~35 MB), maps the emulated framebuffer (`IONDRVFramebuffer` / `IOSurface`), and renders the software cursor (keyboard & mouse HID events wired via `tools/tahoe-view`):

![First image: macOS 26 cursor drawn by WindowServer on the emulated framebuffer](docs/capturas/2026-10-11-primer-cursor.png)

*Current priority: stabilizing the full shell, developer toolchain, and Recovery/macOS regressions before completing `IOPresentment` Metal compositing and the graphical desktop. See open [GitHub Issues](https://github.com/ediwiuwj/limac/issues) and [`docs/pendientes.md`](docs/pendientes.md).*

---

## Contributing

Contributions, bug reports, and test logs on different Linux distros and GPUs are welcome! Please read [`CONTRIBUTING.md`](CONTRIBUTING.md) before opening an issue or pull request.

License: **MIT** for all original code in this repository ([`LICENSE`](LICENSE)). [Darling](https://github.com/darlinghq/darling) is used strictly as a reference.

---

## Author & Contact

**Eduardo** — Developer and maintainer of **LiMac** (`tahoe-on-linux`)

- **X:** [@EduardoMir43137](https://x.com/EduardoMir43137)
- **GitHub:** [github.com/ediwiuwj](https://github.com/ediwiuwj)
- **Email:** [eduardoyfirulais@gmail.com](mailto:eduardoyfirulais@gmail.com)
