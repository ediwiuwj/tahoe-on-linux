//! Main TUI event loop with clean terminal restore and interactive PTY suspension.

pub mod state;
pub mod ui;

use std::io;
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use crate::catalog::{Action, Category, ExecMode};
use crate::env::LimacEnv;
use crate::i18n::{pick, Lang};
use crate::runner::{action_args, run_inherited, spawn_streaming, RunEvent};
use crate::tui::state::{AppState, ExOutcome, Focus, Mode};

pub fn run_tui(env: LimacEnv, lang: Lang) -> Result<i32, String> {
    enable_raw_mode().map_err(|e| format!("raw mode failed: {e}"))?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen).map_err(|e| format!("alt screen failed: {e}"))?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).map_err(|e| format!("terminal init failed: {e}"))?;

    let mut app = AppState::new(env, lang);
    let result = event_loop(&mut terminal, &mut app);

    if let Some(ref task) = app.running {
        task.kill();
    }
    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
    let _ = terminal.show_cursor();

    result.map(|()| 0)
}

fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut AppState,
) -> Result<(), String> {
    while !app.should_quit {
        drain_running_events(app);
        terminal
            .draw(|f| ui::render(f, app))
            .map_err(|e| format!("draw error: {e}"))?;

        if event::poll(Duration::from_millis(60)).map_err(|e| format!("poll error: {e}"))? {
            if let Event::Key(key) = event::read().map_err(|e| format!("read error: {e}"))? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                if let Some(action) = handle_key(app, key) {
                    launch_action(terminal, app, &action)?;
                }
            }
        }
    }
    Ok(())
}

fn drain_running_events(app: &mut AppState) {
    let mut finished = None;
    let mut lines = Vec::new();
    if let Some(ref task) = app.running {
        while let Ok(ev) = task.rx.try_recv() {
            match ev {
                RunEvent::Line(l) => lines.push(l),
                RunEvent::Finished(rc) => {
                    finished = Some(Ok(rc));
                    break;
                }
                RunEvent::Error(e) => {
                    finished = Some(Err(e));
                    break;
                }
            }
        }
    }
    for l in lines {
        app.push_output(l);
    }
    if let Some(done) = finished {
        app.running = None;
        let label = app.running_label.take().unwrap_or_default();
        match done {
            Ok(rc) => {
                app.last_exit_code = Some(rc);
                app.status_message = format!(
                    "{}: {label} (rc={rc})",
                    pick(app.lang, "Finished", "Finalizado")
                );
                app.status = app.env.probe_status();
            }
            Err(e) => {
                app.last_exit_code = Some(1);
                app.push_output(format!("error: {e}"));
                app.status_message = format!("Error: {e}");
            }
        }
    }
}

fn handle_key(app: &mut AppState, key: KeyEvent) -> Option<Action> {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        if let Some(task) = app.running.take() {
            task.kill();
            app.running_label = None;
            app.push_output(
                pick(app.lang, "--- Process stopped (Ctrl-C) ---", "--- Proceso detenido (Ctrl-C) ---")
                    .into(),
            );
            app.status_message =
                pick(app.lang, "Process cancelled", "Proceso cancelado").into();
            return None;
        }
        app.should_quit = true;
        return None;
    }

    match app.mode {
        Mode::Help => {
            if matches!(key.code, KeyCode::Esc | KeyCode::Char('?' | 'q') | KeyCode::Enter) {
                app.mode = Mode::Normal;
            }
            None
        }
        Mode::Filter => {
            match key.code {
                KeyCode::Esc => {
                    app.filter_query.clear();
                    app.recompute_filter();
                    app.mode = Mode::Normal;
                }
                KeyCode::Enter => {
                    app.mode = Mode::Normal;
                }
                KeyCode::Backspace => {
                    app.filter_query.pop();
                    app.recompute_filter();
                }
                KeyCode::Char(c) => {
                    app.filter_query.push(c);
                    app.recompute_filter();
                }
                _ => {}
            }
            None
        }
        Mode::Command => {
            match key.code {
                KeyCode::Esc => {
                    app.command_input.clear();
                    app.mode = Mode::Normal;
                }
                KeyCode::Backspace => {
                    app.command_input.pop();
                    if app.command_input.is_empty() {
                        // stay in command mode until Esc/Enter like Neovim
                    }
                }
                KeyCode::Enter => {
                    let cmd = std::mem::take(&mut app.command_input);
                    app.mode = Mode::Normal;
                    if let ExOutcome::RunActionById(id) = app.execute_ex_command(&cmd) {
                        if let Some(act) = app.actions.iter().find(|a| a.id == id).cloned() {
                            return Some(act);
                        }
                        app.status_message = format!(
                            "{}: {id}",
                            pick(app.lang, "Action not found", "Acción no encontrada")
                        );
                    }
                }
                KeyCode::Char(c) => {
                    app.command_input.push(c);
                }
                _ => {}
            }
            None
        }
        Mode::Normal => handle_normal_key(app, key),
    }
}

