//! Authentic LazyVim / Neovim-style Ratatui renderer:
//! - Inherits native terminal background (`Color::Reset`) so Omarchy / Ghostty / Alacritty themes shine through.
//! - Borderless LazyVim centered ASCII dashboard (`snacks.dashboard` / `alpha-nvim` feel).
//! - Collapsible Neo-tree sidebar (`e`) with thin vertical separator (no heavy nested boxes).
//! - Borderless Neovim buffer with gutter line numbers and `~` empty lines + word wrap.
//! - Floating rounded Telescope fuzzy finder (`/` or `f`), Noice centered `:cmdline` (`:`),
//!   and LazyVim `<Space>` Which-Key bottom sheet.
//! - Authentic lualine bottom statusline.

use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap,
};
use ratatui::Frame;

use crate::catalog::ExecMode;
use crate::i18n::{pick, Lang};
use crate::runner::preview_command;
use crate::tui::state::{
    AppState, Focus, Mode, TopIconBtn, TreeRow, View, WizardPrompt, WizardStep, DASHBOARD_ITEMS,
};

// LiMac signature brand palette derived from docs/assets/limac-logo.jpg:
// Primary Gold (#FFB300), Warm Amber (#FFD166), Bronze (#9E6600), Warm Obsidian (#1A1711).
const ACCENT_BLUE: Color = Color::Rgb(255, 179, 0);    // Primary LiMac Gold (#FFB300)
const ACCENT_CYAN: Color = Color::Rgb(255, 209, 102);  // Warm Highlight Gold (#FFD166)
const ACCENT_GREEN: Color = Color::Green;              // Semantic OK / running
const ACCENT_MAGENTA: Color = Color::Rgb(217, 138, 0); // Deep Amber / Bronze (#D98A00)
const ACCENT_YELLOW: Color = Color::Rgb(255, 179, 0);  // Gold warning / highlight
const ACCENT_RED: Color = Color::Red;                  // Semantic error
const MUTED: Color = Color::DarkGray;
const SURFACE: Color = Color::Rgb(26, 23, 17);         // Warm obsidian surface

const BRAND_GOLD: Color = Color::Rgb(255, 179, 0);
const BRAND_BRONZE: Color = Color::Rgb(158, 102, 0);

// Geometric LM monogram matching docs/assets/limac-logo.jpg (gold L+M + bronze inner chevron)
const LIMAC_MONOGRAM: &[(&str, &str, &str)] = &[
    ("██ ███╗   ███╗", "", ""),
    ("██ ████╗ ████║", "", ""),
    ("██ ██╔████╔██║", "", ""),
    ("██ ██║", "╚██╔╝", "██║"),
    ("██ ██║", " ╚═╝ ", "██║"),
    ("███████╗   ██║", "", ""),
    ("╚══════╝   ╚═╝", "", ""),
];

const LIMAC_WORDMARK: &[&str] = &[
    " ██╗     ██╗███╗   ███╗ █████╗  ██████╗ ",
    " ██║     ██║████╗ ████║██╔══██╗██╔════╝ ",
    " ██║     ██║██╔████╔██║███████║██║      ",
    " ██║     ██║██║╚██╔╝██║██╔══██║██║      ",
    " ███████╗██║██║ ╚═╝ ██║██║  ██║╚██████╗ ",
    " ╚══════╝╚═╝╚═╝     ╚═╝╚═╝  ╚═╝ ╚═════╝ ",
    "                                        ",
];

pub fn render(frame: &mut Frame<'_>, app: &mut AppState) {
    let area = frame.area();
    app.hit = Default::default();
    // Respect native terminal background/transparency (Omarchy/Ghostty/Alacritty).
    frame.render_widget(Block::default().style(Style::default().bg(Color::Reset)), area);

    let show_bufferline = !app.buffers.is_empty() || app.sidebar_open;
    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints(if show_bufferline {
            vec![
                Constraint::Length(1), // LazyVim bufferline.nvim tabs
                Constraint::Min(10),   // Main Neovim canvas
                Constraint::Length(1), // Lualine statusline
                Constraint::Length(1), // Subtle Neovim echo/message line
            ]
        } else {
            vec![
                Constraint::Length(0),
                Constraint::Min(10),
                Constraint::Length(1),
                Constraint::Length(1),
            ]
        })
        .split(area);

    if show_bufferline {
        render_bufferline(frame, app, root[0]);
    }
    render_workspace(frame, app, root[1]);
    render_lualine(frame, app, root[2]);
    render_echoline(frame, app, root[3]);

    // Neovim floating overlays
    match app.mode {
        Mode::Telescope => render_telescope(frame, app, area),
        Mode::Command => render_noice_cmdline(frame, app, area),
        Mode::WhichKey => render_which_key(frame, app, area),
        Mode::Wizard => render_wizard(frame, app, area),
        Mode::Help => render_help_float(frame, app, area),
        Mode::Normal => {}
    }
}

fn render_workspace(frame: &mut Frame<'_>, app: &mut AppState, area: Rect) {
    if app.sidebar_open && area.width >= 72 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(34), Constraint::Min(38)])
            .split(area);
        render_neotree(frame, app, cols[0]);
        render_main_pane(frame, app, cols[1]);
    } else {
        render_main_pane(frame, app, area);
    }
}

fn render_main_pane(frame: &mut Frame<'_>, app: &mut AppState, area: Rect) {
    match app.view {
        View::Dashboard => render_dashboard(frame, app, area),
        View::Buffer => render_buffer(frame, app, area),
    }
}

