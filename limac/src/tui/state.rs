//! LazyVim / Neovim-style modal state machine for the LiMac TUI.

use ratatui::layout::Rect;

use crate::catalog::{all_actions, Action, Category};
use crate::env::{expand_tilde, LimacEnv, SystemStatus};
use crate::i18n::{pick, Lang};
use crate::runner::{format_doctor_lines, format_status_lines, RunningTask};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// Clean LazyVim-style centered ASCII dashboard with single-key shortcuts.
    Dashboard,
    /// Borderless Neovim output buffer (with optional Neo-tree sidebar).
    Buffer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    /// Floating Telescope fuzzy finder (`/` or `f`).
    Telescope,
    /// Floating Noice-style `:command` bar (`:`).
    Command,
    /// LazyVim `<Space>` Which-Key bottom popup.
    WhichKey,
    /// Interactive step-by-step Setup Wizard asking the user for missing paths/actions.
    Wizard,
    /// Floating `?` keybinding cheatsheet.
    Help,
}

impl Mode {
    #[must_use]
    pub const fn label(self, running: bool) -> &'static str {
        if running && matches!(self, Self::Normal) {
            return "RUN";
        }
        match self {
            Self::Normal => "NORMAL",
            Self::Telescope => "TELESCOPE",
            Self::Command => "COMMAND",
            Self::WhichKey => "WHICH-KEY",
            Self::Wizard => "SETUP",
            Self::Help => "HELP",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WizardStep {
    /// First screen: choose Automatic 1-click full setup vs Manual step-by-step setup.
    ChooseMode,
    NeedEmulator,
    NeedRoot,
    ReadyOrClt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WizardPrompt {
    AutoDest,
    EmulatorPath,
    RootPath,
    TarSource,
    TarDest,
    DmgSource,
    DmgDest,
}

#[derive(Debug, Clone, Default)]
pub struct WizardState {
    pub step: Option<WizardStep>,
    pub selected: usize,
    pub prompt: Option<WizardPrompt>,
    pub input: String,
    pub first_value: Option<String>,
    pub feedback: Option<String>,
    pub pending_action_id: Option<String>,
    pub blocked_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WizardCmd {
    None,
    RunCustom {
        title: String,
        program: String,
        args: Vec<String>,
    },
    RunActionId(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Sidebar,
    Main,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExOutcome {
    None,
    Quit,
    RunActionById(String),
    ClearOutput,
    RefreshStatus,
    ShowDashboard,
}

#[derive(Debug, Clone, Copy)]
pub struct DashItem {
    pub key: char,
    pub action_id: &'static str,
    pub label_en: &'static str,
    pub label_es: &'static str,
}

pub const DASHBOARD_ITEMS: &[DashItem] = &[
    DashItem {
        key: 's',
        action_id: "shell-launchd",
        label_en: "macOS Shell (+ launchd PID 1)",
        label_es: "Shell macOS (+ launchd PID 1)",
    },
    DashItem {
        key: 'S',
        action_id: "shell",
        label_en: "macOS Shell (standalone)",
        label_es: "Shell macOS (sin servicios)",
    },
    DashItem {
        key: 'c',
        action_id: "clt-test",
        label_en: "Apple Command Line Tools (validate)",
        label_es: "Apple Command Line Tools (validar)",
    },
    DashItem {
        key: 'i',
        action_id: "clt-install",
        label_en: "Install Apple CLT (Xcode 26.6)",
        label_es: "Instalar Apple CLT (Xcode 26.6)",
    },
    DashItem {
        key: 'd',
        action_id: "doctor",
        label_en: "Doctor & Host Requirements",
        label_es: "Doctor y requisitos del sistema",
    },
    DashItem {
        key: 'n',
        action_id: "net-status",
        label_en: "Network & DNS Status",
        label_es: "Estado de red y DNS",
    },
    DashItem {
        key: 'b',
        action_id: "battery",
        label_en: "Run Full Regression Battery",
        label_es: "Ejecutar batería completa",
    },
    DashItem {
        key: 'f',
        action_id: "__telescope__",
        label_en: "Find Tool / Action (Telescope)",
        label_es: "Buscar herramienta / acción (Telescope)",
    },
    DashItem {
        key: 'e',
        action_id: "__neotree__",
        label_en: "Toggle Explorer Sidebar (Neo-tree)",
        label_es: "Abrir/cerrar explorador (Neo-tree)",
    },
    DashItem {
        key: 'L',
        action_id: "__lang__",
        label_en: "Switch Language (EN / ES)",
        label_es: "Cambiar idioma (ES / EN)",
    },
    DashItem {
        key: 'q',
        action_id: "__quit__",
        label_en: "Quit LiMac",
        label_es: "Salir de LiMac",
    },
];

#[derive(Debug, Clone)]
pub struct BufferTab {
    pub id: String,
    pub title: String,
    pub action: Option<Action>,
    pub lines: Vec<String>,
    pub scroll: usize,
    pub auto_follow: bool,
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeRow {
    Folder(Category),
    Action(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopIconBtn {
    NeoTree,
    Telescope,
    Setup,
    Help,
}

#[derive(Debug, Clone, Default)]
pub struct HitAreas {
    pub dashboard_menu: Rect,
    pub neotree_list: Rect,
    pub neotree_offset: usize,
    pub telescope_modal: Rect,
    pub telescope_results: Rect,
    pub telescope_offset: usize,
    pub buffer_body: Rect,
    pub tab_dashboard: Rect,
    pub tab_items: Vec<(Rect, Rect, usize)>, // (tab_rect, close_x_rect, buf_idx)
    pub top_icons: Vec<(Rect, TopIconBtn)>,
    pub lualine_lang: Rect,
    pub popup_modal: Rect,
    pub wizard_options: Rect,
}

pub struct AppState {
    pub env: LimacEnv,
    pub status: SystemStatus,
    pub lang: Lang,
    pub view: View,
    pub mode: Mode,
    pub focus: Focus,
    pub sidebar_open: bool,
    pub dash_selected: usize,
    pub category: Category,
    pub actions: Vec<Action>,
    pub filtered: Vec<usize>,
    pub selected: usize,
    pub collapsed_cats: Vec<Category>,
    pub tree_rows: Vec<TreeRow>,
    pub tree_selected: usize,
    pub filter_query: String,
    pub command_input: String,
    pub buffers: Vec<BufferTab>,
    pub active_buf: Option<usize>,
    pub buffer_title: String,
    pub output_lines: Vec<String>,
    pub output_scroll: usize,
    pub auto_follow: bool,
    pub status_message: String,
    pub pending_g: bool,
    pub last_exit_code: Option<i32>,
    pub last_action: Option<Action>,
    pub hovered_icon: Option<TopIconBtn>,
    pub hovered_tab: Option<usize>,
    pub running: Option<RunningTask>,
    pub running_label: Option<String>,
    pub should_quit: bool,
    pub hit: HitAreas,
    pub wizard: WizardState,
}

impl AppState {
    #[must_use]
    pub fn new(env: LimacEnv, lang: Lang) -> Self {
        let status = env.probe_status();
        let actions = all_actions();
        let mut state = Self {
            env,
            status,
            lang,
            view: View::Dashboard,
            mode: Mode::Normal,
            focus: Focus::Main,
            sidebar_open: false,
            dash_selected: 0,
            category: Category::All,
            actions,
            filtered: Vec::new(),
            selected: 0,
            collapsed_cats: Vec::new(),
            tree_rows: Vec::new(),
            tree_selected: 0,
            filter_query: String::new(),
            command_input: String::new(),
            buffers: Vec::new(),
            active_buf: None,
            buffer_title: "[Dashboard]".into(),
            output_lines: Vec::new(),
            output_scroll: 0,
            auto_follow: true,
            status_message: String::new(),
            pending_g: false,
            last_exit_code: None,
            last_action: None,
            hovered_icon: None,
            hovered_tab: None,
            running: None,
            running_label: None,
            should_quit: false,
            hit: HitAreas::default(),
            wizard: WizardState::default(),
        };
        state.recompute_filter();
        state.rebuild_tree();
        state.status_message = pick(
            state.lang,
            "<Space> which-key · / telescope · : command · ? help",
            "<Space> which-key · / telescope · : comando · ? ayuda",
        )
        .to_string();
        state
    }

    pub fn recompute_filter(&mut self) {
        self.filtered = self
            .actions
            .iter()
            .enumerate()
            .filter(|(_, a)| a.matches(self.category, &self.filter_query))
            .map(|(i, _)| i)
            .collect();
        if self.filtered.is_empty() {
            self.selected = 0;
        } else if self.selected >= self.filtered.len() {
            self.selected = self.filtered.len() - 1;
        }
    }

    #[must_use]
    pub fn current_action(&self) -> Option<&Action> {
        let idx = *self.filtered.get(self.selected)?;
        self.actions.get(idx)
    }

    pub fn open_telescope(&mut self) {
        self.category = Category::All;
        self.filter_query.clear();
        self.recompute_filter();
        self.selected = 0;
        self.mode = Mode::Telescope;
    }

    pub fn rebuild_tree(&mut self) {
        let cats = [
            Category::Shell,
            Category::Setup,
            Category::Network,
            Category::Validate,
            Category::Diag,
        ];
        self.tree_rows.clear();
        for cat in cats {
            self.tree_rows.push(TreeRow::Folder(cat));
            if !self.collapsed_cats.contains(&cat) {
                for (idx, a) in self.actions.iter().enumerate() {
                    if a.category == cat {
                        self.tree_rows.push(TreeRow::Action(idx));
                    }
                }
            }
        }
        if self.tree_rows.is_empty() {
            self.tree_selected = 0;
        } else if self.tree_selected >= self.tree_rows.len() {
            self.tree_selected = self.tree_rows.len() - 1;
        }
    }

    pub fn toggle_tree_folder(&mut self, cat: Category) {
        if let Some(pos) = self.collapsed_cats.iter().position(|&c| c == cat) {
            self.collapsed_cats.remove(pos);
        } else {
            self.collapsed_cats.push(cat);
        }
        self.rebuild_tree();
    }

    pub fn save_active_buffer(&mut self) {
        if let Some(idx) = self.active_buf {
            if let Some(tab) = self.buffers.get_mut(idx) {
                tab.lines = self.output_lines.clone();
                tab.scroll = self.output_scroll;
                tab.auto_follow = self.auto_follow;
                tab.exit_code = self.last_exit_code;
            }
        }
    }

    pub fn open_or_replace_buffer(
        &mut self,
        id: &str,
        title: String,
        action: Option<Action>,
        lines: Vec<String>,
        exit_code: Option<i32>,
        auto_follow: bool,
    ) {
        self.save_active_buffer();
        let tab = BufferTab {
            id: id.to_string(),
            title: title.clone(),
            action: action.clone(),
            lines: lines.clone(),
            scroll: 0,
            auto_follow,
            exit_code,
        };
        let idx = if let Some(pos) = self.buffers.iter().position(|b| b.id == id) {
            self.buffers[pos] = tab;
            pos
        } else {
            self.buffers.push(tab);
            self.buffers.len() - 1
        };
        self.active_buf = Some(idx);
        self.view = View::Buffer;
        self.focus = Focus::Main;
        self.buffer_title = title;
        self.output_lines = lines;
        self.output_scroll = 0;
        self.auto_follow = auto_follow;
        self.last_exit_code = exit_code;
        self.last_action = action;
    }

    pub fn switch_to_buffer(&mut self, idx: usize) {
        if idx >= self.buffers.len() {
            return;
        }
        self.save_active_buffer();
        self.active_buf = Some(idx);
        let tab = self.buffers[idx].clone();
        self.view = View::Buffer;
        self.focus = Focus::Main;
        self.buffer_title = tab.title;
        self.output_lines = tab.lines;
        self.output_scroll = tab.scroll;
        self.auto_follow = tab.auto_follow;
        self.last_exit_code = tab.exit_code;
        self.last_action = tab.action;
    }

    pub fn close_buffer(&mut self, idx: usize) {
        if idx >= self.buffers.len() {
            return;
        }
        self.buffers.remove(idx);
        if self.buffers.is_empty() {
            self.active_buf = None;
            self.show_dashboard();
            return;
        }
        match self.active_buf {
            Some(cur) if cur == idx => {
                let next = idx.min(self.buffers.len() - 1);
                self.active_buf = None;
                self.switch_to_buffer(next);
            }
            Some(cur) if cur > idx => {
                self.active_buf = Some(cur - 1);
            }
            _ => {}
        }
    }

    pub fn next_buffer(&mut self) {
        if self.buffers.is_empty() {
            return;
        }
        let next = match self.active_buf {
            Some(i) => (i + 1) % self.buffers.len(),
            None => 0,
        };
        self.switch_to_buffer(next);
    }

    pub fn prev_buffer(&mut self) {
        if self.buffers.is_empty() {
            return;
        }
        let prev = match self.active_buf {
            Some(i) if i > 0 => i - 1,
            _ => self.buffers.len() - 1,
        };
        self.switch_to_buffer(prev);
    }

    pub fn toggle_sidebar(&mut self) {
        self.sidebar_open = !self.sidebar_open;
        if self.sidebar_open {
            self.focus = Focus::Sidebar;
            self.rebuild_tree();
        } else {
            self.focus = Focus::Main;
        }
    }

    pub fn move_down(&mut self) {
        if self.mode == Mode::Telescope {
            if !self.filtered.is_empty() && self.selected + 1 < self.filtered.len() {
                self.selected += 1;
            }
            return;
        }
        if self.sidebar_open && self.focus == Focus::Sidebar {
            if !self.tree_rows.is_empty() && self.tree_selected + 1 < self.tree_rows.len() {
                self.tree_selected += 1;
            }
            return;
        }
        match self.view {
            View::Dashboard => {
                if self.dash_selected + 1 < DASHBOARD_ITEMS.len() {
                    self.dash_selected += 1;
                }
            }
            View::Buffer => {
                self.auto_follow = false;
                if self.output_scroll + 1 < self.output_lines.len() {
                    self.output_scroll += 1;
                }
            }
        }
    }

    pub fn move_up(&mut self) {
        if self.mode == Mode::Telescope {
            self.selected = self.selected.saturating_sub(1);
            return;
        }
        if self.sidebar_open && self.focus == Focus::Sidebar {
            self.tree_selected = self.tree_selected.saturating_sub(1);
            return;
        }
        match self.view {
            View::Dashboard => {
                self.dash_selected = self.dash_selected.saturating_sub(1);
            }
            View::Buffer => {
                self.auto_follow = false;
                self.output_scroll = self.output_scroll.saturating_sub(1);
            }
        }
    }

    pub fn jump_top(&mut self) {
        if self.sidebar_open && self.focus == Focus::Sidebar {
            self.tree_selected = 0;
            return;
        }
        match self.view {
            View::Dashboard => self.dash_selected = 0,
            View::Buffer => {
                self.auto_follow = false;
                self.output_scroll = 0;
            }
        }
    }

    pub fn jump_bottom(&mut self) {
        if self.sidebar_open && self.focus == Focus::Sidebar {
            if !self.tree_rows.is_empty() {
                self.tree_selected = self.tree_rows.len() - 1;
            }
            return;
        }
        match self.view {
            View::Dashboard => {
                self.dash_selected = DASHBOARD_ITEMS.len().saturating_sub(1);
            }
            View::Buffer => {
                self.auto_follow = true;
                self.output_scroll = self.output_lines.len().saturating_sub(1);
            }
        }
    }

    pub fn half_page_down(&mut self) {
        if self.view == View::Buffer {
            self.auto_follow = false;
            self.output_scroll =
                (self.output_scroll + 12).min(self.output_lines.len().saturating_sub(1));
        }
    }

    pub fn half_page_up(&mut self) {
        if self.view == View::Buffer {
            self.auto_follow = false;
            self.output_scroll = self.output_scroll.saturating_sub(12);
        }
    }

    pub fn toggle_lang(&mut self) {
        self.lang = self.lang.toggle();
        self.env.persist(self.lang.code());
        self.status_message = match self.lang {
            Lang::En => "Language: English (EN)".into(),
            Lang::Es => "Idioma: Español (ES)".into(),
        };
    }

    pub fn refresh_status(&mut self) {
        self.status = self.env.probe_status();
        self.status_message = pick(
            self.lang,
            "System status refreshed",
            "Estado del sistema actualizado",
        )
        .to_string();
    }

    pub fn push_output(&mut self, line: String) {
        self.output_lines.push(line);
        if self.output_lines.len() > 5000 {
            let drop_n = self.output_lines.len() - 5000;
            self.output_lines.drain(0..drop_n);
            self.output_scroll = self.output_scroll.saturating_sub(drop_n);
        }
        if self.auto_follow {
            self.output_scroll = self.output_lines.len().saturating_sub(1);
        }
    }

    pub fn show_builtin_status(&mut self) {
        self.status = self.env.probe_status();
        let lines = format_status_lines(&self.env, self.lang);
        let act = self.actions.iter().find(|a| a.id == "status").cloned();
        self.open_or_replace_buffer("status", "status".into(), act, lines, Some(0), false);
    }

    pub fn show_builtin_doctor(&mut self) {
        self.status = self.env.probe_status();
        let (lines, ok, total) = format_doctor_lines(&self.env, self.lang);
        let act = self.actions.iter().find(|a| a.id == "doctor").cloned();
        self.open_or_replace_buffer(
            "doctor",
            "doctor".into(),
            act,
            lines,
            Some(if ok == total { 0 } else { 1 }),
            false,
        );
    }

    /// Opens the interactive Setup Wizard: asks Automatic (1-click) vs Manual when prerequisites are missing.
    pub fn open_wizard(&mut self, pending_action: Option<(&str, &str)>) {
        self.status = self.env.probe_status();
        let step = if !self.macos_ready() {
            WizardStep::ChooseMode
        } else {
            WizardStep::ReadyOrClt
        };
        self.wizard = WizardState {
            step: Some(step),
            selected: 0,
            prompt: None,
            input: String::new(),
            first_value: None,
            feedback: None,
            pending_action_id: pending_action.map(|(id, _)| id.to_string()),
            blocked_label: pending_action.map(|(_, lbl)| lbl.to_string()),
        };
        self.mode = Mode::Wizard;
    }

    #[must_use]
    pub fn wizard_option_count(&self) -> usize {
        match self.wizard.step.unwrap_or(WizardStep::ReadyOrClt) {
            WizardStep::ChooseMode => 3,
            WizardStep::NeedEmulator => 3,
            WizardStep::NeedRoot => 4,
            WizardStep::ReadyOrClt => 3,
        }
    }

    /// Selects option `idx` in the current Wizard step.
    pub fn wizard_choose(&mut self, idx: usize) -> WizardCmd {
        self.wizard.feedback = None;
        match self.wizard.step.unwrap_or(WizardStep::ReadyOrClt) {
            WizardStep::ChooseMode => match idx {
                0 => {
                    // Automatic Easy Mode: only ask destination folder (with sensible default)
                    self.wizard.prompt = Some(WizardPrompt::AutoDest);
                    let default_dst = expand_tilde("~/macos26/recovery");
                    self.wizard.input = default_dst.display().to_string();
                    WizardCmd::None
                }
                1 => {
                    // Manual step-by-step mode
                    self.wizard.step = Some(if !self.env.emulator_bin.is_file() {
                        WizardStep::NeedEmulator
                    } else if !self.env.macos_root.join("usr/lib/dyld").is_file() {
                        WizardStep::NeedRoot
                    } else {
                        WizardStep::ReadyOrClt
                    });
                    self.wizard.selected = 0;
                    WizardCmd::None
                }
                _ => {
                    self.mode = Mode::Normal;
                    WizardCmd::None
                }
            },
            WizardStep::NeedEmulator => match idx {
                0 => {
                    self.wizard.prompt = Some(WizardPrompt::EmulatorPath);
                    self.wizard.input = self.env.emulator_bin.display().to_string();
                    WizardCmd::None
                }
                1 => {
                    self.mode = Mode::Normal;
                    WizardCmd::RunCustom {
                        title: pick(
                            self.lang,
                            "Fetch XNU tables & Build tahoe-run",
                            "Descargar tablas XNU y compilar tahoe-run",
                        )
                        .into(),
                        program: "bash".into(),
                        args: vec![
                            "-lc".into(),
                            "set -e; X=/tmp/limac-xnu; if [ ! -d \"$X/.git\" ]; then git clone --depth 1 --no-checkout --filter=blob:none https://github.com/apple-oss-distributions/xnu.git \"$X\"; git -C \"$X\" sparse-checkout set /bsd/kern/syscalls.master /osfmk/kern/syscall_sw.c; git -C \"$X\" checkout; fi; bash tahoe-run/build.sh \"$X'".into(),
                        ],
                    }
                }
                _ => {
                    self.wizard.step = Some(WizardStep::NeedRoot);
                    self.wizard.selected = 0;
                    WizardCmd::None
                }
            },
            WizardStep::NeedRoot => match idx {
                0 => {
                    self.wizard.prompt = Some(WizardPrompt::RootPath);
                    self.wizard.input = self.env.macos_root.display().to_string();
                    WizardCmd::None
                }
                1 => {
                    self.wizard.prompt = Some(WizardPrompt::TarSource);
                    self.wizard.input.clear();
                    WizardCmd::None
                }
                2 => {
                    self.wizard.prompt = Some(WizardPrompt::DmgSource);
                    self.wizard.input.clear();
                    WizardCmd::None
                }
                _ => {
                    self.wizard.step = Some(WizardStep::ReadyOrClt);
                    self.wizard.selected = 0;
                    WizardCmd::None
                }
            },
            WizardStep::ReadyOrClt => match idx {
                0 => {
                    self.mode = Mode::Normal;
                    WizardCmd::RunActionId("clt-install".into())
                }
                1 => {
                    let target = self
                        .wizard
                        .pending_action_id
                        .clone()
                        .unwrap_or_else(|| "shell-launchd".into());
                    self.mode = Mode::Normal;
                    WizardCmd::RunActionId(target)
                }
                _ => {
                    self.mode = Mode::Normal;
                    WizardCmd::None
                }
            },
        }
    }

    /// Submits the user's inline text input in the active Wizard prompt.
    pub fn wizard_submit_input(&mut self) -> WizardCmd {
        let Some(prompt) = self.wizard.prompt else {
            return WizardCmd::None;
        };
        let raw = self.wizard.input.trim().to_string();
        if raw.is_empty() {
            self.wizard.feedback = Some(
                pick(self.lang, "Please enter a path.", "Escribe una ruta válida.").into(),
            );
            return WizardCmd::None;
        }
        let expanded = expand_tilde(&raw);

        match prompt {
            WizardPrompt::AutoDest => {
                let dst = expanded.display().to_string();
                self.env.macos_root = expanded;
                self.env.persist(self.lang.code());
                self.wizard.prompt = None;
                self.mode = Mode::Normal;
                WizardCmd::RunCustom {
                    title: pick(
                        self.lang,
                        "Automatic Full Setup (macrecovery + build + extract)",
                        "Instalación automática completa (macrecovery + compilar + extraer)",
                    )
                    .into(),
                    program: "tools/auto_setup.py".into(),
                    args: vec![
                        "--destino".into(),
                        dst,
                        "--lang".into(),
                        self.lang.code().to_ascii_lowercase(),
                    ],
                }
            }
            WizardPrompt::EmulatorPath => {
                if !expanded.is_file() {
                    self.wizard.feedback = Some(format!(
                        "{}: {}",
                        pick(self.lang, "File not found", "Archivo no encontrado"),
                        expanded.display()
                    ));
                    return WizardCmd::None;
                }
                self.env.emulator_bin = expanded;
                self.env.persist(self.lang.code());
                self.status = self.env.probe_status();
                self.wizard.prompt = None;
                self.wizard.feedback = Some(
                    pick(self.lang, "Saved! Emulator ready.", "¡Guardado! Emulador listo.").into(),
                );
                self.wizard.step = Some(if self.env.macos_root.join("usr/lib/dyld").is_file() {
                    WizardStep::ReadyOrClt
                } else {
                    WizardStep::NeedRoot
                });
                self.wizard.selected = 0;
                WizardCmd::None
            }
            WizardPrompt::RootPath => {
                if !expanded.join("usr/lib/dyld").is_file() {
                    self.wizard.feedback = Some(format!(
                        "{}: {}",
                        pick(
                            self.lang,
                            "usr/lib/dyld not found inside",
                            "No se encontró usr/lib/dyld dentro de"
                        ),
                        expanded.display()
                    ));
                    return WizardCmd::None;
                }
                self.env.macos_root = expanded;
                self.env.persist(self.lang.code());
                self.status = self.env.probe_status();
                self.wizard.prompt = None;
                self.wizard.feedback = Some(
                    pick(self.lang, "Saved! macOS 26 root ready.", "¡Guardado! Raíz macOS 26 lista.")
                        .into(),
                );
                self.wizard.step = Some(WizardStep::ReadyOrClt);
                self.wizard.selected = 0;
                WizardCmd::None
            }
            WizardPrompt::TarSource => {
                if !expanded.is_file() {
                    self.wizard.feedback = Some(format!(
                        "{}: {}",
                        pick(self.lang, "Recovery.tar not found", "No existe Recovery.tar"),
                        expanded.display()
                    ));
                    return WizardCmd::None;
                }
                self.wizard.first_value = Some(expanded.display().to_string());
                self.wizard.prompt = Some(WizardPrompt::TarDest);
                self.wizard.input = self.env.macos_root.display().to_string();
                self.wizard.feedback = None;
                WizardCmd::None
            }
            WizardPrompt::TarDest => {
                let src = self.wizard.first_value.take().unwrap_or_default();
                let dst = expanded.display().to_string();
                self.env.macos_root = expanded;
                self.env.persist(self.lang.code());
                self.wizard.prompt = None;
                self.mode = Mode::Normal;
                WizardCmd::RunCustom {
                    title: pick(self.lang, "Extract Recovery.tar", "Extraer Recovery.tar").into(),
                    program: "tools/extraer-hfs-tar.py".into(),
                    args: vec!["--preparar-recovery".into(), src, dst],
                }
            }
            WizardPrompt::DmgSource => {
                if !expanded.is_file() {
                    self.wizard.feedback = Some(format!(
                        "{}: {}",
                        pick(self.lang, "DMG not found", "No existe el DMG"),
                        expanded.display()
                    ));
                    return WizardCmd::None;
                }
                let default_out = expanded.with_extension("raw");
                self.wizard.first_value = Some(expanded.display().to_string());
                self.wizard.prompt = Some(WizardPrompt::DmgDest);
                self.wizard.input = default_out.display().to_string();
                self.wizard.feedback = None;
                WizardCmd::None
            }
            WizardPrompt::DmgDest => {
                let src = self.wizard.first_value.take().unwrap_or_default();
                let dst = expanded.display().to_string();
                self.wizard.prompt = None;
                self.mode = Mode::Normal;
                WizardCmd::RunCustom {
                    title: pick(self.lang, "Convert DMG -> raw", "Convertir DMG -> raw").into(),
                    program: "tools/dmg2raw.py".into(),
                    args: vec![src, dst],
                }
            }
        }
    }

    /// Returns true if both `tahoe-run` and an extracted macOS root (`usr/lib/dyld`) are present.
    #[must_use]
    pub fn macos_ready(&self) -> bool {
        self.env.emulator_bin.is_file() && self.env.macos_root.join("usr/lib/dyld").is_file()
    }

    pub fn show_dashboard(&mut self) {
        self.save_active_buffer();
        self.active_buf = None;
        self.view = View::Dashboard;
        self.focus = Focus::Main;
        self.buffer_title = "[Dashboard]".into();
    }

    /// Parses and applies Neovim-style `:command` strings.
    pub fn execute_ex_command(&mut self, raw: &str) -> ExOutcome {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return ExOutcome::None;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or("");
        let rest = parts.next().unwrap_or("").trim();

        match cmd {
            "q" | "quit" | "qa" | "wq" | "q!" => {
                self.should_quit = true;
                ExOutcome::Quit
            }
            "h" | "help" => {
                self.mode = Mode::Help;
                ExOutcome::None
            }
            "home" | "dash" | "dashboard" => {
                self.show_dashboard();
                ExOutcome::ShowDashboard
            }
            "e" | "explore" | "neotree" | "tree" => {
                self.toggle_sidebar();
                ExOutcome::None
            }
            "find" | "telescope" | "Telescope" => {
                self.open_telescope();
                ExOutcome::None
            }
            "clear" | "cls" => {
                self.output_lines.clear();
                self.output_scroll = 0;
                self.status_message = pick(self.lang, "Buffer cleared", "Búfer limpiado").into();
                ExOutcome::ClearOutput
            }
            "lang" | "idioma" => {
                if rest.is_empty() {
                    self.toggle_lang();
                } else {
                    self.lang = Lang::parse(rest);
                    self.status_message = match self.lang {
                        Lang::En => "Language: English (EN)".into(),
                        Lang::Es => "Idioma: Español (ES)".into(),
                    };
                }
                ExOutcome::None
            }
            "root" => {
                if rest.is_empty() {
                    self.status_message = format!("root = {}", self.env.macos_root.display());
                } else {
                    self.env.macos_root = expand_tilde(rest);
                    self.env.persist(self.lang.code());
                    self.refresh_status();
                    self.status_message = format!(
                        "{}: {}",
                        pick(self.lang, "macOS root saved", "Raíz macOS guardada"),
                        self.env.macos_root.display()
                    );
                }
                ExOutcome::RefreshStatus
            }
            "status" | "estado" => {
                self.show_builtin_status();
                ExOutcome::RefreshStatus
            }
            "doctor" | "checkhealth" => {
                self.show_builtin_doctor();
                ExOutcome::RefreshStatus
            }
            "guide" | "setup" | "guia" | "wizard" => {
                self.open_wizard(None);
                ExOutcome::None
            }
            "run" | "r" => {
                if rest.is_empty() {
                    self.status_message =
                        pick(self.lang, "Usage: :run <action-id>", "Uso: :run <id-acción>").into();
                    ExOutcome::None
                } else {
                    ExOutcome::RunActionById(rest.to_string())
                }
            }
            other => {
                if self.actions.iter().any(|a| a.id == other) {
                    return ExOutcome::RunActionById(other.to_string());
                }
                self.status_message = format!(
                    "E492: {}: {other}",
                    pick(self.lang, "Not an editor command", "No es un comando válido")
                );
                ExOutcome::None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lazyvim_modal_commands_and_views() {
        let env = LimacEnv::discover(None, None);
        let mut st = AppState::new(env, Lang::En);
        assert_eq!(st.view, View::Dashboard);
        assert_eq!(st.mode, Mode::Normal);

        st.execute_ex_command("lang es");
        assert_eq!(st.lang, Lang::Es);

        st.execute_ex_command("checkhealth");
        assert_eq!(st.view, View::Buffer);
        assert_eq!(st.buffer_title, "doctor");
        assert_eq!(st.buffers.len(), 1);

        st.execute_ex_command("home");
        assert_eq!(st.view, View::Dashboard);

        st.close_buffer(0);
        assert!(st.buffers.is_empty());

        st.open_telescope();
        assert_eq!(st.mode, Mode::Telescope);
        st.filter_query = "swift".into();
        st.recompute_filter();
        assert!(!st.filtered.is_empty());

        assert_eq!(
            st.execute_ex_command("run clt-test"),
            ExOutcome::RunActionById("clt-test".into())
        );
        assert_eq!(st.execute_ex_command("q"), ExOutcome::Quit);
        assert!(st.should_quit);
    }
}
