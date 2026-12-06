//! LiMac unified Neovim-style CLI/TUI entrypoint (EN/ES).

mod catalog;
mod cli;
mod env;
mod i18n;
mod runner;
mod tui;

use std::fs;
use std::io::{self, Write};
use std::process::ExitCode;

use clap::Parser;

use crate::cli::{Cli, CltCmd, Cmd, NetCmd, ShellArgs, ShmCmd};
use crate::env::{expand_tilde, load_saved_config, LimacEnv};
use crate::i18n::{pick, Lang};
use crate::runner::{format_doctor_lines, format_status_lines, run_inherited};

fn main() -> ExitCode {
    let cli = Cli::parse();
    let saved = load_saved_config();
    let lang = Lang::detect(cli.lang.as_deref().or(saved.lang.as_deref()));
    let mut env = LimacEnv::discover(cli.root.as_deref(), cli.repo.as_deref());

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
        Cmd::Setup { auto, destino } => run_cli_setup_wizard(&mut env, lang, auto, destino.as_deref()),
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

fn prompt_line(msg: &str) -> Result<String, String> {
    print!("{msg}");
    io::stdout().flush().map_err(|e| e.to_string())?;
    let mut s = String::new();
    io::stdin().read_line(&mut s).map_err(|e| e.to_string())?;
    Ok(s.trim().to_string())
}

fn run_cli_setup_wizard(
    env: &mut LimacEnv,
    lang: Lang,
    auto: bool,
    destino: Option<&std::path::Path>,
) -> Result<i32, String> {
    println!(
        "=== {} ===",
        pick(lang, "LiMac Interactive Setup Wizard", "Asistente interactivo de configuración LiMac")
    );

    let run_auto = if auto {
        true
    } else {
        println!(
            "\n{}",
            pick(
                lang,
                "Choose setup mode:\n  [1] Automatic Mode (Easy) — download macrecovery.py, Apple macOS 26 Recovery, compile tahoe-run & extract everything\n  [2] Manual Mode — step-by-step (enter your own paths/files)",
                "Elige el modo de configuración:\n  [1] Modo automático (Fácil) — descarga macrecovery.py, Recovery oficial de macOS 26, compila tahoe-run y extrae todo\n  [2] Modo manual — paso a paso (indica tus propias rutas/archivos)"
            )
        );
        let choice = prompt_line("> ")?;
        choice.is_empty() || choice == "1"
    };

    if run_auto {
        let dst = if let Some(d) = destino {
            d.to_path_buf()
        } else {
            let def = expand_tilde("~/macos26/recovery");
            let ans = prompt_line(&format!(
                "{} [{}]: ",
                pick(lang, "Destination folder for macOS 26", "Carpeta destino para macOS 26"),
                def.display()
            ))?;
            if ans.is_empty() {
                def
            } else {
                expand_tilde(&ans)
            }
        };
        return run_inherited(
            env,
            "tools/auto_setup.py",
            &[
                "--destino".into(),
                dst.display().to_string(),
                "--lang".into(),
                lang.code().to_ascii_lowercase(),
            ],
        );
    }

    if !env.emulator_bin.is_file() {
        println!(
            "\n{}",
            pick(
                lang,
                "Step 1/3 — Missing `tahoe-run` emulator binary.\n  [1] Enter path to an existing `tahoe-run`\n  [2] Download XNU syscall tables & compile now\n  [3] Skip",
                "Paso 1/3 — Falta el binario emulador `tahoe-run`.\n  [1] Indicar ruta de un `tahoe-run` existente\n  [2] Descargar tablas XNU y compilar ahora\n  [3] Saltar"
            )
        );
        match prompt_line("> ")?.as_str() {
            "1" => {
                let p = expand_tilde(&prompt_line(pick(
                    lang,
                    "Path to `tahoe-run`: ",
                    "Ruta a `tahoe-run`: ",
                ))?);
                if p.is_file() {
                    env.emulator_bin = p;
                    env.persist(lang.code());
                    println!("[OK] {}", env.emulator_bin.display());
                } else {
                    println!(
                        "[WARN] {}: {}",
                        pick(lang, "File not found", "Archivo no encontrado"),
                        p.display()
                    );
                }
            }
            "2" => {
                let _ = run_inherited(
                    env,
                    "bash",
                    &[
                        "-lc".into(),
                        "set -e; X=/tmp/limac-xnu; if [ ! -d \"$X/.git\" ]; then git clone --depth 1 --no-checkout --filter=blob:none https://github.com/apple-oss-distributions/xnu.git \"$X\"; git -C \"$X\" sparse-checkout set /bsd/kern/syscalls.master /osfmk/kern/syscall_sw.c; git -C \"$X\" checkout; fi; bash tahoe-run/build.sh \"$X'".into(),
                    ],
                )?;
            }
            _ => {}
        }
    } else {
        println!("[OK] tahoe-run: {}", env.emulator_bin.display());
    }

    if !env.macos_root.join("usr/lib/dyld").is_file() {
        println!(
            "\n{}",
            pick(
                lang,
                "Step 2/3 — Missing extracted macOS 26 root (`usr/lib/dyld`).\n  [1] Enter existing macOS 26 folder path\n  [2] Extract from `Recovery.tar`\n  [3] Convert `BaseSystem.dmg` -> `.raw`\n  [4] Skip",
                "Paso 2/3 — Falta la carpeta de macOS 26 extraída (`usr/lib/dyld`).\n  [1] Indicar carpeta de macOS 26 existente\n  [2] Extraer desde `Recovery.tar`\n  [3] Convertir `BaseSystem.dmg` -> `.raw`\n  [4] Saltar"
            )
        );
        match prompt_line("> ")?.as_str() {
            "1" => {
                let p = expand_tilde(&prompt_line(pick(
                    lang,
                    "Path to macOS 26 root: ",
                    "Ruta a la raíz de macOS 26: ",
                ))?);
                if p.join("usr/lib/dyld").is_file() {
                    env.macos_root = p;
                    env.persist(lang.code());
                    println!("[OK] {}", env.macos_root.display());
                } else {
                    println!(
                        "[WARN] {}: {}",
                        pick(lang, "usr/lib/dyld not found in", "No se encontró usr/lib/dyld en"),
                        p.display()
                    );
                }
            }
            "2" => {
                let src = expand_tilde(&prompt_line(pick(
                    lang,
                    "Path to Recovery.tar: ",
                    "Ruta a Recovery.tar: ",
                ))?);
                let dst = expand_tilde(&prompt_line(pick(
                    lang,
                    "Destination folder: ",
                    "Carpeta destino: ",
                ))?);
                let rc = run_inherited(
                    env,
                    "tools/extraer-hfs-tar.py",
                    &[
                        "--preparar-recovery".into(),
                        src.display().to_string(),
                        dst.display().to_string(),
                    ],
                )?;
                if rc == 0 {
                    env.macos_root = dst;
                    env.persist(lang.code());
                }
            }
            "3" => {
                let src = expand_tilde(&prompt_line(pick(
                    lang,
                    "Path to BaseSystem.dmg: ",
                    "Ruta a BaseSystem.dmg: ",
                ))?);
                let dst = expand_tilde(&prompt_line(pick(
                    lang,
                    "Output .raw path: ",
                    "Ruta de salida .raw: ",
                ))?);
                let _ = run_inherited(
                    env,
                    "tools/dmg2raw.py",
                    &[src.display().to_string(), dst.display().to_string()],
                )?;
            }
            _ => {}
        }
    } else {
        println!("[OK] LIMAC_ROOT: {}", env.macos_root.display());
    }

    if env.macos_root.join("usr/lib/dyld").is_file()
        && !env
            .macos_root
            .join("Library/Developer/CommandLineTools/usr/bin/clang")
            .is_file()
    {
        let ans = prompt_line(pick(
            lang,
            "\nStep 3/3 — Install official Apple Command Line Tools (~845 MB)? [y/N]: ",
            "\nPaso 3/3 — ¿Instalar Apple Command Line Tools oficiales (~845 MB)? [s/N]: ",
        ))?;
        if matches!(ans.to_ascii_lowercase().as_str(), "y" | "yes" | "s" | "si" | "sí") {
            let _ = run_inherited(
                env,
                "tools/instalar-clt.py",
                &[env.macos_root.display().to_string()],
            )?;
        }
    }

    println!(
        "\n{}",
        pick(
            lang,
            "Setup finished! Saved to ~/.config/limac/config. Run `limac` or `limac shell --launchd`.",
            "¡Configuración guardada en ~/.config/limac/config! Ejecuta `limac` o `limac shell --launchd`."
        )
    );
    Ok(0)
}
