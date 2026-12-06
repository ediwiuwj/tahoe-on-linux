//! Subprocess execution helpers (synchronous PTY handoff and streaming background capture).

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;

use crate::catalog::{Action, ExecMode};
use crate::env::LimacEnv;
use crate::i18n::{pick, Lang};

#[derive(Debug, Clone)]
pub enum RunEvent {
    Line(String),
    Finished(i32),
    Error(String),
}

pub struct RunningTask {
    pub rx: Receiver<RunEvent>,
    child: Arc<Mutex<Option<Child>>>,
}

impl RunningTask {
    pub fn kill(&self) {
        if let Ok(mut guard) = self.child.lock() {
            if let Some(ref mut ch) = *guard {
                let _ = ch.kill();
                let _ = ch.wait();
            }
            *guard = None;
        }
    }
}

/// Builds a configured `Command` with `TAHOE_ROOT`/`LIMAC_ROOT`/`TAHOE_RUN`/`TAHOE_CACHE_DIR`.
pub fn build_command(env: &LimacEnv, program: &str, args: &[String]) -> Command {
    let mut cmd = if program.ends_with(".py") {
        let mut c = Command::new("python3");
        c.arg("-u");
        c.arg(resolve_prog(env, program));
        c
    } else if program.ends_with(".sh") {
        let mut c = Command::new("bash");
        c.arg(resolve_prog(env, program));
        c
    } else {
        Command::new(program)
    };
    cmd.args(args);
    cmd.current_dir(&env.repo_root);
    cmd.env("TAHOE_ROOT", &env.macos_root);
    cmd.env("LIMAC_ROOT", &env.macos_root);
    cmd.env("TAHOE_COMPLETO", &env.macos_root);
    cmd.env("TAHOE_RUN", &env.emulator_bin);
    cmd.env("TAHOE_CACHE_DIR", &env.cache_dir);
    cmd
}

fn resolve_prog(env: &LimacEnv, program: &str) -> String {
    let p = Path::new(program);
    if p.is_absolute() {
        program.to_string()
    } else {
        env.tool_path(program).display().to_string()
    }
}

pub fn action_args(env: &LimacEnv, action: &Action) -> Vec<String> {
    let mut args: Vec<String> = action.args.iter().map(|s| (*s).to_string()).collect();
    if action.uses_root_arg {
        args.push(env.macos_root.display().to_string());
    }
    args
}

/// Runs a command synchronously inheriting stdin/stdout/stderr (ideal for CLI & interactive shell).
pub fn run_inherited(env: &LimacEnv, program: &str, args: &[String]) -> Result<i32, String> {
    let mut cmd = build_command(env, program, args);
    let status = cmd
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .map_err(|e| format!("failed to spawn `{program}`: {e}"))?;
    Ok(status.code().unwrap_or(1))
}

/// Spawns a command in the background streaming merged stdout/stderr lines into `RunningTask`.
pub fn spawn_streaming(env: &LimacEnv, program: &str, args: &[String]) -> Result<RunningTask, String> {
    let mut cmd = build_command(env, program, args);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn `{program}`: {e}"))?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let shared = Arc::new(Mutex::new(Some(child)));
    let (tx, rx) = mpsc::channel();

    if let Some(out) = stdout {
        let tx_out = tx.clone();
        thread::spawn(move || {
            let reader = BufReader::new(out);
            for line in reader.lines().map_while(Result::ok) {
                if tx_out.send(RunEvent::Line(line)).is_err() {
                    break;
                }
            }
        });
    }

    if let Some(err) = stderr {
        let tx_err = tx.clone();
        thread::spawn(move || {
            let reader = BufReader::new(err);
            for line in reader.lines().map_while(Result::ok) {
                if tx_err.send(RunEvent::Line(line)).is_err() {
                    break;
                }
            }
        });
    }

    let wait_child = Arc::clone(&shared);
    thread::spawn(move || {
        loop {
            let done = {
                let mut guard = match wait_child.lock() {
                    Ok(g) => g,
                    Err(_) => {
                        let _ = tx.send(RunEvent::Error("process lock poisoned".into()));
                        return;
                    }
                };
                match guard.as_mut() {
                    Some(ch) => match ch.try_wait() {
                        Ok(Some(st)) => {
                            *guard = None;
                            Some(Ok(st.code().unwrap_or(1)))
                        }
                        Ok(None) => None,
                        Err(e) => {
                            *guard = None;
                            Some(Err(e.to_string()))
                        }
                    },
                    None => Some(Ok(130)),
                }
            };
            if let Some(res) = done {
                match res {
                    Ok(rc) => {
                        let _ = tx.send(RunEvent::Finished(rc));
                    }
                    Err(e) => {
                        let _ = tx.send(RunEvent::Error(e));
                    }
                }
                return;
            }
            thread::sleep(std::time::Duration::from_millis(50));
        }
    });

    Ok(RunningTask { rx, child: shared })
}

