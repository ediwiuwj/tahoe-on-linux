//! Environment discovery and live system status probing for LiMac.
//! Supports both `LIMAC_*` and legacy `TAHOE_*` environment variables seamlessly.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct LimacEnv {
    pub repo_root: PathBuf,
    pub macos_root: PathBuf,
    pub emulator_bin: PathBuf,
    pub cache_dir: PathBuf,
}

#[derive(Debug, Clone)]
pub struct SystemStatus {
    pub kernel: String,
    pub arch: String,
    pub sud_supported: bool,
    pub emulator_exists: bool,
    pub macos_root_exists: bool,
    pub macos_version: Option<String>,
    pub clt_installed: bool,
    pub clt_binaries: usize,
    pub shm_files: usize,
    pub active_tahoe_procs: usize,
    pub tools_count: usize,
}

#[derive(Debug, Clone)]
pub struct DoctorCheck {
    pub ok: bool,
    pub label_en: &'static str,
    pub label_es: &'static str,
    pub detail: String,
}

impl LimacEnv {
    #[must_use]
    pub fn discover(root_override: Option<&Path>, repo_override: Option<&Path>) -> Self {
        let repo_root = repo_override
            .map(PathBuf::from)
            .or_else(|| env::var_os("LIMAC_REPO").map(PathBuf::from))
            .or_else(find_repo_root)
            .unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

        let home = env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));

        let macos_root = root_override
            .map(PathBuf::from)
            .or_else(|| env::var_os("LIMAC_ROOT").map(PathBuf::from))
            .or_else(|| env::var_os("TAHOE_ROOT").map(PathBuf::from))
            .unwrap_or_else(|| home.join("macos26/base/macOS Base System"));

        let emulator_bin = env::var_os("LIMAC_RUN")
            .or_else(|| env::var_os("TAHOE_RUN"))
            .map(PathBuf::from)
            .unwrap_or_else(|| repo_root.join("tahoe-run/tahoe-run"));

        let cache_dir = env::var_os("LIMAC_CACHE_DIR")
            .or_else(|| env::var_os("TAHOE_CACHE_DIR"))
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".cache/tahoe-run"));

        Self {
            repo_root,
            macos_root,
            emulator_bin,
            cache_dir,
        }
    }

    #[must_use]
    pub fn tool_path(&self, rel: &str) -> PathBuf {
        self.repo_root.join(rel)
    }

    #[must_use]
    pub fn probe_status(&self) -> SystemStatus {
        let kernel = read_trimmed("/proc/sys/kernel/osrelease").unwrap_or_else(|| "unknown".into());
        let arch = env::consts::ARCH.to_string();
        let sud_supported = kernel_supports_sud(&kernel);
        let emulator_exists = self.emulator_bin.is_file();
        let macos_root_exists = self.macos_root.is_dir();
        let macos_version = read_macos_version(&self.macos_root);

        let clt_bin_dir = self
            .macos_root
            .join("Library/Developer/CommandLineTools/usr/bin");
        let clt_installed = clt_bin_dir.join("clang").is_file();
        let clt_binaries = if clt_bin_dir.is_dir() {
            fs::read_dir(&clt_bin_dir)
                .map(|it| it.count())
                .unwrap_or(0)
        } else {
            0
        };

        let shm_files = count_shm_tahoe_files();
        let active_tahoe_procs = count_running_tahoe_procs();
        let tools_count = count_repo_tools(&self.repo_root);

        SystemStatus {
            kernel,
            arch,
            sud_supported,
            emulator_exists,
            macos_root_exists,
            macos_version,
            clt_installed,
            clt_binaries,
            shm_files,
            active_tahoe_procs,
            tools_count,
        }
    }

    #[must_use]
    pub fn run_doctor(&self) -> Vec<DoctorCheck> {
        let st = self.probe_status();
        let mut checks = Vec::new();

        checks.push(DoctorCheck {
            ok: st.arch == "x86_64",
            label_en: "Host architecture (x86_64 required)",
            label_es: "Arquitectura del anfitrión (requiere x86_64)",
            detail: st.arch,
        });
        checks.push(DoctorCheck {
            ok: st.sud_supported,
            label_en: "Linux kernel >= 5.11 (PR_SET_SYSCALL_USER_DISPATCH)",
            label_es: "Kernel Linux >= 5.11 (PR_SET_SYSCALL_USER_DISPATCH)",
            detail: st.kernel,
        });
        for (bin, en, es) in [
            ("unshare", "Linux namespaces (unshare)", "Espacios de nombres Linux (unshare)"),
            ("nsenter", "Namespace join (nsenter)", "Entrada a espacios de nombres (nsenter)"),
            ("python3", "Python 3 runtime (tools/*.py)", "Intérprete Python 3 (tools/*.py)"),
            ("cargo", "Rust toolchain (cargo)", "Toolchain Rust (cargo)"),
            ("clang", "Clang linker (tahoe-run/build.sh)", "Enlazador Clang (tahoe-run/build.sh)"),
            ("cpio", "cpio archive extractor (Apple CLT)", "Extractor cpio (Apple CLT)"),
        ] {
            let found = which_in_path(bin);
            checks.push(DoctorCheck {
                ok: found.is_some(),
                label_en: en,
                label_es: es,
                detail: found
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "not found".into()),
            });
        }
        checks.push(DoctorCheck {
            ok: st.emulator_exists,
            label_en: "Compiled emulator binary (tahoe-run)",
            label_es: "Binario compilado del emulador (tahoe-run)",
            detail: self.emulator_bin.display().to_string(),
        });
        checks.push(DoctorCheck {
            ok: st.macos_root_exists,
            label_en: "macOS 26 root directory (LIMAC_ROOT / TAHOE_ROOT)",
            label_es: "Raíz de macOS 26 (LIMAC_ROOT / TAHOE_ROOT)",
            detail: match st.macos_version {
                Some(ref v) => format!("{} ({})", self.macos_root.display(), v),
                None => self.macos_root.display().to_string(),
            },
        });
        checks.push(DoctorCheck {
            ok: st.clt_installed,
            label_en: "Apple Command Line Tools (clang, swiftc, python3, git)",
            label_es: "Apple Command Line Tools (clang, swiftc, python3, git)",
            detail: if st.clt_installed {
                format!("{} binaries", st.clt_binaries)
            } else {
                "not installed (run: limac clt install)".into()
            },
        });
        checks.push(DoctorCheck {
            ok: st.shm_files == 0 || st.active_tahoe_procs > 0,
            label_en: "/dev/shm hygiene (zero orphan tahoe* files)",
            label_es: "Limpieza de /dev/shm (cero archivos tahoe* huérfanos)",
            detail: format!(
                "{} shm files, {} active tahoe-run",
                st.shm_files, st.active_tahoe_procs
            ),
        });
        checks
    }
}

