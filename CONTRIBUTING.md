# Contributing to LiMac (`tahoe-on-linux`)

Thanks for your interest in contributing! **LiMac** implements a 100% Rust Linux userspace compatibility layer for running real macOS 26 (Tahoe) `x86_64` binaries plus a unified Neovim-style CLI/TUI (`limac`).

## Repository Layout
- `limac/`: unified Neovim-style CLI/TUI in Rust (`ratatui` + `crossterm` + `clap`, bilingual EN/ES).
- `tahoe-run/nucleo/`: core emulator (`no_std` staticlib + Rust unit tests for BSD, Mach, IOKit, networking, AMFI, and VFS).
- `tahoe-gpu/`: Vulkan GPU server and Metal AIR → SPIR-V shader translator.
- `tahoe-metal/`: guest Metal 2 driver bundle (`TahoeMetal.bundle`).
- `tools/`: underlying shell launcher, Apple CLT installer, and diagnostic/validation suites (every CLI tool must support `-h` / `--help`).

## Building & Running Tests
```bash
# Fast standalone unit tests for the Rust emulator core (no macOS image or XNU sources required)
cargo test --lib --locked --manifest-path tahoe-run/nucleo/Cargo.toml

# Build & test the unified CLI/TUI (`limac`)
cargo test --locked --manifest-path limac/Cargo.toml
cargo build --release --locked --manifest-path limac/Cargo.toml

# Build tahoe-run (requires sparse XNU syscall tables: syscalls.master + syscall_sw.c)
tahoe-run/build.sh /path/to/xnu

# Full macOS validation battery (requires user-supplied macOS 26 root in LIMAC_ROOT / TAHOE_ROOT)
LIMAC_ROOT=/path/to/macos26 ./limac/target/release/limac battery
```

## Guidelines
- **Never commit Apple binaries, macOS files, SDKs, or personal credentials.**
- Keep PRs focused, add unit tests in `tahoe-run/nucleo/src/` or `limac/src/`, and avoid introducing new compiler warnings.
- Inline comments and `docs/` notes are in Spanish; GitHub Issues, PRs, `limac` UI strings (EN/ES), and `README.md` are maintained in English (with Spanish mirrors).
- Open an [Issue](https://github.com/ediwiuwj/limac/issues) to discuss bugs, missing syscalls/Mach RPCs, or roadmap items before large refactors.
