//! Neovim-inspired Ratatui renderer (TokyoNight palette, lualine statusline, split panes).

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Tabs, Wrap};
use ratatui::Frame;

use crate::catalog::{Category, ExecMode};
use crate::i18n::{pick, Lang};
use crate::runner::preview_command;
use crate::tui::state::{AppState, Focus, Mode};

const BG_DARK: Color = Color::Rgb(26, 27, 38);
const BG_PANEL: Color = Color::Rgb(31, 35, 53);
const FG_TEXT: Color = Color::Rgb(192, 202, 245);
const FG_MUTED: Color = Color::Rgb(115, 122, 162);
const BLUE: Color = Color::Rgb(122, 162, 247);
const CYAN: Color = Color::Rgb(125, 207, 255);
const GREEN: Color = Color::Rgb(158, 206, 106);
const MAGENTA: Color = Color::Rgb(187, 154, 247);
const ORANGE: Color = Color::Rgb(255, 158, 100);
const RED: Color = Color::Rgb(247, 118, 142);
const YELLOW: Color = Color::Rgb(224, 175, 104);

pub fn render(frame: &mut Frame<'_>, app: &AppState) {
    let area = frame.area();
    frame.render_widget(Block::default().style(Style::default().bg(BG_DARK).fg(FG_TEXT)), area);

    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Top header + category tabs
            Constraint::Min(10),   // Main Neovim split (Explorer | Inspector + Output)
            Constraint::Length(1), // Lualine statusline
            Constraint::Length(1), // Command / Filter / Message bar
        ])
        .split(area);

    render_header(frame, app, root[0]);
    render_body(frame, app, root[1]);
    render_statusline(frame, app, root[2]);
    render_cmdline(frame, app, root[3]);

    if app.mode == Mode::Help {
        render_help_popup(frame, app, area);
    }
}

fn render_header(frame: &mut Frame<'_>, app: &AppState, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(44), Constraint::Length(42)])
        .split(area);

    let tab_titles: Vec<Line<'_>> = Category::TABS
        .iter()
        .enumerate()
        .map(|(i, cat)| Line::from(format!(" {}:{} ", i + 1, cat.label(app.lang))))
        .collect();
    let selected_tab = Category::TABS
        .iter()
        .position(|&c| c == app.category)
        .unwrap_or(0);

    let tabs = Tabs::new(tab_titles)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(BLUE))
                .style(Style::default().bg(BG_DARK))
                .title(Span::styled(
                    " LiMac · macOS 26 on Linux ",
                    Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
                )),
        )
        .select(selected_tab)
        .style(Style::default().fg(FG_MUTED))
        .highlight_style(
            Style::default()
                .fg(BG_DARK)
                .bg(BLUE)
                .add_modifier(Modifier::BOLD),
        );
    frame.render_widget(tabs, chunks[0]);

    let emu_badge = if app.status.emulator_exists {
        Span::styled(" EMU:OK ", Style::default().fg(BG_DARK).bg(GREEN).add_modifier(Modifier::BOLD))
    } else {
        Span::styled(" EMU:-- ", Style::default().fg(BG_DARK).bg(ORANGE).add_modifier(Modifier::BOLD))
    };
    let clt_badge = if app.status.clt_installed {
        Span::styled(" CLT:OK ", Style::default().fg(BG_DARK).bg(CYAN).add_modifier(Modifier::BOLD))
    } else {
        Span::styled(" CLT:-- ", Style::default().fg(BG_DARK).bg(FG_MUTED))
    };
    let shm_badge = if app.status.shm_files == 0 || app.status.active_tahoe_procs > 0 {
        Span::styled(" SHM:0 ", Style::default().fg(BG_DARK).bg(GREEN))
    } else {
        Span::styled(
            format!(" SHM:{} ", app.status.shm_files),
            Style::default().fg(BG_DARK).bg(RED).add_modifier(Modifier::BOLD),
        )
    };
    let lang_badge = Span::styled(
        format!(" {} ", app.lang.code()),
        Style::default()
            .fg(BG_DARK)
            .bg(MAGENTA)
            .add_modifier(Modifier::BOLD),
    );

    let badges = Paragraph::new(Line::from(vec![
        emu_badge,
        Span::raw(" "),
        clt_badge,
        Span::raw(" "),
        shm_badge,
        Span::raw(" "),
        lang_badge,
    ]))
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(FG_MUTED))
            .style(Style::default().bg(BG_DARK))
            .title(Span::styled(
                pick(app.lang, " Status ", " Estado "),
                Style::default().fg(FG_MUTED),
            )),
    );
    frame.render_widget(badges, chunks[1]);
}