fn find_repo_root() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(cwd) = env::current_dir() {
        candidates.push(cwd);
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.to_path_buf());
        }
    }
    for start in candidates {
        let mut cur = Some(start.as_path());
        while let Some(dir) = cur {
            if dir.join("tools/macos-shell.sh").is_file()
                && dir.join("tahoe-run/build.sh").is_file()
            {
                return Some(dir.to_path_buf());
            }
            cur = dir.parent();
        }
    }
    None
}

fn read_trimmed(path: &str) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

/// Checks whether a Linux kernel release string (e.g. `6.6.159+` or `5.15.0`) is >= 5.11.
#[must_use]
pub fn kernel_supports_sud(release: &str) -> bool {
    let mut parts = release.split('.');
    let major: u32 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let minor_str = parts.next().unwrap_or("0");
    let minor_digits: String = minor_str
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let minor: u32 = minor_digits.parse().unwrap_or(0);
    (major, minor) >= (5, 11)
}

fn read_macos_version(root: &Path) -> Option<String> {
    let plist = root.join("System/Library/CoreServices/SystemVersion.plist");
    let text = fs::read_to_string(plist).ok()?;
    let ver = extract_plist_string(&text, "ProductVersion")?;
    let build = extract_plist_string(&text, "ProductBuildVersion");
    Some(match build {
        Some(b) => format!("macOS {ver} ({b})"),
        None => format!("macOS {ver}"),
    })
}

#[must_use]
pub fn extract_plist_string(plist: &str, key: &str) -> Option<String> {
    let needle = format!("<key>{key}</key>");
    let idx = plist.find(&needle)?;
    let rest = &plist[idx + needle.len()..];
    let s1 = rest.find("<string>")? + "<string>".len();
    let rest2 = &rest[s1..];
    let s2 = rest2.find("</string>")?;
    Some(rest2[..s2].trim().to_string())
}

fn count_shm_tahoe_files() -> usize {
    fs::read_dir("/dev/shm")
        .map(|rd| {
            rd.filter_map(Result::ok)
                .filter(|e| {
                    e.file_name()
                        .to_str()
                        .map(|n| n.starts_with("tahoe"))
                        .unwrap_or(false)
                })
                .count()
        })
        .unwrap_or(0)
}

fn count_running_tahoe_procs() -> usize {
    Command::new("pgrep")
        .args(["-x", "tahoe-run"])
        .output()
        .ok()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter(|l| !l.trim().is_empty())
                .count()
        })
        .unwrap_or(0)
}

fn count_repo_tools(repo: &Path) -> usize {
    let mut n = usize::from(repo.join("tahoe-run/build.sh").is_file());
    for sub in ["tools", "tools/diag", "tools/colab"] {
        let dir = repo.join(sub);
        if let Ok(rd) = fs::read_dir(dir) {
            for entry in rd.filter_map(Result::ok) {
                let p = entry.path();
                if p.is_file() {
                    if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                        if ext == "sh" || ext == "py" {
                            n += 1;
                        }
                    }
                }
            }
        }
    }
    n
}

fn which_in_path(bin: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let cand = dir.join(bin);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_sud_version_parsing() {
        assert!(kernel_supports_sud("6.6.159+"));
        assert!(kernel_supports_sud("5.11.0-generic"));
        assert!(kernel_supports_sud("6.12.1-arch1-1"));
        assert!(!kernel_supports_sud("5.10.200"));
        assert!(!kernel_supports_sud("4.19.0"));
    }

    #[test]
    fn plist_string_extraction() {
        let xml = r#"
            <dict>
                <key>ProductBuildVersion</key>
                <string>25G342</string>
                <key>ProductVersion</key>
                <string>26.7.3</string>
            </dict>
        "#;
        assert_eq!(extract_plist_string(xml, "ProductVersion").as_deref(), Some("26.7.3"));
        assert_eq!(extract_plist_string(xml, "ProductBuildVersion").as_deref(), Some("25G342"));
        assert_eq!(extract_plist_string(xml, "Missing"), None);
    }
}
