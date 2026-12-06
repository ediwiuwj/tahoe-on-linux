//! Main TUI event loop with LazyVim / Neovim modal ergonomics and clean PTY suspension.

pub mod state;
pub mod ui;

use std::io::{self, Write};
use std::time::Duration;

use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

use crate::catalog::{Action, ExecMode};
use crate::env::{load_saved_config, LimacEnv};
use crate::i18n::{pick, Lang};
use crate::runner::{action_args, run_inherited, spawn_streaming, RunEvent};
use crate::tui::state::{
    AppState, ExOutcome, Focus, Mode, TopIconBtn, TreeRow, View, WizardCmd, DASHBOARD_ITEMS,
};

pub fn run_tui(env: LimacEnv, lang: Lang) -> Result<i32, String> {
    enable_raw_mode().map_err(|e| format!("raw mode failed: {e}"))?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)
        .map_err(|e| format!("alt screen failed: {e}"))?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).map_err(|e| format!("terminal init failed: {e}"))?;

    let mut app = AppState::new(env, lang);
    let result = event_loop(&mut terminal, &mut app);

    if let Some(ref task) = app.running {
        task.kill();
    }
    let _ = disable_raw_mode();
    let _ = execute!(
        terminal.backend_mut(),
        DisableMouseCapture,
        LeaveAlternateScreen
    );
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
            match event::read().map_err(|e| format!("read error: {e}"))? {
                Event::Key(key) => {
                    if key.kind != KeyEventKind::Press {
                        continue;
                    }
                    if app.mode == Mode::Wizard {
                        let cmd = handle_wizard_key(app, key);
                        dispatch_wizard_cmd(terminal, app, cmd)?;
                    } else if let Some(action) = handle_key(app, key) {
                        launch_action(terminal, app, &action)?;
                    }
                }
                Event::Mouse(mouse) => {
                    if app.mode == Mode::Wizard {
                        let cmd = handle_wizard_mouse(app, mouse);
                        dispatch_wizard_cmd(terminal, app, cmd)?;
                    } else if let Some(action) = handle_mouse(app, mouse) {
                        launch_action(terminal, app, &action)?;
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn handle_wizard_key(app: &mut AppState, key: KeyEvent) -> WizardCmd {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        app.mode = Mode::Normal;
        return WizardCmd::None;
    }
    if app.wizard.prompt.is_some() {
        match key.code {
            KeyCode::Esc => {
                app.wizard.prompt = None;
                app.wizard.feedback = None;
            }
            KeyCode::Backspace => {
                app.wizard.input.pop();
            }
            KeyCode::Enter => return app.wizard_submit_input(),
            KeyCode::Char(c) => app.wizard.input.push(c),
            _ => {}
        }
        return WizardCmd::None;
    }

    let n = app.wizard_option_count();
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => {
            app.mode = Mode::Normal;
            WizardCmd::None
        }
        KeyCode::Char('j') | KeyCode::Down => {
            if app.wizard.selected + 1 < n {
                app.wizard.selected += 1;
            }
            WizardCmd::None
        }
        KeyCode::Char('k') | KeyCode::Up => {
            app.wizard.selected = app.wizard.selected.saturating_sub(1);
            WizardCmd::None
        }
        KeyCode::Char('1') if n >= 1 => app.wizard_choose(0),
        KeyCode::Char('2') if n >= 2 => app.wizard_choose(1),
        KeyCode::Char('3') if n >= 3 => app.wizard_choose(2),
        KeyCode::Char('4') if n >= 4 => app.wizard_choose(3),
        KeyCode::Enter => app.wizard_choose(app.wizard.selected),
        _ => WizardCmd::None,
    }
}

fn handle_wizard_mouse(app: &mut AppState, m: MouseEvent) -> WizardCmd {
    let (col, row) = (m.column, m.row);
    match m.kind {
        MouseEventKind::Moved if app.wizard.prompt.is_none() => {
            if in_rect(app.hit.wizard_options, col, row) {
                let idx = (row - app.hit.wizard_options.y) as usize;
                if idx < app.wizard_option_count() {
                    app.wizard.selected = idx;
                }
            }
            WizardCmd::None
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if in_rect(app.hit.lualine_lang, col, row) {
                app.toggle_lang();
                return WizardCmd::None;
            }
            if app.wizard.prompt.is_none() && in_rect(app.hit.wizard_options, col, row) {
                let idx = (row - app.hit.wizard_options.y) as usize;
                if idx < app.wizard_option_count() {
                    app.wizard.selected = idx;
                    return app.wizard_choose(idx);
                }
            } else if !in_rect(app.hit.popup_modal, col, row) {
                app.mode = Mode::Normal;
            }
            WizardCmd::None
        }
        _ => WizardCmd::None,
    }
}

fn dispatch_wizard_cmd(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut AppState,
    cmd: WizardCmd,
) -> Result<(), String> {
    match cmd {
        WizardCmd::None => Ok(()),
        WizardCmd::RunActionId(id) => {
            if let Some(act) = find_action(app, &id) {
                launch_action(terminal, app, &act)?;
            }
            Ok(())
        }
        WizardCmd::RunCustom {
            title,
            program,
            args,
        } => {
            let cmd_line = format!("$ {program} {}", args.join(" "));
            app.open_or_replace_buffer(
                "setup",
                "setup".into(),
                None,
                vec![cmd_line],
                None,
                true,
            );
            match spawn_streaming(&app.env, &program, &args) {
                Ok(task) => {
                    app.running = Some(task);
                    app.running_label = Some(title.clone());
                    app.status_message = format!(
                        "{}: {title}",
                        pick(app.lang, "Running", "Ejecutando")
                    );
                }
                Err(e) => {
                    app.last_exit_code = Some(1);
                    app.push_output(format!("error: {e}"));
                    app.status_message = e;
                }
            }
            Ok(())
        }
    }
}

fn in_rect(r: Rect, col: u16, row: u16) -> bool {
    r.width > 0
        && r.height > 0
        && col >= r.x
        && col < r.x.saturating_add(r.width)
        && row >= r.y
        && row < r.y.saturating_add(r.height)
}

fn handle_mouse(app: &mut AppState, m: MouseEvent) -> Option<Action> {
    let (col, row) = (m.column, m.row);

    match m.kind {
        MouseEventKind::Moved => {
            app.hovered_icon = None;
            app.hovered_tab = None;
            if app.mode == Mode::Telescope {
                if in_rect(app.hit.telescope_results, col, row) {
                    let idx = app.hit.telescope_offset + (row - app.hit.telescope_results.y) as usize;
                    if idx < app.filtered.len() {
                        app.selected = idx;
                    }
                }
                return None;
            }
            if app.mode != Mode::Normal {
                return None;
            }
            for &(rect, btn) in &app.hit.top_icons {
                if in_rect(rect, col, row) {
                    app.hovered_icon = Some(btn);
                    return None;
                }
            }
            for &(tab_rect, close_rect, bidx) in &app.hit.tab_items {
                if in_rect(tab_rect, col, row) || in_rect(close_rect, col, row) {
                    app.hovered_tab = Some(bidx);
                    return None;
                }
            }
            if app.sidebar_open && in_rect(app.hit.neotree_list, col, row) {
                let idx = app.hit.neotree_offset + (row - app.hit.neotree_list.y) as usize;
                if idx < app.tree_rows.len() {
                    app.focus = Focus::Sidebar;
                    app.tree_selected = idx;
                }
            } else if app.view == View::Dashboard && in_rect(app.hit.dashboard_menu, col, row) {
                let idx = (row - app.hit.dashboard_menu.y) as usize;
                if idx < DASHBOARD_ITEMS.len() {
                    app.focus = Focus::Main;
                    app.dash_selected = idx;
                }
            }
            None
        }
        MouseEventKind::Down(MouseButton::Left) => {
            // Clicking the EN/ES pill in lualine toggles language from anywhere
            if in_rect(app.hit.lualine_lang, col, row) {
                app.toggle_lang();
                return None;
            }
            match app.mode {
                Mode::Telescope => {
                    if in_rect(app.hit.telescope_results, col, row) {
                        let idx =
                            app.hit.telescope_offset + (row - app.hit.telescope_results.y) as usize;
                        if idx < app.filtered.len() {
                            app.selected = idx;
                            app.mode = Mode::Normal;
                            return app.current_action().cloned();
                        }
                    } else if !in_rect(app.hit.telescope_modal, col, row) {
                        app.mode = Mode::Normal;
                    }
                    None
                }
                Mode::Help | Mode::WhichKey | Mode::Command | Mode::Wizard => {
                    if !in_rect(app.hit.popup_modal, col, row) {
                        app.mode = Mode::Normal;
                    }
                    None
                }
                Mode::Normal => {
                    // Bufferline clicks (Dashboard tab, buffer tabs, close `×`, top-right icons)
                    if in_rect(app.hit.tab_dashboard, col, row) {
                        app.show_dashboard();
                        return None;
                    }
                    let tab_hit = app.hit.tab_items.iter().find_map(|&(tr, cr, bidx)| {
                        if in_rect(cr, col, row) {
                            Some((bidx, true))
                        } else if in_rect(tr, col, row) {
                            Some((bidx, false))
                        } else {
                            None
                        }
                    });
                    if let Some((bidx, is_close)) = tab_hit {
                        if is_close {
                            app.close_buffer(bidx);
                        } else {
                            app.switch_to_buffer(bidx);
                        }
                        return None;
                    }
                    let icon_hit = app
                        .hit
                        .top_icons
                        .iter()
                        .find(|(rect, _)| in_rect(*rect, col, row))
                        .map(|(_, btn)| *btn);
                    if let Some(btn) = icon_hit {
                        match btn {
                            TopIconBtn::NeoTree => app.toggle_sidebar(),
                            TopIconBtn::Telescope => app.open_telescope(),
                            TopIconBtn::Setup => app.open_wizard(None),
                            TopIconBtn::Help => app.mode = Mode::Help,
                        }
                        return None;
                    }
                    if app.sidebar_open && in_rect(app.hit.neotree_list, col, row) {
                        let idx =
                            app.hit.neotree_offset + (row - app.hit.neotree_list.y) as usize;
                        if let Some(&row_kind) = app.tree_rows.get(idx) {
                            app.focus = Focus::Sidebar;
                            app.tree_selected = idx;
                            return match row_kind {
                                TreeRow::Folder(cat) => {
                                    app.toggle_tree_folder(cat);
                                    None
                                }
                                TreeRow::Action(aidx) => app.actions.get(aidx).cloned(),
                            };
                        }
                    }
                    if app.view == View::Dashboard && in_rect(app.hit.dashboard_menu, col, row) {
                        let idx = (row - app.hit.dashboard_menu.y) as usize;
                        if let Some(item) = DASHBOARD_ITEMS.get(idx) {
                            app.focus = Focus::Main;
                            app.dash_selected = idx;
                            return dispatch_dash_id(app, item.action_id);
                        }
                    }
                    None
                }
            }
        }
        MouseEventKind::ScrollDown => {
            if app.view == View::Buffer && app.mode == Mode::Normal {
                for _ in 0..3 {
                    app.move_down();
                }
            } else {
                app.move_down();
            }
            None
        }
        MouseEventKind::ScrollUp => {
            if app.view == View::Buffer && app.mode == Mode::Normal {
                for _ in 0..3 {
                    app.move_up();
                }
            } else {
                app.move_up();
            }
            None
        }
        _ => None,
    }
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
                app.save_active_buffer();
                let saved = load_saved_config();
                if let Some(r) = saved.macos_root {
                    app.env.macos_root = r;
                }
                if let Some(b) = saved.emulator_bin {
                    app.env.emulator_bin = b;
                }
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

fn find_action(app: &AppState, id: &str) -> Option<Action> {
    app.actions.iter().find(|a| a.id == id).cloned()
}

fn dispatch_dash_id(app: &mut AppState, id: &str) -> Option<Action> {
    match id {
        "__telescope__" => {
            app.open_telescope();
            None
        }
        "__neotree__" => {
            app.toggle_sidebar();
            None
        }
        "__lang__" => {
            app.toggle_lang();
            None
        }
        "__quit__" => {
            app.should_quit = true;
            None
        }
        real_id => find_action(app, real_id),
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
            app.status_message = pick(app.lang, "Process cancelled", "Proceso cancelado").into();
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
        Mode::WhichKey => handle_which_key(app, key),
        Mode::Telescope => handle_telescope_key(app, key),
        Mode::Command => handle_command_key(app, key),
        Mode::Wizard => None,
        Mode::Normal => handle_normal_key(app, key),
    }
}

fn handle_which_key(app: &mut AppState, key: KeyEvent) -> Option<Action> {
    app.mode = Mode::Normal;
    match key.code {
        KeyCode::Char('s') => find_action(app, "shell-launchd"),
        KeyCode::Char('S') => find_action(app, "shell"),
        KeyCode::Char('c') => find_action(app, "clt-test"),
        KeyCode::Char('i') => find_action(app, "clt-install"),
        KeyCode::Char('d') => find_action(app, "doctor"),
        KeyCode::Char('n') => find_action(app, "net-status"),
        KeyCode::Char('b') => find_action(app, "battery"),
        KeyCode::Char('t') => find_action(app, "nucleo-test"),
        KeyCode::Char('x') => find_action(app, "shm-clean"),
        KeyCode::Char('f') => {
            app.open_telescope();
            None
        }
        KeyCode::Char('e') => {
            app.toggle_sidebar();
            None
        }
        KeyCode::Char('h') => {
            app.show_dashboard();
            None
        }
        KeyCode::Char('l') | KeyCode::Char('L') => {
            app.toggle_lang();
            None
        }
        KeyCode::Char('q') => {
            app.should_quit = true;
            None
        }
        _ => None,
    }
}

fn handle_telescope_key(app: &mut AppState, key: KeyEvent) -> Option<Action> {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('j') | KeyCode::Char('n') => {
                app.move_down();
                return None;
            }
            KeyCode::Char('k') | KeyCode::Char('p') => {
                app.move_up();
                return None;
            }
            _ => {}
        }
    }
    match key.code {
        KeyCode::Esc => {
            app.mode = Mode::Normal;
            None
        }
        KeyCode::Down => {
            app.move_down();
            None
        }
        KeyCode::Up => {
            app.move_up();
            None
        }
        KeyCode::Backspace => {
            app.filter_query.pop();
            app.recompute_filter();
            None
        }
        KeyCode::Enter => {
            app.mode = Mode::Normal;
            app.current_action().cloned()
        }
        KeyCode::Char(c) => {
            app.filter_query.push(c);
            app.recompute_filter();
            None
        }
        _ => None,
    }
}

