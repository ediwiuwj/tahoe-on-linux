//! LiMac unified Neovim-style CLI/TUI entrypoint (EN/ES).

mod catalog;
mod cli;
mod env;
mod i18n;
mod runner;
mod tui;

use std::fs;
use std::process::ExitCode;

use clap::Parser;

use crate::cli::{Cli, CltCmd, Cmd, NetCmd, ShellArgs, ShmCmd};
use crate::env::LimacEnv;
use crate::i18n::{pick, Lang};
use crate::runner::{format_doctor_lines, format_status_lines, run_inherited};

fn main() -> ExitCode {
    let cli = Cli::parse();
    let lang = Lang::detect(cli.lang.as_deref());
    let env = LimacEnv::discover(cli.root.as_deref(), cli.repo.as_deref());

    let res = match cli.command.unwrap_or(Cmd::Tui) {
        Cmd::Tui => tui::run_tui(env, lang),
        Cmd::Status => {
            for line in format_status_lines(&env, lang) {
                println!("{line}");
            }
            Ok(0)
        }
        Cmd::Doctor => {
            let (lines, ok, total) = format_doctor_lines(&env, lang);
            for line in lines {
                println!("{line}");
            }
            Ok(if ok == total { 0 } else { 1 })
        }
        Cmd::Shell(args) => run_shell(&env, &args),
        Cmd::Clt { action } => run_clt(&env, action),
        Cmd::Net { action } => run_net(&env, action),
        Cmd::Shm { action } => run_shm(&env, action),
        Cmd::Battery { args } => run_inherited(&env, "tools/diag/bateria.sh", &args),
        Cmd::Diag { name, args } => run_diag(&env, lang, &name, &args),
        Cmd::Build { xnu_path } => {
            let mut a = Vec::new();
            if let Some(p) = xnu_path {
                a.push(p.display().to_string());
            }
            run_inherited(&env, "tahoe-run/build.sh", &a)
        }
        Cmd::Tools { filter } => list_tools(&env, lang, filter.as_deref()),
    };

    match res {
        Ok(code) => ExitCode::from(u8::try_from(code.clamp(0, 255)).unwrap_or(1)),
        Err(msg) => {
            eprintln!("limac: {msg}");
            ExitCode::from(1)
        }
    }
}

fn run_shell(env: &LimacEnv, a: &ShellArgs) -> Result<i32, String> {
    let mut args = Vec::new();
    if a.launchd || a.pantalla {
        args.push("--launchd".into());
    }
    if a.linux_rw {
        args.push("--linux-rw".into());
    }
    if a.sin_linux {
        args.push("--sin-linux".into());
    }
    if a.depurar {
        args.push("--depurar".into());
    }
    if a.pantalla {
        args.push("--pantalla".into());
    }
    if let Some(ref c) = a.cmd {
        args.push("-c".into());
        args.push(c.clone());
    }
    run_inherited(env, "tools/macos-shell.sh", &args)
}

fn run_clt(env: &LimacEnv, action: CltCmd) -> Result<i32, String> {
    let root = env.macos_root.display().to_string();
    match action {
        CltCmd::Status => run_inherited(env, "tools/instalar-clt.py", &["--estado".into(), root]),
        CltCmd::List => run_inherited(env, "tools/instalar-clt.py", &["--listar".into()]),
        CltCmd::Install {
            producto,
            forzar,
            todos_sdks,
        } => {
            let mut args = Vec::new();
            if let Some(id) = producto {
                args.push("--producto".into());
                args.push(id);
            }
            if forzar {
                args.push("--forzar".into());
            }
            if todos_sdks {
                args.push("--todos-sdks".into());
            }
            args.push(root);
            run_inherited(env, "tools/instalar-clt.py", &args)
        }
        CltCmd::Test {
            rapido,
            barrido,
            con_launchd,
        } => {
            let mut args = Vec::new();
            if rapido {
                args.push("--rapido".into());
            }
            if barrido {
                args.push("--barrido".into());
            }
            if con_launchd {
                args.push("--con-launchd".into());
            }
            run_inherited(env, "tools/diag/clt.sh", &args)
        }
        CltCmd::Uninstall => {
            run_inherited(env, "tools/instalar-clt.py", &["--desinstalar".into(), root])
        }
    }
}

