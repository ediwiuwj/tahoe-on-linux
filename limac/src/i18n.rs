//! Bilingual localization (English / Spanish) for the LiMac CLI and Neovim-style TUI.

use std::env;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Es,
}

impl Lang {
    /// Detects language from explicit flag, `LIMAC_LANG`, or `LC_ALL`/`LANG`.
    #[must_use]
    pub fn detect(explicit: Option<&str>) -> Self {
        if let Some(s) = explicit {
            return Self::parse(s);
        }
        if let Ok(s) = env::var("LIMAC_LANG") {
            if !s.trim().is_empty() {
                return Self::parse(&s);
            }
        }
        for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(val) = env::var(key) {
                let lower = val.to_ascii_lowercase();
                if lower.starts_with("es") {
                    return Self::Es;
                }
                if lower.starts_with("en") {
                    return Self::En;
                }
            }
        }
        Self::En
    }

    #[must_use]
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "es" | "es_es" | "es-es" | "es_mx" | "es-mx" | "spanish" | "espanol" | "español" => {
                Self::Es
            }
            _ => Self::En,
        }
    }

    #[must_use]
    pub const fn toggle(self) -> Self {
        match self {
            Self::En => Self::Es,
            Self::Es => Self::En,
        }
    }

    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "EN",
            Self::Es => "ES",
        }
    }
}

/// Bilingual string pair (`en`, `es`).
#[derive(Debug, Clone, Copy)]
pub struct Bi {
    pub en: &'static str,
    pub es: &'static str,
}

impl Bi {
    #[must_use]
    pub const fn new(en: &'static str, es: &'static str) -> Self {
        Self { en, es }
    }

    #[must_use]
    pub const fn get(self, lang: Lang) -> &'static str {
        match lang {
            Lang::En => self.en,
            Lang::Es => self.es,
        }
    }
}

pub fn pick<'a>(lang: Lang, en: &'a str, es: &'a str) -> &'a str {
    match lang {
        Lang::En => en,
        Lang::Es => es,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_toggle_languages() {
        assert_eq!(Lang::parse("es"), Lang::Es);
        assert_eq!(Lang::parse("ES_MX"), Lang::Es);
        assert_eq!(Lang::parse("español"), Lang::Es);
        assert_eq!(Lang::parse("en"), Lang::En);
        assert_eq!(Lang::parse("unknown"), Lang::En);
        assert_eq!(Lang::En.toggle(), Lang::Es);
        assert_eq!(Lang::Es.toggle(), Lang::En);
        assert_eq!(Bi::new("Hello", "Hola").get(Lang::En), "Hello");
        assert_eq!(Bi::new("Hello", "Hola").get(Lang::Es), "Hola");
    }
}