fn render_dashboard(frame: &mut Frame<'_>, app: &mut AppState, area: Rect) {
    let logo_h = LIMAC_MONOGRAM.len();
    let content_h = (logo_h + 4 + DASHBOARD_ITEMS.len() + 3) as u16;
    let top_pad = area.height.saturating_sub(content_h) / 2;

    let v = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(top_pad),
            Constraint::Length(logo_h as u16 + 2),
            Constraint::Length(2),
            Constraint::Length(DASHBOARD_ITEMS.len() as u16 + 1),
            Constraint::Min(2),
        ])
        .split(area);

    // 1. Centered Gold LM Monogram + LiMac wordmark + subtitle
    let mut logo_lines: Vec<Line<'_>> = LIMAC_MONOGRAM
        .iter()
        .zip(LIMAC_WORDMARK.iter())
        .map(|(&(l, mid, r), &word)| {
            Line::from(vec![
                Span::styled(l, Style::default().fg(BRAND_GOLD).add_modifier(Modifier::BOLD)),
                Span::styled(mid, Style::default().fg(BRAND_BRONZE).add_modifier(Modifier::BOLD)),
                Span::styled(r, Style::default().fg(BRAND_GOLD).add_modifier(Modifier::BOLD)),
                Span::raw("   "),
                Span::styled(word, Style::default().fg(ACCENT_BLUE).add_modifier(Modifier::BOLD)),
            ])
        })
        .collect();
    logo_lines.push(Line::from(vec![
        Span::styled(
            "macOS 26 (Tahoe) on Linux",
            Style::default().fg(BRAND_GOLD).add_modifier(Modifier::BOLD),
        ),
        Span::styled("  ·  100% Rust  ·  v0.1.0-alpha", Style::default().fg(MUTED)),
    ]));
    frame.render_widget(
        Paragraph::new(logo_lines).alignment(Alignment::Center),
        v[1],
    );

    // 2. Minimal inline status pills (no boxes)
    let emu = if app.status.emulator_exists {
        Span::styled("● EMU", Style::default().fg(ACCENT_GREEN))
    } else {
        Span::styled("○ EMU", Style::default().fg(ACCENT_YELLOW))
    };
    let clt = if app.status.clt_installed {
        Span::styled(
            format!("● CLT({})", app.status.clt_binaries),
            Style::default().fg(ACCENT_CYAN),
        )
    } else {
        Span::styled("○ CLT", Style::default().fg(MUTED))
    };
    let shm = if app.status.shm_files == 0 || app.status.active_tahoe_procs > 0 {
        Span::styled("● SHM:0", Style::default().fg(ACCENT_GREEN))
    } else {
        Span::styled(
            format!("● SHM:{}", app.status.shm_files),
            Style::default().fg(ACCENT_RED),
        )
    };
    let status_strip = Line::from(vec![
        emu,
        Span::styled("   ", Style::default()),
        clt,
        Span::styled("   ", Style::default()),
        shm,
        Span::styled("   ", Style::default()),
        Span::styled(
            format!("● {}", app.lang.code()),
            Style::default().fg(ACCENT_MAGENTA),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(status_strip).alignment(Alignment::Center),
        v[2],
    );

    // 3. Centered LazyVim-style menu (borderless, crisp key column on right)
    let menu_width = 50u16.min(area.width.saturating_sub(4));
    let left_x = area.x + area.width.saturating_sub(menu_width) / 2;
    let menu_area = Rect {
        x: left_x,
        y: v[3].y,
        width: menu_width,
        height: v[3].height,
    };
    app.hit.dashboard_menu = menu_area;

    let items: Vec<ListItem<'_>> = DASHBOARD_ITEMS
        .iter()
        .enumerate()
        .map(|(i, it)| {
            let label = match app.lang {
                Lang::En => it.label_en,
                Lang::Es => it.label_es,
            };
            let selected = i == app.dash_selected && app.focus == Focus::Main;
            let icon = match it.key {
                's' | 'S' => "❯",
                'c' | 'i' => "◆",
                'd' => "+",
                'n' => "◈",
                'b' => "▶",
                'f' => "/",
                'e' => "≡",
                'L' => "◎",
                'q' => "×",
                _ => "•",
            };
            let pad = (menu_width as usize)
                .saturating_sub(label.chars().count() + 10)
                .max(1);
            let row = Line::from(vec![
                Span::styled(
                    if selected { "▸ " } else { "  " },
                    Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{icon} "),
                    Style::default().fg(if selected { ACCENT_CYAN } else { ACCENT_BLUE }),
                ),
                Span::styled(
                    label,
                    Style::default()
                        .fg(if selected { Color::White } else { Color::Reset })
                        .add_modifier(if selected {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
                Span::raw(" ".repeat(pad)),
                Span::styled(
                    format!("[{}]", it.key),
                    Style::default()
                        .fg(ACCENT_MAGENTA)
                        .add_modifier(Modifier::BOLD),
                ),
            ]);
            ListItem::new(row)
        })
        .collect();

    let list = List::new(items);
    frame.render_widget(list, menu_area);

    // 4. LazyVim-style footer
    let footer = Line::from(vec![
        Span::styled("⚡ ", Style::default().fg(ACCENT_YELLOW)),
        Span::styled(
            match app.lang {
                Lang::En => format!(
                    "LiMac loaded {} tools · 178 Rust core tests · {}",
                    app.status.tools_count,
                    app.env.macos_root.display()
                ),
                Lang::Es => format!(
                    "LiMac cargó {} herramientas · 178 pruebas Rust · {}",
                    app.status.tools_count,
                    app.env.macos_root.display()
                ),
            },
            Style::default().fg(MUTED),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(footer).alignment(Alignment::Center),
        Rect {
            x: area.x,
            y: v[4].y.saturating_add(1).min(area.y + area.height.saturating_sub(1)),
            width: area.width,
            height: 1,
        },
    );
}

fn render_bufferline(frame: &mut Frame<'_>, app: &mut AppState, area: Rect) {
    // Authentic LazyVim bufferline.nvim: transparent background, left `▎` on active tab,
    // clickable buffer tabs + `×` close, subtle understated icons (`≡  /  +  ?`) on right.
    let icons_spec: &[(TopIconBtn, &str)] = &[
        (TopIconBtn::NeoTree, " ≡ "),
        (TopIconBtn::Telescope, " / "),
        (TopIconBtn::Setup, " + "),
        (TopIconBtn::Help, " ? "),
    ];
    let right_w: u16 = 14;
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(20), Constraint::Length(right_w)])
        .split(area);

    let mut spans: Vec<Span<'_>> = Vec::new();
    let mut cur_x = cols[0].x;

    // Home / Dashboard tab
    let dash_active = app.view == View::Dashboard;
    let dash_txt = pick(app.lang, " Dashboard ", " Inicio ");
    let dash_w = dash_txt.chars().count() as u16 + 1;
    app.hit.tab_dashboard = Rect {
        x: cur_x,
        y: cols[0].y,
        width: dash_w,
        height: 1,
    };
    spans.push(Span::styled(
        if dash_active { "▎" } else { " " },
        Style::default().fg(if dash_active { ACCENT_BLUE } else { MUTED }),
    ));
    spans.push(Span::styled(
        dash_txt,
        Style::default()
            .fg(if dash_active { Color::White } else { MUTED })
            .bg(if dash_active { SURFACE } else { Color::Reset })
            .add_modifier(if dash_active {
                Modifier::BOLD
            } else {
                Modifier::empty()
            }),
    ));
    cur_x = cur_x.saturating_add(dash_w);

    // Open buffer tabs
    for (idx, tab) in app.buffers.iter().enumerate() {
        let active = app.view == View::Buffer && app.active_buf == Some(idx);
        let hovered = app.hovered_tab == Some(idx);
        let bg = if active { SURFACE } else { Color::Reset };
        let fg = if active {
            Color::White
        } else if hovered {
            ACCENT_CYAN
        } else {
            MUTED
        };
        let dot = match tab.exit_code {
            Some(0) => Span::styled("● ", Style::default().fg(ACCENT_GREEN).bg(bg)),
            Some(_) => Span::styled("● ", Style::default().fg(ACCENT_RED).bg(bg)),
            None => Span::styled("◌ ", Style::default().fg(ACCENT_YELLOW).bg(bg)),
        };
        let name = format!("{} ", tab.title);
        let tab_w = 1 + 2 + name.chars().count() as u16 + 2; // ▎ + dot + name + "× "
        if cur_x.saturating_add(tab_w + 1) > cols[0].x + cols[0].width {
            break;
        }
        spans.push(Span::styled("│", Style::default().fg(MUTED)));
        cur_x = cur_x.saturating_add(1);

        let tab_rect = Rect {
            x: cur_x,
            y: cols[0].y,
            width: tab_w.saturating_sub(2),
            height: 1,
        };
        let close_rect = Rect {
            x: cur_x.saturating_add(tab_w.saturating_sub(2)),
            y: cols[0].y,
            width: 2,
            height: 1,
        };
        app.hit.tab_items.push((tab_rect, close_rect, idx));

        spans.push(Span::styled(
            if active { "▎" } else { " " },
            Style::default().fg(if active { ACCENT_CYAN } else { MUTED }).bg(bg),
        ));
        spans.push(dot);
        spans.push(Span::styled(
            name,
            Style::default()
                .fg(fg)
                .bg(bg)
                .add_modifier(if active {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ));
        spans.push(Span::styled(
            "× ",
            Style::default()
                .fg(if active || hovered { ACCENT_RED } else { MUTED })
                .bg(bg),
        ));
        cur_x = cur_x.saturating_add(tab_w);
    }

    frame.render_widget(Paragraph::new(Line::from(spans)), cols[0]);

    // Subtle right-hand icons (`≡` Neo-tree, `/` Telescope, `+` Setup, `?` Help)
    let mut r_spans: Vec<Span<'_>> = Vec::new();
    let mut rx = cols[1].x;
    for &(btn, glyph) in icons_spec {
        let w = glyph.chars().count() as u16;
        let rect = Rect {
            x: rx,
            y: cols[1].y,
            width: w,
            height: 1,
        };
        app.hit.top_icons.push((rect, btn));
        let active = (btn == TopIconBtn::NeoTree && app.sidebar_open)
            || app.hovered_icon == Some(btn);
        r_spans.push(Span::styled(
            glyph,
            Style::default()
                .fg(if active { ACCENT_CYAN } else { MUTED })
                .add_modifier(if active {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ));
        rx = rx.saturating_add(w);
    }
    frame.render_widget(Paragraph::new(Line::from(r_spans)), cols[1]);
}

fn render_neotree(frame: &mut Frame<'_>, app: &mut AppState, area: Rect) {
    app.hit.neotree_list = Rect {
        x: area.x,
        y: area.y.saturating_add(1),
        width: area.width.saturating_sub(1),
        height: area.height.saturating_sub(1),
    };
    let focused = app.focus == Focus::Sidebar;
    let items: Vec<ListItem<'_>> = app
        .tree_rows
        .iter()
        .map(|row| match *row {
            TreeRow::Folder(cat) => {
                let collapsed = app.collapsed_cats.contains(&cat);
                let arrow = if collapsed { "▸ " } else { "▾ " };
                ListItem::new(Line::from(vec![
                    Span::styled(arrow, Style::default().fg(ACCENT_BLUE)),
                    Span::styled(
                        cat.label(app.lang),
                        Style::default()
                            .fg(ACCENT_BLUE)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]))
            }
            TreeRow::Action(idx) => {
                let a = &app.actions[idx];
                let icon = match a.mode {
                    ExecMode::Interactive => Span::styled("  ❯ ", Style::default().fg(ACCENT_GREEN)),
                    ExecMode::Capture => Span::styled("  ▶ ", Style::default().fg(ACCENT_CYAN)),
                    ExecMode::BuiltinDoctor | ExecMode::BuiltinStatus | ExecMode::BuiltinWizard => {
                        Span::styled("  ● ", Style::default().fg(ACCENT_MAGENTA))
                    }
                };
                ListItem::new(Line::from(vec![icon, Span::raw(a.title.get(app.lang))]))
            }
        })
        .collect();

    // Minimal right-only vertical divider just like Neo-tree / Snacks Explorer in LazyVim!
    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::RIGHT)
                .border_style(Style::default().fg(if focused { ACCENT_BLUE } else { MUTED }))
                .title(Span::styled(
                    pick(app.lang, " ▾ limac/ ", " ▾ limac/ "),
                    Style::default()
                        .fg(if focused { ACCENT_CYAN } else { MUTED })
                        .add_modifier(Modifier::BOLD),
                )),
        )
        .highlight_style(
            Style::default()
                .bg(SURFACE)
                .fg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▎");

    let mut st = ListState::default();
    if !app.tree_rows.is_empty() {
        st.select(Some(app.tree_selected));
    }
    frame.render_stateful_widget(list, area, &mut st);
    app.hit.neotree_offset = st.offset();
}

fn render_buffer(frame: &mut Frame<'_>, app: &mut AppState, area: Rect) {
    // Pure borderless Neovim buffer: clean 1-line hairline under bufferline + line numbers + `~` + Wrap!
    let v = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(4)])
        .split(area);
    app.hit.buffer_body = v[1];

    let div = "─".repeat(v[0].width as usize);
    frame.render_widget(
        Paragraph::new(Span::styled(div, Style::default().fg(MUTED))),
        v[0],
    );

    let body = v[1];
    let visible_height = body.height as usize;
    let total = app.output_lines.len();
    let max_start = total.saturating_sub(visible_height);
    let start = if app.auto_follow {
        max_start
    } else {
        app.output_scroll.min(max_start)
    };

    let mut lines: Vec<Line<'_>> = app
        .output_lines
        .iter()
        .enumerate()
        .skip(start)
        .take(visible_height)
        .map(|(idx, line)| {
            let color = if line.contains("[FALLO]")
                || line.contains("FAILED")
                || line.contains("error:")
            {
                ACCENT_RED
            } else if line.contains("[OK]")
                || line.contains("fallos=0")
                || line.contains("passed")
            {
                ACCENT_GREEN
            } else if line.contains("[WARN]") || line.contains("warning:") {
                ACCENT_YELLOW
            } else if line.starts_with("===") || line.starts_with("---") || line.starts_with('$') {
                ACCENT_CYAN
            } else {
                Color::Reset
            };
            Line::from(vec![
                Span::styled(format!("{:>4} ", idx + 1), Style::default().fg(MUTED)),
                Span::styled(line.as_str(), Style::default().fg(color)),
            ])
        })
        .collect();

    // Neovim signature `~` on empty trailing lines
    while lines.len() < visible_height {
        lines.push(Line::from(Span::styled("   ~", Style::default().fg(MUTED))));
    }

    let buf_widget = Paragraph::new(lines).wrap(Wrap { trim: false });
    frame.render_widget(buf_widget, body);
}

fn render_telescope(frame: &mut Frame<'_>, app: &mut AppState, area: Rect) {
    let modal = centered_rect(82, 74, area);
    app.hit.telescope_modal = modal;
    frame.render_widget(Clear, modal);

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(52), Constraint::Percentage(48)])
        .split(modal);

    let left = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(5)])
        .split(cols[0]);
    app.hit.telescope_results = Rect {
        x: left[1].x.saturating_add(1),
        y: left[1].y.saturating_add(1),
        width: left[1].width.saturating_sub(2),
        height: left[1].height.saturating_sub(2),
    };

    // Telescope prompt box
    let prompt = Paragraph::new(Line::from(vec![
        Span::styled(" ⌕ ", Style::default().fg(ACCENT_MAGENTA).add_modifier(Modifier::BOLD)),
        Span::raw(app.filter_query.as_str()),
        Span::styled("█", Style::default().fg(ACCENT_CYAN)),
    ]))
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(ACCENT_BLUE))
            .style(Style::default().bg(SURFACE))
            .title(Span::styled(
                pick(app.lang, " Telescope · Find Action ", " Telescope · Buscar acción "),
                Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD),
            )),
    );
    frame.render_widget(prompt, left[0]);

    // Telescope results
    let items: Vec<ListItem<'_>> = app
        .filtered
        .iter()
        .map(|&idx| {
            let a = &app.actions[idx];
            ListItem::new(Line::from(vec![
                Span::styled(format!("{:<14} ", a.id), Style::default().fg(ACCENT_MAGENTA)),
                Span::raw(a.title.get(app.lang)),
            ]))
        })
        .collect();

    let results = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(MUTED))
                .style(Style::default().bg(SURFACE))
                .title(Span::styled(
                    format!(
                        " {} ({}/{}) ",
                        pick(app.lang, "Results", "Resultados"),
                        app.filtered.len(),
                        app.actions.len()
                    ),
                    Style::default().fg(MUTED),
                )),
        )
        .highlight_style(
            Style::default()
                .fg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD | Modifier::REVERSED),
        )
        .highlight_symbol("❯ ");

    let mut st = ListState::default();
    if !app.filtered.is_empty() {
        st.select(Some(app.selected));
    }
    frame.render_stateful_widget(results, left[1], &mut st);
    app.hit.telescope_offset = st.offset();

    // Telescope right-hand Preview
    let preview_lines = if let Some(a) = app.current_action() {
        vec![
            Line::from(Span::styled(
                a.title.get(app.lang),
                Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(Span::raw(a.desc.get(app.lang))),
            Line::from(""),
            Line::from(Span::styled(
                pick(app.lang, "Command:", "Orden:"),
                Style::default().fg(ACCENT_YELLOW),
            )),
            Line::from(Span::styled(
                preview_command(&app.env, a),
                Style::default().fg(ACCENT_GREEN),
            )),
            Line::from(""),
            Line::from(Span::styled(
                pick(
                    app.lang,
                    "Enter: run · Ctrl-j/k or ↑/↓: move · Esc: close",
                    "Enter: ejecutar · Ctrl-j/k o ↑/↓: mover · Esc: cerrar",
                ),
                Style::default().fg(MUTED),
            )),
        ]
    } else {
        vec![Line::from(Span::styled(
            pick(app.lang, "No matches", "Sin coincidencias"),
            Style::default().fg(ACCENT_YELLOW),
        ))]
    };

    let preview = Paragraph::new(preview_lines)
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(MUTED))
                .style(Style::default().bg(SURFACE))
                .title(Span::styled(
                    pick(app.lang, " Preview ", " Vista previa "),
                    Style::default().fg(ACCENT_YELLOW),
                )),
        );
    frame.render_widget(preview, cols[1]);
}