fn render_body(frame: &mut Frame<'_>, app: &AppState, area: Rect) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(38), Constraint::Percentage(62)])
        .split(area);

    render_explorer(frame, app, cols[0]);

    let right = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(8), Constraint::Min(6)])
        .split(cols[1]);

    render_inspector(frame, app, right[0]);
    render_output(frame, app, right[1]);
}

fn render_explorer(frame: &mut Frame<'_>, app: &AppState, area: Rect) {
    let focused = app.focus == Focus::Explorer;
    let border_color = if focused { BLUE } else { FG_MUTED };

    let title = if app.filter_query.is_empty() {
        format!(
            " {} ({}) ",
            pick(app.lang, "Explorer", "Explorador"),
            app.filtered.len()
        )
    } else {
        format!(
            " {} /{}/ ({}) ",
            pick(app.lang, "Explorer", "Explorador"),
            app.filter_query,
            app.filtered.len()
        )
    };

    let items: Vec<ListItem<'_>> = app
        .filtered
        .iter()
        .map(|&idx| {
            let a = &app.actions[idx];
            let icon = match a.mode {
                ExecMode::Interactive => Span::styled("󰆍 ", Style::default().fg(GREEN)),
                ExecMode::Capture => Span::styled("▶ ", Style::default().fg(CYAN)),
                ExecMode::BuiltinDoctor | ExecMode::BuiltinStatus => {
                    Span::styled("● ", Style::default().fg(MAGENTA))
                }
            };
            ListItem::new(Line::from(vec![
                icon,
                Span::styled(a.title.get(app.lang), Style::default().fg(FG_TEXT)),
            ]))
        })
        .collect();

    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(border_color))
                .style(Style::default().bg(BG_DARK))
                .title(Span::styled(
                    title,
                    Style::default()
                        .fg(if focused { CYAN } else { FG_MUTED })
                        .add_modifier(Modifier::BOLD),
                )),
        )
        .highlight_style(
            Style::default()
                .bg(BG_PANEL)
                .fg(CYAN)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▎ ");

    let mut list_state = ListState::default();
    if !app.filtered.is_empty() {
        list_state.select(Some(app.selected));
    }
    frame.render_stateful_widget(list, area, &mut list_state);
}

fn render_inspector(frame: &mut Frame<'_>, app: &AppState, area: Rect) {
    let lines = if let Some(action) = app.current_action() {
        let mode_txt = match action.mode {
            ExecMode::Interactive => pick(
                app.lang,
                "Interactive PTY (suspends TUI cleanly)",
                "PTY interactivo (suspende TUI limpiamente)",
            ),
            ExecMode::Capture => pick(
                app.lang,
                "Live streaming output buffer",
                "Salida en vivo en el búfer inferior",
            ),
            ExecMode::BuiltinStatus | ExecMode::BuiltinDoctor => {
                pick(app.lang, "Built-in instant probe", "Comprobación interna instantánea")
            }
        };
        vec![
            Line::from(vec![
                Span::styled(
                    action.title.get(app.lang),
                    Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("  [{}]", action.id), Style::default().fg(MAGENTA)),
            ]),
            Line::from(Span::styled(action.desc.get(app.lang), Style::default().fg(FG_TEXT))),
            Line::from(vec![
                Span::styled(
                    format!("{}: ", pick(app.lang, "Command", "Orden")),
                    Style::default().fg(YELLOW),
                ),
                Span::styled(preview_command(&app.env, action), Style::default().fg(GREEN)),
            ]),
            Line::from(vec![
                Span::styled(
                    format!("{}: ", pick(app.lang, "Mode", "Modo")),
                    Style::default().fg(FG_MUTED),
                ),
                Span::styled(mode_txt, Style::default().fg(FG_TEXT)),
            ]),
            Line::from(vec![
                Span::styled("LIMAC_ROOT: ", Style::default().fg(FG_MUTED)),
                Span::styled(
                    app.env.macos_root.display().to_string(),
                    Style::default().fg(BLUE),
                ),
            ]),
        ]
    } else {
        vec![Line::from(Span::styled(
            pick(
                app.lang,
                "No actions match the current filter. Press Esc or / to adjust.",
                "Ninguna acción coincide con el filtro. Pulsa Esc o / para ajustar.",
            ),
            Style::default().fg(ORANGE),
        ))]
    };

    let panel = Paragraph::new(lines)
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(FG_MUTED))
                .style(Style::default().bg(BG_DARK))
                .title(Span::styled(
                    pick(app.lang, " Inspector ", " Inspector "),
                    Style::default().fg(YELLOW).add_modifier(Modifier::BOLD),
                )),
        );
    frame.render_widget(panel, area);
}