fn handle_command_key(app: &mut AppState, key: KeyEvent) -> Option<Action> {
    match key.code {
        KeyCode::Esc => {
            app.command_input.clear();
            app.mode = Mode::Normal;
            None
        }
        KeyCode::Backspace => {
            app.command_input.pop();
            None
        }
        KeyCode::Enter => {
            let cmd = std::mem::take(&mut app.command_input);
            app.mode = Mode::Normal;
            if let ExOutcome::RunActionById(id) = app.execute_ex_command(&cmd) {
                if let Some(act) = find_action(app, &id) {
                    return Some(act);
                }
                app.status_message = format!(
                    "{}: {id}",
                    pick(app.lang, "Action not found", "Acción no encontrada")
                );
            }
            None
        }
        KeyCode::Char(c) => {
            app.command_input.push(c);
            None
        }
        _ => None,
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
                if app.sidebar_open {
                    app.focus = match app.focus {
                        Focus::Sidebar => Focus::Main,
                        Focus::Main => Focus::Sidebar,
                    };
                }
                return None;
            }
            _ => {}
        }
    }

    // Dashboard single-key LazyVim shortcuts when focus is on Dashboard
    if app.view == View::Dashboard && app.focus == Focus::Main {
        if let KeyCode::Char(ch) = key.code {
            if let Some(item) = DASHBOARD_ITEMS.iter().find(|it| it.key == ch) {
                return dispatch_dash_id(app, item.action_id);
            }
        }
    }

    match key.code {
        KeyCode::Char(' ') => {
            app.mode = Mode::WhichKey;
        }
        KeyCode::Char('q') => {
            app.should_quit = true;
        }
        KeyCode::Char('j') | KeyCode::Down => app.move_down(),
        KeyCode::Char('k') | KeyCode::Up => app.move_up(),
        KeyCode::Char('h') | KeyCode::Left => {
            if app.sidebar_open {
                app.focus = Focus::Sidebar;
            }
        }
        KeyCode::Char('l') | KeyCode::Right => {
            app.focus = Focus::Main;
        }
        KeyCode::Char('g') => app.pending_g = true,
        KeyCode::Char('G') => app.jump_bottom(),
        KeyCode::Char('e') => app.toggle_sidebar(),
        KeyCode::Char('/') | KeyCode::Char('f') => app.open_telescope(),
        KeyCode::Char(':') => {
            app.command_input.clear();
            app.mode = Mode::Command;
        }
        KeyCode::Char('?') => {
            app.mode = Mode::Help;
        }
        KeyCode::Char('L') => app.toggle_lang(),
        KeyCode::Char('r') => app.refresh_status(),
        KeyCode::Char('R') if app.view == View::Buffer => {
            return app.last_action.clone();
        }
        KeyCode::Char('H') if !app.buffers.is_empty() => app.prev_buffer(),
        KeyCode::Char('b') if app.view == View::Buffer => {
            app.show_dashboard();
        }
        KeyCode::Tab if !app.buffers.is_empty() => app.next_buffer(),
        KeyCode::BackTab if !app.buffers.is_empty() => app.prev_buffer(),
        KeyCode::Esc => {
            if app.view == View::Buffer {
                app.show_dashboard();
            }
        }
        KeyCode::Enter => {
            if app.sidebar_open && app.focus == Focus::Sidebar {
                if let Some(&row_kind) = app.tree_rows.get(app.tree_selected) {
                    return match row_kind {
                        TreeRow::Folder(cat) => {
                            app.toggle_tree_folder(cat);
                            None
                        }
                        TreeRow::Action(aidx) => app.actions.get(aidx).cloned(),
                    };
                }
            }
            if app.view == View::Dashboard {
                if let Some(item) = DASHBOARD_ITEMS.get(app.dash_selected) {
                    return dispatch_dash_id(app, item.action_id);
                }
            }
        }
        _ => {}
    }
    None
}