fn render_noice_cmdline(frame: &mut Frame<'_>, app: &mut AppState, area: Rect) {
    let w = 66u16.min(area.width.saturating_sub(4));
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height / 3;
    let rect = Rect {
        x,
        y,
        width: w,
        height: 4,
    };
    app.hit.popup_modal = rect;
    frame.render_widget(Clear, rect);

    let text = vec![
        Line::from(vec![
            Span::styled(" : ", Style::default().fg(ACCENT_MAGENTA).add_modifier(Modifier::BOLD)),
            Span::raw(app.command_input.as_str()),
            Span::styled("█", Style::default().fg(ACCENT_CYAN)),
        ]),
        Line::from(Span::styled(
            pick(
                app.lang,
                "   :lang en|es  :root <path>  :doctor  :home  :run <id>  :q",
                "   :lang es|en  :root <ruta>  :doctor  :home  :run <id>  :q",
            ),
            Style::default().fg(MUTED),
        )),
    ];

    let cmd = Paragraph::new(text).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(ACCENT_MAGENTA))
            .style(Style::default().bg(SURFACE))
            .title(Span::styled(
                " Cmdline ",
                Style::default().fg(ACCENT_MAGENTA).add_modifier(Modifier::BOLD),
            )),
    );
    frame.render_widget(cmd, rect);
}