fn render_output(frame: &mut Frame<'_>, app: &AppState, area: Rect) {
    let focused = app.focus == Focus::Output;
    let border_color = if focused { BLUE } else { FG_MUTED };

    let title = if let Some(ref label) = app.running_label {
        format!(
            " {} — {} [Ctrl-C {}] ",
            pick(app.lang, "Output", "Salida"),
            label,
            pick(app.lang, "stop", "parar")
        )
    } else if let Some(rc) = app.last_exit_code {
        format!(
            " {} (rc={rc}, {} {}) ",
            pick(app.lang, "Output", "Salida"),
            app.output_lines.len(),
            pick(app.lang, "lines", "líneas")
        )
    } else {
        format!(
            " {} ({} {}) ",
            pick(app.lang, "Output", "Salida"),
            app.output_lines.len(),
            pick(app.lang, "lines", "líneas")
        )
    };

    let visible_height = area.height.saturating_sub(2) as usize;
    let total = app.output_lines.len();
    let max_start = total.saturating_sub(visible_height);
    let start = if app.auto_follow {
        max_start
    } else {
        app.output_scroll.min(max_start)
    };

    let rendered_lines: Vec<Line<'_>> = app
        .output_lines
        .iter()
        .enumerate()
        .skip(start)
        .take(visible_height.max(1))
        .map(|(idx, line)| {
            let color = if line.contains("[FALLO]") || line.contains("FAILED") || line.contains("error:") {
                RED
            } else if line.contains("[OK]") || line.contains("fallos=0") || line.contains("passed") {
                GREEN
            } else if line.contains("[WARN]") || line.contains("warning:") {
                YELLOW
            } else if line.starts_with("===") || line.starts_with("---") {
                CYAN
            } else {
                FG_TEXT
            };
            Line::from(vec![
                Span::styled(format!("{:>4} │ ", idx + 1), Style::default().fg(FG_MUTED)),
                Span::styled(line.as_str(), Style::default().fg(color)),
            ])
        })
        .collect();

    let out = Paragraph::new(rendered_lines).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border_color))
            .style(Style::default().bg(BG_DARK))
            .title(Span::styled(
                title,
                Style::default()
                    .fg(if app.running.is_some() {
                        GREEN
                    } else if focused {
                        CYAN
                    } else {
                        FG_MUTED
                    })
                    .add_modifier(Modifier::BOLD),
            )),
    );
    frame.render_widget(out, area);
}

fn render_statusline(frame: &mut Frame<'_>, app: &AppState, area: Rect) {
    let is_running = app.running.is_some();
    let mode_bg = if is_running && app.mode == Mode::Normal {
        GREEN
    } else {
        match app.mode {
            Mode::Normal => BLUE,
            Mode::Filter => YELLOW,
            Mode::Command => MAGENTA,
            Mode::Help => CYAN,
        }
    };
    let focus_label = match app.focus {
        Focus::Explorer => pick(app.lang, "EXPLORER", "EXPLORADOR"),
        Focus::Output => pick(app.lang, "OUTPUT", "SALIDA"),
    };
    let hints = pick(
        app.lang,
        " j/k:move  h/l:pane  Enter:run  /:filter  :cmd  L:EN/ES  r:refresh  ?:help  q:quit ",
        " j/k:mover  h/l:panel  Enter:ejecutar  /:filtrar  :cmd  L:EN/ES  r:refrescar  ?:ayuda  q:salir ",
    );

    let line = Line::from(vec![
        Span::styled(
            format!(" {} ", app.mode.label(is_running)),
            Style::default()
                .fg(BG_DARK)
                .bg(mode_bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" {focus_label} "),
            Style::default().fg(FG_TEXT).bg(BG_PANEL),
        ),
        Span::styled(hints, Style::default().fg(FG_MUTED).bg(BG_DARK)),
    ]);
    frame.render_widget(
        Paragraph::new(line).style(Style::default().bg(BG_DARK)),
        area,
    );
}

fn render_cmdline(frame: &mut Frame<'_>, app: &AppState, area: Rect) {
    let line = match app.mode {
        Mode::Command => Line::from(vec![
            Span::styled(":", Style::default().fg(MAGENTA).add_modifier(Modifier::BOLD)),
            Span::styled(app.command_input.as_str(), Style::default().fg(FG_TEXT)),
            Span::styled("█", Style::default().fg(CYAN)),
        ]),
        Mode::Filter => Line::from(vec![
            Span::styled("/", Style::default().fg(YELLOW).add_modifier(Modifier::BOLD)),
            Span::styled(app.filter_query.as_str(), Style::default().fg(FG_TEXT)),
            Span::styled("█", Style::default().fg(CYAN)),
        ]),
        Mode::Normal | Mode::Help => Line::from(Span::styled(
            format!(" {}", app.status_message),
            Style::default().fg(FG_MUTED),
        )),
    };
    frame.render_widget(Paragraph::new(line).style(Style::default().bg(BG_DARK)), area);
}

