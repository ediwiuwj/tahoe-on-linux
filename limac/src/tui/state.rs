//! Neovim-style modal state machine for the LiMac TUI.

use std::path::PathBuf;

use crate::catalog::{all_actions, Action, Category};
use crate::env::{LimacEnv, SystemStatus};
use crate::i18n::{pick, Lang};
use crate::runner::{format_doctor_lines, format_status_lines, RunningTask};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Filter,
    Command,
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
            Self::Filter => "FILTER",
            Self::Command => "COMMAND",
            Self::Help => "HELP",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Explorer,
    Output,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExOutcome {
    None,
    Quit,
    RunActionById(String),
    ClearOutput,
    RefreshStatus,
}

pub struct AppState {
    pub env: LimacEnv,
    pub status: SystemStatus,
    pub lang: Lang,
    pub mode: Mode,
    pub focus: Focus,
    pub category: Category,
    pub actions: Vec<Action>,
    pub filtered: Vec<usize>,
    pub selected: usize,
    pub filter_query: String,
    pub command_input: String,
    pub output_lines: Vec<String>,
    pub output_scroll: usize,
    pub auto_follow: bool,
    pub status_message: String,
    pub pending_g: bool,
    pub last_exit_code: Option<i32>,
    pub running: Option<RunningTask>,
    pub running_label: Option<String>,
    pub should_quit: bool,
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
            mode: Mode::Normal,
            focus: Focus::Explorer,
            category: Category::All,
            actions,
            filtered: Vec::new(),
            selected: 0,
            filter_query: String::new(),
            command_input: String::new(),
            output_lines: Vec::new(),
            output_scroll: 0,
            auto_follow: true,
            status_message: String::new(),
            pending_g: false,
            last_exit_code: None,
            running: None,
            running_label: None,
            should_quit: false,
        };
        state.recompute_filter();
        state.output_lines = format_status_lines(&state.env, state.lang);
        state.output_lines.push(String::new());
        state.output_lines.push(
            pick(
                state.lang,
                "Tip: press Enter to run, / to filter, : for Neovim commands, L to toggle EN/ES, ? for help.",
                "Consejo: pulsa Enter para ejecutar, / para filtrar, : para comandos Neovim, L para cambiar EN/ES, ? para ayuda.",
            )
            .to_string(),
        );
        state.status_message = pick(
            state.lang,
            "Ready — press ? for keybindings",
            "Listo — pulsa ? para ver atajos",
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

    pub fn move_down(&mut self) {
        match self.focus {
            Focus::Explorer => {
                if !self.filtered.is_empty() && self.selected + 1 < self.filtered.len() {
                    self.selected += 1;
                }
            }
            Focus::Output => {
                self.auto_follow = false;
                if self.output_scroll + 1 < self.output_lines.len() {
                    self.output_scroll += 1;
                }
            }
        }
    }

    pub fn move_up(&mut self) {
        match self.focus {
            Focus::Explorer => {
                self.selected = self.selected.saturating_sub(1);
            }
            Focus::Output => {
                self.auto_follow = false;
                self.output_scroll = self.output_scroll.saturating_sub(1);
            }
        }
    }

    pub fn jump_top(&mut self) {
        match self.focus {
            Focus::Explorer => self.selected = 0,
            Focus::Output => {
                self.auto_follow = false;
                self.output_scroll = 0;
            }
        }
    }

    pub fn jump_bottom(&mut self) {
        match self.focus {
            Focus::Explorer => {
                if !self.filtered.is_empty() {
                    self.selected = self.filtered.len() - 1;
                }
            }
            Focus::Output => {
                self.auto_follow = true;
                self.output_scroll = self.output_lines.len().saturating_sub(1);
            }
        }
    }

    pub fn half_page_down(&mut self) {
        self.auto_follow = false;
        self.output_scroll = (self.output_scroll + 10).min(self.output_lines.len().saturating_sub(1));
    }

    pub fn half_page_up(&mut self) {
        self.auto_follow = false;
        self.output_scroll = self.output_scroll.saturating_sub(10);
    }

    pub fn set_category(&mut self, cat: Category) {
        self.category = cat;
        self.selected = 0;
        self.recompute_filter();
    }

    pub fn toggle_lang(&mut self) {
        self.lang = self.lang.toggle();
        self.status_message = match self.lang {
            Lang::En => "Language switched to English (EN)".into(),
            Lang::Es => "Idioma cambiado a Español (ES)".into(),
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
        self.output_lines = format_status_lines(&self.env, self.lang);
        self.output_scroll = 0;
        self.auto_follow = false;
        self.last_exit_code = Some(0);
    }

    pub fn show_builtin_doctor(&mut self) {
        self.status = self.env.probe_status();
        let (lines, ok, total) = format_doctor_lines(&self.env, self.lang);
        self.output_lines = lines;
        self.output_scroll = 0;
        self.auto_follow = false;
        self.last_exit_code = Some(if ok == total { 0 } else { 1 });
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
            "q" | "quit" | "qa" | "wq" => {
                self.should_quit = true;
                ExOutcome::Quit
            }
            "h" | "help" => {
                self.mode = Mode::Help;
                ExOutcome::None
            }
            "clear" | "cls" => {
                self.output_lines.clear();
                self.output_scroll = 0;
                self.status_message = pick(self.lang, "Output cleared", "Salida limpiada").into();
                ExOutcome::ClearOutput
            }
            "lang" | "idioma" => {
                if rest.is_empty() {
                    self.toggle_lang();
                } else {
                    self.lang = Lang::parse(rest);
                    self.status_message = match self.lang {
                        Lang::En => "Language set to English (EN)".into(),
                        Lang::Es => "Idioma fijado en Español (ES)".into(),
                    };
                }
                ExOutcome::None
            }
            "root" => {
                if rest.is_empty() {
                    self.status_message = format!("root = {}", self.env.macos_root.display());
                } else {
                    self.env.macos_root = PathBuf::from(rest);
                    self.refresh_status();
                    self.status_message = format!(
                        "{}: {}",
                        pick(self.lang, "macOS root updated", "Raíz macOS actualizada"),
                        self.env.macos_root.display()
                    );
                }
                ExOutcome::RefreshStatus
            }
            "status" | "estado" => {
                self.show_builtin_status();
                ExOutcome::RefreshStatus
            }
            "doctor" | "diag" => {
                self.show_builtin_doctor();
                ExOutcome::RefreshStatus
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
                    "{}: :{other}",
                    pick(self.lang, "Unknown command", "Comando desconocido")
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
    fn modal_ex_commands_and_navigation() {
        let env = LimacEnv::discover(None, None);
        let mut st = AppState::new(env, Lang::En);
        assert_eq!(st.mode, Mode::Normal);
        assert_eq!(st.lang, Lang::En);

        st.execute_ex_command("lang es");
        assert_eq!(st.lang, Lang::Es);

        st.execute_ex_command("root /tmp/fake-macos");
        assert_eq!(st.env.macos_root, PathBuf::from("/tmp/fake-macos"));

        assert_eq!(
            st.execute_ex_command("run clt-test"),
            ExOutcome::RunActionById("clt-test".into())
        );

        st.execute_ex_command("clear");
        assert!(st.output_lines.is_empty());

        st.filter_query = "swift".into();
        st.recompute_filter();
        assert!(!st.filtered.is_empty());

        assert_eq!(st.execute_ex_command("q"), ExOutcome::Quit);
        assert!(st.should_quit);
    }
}