fn run_net(env: &LimacEnv, action: NetCmd) -> Result<i32, String> {
    let root = env.macos_root.display().to_string();
    match action {
        NetCmd::Status => run_inherited(env, "tools/sync_red_macos.py", &["--estado".into(), root]),
        NetCmd::Sync { solo_resolv, dns } => {
            let mut args = Vec::new();
            if solo_resolv {
                args.push("--solo-resolv".into());
            }
            for ip in dns {
                args.push("--dns".into());
                args.push(ip);
            }
            args.push(root);
            run_inherited(env, "tools/sync_red_macos.py", &args)
        }
    }
}

fn run_shm(env: &LimacEnv, action: ShmCmd) -> Result<i32, String> {
    match action {
        ShmCmd::Status => run_inherited(env, "tools/diag/shm_fugas.py", &[]),
        ShmCmd::Verify => {
            run_inherited(env, "tools/diag/shm_fugas.py", &["--verificar-limpio".into()])
        }
        ShmCmd::Clean => run_inherited(env, "tools/diag/clean.sh", &[]),
        ShmCmd::Watch { seconds } => run_inherited(
            env,
            "tools/diag/shm_fugas.py",
            &["--vigilar".into(), seconds.to_string()],
        ),
    }
}

fn run_diag(env: &LimacEnv, lang: Lang, name: &str, args: &[String]) -> Result<i32, String> {
    let targets: &[(&str, &str)] = &[
        ("discos", "tools/diag/discos.sh"),
        ("diskutil", "tools/diag/diskutil_completo.sh"),
        ("iokit", "tools/diag/iokit_linux.sh"),
        ("llaveros", "tools/diag/llaveros.sh"),
        ("keychains", "tools/diag/llaveros.sh"),
        ("clt", "tools/diag/clt.sh"),
        ("bateria", "tools/diag/bateria.sh"),
        ("battery", "tools/diag/bateria.sh"),
        ("survey", "tools/shell_survey.sh"),
        ("inventario", "tools/inventario_total.sh"),
        ("memoria", "tools/diag/memoria.sh"),
        ("arranque", "tools/diag/arranque.sh"),
        ("clean", "tools/diag/clean.sh"),
        ("shm", "tools/diag/shm_fugas.py"),
        ("caidas", "tools/diag/caidas.py"),
        ("crashes", "tools/diag/caidas.py"),
        ("hang", "tools/diag/hang.sh"),
        ("sym", "tools/diag/sym.py"),
    ];

    if name == "list" || name == "--list" {
        println!(
            "=== {} ===",
            pick(lang, "Available diagnostic targets", "Objetivos de diagnóstico disponibles")
        );
        for (alias, script) in targets {
            println!("  {alias:<12} -> {script}");
        }
        return Ok(0);
    }

    if let Some((_, script)) = targets.iter().find(|(a, _)| *a == name) {
        return run_inherited(env, script, args);
    }

    for cand in [
        format!("tools/diag/{name}"),
        format!("tools/diag/{name}.sh"),
        format!("tools/diag/{name}.py"),
    ] {
        if env.tool_path(&cand).is_file() {
            return run_inherited(env, &cand, args);
        }
    }

    Err(format!(
        "{}: `{name}` ({})",
        pick(lang, "Unknown diagnostic target", "Objetivo de diagnóstico desconocido"),
        pick(lang, "run `limac diag list`", "usa `limac diag list`")
    ))
}

fn list_tools(env: &LimacEnv, lang: Lang, filter: Option<&str>) -> Result<i32, String> {
    let q = filter.unwrap_or("").to_ascii_lowercase();
    let mut found = Vec::new();
    if env.tool_path("tahoe-run/build.sh").is_file() {
        found.push("tahoe-run/build.sh".to_string());
    }
    for sub in ["tools", "tools/diag", "tools/colab"] {
        let dir = env.tool_path(sub);
        if let Ok(rd) = fs::read_dir(&dir) {
            for e in rd.filter_map(Result::ok) {
                let p = e.path();
                if p.is_file() {
                    if let Some(ext) = p.extension().and_then(|x| x.to_str()) {
                        if ext == "sh" || ext == "py" {
                            if let Ok(rel) = p.strip_prefix(&env.repo_root) {
                                found.push(rel.display().to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    found.sort();
    let shown: Vec<_> = found
        .into_iter()
        .filter(|s| q.is_empty() || s.to_ascii_lowercase().contains(&q))
        .collect();
    println!(
        "=== {} ({}) ===",
        pick(lang, "LiMac Repository CLI Tools", "Herramientas CLI del repositorio LiMac"),
        shown.len()
    );
    for item in shown {
        println!("  {item}");
    }
    Ok(0)
}
