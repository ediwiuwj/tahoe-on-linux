//! Clap CLI definition for `limac` (every subcommand supports `-h` / `--help`).

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "limac",
    version,
    about = "LiMac — Unified Neovim-style CLI/TUI (EN/ES) for running real macOS 26 (Tahoe) on Linux",
    long_about = "LiMac — Unified Neovim-style CLI/TUI (EN/ES) for running real macOS 26 (Tahoe) userland binaries on Linux without XNU or a VM.\n\nRun `limac` with no arguments to launch the interactive Neovim-style TUI, or invoke any subcommand directly."
)]
pub struct Cli {
    /// UI and CLI language: `en` or `es` (defaults to $LIMAC_LANG / $LANG).
    #[arg(long, global = true, value_name = "en|es")]
    pub lang: Option<String>,

    /// Path to the extracted macOS 26 root (overrides $LIMAC_ROOT / $TAHOE_ROOT).
    #[arg(long, global = true, value_name = "PATH")]
    pub root: Option<PathBuf>,

    /// Path to the LiMac repository root (auto-detected by default).
    #[arg(long, global = true, value_name = "PATH")]
    pub repo: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Option<Cmd>,
}

#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Launch the interactive Neovim-style TUI (default when called with no subcommand).
    Tui,

    /// Show live LiMac environment status (emulator, macOS root, Apple CLT, /dev/shm).
    Status,

    /// Check host requirements (kernel >= 5.11, x86_64, namespaces, Rust, Clang, CLT, /dev/shm).
    Doctor,

    /// Interactive setup wizard: Automatic 1-click full setup (`--auto`) or manual step-by-step.
    #[command(alias = "guide")]
    Setup {
        /// Run full automatic mode directly (downloads macrecovery.py, Apple Recovery, builds tahoe-run & extracts).
        #[arg(long)]
        auto: bool,
        /// Destination folder for macOS 26 in automatic mode (default ~/macos26/recovery).
        #[arg(long, value_name = "DIR")]
        destino: Option<PathBuf>,
    },

    /// Open a macOS 26 shell (`tools/macos-shell.sh`) standalone or joined to launchd PID 1.
    Shell(ShellArgs),

    /// Manage and validate Apple Command Line Tools (`instalar-clt.py` / `clt.sh`).
    Clt {
        #[command(subcommand)]
        action: CltCmd,
    },

    /// Inspect or synchronize Linux network/DNS configuration into macOS (`sync_red_macos.py`).
    Net {
        #[command(subcommand)]
        action: NetCmd,
    },

    /// Inspect, verify, or clean `/dev/shm/tahoe*` and active processes (`shm_fugas.py` / `clean.sh`).
    Shm {
        #[command(subcommand)]
        action: ShmCmd,
    },

    /// Run the full macOS validation battery (`tools/diag/bateria.sh`).
    Battery {
        /// Extra flags forwarded directly to `tools/diag/bateria.sh`.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },

    /// Run a diagnostic suite or script (`discos`, `diskutil`, `iokit`, `llaveros`, `clt`, `survey`, `clean`, ...).
    Diag {
        /// Diagnostic target name (or `list` to view available targets).
        name: String,
        /// Extra arguments forwarded to the target script.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },

    /// Build the 100% Rust static emulator (`tahoe-run/build.sh`).
    Build {
        /// Path to sparse XNU source checkout (required if `tahoe-run/sysnames.rs` does not exist).
        xnu_path: Option<PathBuf>,
    },

    /// List all discovered terminal tools under `tools/` and `tahoe-run/build.sh`.
    Tools {
        /// Optional substring filter.
        #[arg(short, long)]
        filter: Option<String>,
    },
}

#[derive(Debug, Args)]
pub struct ShellArgs {
    /// Boot/join Apple launchd as PID 1 (enables launchctl, configd, securityd, diskutil).
    #[arg(long)]
    pub launchd: bool,

    /// Mount Linux host root `/Volumes/Linux` read-write (default is read-only).
    #[arg(long, conflicts_with = "sin_linux")]
    pub linux_rw: bool,

    /// Disable `/Volumes/Linux` host passthrough.
    #[arg(long, conflicts_with = "linux_rw")]
    pub sin_linux: bool,

    /// Enable recovery debug mode (`--depurar`).
    #[arg(long)]
    pub depurar: bool,

    /// Open framebuffer viewer (`--pantalla`, implies `--launchd`).
    #[arg(long)]
    pub pantalla: bool,

    /// Execute a single command inside macOS `/bin/bash -c`.
    #[arg(short = 'c', long = "cmd", value_name = "COMMAND")]
    pub cmd: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum CltCmd {
    /// Show whether Apple Command Line Tools are installed in the macOS root.
    Status,
    /// List official Apple CLT products from Apple's public swscan catalog.
    List,
    /// Download and install official Apple Command Line Tools into the macOS root.
    Install {
        /// Optional Apple product ID (e.g. `140-17812`).
        #[arg(long)]
        producto: Option<String>,
        /// Reinstall even if CLT is already present.
        #[arg(long)]
        forzar: bool,
        /// Install all available SDK packages.
        #[arg(long)]
        todos_sdks: bool,
    },
    /// Run Apple CLT validation suite (`tools/diag/clt.sh`).
    Test {
        /// Quick check (xcode-select, xcrun, python3, clang, git).
        #[arg(long)]
        rapido: bool,
        /// Include full sweep of 51 `xcode-select` shims in `/usr/bin`.
        #[arg(long)]
        barrido: bool,
        /// Run checks joined to `launchd`.
        #[arg(long)]
        con_launchd: bool,
    },
    /// Remove installed Command Line Tools from the macOS root.
    Uninstall,
}

#[derive(Debug, Subcommand)]
pub enum NetCmd {
    /// Inspect detected Linux network/DNS and macOS `resolv.conf` + `preferences.plist`.
    Status,
    /// Sync Linux IPv4/gateway/DNS into macOS.
    Sync {
        /// Only update `/private/var/run/resolv.conf`.
        #[arg(long)]
        solo_resolv: bool,
        /// Override DNS server(s) (repeatable).
        #[arg(long = "dns", value_name = "IP")]
        dns: Vec<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum ShmCmd {
    /// Show active tahoe-run RSS/PSS and `/dev/shm/tahoe*` usage.
    Status,
    /// Verify zero active processes and zero orphan `/dev/shm/tahoe*` files.
    Verify,
    /// Stop active tahoe-run processes and clean `/dev/shm/tahoe*`.
    Clean,
    /// Watch `/dev/shm` and RSS/PSS for N seconds.
    Watch {
        /// Duration in seconds (default 30).
        #[arg(default_value_t = 30)]
        seconds: u32,
    },
}