fn render_help_popup(frame: &mut Frame<'_>, app: &AppState, area: Rect) {
    let popup = centered_rect(72, 74, area);
    frame.render_widget(Clear, popup);

    let lines = match app.lang {
        Lang::En => vec![
            Line::from(Span::styled(
                "LiMac Neovim-Style Keybindings & Ex-Commands",
                Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from("  j / k, ↓ / ↑        Move selection or scroll output"),
            Line::from("  h / l, ← / →        Switch focus between Explorer and Output"),
            Line::from("  gg / G              Jump to top / bottom"),
            Line::from("  Ctrl-d / Ctrl-u     Half-page scroll in Output buffer"),
            Line::from("  1..6 / Tab          Switch category tab"),
            Line::from("  Enter               Run selected action (live stream or interactive PTY)"),
            Line::from("  /                   Fuzzy filter actions (Esc to clear/close)"),
            Line::from("  :                   Enter Ex-command mode"),
            Line::from("  L                   Toggle English / Español live"),
            Line::from("  r                   Refresh live host/macOS/CLT//dev/shm status"),
            Line::from("  Ctrl-c / q          Stop active process or quit"),
            Line::from(""),
            Line::from(Span::styled(
                "Ex-Commands:",
                Style::default().fg(MAGENTA).add_modifier(Modifier::BOLD),
            )),
            Line::from("  :lang en | es       Switch language"),
            Line::from("  :root /path         Change LIMAC_ROOT / TAHOE_ROOT live"),
            Line::from("  :status / :doctor   Show system status or host doctor"),
            Line::from("  :run <id>           Run action by ID (e.g. :run clt-test)"),
            Line::from("  :clear              Clear output buffer"),
            Line::from("  :q / :quit          Exit LiMac"),
            Line::from(""),
            Line::from(Span::styled(
                "Press Esc, ? or q to close help",
                Style::default().fg(YELLOW),
            )),
        ],
        Lang::Es => vec![
            Line::from(Span::styled(
                "Atajos estilo Neovim y comandos Ex de LiMac",
                Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from("  j / k, ↓ / ↑        Mover cursor o desplazar salida"),
            Line::from("  h / l, ← / →        Cambiar foco entre Explorador y Salida"),
            Line::from("  gg / G              Ir al inicio / final"),
            Line::from("  Ctrl-d / Ctrl-u     Media página abajo / arriba en la salida"),
            Line::from("  1..6 / Tab          Cambiar pestaña de categoría"),
            Line::from("  Enter               Ejecutar acción (flujo en vivo o PTY interactivo)"),
            Line::from("  /                   Filtrar acciones en vivo (Esc para salir)"),
            Line::from("  :                   Abrir línea de comandos Ex"),
            Line::from("  L                   Alternar Español / Inglés en vivo"),
            Line::from("  r                   Refrescar estado de host/macOS/CLT//dev/shm"),
            Line::from("  Ctrl-c / q          Detener proceso en curso o salir"),
            Line::from(""),
            Line::from(Span::styled(
                "Comandos Ex:",
                Style::default().fg(MAGENTA).add_modifier(Modifier::BOLD),
            )),
            Line::from("  :lang es | en       Cambiar idioma"),
            Line::from("  :root /ruta         Cambiar LIMAC_ROOT / TAHOE_ROOT en vivo"),
            Line::from("  :status / :doctor   Mostrar estado o diagnóstico del entorno"),
            Line::from("  :run <id>           Ejecutar acción por ID (ej. :run clt-test)"),
            Line::from("  :clear              Limpiar búfer de salida"),
            Line::from("  :q / :quit          Salir de LiMac"),
            Line::from(""),
            Line::from(Span::styled(
                "Pulsa Esc, ? o q para cerrar la ayuda",
                Style::default().fg(YELLOW),
            )),
        ],
    };

    let help = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(CYAN))
                .style(Style::default().bg(BG_PANEL))
                .title(Span::styled(
                    pick(app.lang, " Help (?) ", " Ayuda (?) "),
                    Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
                )),
        );
    frame.render_widget(help, popup);
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let vert = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vert[1])[1]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::LimacEnv;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[test]
    fn renders_cleanly_in_both_languages_and_help_modal() {
        let env = LimacEnv::discover(None, None);
        let mut app = AppState::new(env, Lang::En);
        let backend = TestBackend::new(120, 36);
        let mut terminal = Terminal::new(backend).unwrap();

        terminal.draw(|f| render(f, &app)).unwrap();
        let buf = terminal.backend().buffer();
        let content: String = buf.content.iter().map(|c| c.symbol()).collect();
        assert!(content.contains("LiMac"));
        assert!(content.contains("NORMAL"));
        assert!(content.contains("Explorer"));

        app.toggle_lang();
        app.mode = Mode::Help;
        terminal.draw(|f| render(f, &app)).unwrap();
        let content_es: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(content_es.contains("Explorador"));
        assert!(content_es.contains("Ayuda"));
    }
}