fn needs_macos_runtime(action: &Action) -> bool {
    matches!(
        action.id,
        "shell"
            | "shell-launchd"
            | "shell-rw"
            | "sw-vers"
            | "net-curl"
            | "clt-test"
            | "battery"
            | "shell-survey"
            | "diskutil-full"
            | "iokit-linux"
            | "keychains"
            | "discos"
            | "boot-profile"
    )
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

    if needs_macos_runtime(action) && !app.macos_ready() {
        app.open_wizard(Some((action.id, action.title.get(app.lang))));
        return Ok(());
    }

    app.last_action = Some(action.clone());

    match action.mode {
        ExecMode::BuiltinStatus => {
            app.show_builtin_status();
        }
        ExecMode::BuiltinDoctor => {
            app.show_builtin_doctor();
        }
        ExecMode::BuiltinWizard => {
            app.open_wizard(None);
        }
        ExecMode::Interactive => {
            let args = action_args(&app.env, action);
            let _ = disable_raw_mode();
            let _ = execute!(
                terminal.backend_mut(),
                DisableMouseCapture,
                LeaveAlternateScreen
            );
            let _ = terminal.show_cursor();

            let res = run_inherited(&app.env, action.program, &args);
            if matches!(res, Ok(rc) if rc != 0) || res.is_err() {
                if let Err(ref e) = res {
                    eprintln!("limac: {e}");
                }
                eprint!(
                    "\n{}",
                    pick(
                        app.lang,
                        "Press Enter to return to LiMac...",
                        "Pulsa Enter para volver a LiMac..."
                    )
                );
                let _ = io::stderr().flush();
                let mut dummy = String::new();
                let _ = io::stdin().read_line(&mut dummy);
            }

            let _ = enable_raw_mode();
            let _ = execute!(
                terminal.backend_mut(),
                EnterAlternateScreen,
                EnableMouseCapture
            );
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
                    app.view = View::Buffer;
                    app.push_output(format!("error: {e}"));
                    app.status_message = e;
                }
            }
        }
        ExecMode::Capture => {
            let args = action_args(&app.env, action);
            let cmd_line = format!("$ {} {}", action.program, args.join(" "));
            app.open_or_replace_buffer(
                action.id,
                action.id.to_string(),
                Some(action.clone()),
                vec![cmd_line],
                None,
                true,
            );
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

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    #[test]
    fn mouse_hover_and_click_on_dashboard_and_lualine() {
        let env = LimacEnv::discover(None, None);
        let mut app = AppState::new(env, Lang::En);
        let backend = TestBackend::new(120, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();

        // Hover over 5th item (index 4: "doctor")
        let target_x = app.hit.dashboard_menu.x + 4;
        let target_y = app.hit.dashboard_menu.y + 4;
        let hover = MouseEvent {
            kind: MouseEventKind::Moved,
            column: target_x,
            row: target_y,
            modifiers: KeyModifiers::NONE,
        };
        assert!(handle_mouse(&mut app, hover).is_none());
        assert_eq!(app.dash_selected, 4);

        // Click on 5th item -> returns "doctor" action
        let click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: target_x,
            row: target_y,
            modifiers: KeyModifiers::NONE,
        };
        let act = handle_mouse(&mut app, click).expect("expected action on click");
        assert_eq!(act.id, "doctor");

        // Click on EN/ES badge in lualine -> toggles to ES
        let lang_click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: app.hit.lualine_lang.x + 1,
            row: app.hit.lualine_lang.y,
            modifiers: KeyModifiers::NONE,
        };
        assert!(handle_mouse(&mut app, lang_click).is_none());
        assert_eq!(app.lang, Lang::Es);

        // Interactive Wizard when macOS runtime is missing
        let shell_act = find_action(&app, "shell-launchd").unwrap();
        assert!(needs_macos_runtime(&shell_act));
        app.open_wizard(Some((shell_act.id, shell_act.title.get(app.lang))));
        assert_eq!(app.mode, Mode::Wizard);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        assert!(app.hit.wizard_options.width > 0);
        // Choosing option 0 opens inline path prompt
        app.wizard_choose(0);
        assert!(app.wizard.prompt.is_some());
    }
}