fn render_which_key(frame: &mut Frame<'_>, app: &mut AppState, area: Rect) {
    let h = 9u16.min(area.height.saturating_sub(3));
    let rect = Rect {
        x: area.x + 2,
        y: area.y + area.height.saturating_sub(h + 2),
        width: area.width.saturating_sub(4),
        height: h,
    };
    app.hit.popup_modal = rect;
    frame.render_widget(Clear, rect);

    let rows = match app.lang {
        Lang::En => vec![
            Line::from(vec![
                Span::styled("  s ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Shell (+ launchd)       "),
                Span::styled("S ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Shell (standalone)      "),
                Span::styled("f ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Telescope Find"),
            ]),
            Line::from(vec![
                Span::styled("  c ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Validate Apple CLT      "),
                Span::styled("i ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Install Apple CLT       "),
                Span::styled("e ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Toggle Neo-tree"),
            ]),
            Line::from(vec![
                Span::styled("  d ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Host Doctor             "),
                Span::styled("n ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Network/DNS Status      "),
                Span::styled("b ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Full Battery"),
            ]),
            Line::from(vec![
                Span::styled("  t ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Rust Core Tests (178)   "),
                Span::styled("x ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Clean /dev/shm          "),
                Span::styled("h ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Back to Dashboard"),
            ]),
            Line::from(vec![
                Span::styled("  l ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Toggle EN / ES          "),
                Span::styled("q ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Quit LiMac              "),
                Span::styled("Esc ", Style::default().fg(MUTED)),
                Span::styled("close", Style::default().fg(MUTED)),
            ]),
        ],
        Lang::Es => vec![
            Line::from(vec![
                Span::styled("  s ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Shell (+ launchd)       "),
                Span::styled("S ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Shell (sin servicios)   "),
                Span::styled("f ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Buscar (Telescope)"),
            ]),
            Line::from(vec![
                Span::styled("  c ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Validar Apple CLT       "),
                Span::styled("i ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Instalar Apple CLT      "),
                Span::styled("e ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Alternar Neo-tree"),
            ]),
            Line::from(vec![
                Span::styled("  d ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Doctor del entorno      "),
                Span::styled("n ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Estado Red y DNS        "),
                Span::styled("b ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Batería completa"),
            ]),
            Line::from(vec![
                Span::styled("  t ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Pruebas núcleo (178)    "),
                Span::styled("x ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Limpiar /dev/shm        "),
                Span::styled("h ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Volver al inicio"),
            ]),
            Line::from(vec![
                Span::styled("  l ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Cambiar ES / EN         "),
                Span::styled("q ", Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD)),
                Span::raw("→ Salir de LiMac          "),
                Span::styled("Esc ", Style::default().fg(MUTED)),
                Span::styled("cerrar", Style::default().fg(MUTED)),
            ]),
        ],
    };

    let wk = Paragraph::new(rows).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(ACCENT_BLUE))
            .style(Style::default().bg(SURFACE))
            .title(Span::styled(
                " <leader> · Which-Key ",
                Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD),
            )),
    );
    frame.render_widget(wk, rect);
}

