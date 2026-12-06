# Contributing to `tahoe-on-linux`

Thanks for your interest in contributing! This repository implements a 100% Rust Linux userspace compatibility layer for running real macOS 26 (Tahoe) `x86_64` binaries.

## Repository Layout
- `tahoe-run/nucleo/`: core emulator (`no_std` staticlib + Rust unit tests for BSD, Mach, IOKit, networking, AMFI, and VFS).
- `tahoe-gpu/`: Vulkan GPU server and Metal AIR → SPIR-V shader translator.
- `tahoe-metal/`: guest Metal 2 driver bundle (`TahoeMetal.bundle`).
- `tools/`: shell launcher, Apple CLT installer, and diagnostic/validation suites (every CLI tool must support `-h` / `--help`).

## Building & Running Tests
```bash
# Fast standalone unit tests for the Rust core (no macOS image or XNU sources required)
cargo test --lib --locked --manifest-path tahoe-run/nucleo/Cargo.toml

# Build tahoe-run (requires sparse XNU syscall tables: syscalls.master + syscall_sw.c)
tahoe-run/build.sh /path/to/xnu

# Full macOS validation battery (requires user-supplied macOS 26 root in TAHOE_ROOT)
TAHOE_ROOT=/path/to/macos26 TAHOE_COMPLETO=/path/to/macos26 tools/diag/bateria.sh
```

## Guidelines
- **Never commit Apple binaries, macOS files, SDKs, or personal credentials.**
- Keep PRs focused, add unit tests in `tahoe-run/nucleo/src/` for pure logic, and avoid introducing new compiler warnings.
- Inline comments and `docs/` notes are in Spanish; GitHub Issues, PRs, and `README.md` are welcome in English or Spanish.
- Open an [Issue](https://github.com/ediwiuwj/tahoe-on-linux/issues) to discuss bugs, missing syscalls/Mach RPCs, or roadmap items before large refactors.
