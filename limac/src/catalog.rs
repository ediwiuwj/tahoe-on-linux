//! Structured catalog of LiMac workflows and centralized tools for both CLI and TUI.

use crate::i18n::{Bi, Lang};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    All,
    Shell,
    Setup,
    Network,
    Validate,
    Diag,
}

impl Category {
    pub const TABS: [Self; 6] = [
        Self::All,
        Self::Shell,
        Self::Setup,
        Self::Network,
        Self::Validate,
        Self::Diag,
    ];

    #[must_use]
    pub const fn label(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (Self::All, Lang::En) => "All",
            (Self::All, Lang::Es) => "Todo",
            (Self::Shell, Lang::En) => "Shell",
            (Self::Shell, Lang::Es) => "Shell",
            (Self::Setup, Lang::En) => "Setup & CLT",
            (Self::Setup, Lang::Es) => "Setup y CLT",
            (Self::Network, Lang::En) => "Network",
            (Self::Network, Lang::Es) => "Red",
            (Self::Validate, Lang::En) => "Validate",
            (Self::Validate, Lang::Es) => "Validar",
            (Self::Diag, Lang::En) => "Diag",
            (Self::Diag, Lang::Es) => "Diag",
        }
    }

    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::All => Self::Shell,
            Self::Shell => Self::Setup,
            Self::Setup => Self::Network,
            Self::Network => Self::Validate,
            Self::Validate => Self::Diag,
            Self::Diag => Self::All,
        }
    }

    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::All => Self::Diag,
            Self::Shell => Self::All,
            Self::Setup => Self::Shell,
            Self::Network => Self::Setup,
            Self::Validate => Self::Network,
            Self::Diag => Self::Validate,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecMode {
    /// Streams stdout/stderr into the TUI Output Buffer pane.
    Capture,
    /// Suspends the TUI and gives the full interactive terminal PTY to the child process.
    Interactive,
    /// Built-in internal command (no subprocess required).
    BuiltinStatus,
    BuiltinDoctor,
}

#[derive(Debug, Clone)]
pub struct Action {
    pub id: &'static str,
    pub category: Category,
    pub title: Bi,
    pub desc: Bi,
    pub program: &'static str,
    pub args: &'static [&'static str],
    pub mode: ExecMode,
    pub uses_root_arg: bool,
}

impl Action {
    #[must_use]
    pub fn matches(&self, cat: Category, query: &str) -> bool {
        if cat != Category::All && self.category != cat {
            return false;
        }
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        let hay = format!(
            "{} {} {} {} {} {}",
            self.id, self.title.en, self.title.es, self.desc.en, self.desc.es, self.program
        )
        .to_ascii_lowercase();
        q.split_whitespace().all(|tok| hay.contains(tok))
    }
}