fn render_lualine(frame: &mut Frame<'_>, app: &mut AppState, area: Rect) {
    let is_running = app.running.is_some();
    let mode_bg = if is_running && app.mode == Mode::Normal {
        ACCENT_GREEN
    } else {
        match app.mode {
            Mode::Normal => ACCENT_BLUE,
            Mode::Telescope => ACCENT_YELLOW,
            Mode::Command => ACCENT_MAGENTA,
            Mode::WhichKey => ACCENT_CYAN,
            Mode::Wizard => ACCENT_MAGENTA,
            Mode::Help => ACCENT_CYAN,
        }
    };
    let mode_lbl = format!(" {} ", app.mode.label(is_running));
    let title_lbl = format!(" {} ", app.buffer_title);
    let lang_x = area.x + (mode_lbl.len() + title_lbl.len() + 1) as u16;
    app.hit.lualine_lang = Rect {
        x: lang_x,
        y: area.y,
        width: 5,
        height: 1,
    };

    let left = Line::from(vec![
        Span::styled(
            mode_lbl,
            Style::default()
                .fg(Color::Black)
                .bg(mode_bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(title_lbl, Style::default().fg(Color::White).bg(SURFACE)),
        Span::styled(
            format!("  {} ", app.lang.code()),
            Style::default().fg(ACCENT_MAGENTA),
        ),
    ]);

    let right_str = if app.view == View::Buffer {
        format!(
            " {}:{}  {} ",
            app.output_scroll + 1,
            app.output_lines.len().max(1),
            if app.status.clt_installed { "CLT:OK" } else { "CLT:--" }
        )
    } else {
        format!(
            " {} · {} ",
            if app.status.emulator_exists { "EMU:OK" } else { "EMU:--" },
            if app.status.shm_files == 0 { "SHM:0" } else { "SHM!" }
        )
    };

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(20), Constraint::Length(right_str.len() as u16 + 1)])
        .split(area);

    frame.render_widget(Paragraph::new(left).style(Style::default().bg(SURFACE)), cols[0]);
    frame.render_widget(
        Paragraph::new(Span::styled(right_str, Style::default().fg(ACCENT_CYAN)))
            .alignment(Alignment::Right)
            .style(Style::default().bg(SURFACE)),
        cols[1],
    );
}