fn handle_normal_key(app: &mut AppState, key: KeyEvent) -> Option<Action> {
    if app.pending_g {
        app.pending_g = false;
        if key.code == KeyCode::Char('g') {
            app.jump_top();
            return None;
        }
    }

    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('d') => {
                app.half_page_down();
                return None;
            }
            KeyCode::Char('u') => {
                app.half_page_up();
                return None;
            }
            KeyCode::Char('w') => {
                app.focus = match app.focus {
                    Focus::Explorer => Focus::Output,
                    Focus::Output => Focus::Explorer,
                };
                return None;
            }
            _ => {}
        }
    }

    match key.code {
        KeyCode::Char('q') => {
            app.should_quit = true;
        }
        KeyCode::Char('j') | KeyCode::Down => app.move_down(),
        KeyCode::Char('k') | KeyCode::Up => app.move_up(),
        KeyCode::Char('h') | KeyCode::Left => app.focus = Focus::Explorer,
        KeyCode::Char('l') | KeyCode::Right => app.focus = Focus::Output,
        KeyCode::Char('g') => app.pending_g = true,
        KeyCode::Char('G') => app.jump_bottom(),
        KeyCode::Tab => app.set_category(app.category.next()),
        KeyCode::BackTab => app.set_category(app.category.prev()),
        KeyCode::Char('1') => app.set_category(Category::All),
        KeyCode::Char('2') => app.set_category(Category::Shell),
        KeyCode::Char('3') => app.set_category(Category::Setup),
        KeyCode::Char('4') => app.set_category(Category::Network),
        KeyCode::Char('5') => app.set_category(Category::Validate),
        KeyCode::Char('6') => app.set_category(Category::Diag),
        KeyCode::Char('/') => {
            app.mode = Mode::Filter;
        }
        KeyCode::Char(':') => {
            app.command_input.clear();
            app.mode = Mode::Command;
        }
        KeyCode::Char('?') => {
            app.mode = Mode::Help;
        }
        KeyCode::Char('L') => app.toggle_lang(),
        KeyCode::Char('r') => app.refresh_status(),
        KeyCode::Esc => {
            if !app.filter_query.is_empty() {
                app.filter_query.clear();
                app.recompute_filter();
            }
        }
        KeyCode::Enter => {
            return app.current_action().cloned();
        }
        _ => {}
    }
    None
}

fn launch_action(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut AppState,
    action: &Action,
) -> Result<(), String> {
    if app.running.is_some() {
        app.status_message = pick(
            app.lang,
            "A process is already running (press Ctrl-C to stop it)",
            "Ya hay un proceso en ejecución (pulsa Ctrl-C para detenerlo)",
        )
        .into();
        return Ok(());
    }

    match action.mode {
        ExecMode::BuiltinStatus => {
            app.show_builtin_status();
        }
        ExecMode::BuiltinDoctor => {
            app.show_builtin_doctor();
        }
        ExecMode::Interactive => {
            let args = action_args(&app.env, action);
            let _ = disable_raw_mode();
            let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
            let _ = terminal.show_cursor();

            let res = run_inherited(&app.env, action.program, &args);

            let _ = enable_raw_mode();
            let _ = execute!(terminal.backend_mut(), EnterAlternateScreen);
            let _ = terminal.clear();

            match res {
                Ok(rc) => {
                    app.last_exit_code = Some(rc);
                    app.status = app.env.probe_status();
                    app.status_message = format!(
                        "{}: {} (rc={rc})",
                        pick(app.lang, "Interactive session ended", "Sesión interactiva cerrada"),
                        action.title.get(app.lang)
                    );
                }
                Err(e) => {
                    app.last_exit_code = Some(1);
                    app.push_output(format!("error: {e}"));
                    app.status_message = e;
                }
            }
        }
        ExecMode::Capture => {
            let args = action_args(&app.env, action);
            app.output_lines.clear();
            app.output_scroll = 0;
            app.auto_follow = true;
            app.last_exit_code = None;
            app.push_output(format!("$ {} {}", action.program, args.join(" ")));
            match spawn_streaming(&app.env, action.program, &args) {
                Ok(task) => {
                    app.running = Some(task);
                    app.running_label = Some(action.title.get(app.lang).to_string());
                    app.status_message = format!(
                        "{}: {}",
                        pick(app.lang, "Running", "Ejecutando"),
                        action.title.get(app.lang)
                    );
                }
                Err(e) => {
                    app.last_exit_code = Some(1);
                    app.push_output(format!("error: {e}"));
                    app.status_message = e;
                }
            }
        }
    }
    Ok(())
}