#[must_use]
pub fn all_actions() -> Vec<Action> {
    vec![
        // --- Shell ---
        Action {
            id: "shell",
            category: Category::Shell,
            title: Bi::new("macOS Shell (standalone)", "Shell macOS (sin servicios)"),
            desc: Bi::new(
                "Open interactive macOS 26 /bin/bash directly on Linux with /Volumes/Linux (ro).",
                "Abre /bin/bash interactivo de macOS 26 sobre Linux con /Volumes/Linux (ro).",
            ),
            program: "tools/macos-shell.sh",
            args: &[],
            mode: ExecMode::Interactive,
            uses_root_arg: false,
        },
        Action {
            id: "shell-launchd",
            category: Category::Shell,
            title: Bi::new("macOS Shell + launchd (PID 1)", "Shell macOS + launchd (PID 1)"),
            desc: Bi::new(
                "Boot real Apple launchd as PID 1 (408 services, auto network/DNS) and open bash.",
                "Arranca el launchd real de Apple como PID 1 (408 servicios, red/DNS) y abre bash.",
            ),
            program: "tools/macos-shell.sh",
            args: &["--launchd"],
            mode: ExecMode::Interactive,
            uses_root_arg: false,
        },
        Action {
            id: "shell-rw",
            category: Category::Shell,
            title: Bi::new("macOS Shell + /Volumes/Linux RW", "Shell macOS + /Volumes/Linux RW"),
            desc: Bi::new(
                "Open macOS shell joined to launchd with read/write access to Linux at /Volumes/Linux.",
                "Abre la shell con launchd y acceso lectura/escritura a Linux en /Volumes/Linux.",
            ),
            program: "tools/macos-shell.sh",
            args: &["--launchd", "--linux-rw"],
            mode: ExecMode::Interactive,
            uses_root_arg: false,
        },
        Action {
            id: "sw-vers",
            category: Category::Shell,
            title: Bi::new("Quick smoke test (sw_vers & id)", "Prueba rápida (sw_vers e id)"),
            desc: Bi::new(
                "Run sw_vers, uname -a, and id inside macOS 26 without starting launchd.",
                "Ejecuta sw_vers, uname -a e id dentro de macOS 26 sin arrancar launchd.",
            ),
            program: "tools/macos-shell.sh",
            args: &["-c", "sw_vers && uname -a && id"],
            mode: ExecMode::Capture,
            uses_root_arg: false,
        },
        // --- Setup & CLT ---
        Action {
            id: "doctor",
            category: Category::Setup,
            title: Bi::new("Host & Environment Doctor", "Diagnóstico de entorno (doctor)"),
            desc: Bi::new(
                "Check Linux kernel >= 5.11, x86_64, namespaces, Rust/Clang, macOS root, CLT, and /dev/shm.",
                "Comprueba kernel Linux >= 5.11, x86_64, namespaces, Rust/Clang, raíz macOS, CLT y /dev/shm.",
            ),
            program: "",
            args: &[],
            mode: ExecMode::BuiltinDoctor,
            uses_root_arg: false,
        },
        Action {
            id: "status",
            category: Category::Setup,
            title: Bi::new("System Status Overview", "Resumen de estado del sistema"),
            desc: Bi::new(
                "Inspect active LIMAC_ROOT/TAHOE_ROOT, emulator binary, CLT count, and /dev/shm state.",
                "Inspecciona LIMAC_ROOT/TAHOE_ROOT, binario emulador, CLT y estado de /dev/shm.",
            ),
            program: "",
            args: &[],
            mode: ExecMode::BuiltinStatus,
            uses_root_arg: false,
        },
        Action {
            id: "clt-status",
            category: Category::Setup,
            title: Bi::new("Apple CLT Status", "Estado de Apple CLT"),
            desc: Bi::new(
                "Check whether Apple Command Line Tools (clang, swiftc, python3, git) are installed.",
                "Comprueba si las Command Line Tools de Apple (clang, swiftc, python3, git) están instaladas.",
            ),
            program: "tools/instalar-clt.py",
            args: &["--estado"],
            mode: ExecMode::Capture,
            uses_root_arg: true,
        },
        Action {
            id: "clt-list",
            category: Category::Setup,
            title: Bi::new("List Official Apple CLT Catalog", "Listar catálogo oficial Apple CLT"),
            desc: Bi::new(
                "Query Apple's public swscan catalog for available macOS 26 Command Line Tools packages.",
                "Consulta el catálogo público swscan de Apple para ver paquetes CLT de macOS 26.",
            ),
            program: "tools/instalar-clt.py",
            args: &["--listar"],
            mode: ExecMode::Capture,
            uses_root_arg: false,
        },
        Action {
            id: "clt-install",
            category: Category::Setup,
            title: Bi::new("Install Apple Command Line Tools", "Instalar Apple Command Line Tools"),
            desc: Bi::new(
                "Download & extract official Apple CLT (Xcode 26.6, ~845 MB) into LIMAC_ROOT.",
                "Descarga y extrae las Apple CLT oficiales (Xcode 26.6, ~845 MB) en LIMAC_ROOT.",
            ),
            program: "tools/instalar-clt.py",
            args: &[],
            mode: ExecMode::Capture,
            uses_root_arg: true,
        },
        Action {
            id: "volsize",
            category: Category::Setup,
            title: Bi::new("Compute APFS Volume Sizes", "Calcular tamaños de volúmenes APFS"),
            desc: Bi::new(
                "Measure Data & Preboot sizes and save .tahoe-volsize for accurate diskutil apfs list.",
                "Mide tamaños de Data y Preboot y guarda .tahoe-volsize para diskutil apfs list.",
            ),
            program: "tools/volsize.sh",
            args: &[],
            mode: ExecMode::Capture,
            uses_root_arg: true,
        },
        Action {
            id: "fix-symlinks",
            category: Category::Setup,
            title: Bi::new("Check Broken Symlinks in Root", "Revisar enlaces rotos en la raíz"),
            desc: Bi::new(
                "Inspect absolute symlinks inside the extracted macOS root.",
                "Lista o repara enlaces simbólicos absolutos rotos dentro de la raíz de macOS.",
            ),
            program: "tools/fix_symlinks.sh",
            args: &[],
            mode: ExecMode::Capture,
            uses_root_arg: true,
        },
        // --- Network ---
        Action {
            id: "net-status",
            category: Category::Network,
            title: Bi::new("Network & DNS Status", "Estado de red y DNS"),
            desc: Bi::new(
                "Compare Linux IPv4/gateway/DNS against macOS resolv.conf and preferences.plist (en0).",
                "Compara IPv4/puerta/DNS de Linux con resolv.conf y preferences.plist (en0) de macOS.",
            ),
            program: "tools/sync_red_macos.py",
            args: &["--estado"],
            mode: ExecMode::Capture,
            uses_root_arg: true,
        },
        Action {
            id: "net-sync",
            category: Category::Network,
            title: Bi::new("Sync Linux Network/DNS -> macOS", "Sincronizar red/DNS Linux -> macOS"),
            desc: Bi::new(
                "Sync Linux IPv4, mask, gateway, and DNS resolvers into macOS preferences.plist & resolv.conf.",
                "Sincroniza IPv4, máscara, puerta y DNS de Linux hacia preferences.plist y resolv.conf.",
            ),
            program: "tools/sync_red_macos.py",
            args: &[],
            mode: ExecMode::Capture,
            uses_root_arg: true,
        },
        Action {
            id: "net-curl",
            category: Category::Network,
            title: Bi::new("Live HTTPS Probe (curl example.com)", "Prueba HTTPS real (curl example.com)"),
            desc: Bi::new(
                "Boot launchd + configd + BPF ARP and verify live HTTPS connectivity via macOS curl.",
                "Arranca launchd + configd + BPF ARP y verifica conexión HTTPS real con curl de macOS.",
            ),
            program: "tools/macos-shell.sh",
            args: &["--launchd", "-c", "scutil --dns | head -n 12 && curl -fsSLI https://example.com | head -n 5"],
            mode: ExecMode::Capture,
            uses_root_arg: false,
        },
        // --- Validate ---
        Action {
            id: "nucleo-test",
            category: Category::Validate,
            title: Bi::new("Rust Core Unit Tests (178 tests)", "Pruebas unitarias del núcleo Rust (178)"),
            desc: Bi::new(
                "Run standalone `cargo test --lib` on tahoe-run/nucleo (no macOS image needed).",
                "Ejecuta `cargo test --lib` en tahoe-run/nucleo (sin necesitar imagen de macOS).",
            ),
            program: "cargo",
            args: &["test", "--lib", "--locked", "--manifest-path", "tahoe-run/nucleo/Cargo.toml"],
            mode: ExecMode::Capture,
            uses_root_arg: false,
        },
        Action {
            id: "clt-test",
            category: Category::Validate,
            title: Bi::new("Validate Apple CLT + 51 Shims", "Validar Apple CLT + 51 shims"),
            desc: Bi::new(
                "Compile & run real C/C++/Make Mach-O binaries, python3, git, binutils, swift, and 51 shims.",
                "Compila y ejecuta binarios Mach-O C/C++/Make reales, python3, git, binutils, swift y 51 shims.",
            ),
            program: "tools/diag/clt.sh",
            args: &["--barrido"],
            mode: ExecMode::Capture,
            uses_root_arg: false,
        },
        Action {
            id: "battery",
            category: Category::Validate,
            title: Bi::new("Full Regression Battery (bateria.sh)", "Batería de regresión completa (bateria.sh)"),
            desc: Bi::new(
                "Run disks, IOKit/Linux, keychains, launchd survey x2, CLT, shell/PTY/signals, memory & /dev/shm.",
                "Corre discos, IOKit/Linux, llaveros, inventario x2, CLT, shell/PTY/señales, memoria y /dev/shm.",
            ),
            program: "tools/diag/bateria.sh",
            args: &[],
            mode: ExecMode::Capture,
            uses_root_arg: false,
        },
        Action {
            id: "shell-survey",
            category: Category::Validate,
            title: Bi::new("launchd Command Survey (82 cmds)", "Inventario de 82 órdenes con launchd"),
            desc: Bi::new(
                "Run 82 real macOS commands under launchd PID 1 and classify OK / NO DISP / ERR / SEÑAL.",
                "Ejecuta 82 órdenes reales de macOS bajo launchd PID 1 y clasifica OK / NO DISP / ERR / SEÑAL.",
            ),
            program: "tools/shell_survey.sh",
            args: &[],
            mode: ExecMode::Capture,
            uses_root_arg: false,
        },
        Action {
            id: "diskutil-full",
            category: Category::Validate,
            title: Bi::new("Diskutil & APFS Suite (11 checks)", "Suite diskutil y APFS (11 pruebas)"),
            desc: Bi::new(
                "Validate diskutil list, apfs list (real capacities), info, mount, and df -h with /Volumes/Linux.",
                "Valida diskutil list, apfs list (capacidades reales), info, mount y df -h con /Volumes/Linux.",
            ),
            program: "tools/diag/diskutil_completo.sh",
            args: &[],
            mode: ExecMode::Capture,
            uses_root_arg: false,
        },
        Action {
            id: "iokit-linux",
            category: Category::Validate,
            title: Bi::new("IOKit Linux Bridge Suite (9 checks)", "Suite puente IOKit Linux (9 pruebas)"),
            desc: Bi::new(
                "Validate TahoeLinuxHostBridge, AppleSmartBattery, disk2, and /Volumes/Linux ro/rw/off modes.",
                "Valida TahoeLinuxHostBridge, AppleSmartBattery, disk2 y /Volumes/Linux en modos ro/rw/off.",
            ),
            program: "tools/diag/iokit_linux.sh",
            args: &[],
            mode: ExecMode::Capture,
            uses_root_arg: false,
        },
        Action {
            id: "keychains",
            category: Category::Validate,
            title: Bi::new("User & System.keychain Suite", "Suite de llaveros (usuario y sistema)"),
            desc: Bi::new(
                "Validate user keychains and /Library/Keychains/System.keychain unlock/write/read.",
                "Valida llaveros de usuario y desbloqueo/escritura/lectura de /Library/Keychains/System.keychain.",
            ),
            program: "tools/diag/llaveros.sh",
            args: &[],
            mode: ExecMode::Capture,
            uses_root_arg: false,
        },
        // --- Diagnostics ---
        Action {
            id: "shm-status",
            category: Category::Diag,
            title: Bi::new("Inspect /dev/shm & RSS/PSS", "Inspeccionar /dev/shm y RSS/PSS"),
            desc: Bi::new(
                "Measure real PSS/VmRSS of tahoe-run processes and detect orphan /dev/shm/tahoe* files.",
                "Mide PSS/VmRSS real de procesos tahoe-run y detecta huérfanos en /dev/shm/tahoe*.",
            ),
            program: "tools/diag/shm_fugas.py",
            args: &[],
            mode: ExecMode::Capture,
            uses_root_arg: false,
        },
        Action {
            id: "shm-clean",
            category: Category::Diag,
            title: Bi::new("Clean Processes & /dev/shm", "Limpiar procesos y /dev/shm"),
            desc: Bi::new(
                "Stop all running tahoe-run sessions and remove any leftover /dev/shm/tahoe* files.",
                "Detiene cualquier sesión tahoe-run activa y elimina residuos de /dev/shm/tahoe*.",
            ),
            program: "tools/diag/clean.sh",
            args: &[],
            mode: ExecMode::Capture,
            uses_root_arg: false,
        },
        Action {
            id: "discos",
            category: Category::Diag,
            title: Bi::new("DiskArbitration Debug (discos.sh)", "Depurar DiskArbitration (discos.sh)"),
            desc: Bi::new(
                "Trace diskarbitrationd -d and diskutil list to verify disk announcements and idle notices.",
                "Traza diskarbitrationd -d y diskutil list para verificar anuncios de disco y avisos idle.",
            ),
            program: "tools/diag/discos.sh",
            args: &[],
            mode: ExecMode::Capture,
            uses_root_arg: false,
        },
        Action {
            id: "boot-profile",
            category: Category::Diag,
            title: Bi::new("Boot Process Profiler (arranque.sh)", "Perfilador de arranque (arranque.sh)"),
            desc: Bi::new(
                "Measure process spawn rate over 30s and detect daemons restarting in a loop.",
                "Mide cuántos procesos arrancan durante 30 s y detecta demonios en bucle.",
            ),
            program: "tools/diag/arranque.sh",
            args: &["30"],
            mode: ExecMode::Capture,
            uses_root_arg: false,
        },
        Action {
            id: "crashes",
            category: Category::Diag,
            title: Bi::new("Summarize Crashes (caidas.py)", "Resumir caídas (caidas.py)"),
            desc: Bi::new(
                "Inspect SIGSEGV/SIGILL/abort and __crash_info entries in the latest tahoe-run log.",
                "Resume SIGSEGV/SIGILL/abort y __crash_info del último registro de tahoe-run.",
            ),
            program: "tools/diag/caidas.py",
            args: &["--help"],
            mode: ExecMode::Capture,
            uses_root_arg: false,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_filtering_bilingual() {
        let actions = all_actions();
        assert!(actions.len() >= 20);
        let swift_hits: Vec<_> = actions
            .iter()
            .filter(|a| a.matches(Category::All, "swift"))
            .collect();
        assert!(!swift_hits.is_empty());

        let red_hits: Vec<_> = actions
            .iter()
            .filter(|a| a.matches(Category::Network, "dns"))
            .collect();
        assert!(red_hits.len() >= 2);
    }
}