fn render_echoline(frame: &mut Frame<'_>, app: &AppState, area: Rect) {
    frame.render_widget(
        Paragraph::new(Span::styled(
            format!(" {}", app.status_message),
            Style::default().fg(MUTED),
        )),
        area,
    );
}

fn render_wizard(frame: &mut Frame<'_>, app: &mut AppState, area: Rect) {
    let modal = centered_rect(74, 62, area);
    app.hit.popup_modal = modal;
    frame.render_widget(Clear, modal);

    let step = app.wizard.step.unwrap_or(WizardStep::ReadyOrClt);
    let step_num = match step {
        WizardStep::ChooseMode => pick(app.lang, "Start", "Inicio"),
        WizardStep::NeedEmulator => "1/3",
        WizardStep::NeedRoot => "2/3",
        WizardStep::ReadyOrClt => "3/3",
    };

    let outer = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT_MAGENTA))
        .style(Style::default().bg(SURFACE))
        .title(Span::styled(
            format!(
                " {} ({step_num}) ",
                pick(app.lang, "LiMac Setup Wizard", "Asistente de configuración LiMac")
            ),
            Style::default()
                .fg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = outer.inner(modal);
    frame.render_widget(outer, modal);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(4), // Context + question
            Constraint::Min(6),    // Options list OR text input prompt
            Constraint::Length(3), // Feedback + footer hint
        ])
        .split(inner);

    let mut header_lines = Vec::new();
    if let Some(ref lbl) = app.wizard.blocked_label {
        header_lines.push(Line::from(vec![
            Span::styled(" ! ", Style::default().fg(ACCENT_YELLOW).add_modifier(Modifier::BOLD)),
            Span::styled(
                match app.lang {
                    Lang::En => format!("Before launching `{lbl}`, let's configure what's missing:"),
                    Lang::Es => format!("Antes de abrir `{lbl}`, configuremos lo que falta:"),
                },
                Style::default().fg(ACCENT_YELLOW),
            ),
        ]));
    }
    let question = match step {
        WizardStep::ChooseMode => pick(
            app.lang,
            "How do you want to set up LiMac and macOS 26?",
            "¿Cómo quieres configurar LiMac y macOS 26?",
        ),
        WizardStep::NeedEmulator => pick(
            app.lang,
            "Step 1 — Missing `tahoe-run` emulator binary. What would you like to do?",
            "Paso 1 — Falta el binario emulador `tahoe-run`. ¿Qué quieres hacer?",
        ),
        WizardStep::NeedRoot => pick(
            app.lang,
            "Step 2 — Missing extracted macOS 26 root (`usr/lib/dyld`). Tell me what you have:",
            "Paso 2 — Falta la carpeta de macOS 26 extraída (`usr/lib/dyld`). Dime qué tienes:",
        ),
        WizardStep::ReadyOrClt => {
            if app.macos_ready() {
                pick(
                    app.lang,
                    "Step 3 — Emulator & macOS 26 root are ready! Next step:",
                    "Paso 3 — ¡Emulador y raíz macOS 26 listos! Siguiente paso:",
                )
            } else {
                pick(
                    app.lang,
                    "Step 3 — Summary (some items were skipped; you can configure them anytime via :setup):",
                    "Paso 3 — Resumen (saltaste algún paso; puedes retomarlo en cualquier momento con :setup):",
                )
            }
        }
    };
    header_lines.push(Line::from(""));
    header_lines.push(Line::from(Span::styled(
        format!(" {question}"),
        Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
    )));
    frame.render_widget(Paragraph::new(header_lines).wrap(Wrap { trim: false }), chunks[0]);

    if let Some(prompt) = app.wizard.prompt {
        let prompt_label = match prompt {
            WizardPrompt::AutoDest => pick(
                app.lang,
                "Destination folder for macOS 26 (I will download macrecovery.py, Apple Recovery, build tahoe-run & extract everything here):",
                "Carpeta destino para macOS 26 (descargaré macrecovery.py, la Recovery oficial de Apple, compilaré tahoe-run y extraeré todo aquí):",
            ),
            WizardPrompt::EmulatorPath => pick(
                app.lang,
                "Give me the path to your compiled `tahoe-run` binary:",
                "Dame la ruta a tu binario `tahoe-run` compilado:",
            ),
            WizardPrompt::RootPath => pick(
                app.lang,
                "Give me the path to your extracted macOS 26 folder (containing usr/lib/dyld):",
                "Dame la ruta a tu carpeta de macOS 26 extraída (con usr/lib/dyld):",
            ),
            WizardPrompt::TarSource => pick(
                app.lang,
                "Give me the path to your `Recovery.tar` file:",
                "Dame la ruta a tu archivo `Recovery.tar`:",
            ),
            WizardPrompt::TarDest => pick(
                app.lang,
                "Where should I extract macOS 26? (destination folder):",
                "¿En qué carpeta destino quieres extraer macOS 26?:",
            ),
            WizardPrompt::DmgSource => pick(
                app.lang,
                "Give me the path to your `BaseSystem.dmg` file:",
                "Dame la ruta a tu archivo `BaseSystem.dmg`:",
            ),
            WizardPrompt::DmgDest => pick(
                app.lang,
                "Where should I write the converted `.raw` disk image?:",
                "¿Dónde guardo la imagen `.raw` convertida?:",
            ),
        };
        let prompt_lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                format!(" {prompt_label}"),
                Style::default().fg(ACCENT_CYAN),
            )),
            Line::from(""),
            Line::from(vec![
                Span::styled(
                    " ❯ ",
                    Style::default()
                        .fg(ACCENT_MAGENTA)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(app.wizard.input.as_str(), Style::default().fg(Color::White)),
                Span::styled("█", Style::default().fg(ACCENT_CYAN)),
            ]),
            Line::from(""),
            Line::from(Span::styled(
                pick(
                    app.lang,
                    "   Enter: confirm & save · Esc: back to options",
                    "   Enter: confirmar y guardar · Esc: volver a las opciones",
                ),
                Style::default().fg(MUTED),
            )),
        ];
        frame.render_widget(Paragraph::new(prompt_lines).wrap(Wrap { trim: false }), chunks[1]);
    } else {
        let options: Vec<&str> = match step {
            WizardStep::ChooseMode => vec![
                pick(
                    app.lang,
                    "[1] Automatic Mode (Easy) — download macrecovery.py, build tahoe-run & prepare macOS 26 for me",
                    "[1] Modo automático (Fácil) — trae macrecovery.py, compila tahoe-run y prepara macOS 26 por mí",
                ),
                pick(
                    app.lang,
                    "[2] Manual Mode — step-by-step (I already have files or want to set paths myself)",
                    "[2] Modo manual — paso a paso (ya tengo archivos o quiero indicar las rutas)",
                ),
                pick(app.lang, "[3] Cancel", "[3] Cancelar"),
            ],
            WizardStep::NeedEmulator => vec![
                pick(
                    app.lang,
                    "[1] I already have `tahoe-run` → give path",
                    "[1] Ya tengo `tahoe-run` → dame la ruta",
                ),
                pick(
                    app.lang,
                    "[2] Download XNU syscall tables & compile `tahoe-run` now",
                    "[2] Descargar tablas XNU y compilar `tahoe-run` ahora",
                ),
                pick(
                    app.lang,
                    "[3] Skip for now → configure macOS 26 folder",
                    "[3] Saltar por ahora → configurar carpeta macOS 26",
                ),
            ],
            WizardStep::NeedRoot => vec![
                pick(
                    app.lang,
                    "[1] I already extracted macOS 26 → give folder path",
                    "[1] Ya tengo macOS 26 extraído → dame la carpeta",
                ),
                pick(
                    app.lang,
                    "[2] I have a `Recovery.tar` → extract & prepare it now",
                    "[2] Tengo un `Recovery.tar` → extraer y preparar ahora",
                ),
                pick(
                    app.lang,
                    "[3] I have a `BaseSystem.dmg` → convert to `.raw` now",
                    "[3] Tengo un `BaseSystem.dmg` → convertir a `.raw` ahora",
                ),
                pick(app.lang, "[4] Skip for now", "[4] Saltar por ahora"),
            ],
            WizardStep::ReadyOrClt => vec![
                pick(
                    app.lang,
                    "[1] Install official Apple Command Line Tools (~845 MB)",
                    "[1] Instalar Apple Command Line Tools oficiales (~845 MB)",
                ),
                pick(
                    app.lang,
                    "[2] Launch macOS Shell now",
                    "[2] Abrir Shell macOS ahora",
                ),
                pick(app.lang, "[3] Close wizard", "[3] Cerrar asistente"),
            ],
        };

        app.hit.wizard_options = Rect {
            x: chunks[1].x,
            y: chunks[1].y.saturating_add(1),
            width: chunks[1].width,
            height: options.len() as u16,
        };

        let items: Vec<ListItem<'_>> = options
            .iter()
            .enumerate()
            .map(|(i, text)| {
                let sel = i == app.wizard.selected;
                ListItem::new(Line::from(vec![
                    Span::styled(
                        if sel { " ▸ " } else { "   " },
                        Style::default()
                            .fg(ACCENT_CYAN)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        *text,
                        Style::default()
                            .fg(if sel { ACCENT_CYAN } else { Color::White })
                            .add_modifier(if sel {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ),
                ]))
            })
            .collect();

        let opt_area = Rect {
            x: chunks[1].x,
            y: chunks[1].y.saturating_add(1),
            width: chunks[1].width,
            height: chunks[1].height.saturating_sub(1),
        };
        frame.render_widget(List::new(items), opt_area);
    }

    let mut foot = Vec::new();
    if let Some(ref fb) = app.wizard.feedback {
        let color = if fb.contains("Saved") || fb.contains("Guardado") {
            ACCENT_GREEN
        } else {
            ACCENT_RED
        };
        foot.push(Line::from(Span::styled(
            format!(" {fb}"),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        )));
    } else {
        foot.push(Line::from(Span::styled(
            format!(
                " EMU: {}  ·  macOS: {}  ·  CLT: {}",
                if app.status.emulator_exists { "OK" } else { "--" },
                if app.env.macos_root.join("usr/lib/dyld").is_file() {
                    "OK"
                } else {
                    "--"
                },
                if app.status.clt_installed { "OK" } else { "--" },
            ),
            Style::default().fg(MUTED),
        )));
    }
    foot.push(Line::from(Span::styled(
        pick(
            app.lang,
            " Click or press 1..4 / j,k + Enter · Esc to close",
            " Clic o pulsa 1..4 / j,k + Enter · Esc para cerrar",
        ),
        Style::default().fg(MUTED),
    )));
    frame.render_widget(Paragraph::new(foot), chunks[2]);
}

fn render_help_float(frame: &mut Frame<'_>, app: &mut AppState, area: Rect) {
    let popup = centered_rect(68, 72, area);
    app.hit.popup_modal = popup;
    frame.render_widget(Clear, popup);

    let lines = match app.lang {
        Lang::En => vec![
            Line::from(Span::styled(
                "LiMac — LazyVim / Neovim Keybindings",
                Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from("  <Space>             Open Which-Key leader menu"),
            Line::from("  / or f              Open Telescope fuzzy finder"),
            Line::from("  e                   Toggle Neo-tree tool sidebar"),
            Line::from("  :                   Open Noice floating Ex-cmdline"),
            Line::from("  j / k, ↓ / ↑        Move cursor or scroll buffer"),
            Line::from("  h / l, Ctrl-w       Switch between Neo-tree and main buffer"),
            Line::from("  gg / G              Jump to top / bottom"),
            Line::from("  Ctrl-d / Ctrl-u     Half-page scroll in buffer"),
            Line::from("  Esc (in buffer)     Return to Dashboard"),
            Line::from("  L                   Toggle English / Español live"),
            Line::from("  r                   Refresh host/macOS/CLT status"),
            Line::from("  Ctrl-c / q          Stop active process or quit"),
            Line::from(""),
            Line::from(Span::styled(
                "Ex-Commands: :lang en|es  :root <path>  :checkhealth  :home  :run <id>  :q",
                Style::default().fg(ACCENT_MAGENTA),
            )),
        ],
        Lang::Es => vec![
            Line::from(Span::styled(
                "LiMac — Atajos estilo LazyVim / Neovim",
                Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from("  <Space>             Abrir menú Which-Key (tecla líder)"),
            Line::from("  / o f               Abrir buscador difuso Telescope"),
            Line::from("  e                   Abrir/cerrar panel lateral Neo-tree"),
            Line::from("  :                   Abrir línea de comandos flotante (Noice)"),
            Line::from("  j / k, ↓ / ↑        Mover cursor o desplazar búfer"),
            Line::from("  h / l, Ctrl-w       Cambiar entre Neo-tree y búfer principal"),
            Line::from("  gg / G              Ir al inicio / final"),
            Line::from("  Ctrl-d / Ctrl-u     Media página abajo / arriba"),
            Line::from("  Esc (en búfer)      Volver al Dashboard"),
            Line::from("  L                   Cambiar Español / Inglés en vivo"),
            Line::from("  r                   Refrescar estado de host/macOS/CLT"),
            Line::from("  Ctrl-c / q          Detener proceso activo o salir"),
            Line::from(""),
            Line::from(Span::styled(
                "Comandos Ex: :lang es|en  :root <ruta>  :checkhealth  :home  :run <id>  :q",
                Style::default().fg(ACCENT_MAGENTA),
            )),
        ],
    };

    let help = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(ACCENT_CYAN))
                .style(Style::default().bg(SURFACE))
                .title(Span::styled(
                    pick(app.lang, " Help (?) — Esc to close ", " Ayuda (?) — Esc para cerrar "),
                    Style::default().fg(ACCENT_CYAN).add_modifier(Modifier::BOLD),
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
    fn renders_dashboard_telescope_whichkey_and_buffer_in_en_and_es() {
        let env = LimacEnv::discover(None, None);
        let mut app = AppState::new(env, Lang::En);
        let backend = TestBackend::new(120, 36);
        let mut terminal = Terminal::new(backend).unwrap();

        // Dashboard EN
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let out: String = terminal.backend().buffer().content.iter().map(|c| c.symbol()).collect();
        assert!(out.contains("macOS 26 (Tahoe) on Linux"));
        assert!(out.contains("NORMAL"));
        assert!(app.hit.dashboard_menu.width > 0);

        // Telescope floating modal
        app.open_telescope();
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let out_tel: String = terminal.backend().buffer().content.iter().map(|c| c.symbol()).collect();
        assert!(out_tel.contains("Telescope"));
        assert!(app.hit.telescope_results.width > 0);

        // Which-Key ES
        app.toggle_lang();
        app.mode = Mode::WhichKey;
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let out_wk: String = terminal.backend().buffer().content.iter().map(|c| c.symbol()).collect();
        assert!(out_wk.contains("Which-Key"));
        assert!(out_wk.contains("Buscar (Telescope)"));

        // Buffer with Neo-tree + Bufferline
        app.mode = Mode::Normal;
        app.show_builtin_doctor();
        app.toggle_sidebar();
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let out_buf: String = terminal.backend().buffer().content.iter().map(|c| c.symbol()).collect();
        assert!(out_buf.contains("limac/"));
        assert!(out_buf.contains("doctor"));
    }
}
