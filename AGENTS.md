# AGENTS.md — Working Guidelines for Coding Agents

Guidelines for AI coding agents and contributors working on **LiMac** (formerly `tahoe-on-linux`).

## Architecture & Conventions
- **Unified CLI/TUI (`limac/`):** 100% Rust (`ratatui` + `crossterm` + `clap`), Neovim-style modal UX, bilingual EN/ES, supporting both `LIMAC_*` and legacy `TAHOE_*` environment variables. Test with `cargo test --locked --manifest-path limac/Cargo.toml`.
- **Emulator (`tahoe-run/nucleo/`):** 100% Rust (`no_std` staticlib linked by Clang into a static non-PIE ELF via `tahoe-run/build.sh`). Keep pure logic separated from `*_ffi.rs` so it can be unit-tested with `cargo test --lib`.
- **Tools (`tools/`):** Shell and Python utilities wrapped by `limac`. Every CLI tool must support `-h` / `--help` without side effects. Keep Python tools in Python.
- **Language:** Inline code comments and detailed notes under `docs/` are in Spanish; `README.md`, `CONTRIBUTING.md`, workflow names, and GitHub metadata are in English (`limac` UI is bilingual EN/ES).
- **No Apple assets:** Never commit Apple binaries, macOS system files, SDKs, OSK keys, or personal credentials.

## Branches & Verification
- Work on branch `work` first; only fast-forward or merge into `main` once validated and CI is green.
- Keep `cargo test --lib --locked --manifest-path tahoe-run/nucleo/Cargo.toml` passing with zero new compiler warnings (17 pre-existing `read`/`write` runtime-symbol warnings are the known baseline).
- For full end-to-end macOS 26 validation when running on a constrained host, use a High-RAM `x86_64` Linux VM (e.g., Google Colab via `colab new --high-mem`) on native overlay storage (avoid `fuse2fs`), verify `tools/diag/bateria.sh` (`fallos=0`) and `tools/diag/shm_fugas.py --verificar-limpio` (`0` orphans), save raw logs under `tools/colab/logs/`, and stop remote sessions when done.
- Report only verified results; clearly distinguish local host checks from remote Colab/macOS runs.