/// Formats builtin `status` lines in EN or ES.
#[must_use]
pub fn format_status_lines(env: &LimacEnv, lang: Lang) -> Vec<String> {
    let st = env.probe_status();
    let yes = pick(lang, "YES", "SÍ");
    let no = "NO";
    vec![
        format!("=== {} ===", pick(lang, "LiMac System Status", "Estado del sistema LiMac")),
        format!(
            "  {:<18}: {}",
            pick(lang, "Repository", "Repositorio"),
            env.repo_root.display()
        ),
        format!(
            "  {:<18}: {} ({})",
            pick(lang, "Host Kernel", "Kernel Linux"),
            st.kernel,
            if st.sud_supported { "SUD OK" } else { "SUD < 5.11!" }
        ),
        format!("  {:<18}: {}", pick(lang, "Architecture", "Arquitectura"), st.arch),
        format!(
            "  {:<18}: {} [{}]",
            pick(lang, "Emulator", "Emulador"),
            env.emulator_bin.display(),
            if st.emulator_exists { yes } else { no }
        ),
        format!(
            "  {:<18}: {} [{}]",
            pick(lang, "macOS Root", "Raíz macOS"),
            env.macos_root.display(),
            st.macos_version
                .as_deref()
                .unwrap_or(if st.macos_root_exists { "OK" } else { no })
        ),
        format!(
            "  {:<18}: {} ({} {})",
            "Apple CLT",
            if st.clt_installed { yes } else { no },
            st.clt_binaries,
            pick(lang, "binaries", "binarios")
        ),
        format!(
            "  {:<18}: {} {} | {} {}",
            "/dev/shm",
            st.shm_files,
            pick(lang, "files", "archivos"),
            st.active_tahoe_procs,
            pick(lang, "active procs", "procesos activos")
        ),
        format!(
            "  {:<18}: {}",
            pick(lang, "CLI Tools", "Herramientas CLI"),
            st.tools_count
        ),
    ]
}

/// Formats builtin `doctor` lines in EN or ES and returns `(lines, ok_count, total)`.
#[must_use]
pub fn format_doctor_lines(env: &LimacEnv, lang: Lang) -> (Vec<String>, usize, usize) {
    let checks = env.run_doctor();
    let total = checks.len();
    let mut ok_count = 0usize;
    let mut lines = vec![format!(
        "=== {} ===",
        pick(lang, "LiMac Host & Environment Doctor", "Diagnóstico de entorno LiMac")
    )];
    for c in checks {
        if c.ok {
            ok_count += 1;
        }
        let tag = if c.ok { "[OK]  " } else { "[WARN]" };
        let label = match lang {
            Lang::En => c.label_en,
            Lang::Es => c.label_es,
        };
        lines.push(format!("  {tag} {label}: {}", c.detail));
    }
    lines.push(format!(
        "--- {}: {ok_count}/{total} OK ---",
        pick(lang, "Summary", "Resumen")
    ));
    (lines, ok_count, total)
}

#[must_use]
pub fn preview_command(env: &LimacEnv, action: &Action) -> String {
    match action.mode {
        ExecMode::BuiltinStatus => "limac status".into(),
        ExecMode::BuiltinDoctor => "limac doctor".into(),
        ExecMode::BuiltinWizard => "limac setup".into(),
        ExecMode::Capture | ExecMode::Interactive => {
            let args = action_args(env, action);
            if args.is_empty() {
                action.program.to_string()
            } else {
                format!("{} {}", action.program, args.join(" "))
            }
        }
    }
}
