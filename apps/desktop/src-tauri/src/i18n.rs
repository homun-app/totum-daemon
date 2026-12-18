//! I file di lingua della webview sono l'unica fonte di ogni testo visibile,
//! comprese le voci del menu nativo della barra dei menu: qui vengono letti con
//! `serde_json` allo stesso modo in cui `src/i18n/index.ts` li importa.

use serde::Deserialize;
use tauri::Result;

const ENGLISH: &str = include_str!("../../src/i18n/locales/en.json");

/// Le voci del menu dell'icona nella barra dei menu.
#[derive(Debug, PartialEq, Eq)]
pub struct TrayMenu {
    pub open: String,
    pub quit: String,
}

/// Il tratto di file di lingua che serve al processo Rust; le altre sezioni
/// (quelle del popover) restano della webview e qui vengono ignorate.
#[derive(Deserialize)]
struct Messages {
    tray: TrayKeys,
}

#[derive(Deserialize)]
struct TrayKeys {
    open: String,
    quit: String,
}

impl TrayMenu {
    /// In DA1 la lingua è sempre l'inglese, come nella webview.
    pub fn english() -> Result<Self> {
        Self::parse(ENGLISH)
    }

    fn parse(document: &str) -> Result<Self> {
        let messages: Messages = serde_json::from_str(document)?;
        Ok(Self {
            open: messages.tray.open,
            quit: messages.tray.quit,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::TrayMenu;

    const ENGLISH: &str = include_str!("../../src/i18n/locales/en.json");
    const ITALIAN: &str = include_str!("../../src/i18n/locales/it.json");

    #[test]
    fn english_menu_has_the_labels_of_the_specification() {
        let menu = TrayMenu::parse(ENGLISH).expect("en.json must contain the tray menu");
        assert_eq!(menu.open, "Open Totum");
        assert_eq!(menu.quit, "Quit Totum");
    }

    #[test]
    fn every_language_has_non_empty_menu_labels() {
        for document in [ENGLISH, ITALIAN] {
            let menu =
                TrayMenu::parse(document).expect("the language file must contain the tray menu");
            assert!(!menu.open.trim().is_empty());
            assert!(!menu.quit.trim().is_empty());
            assert_ne!(menu.open, menu.quit);
        }
    }

    #[test]
    fn a_language_file_without_the_menu_is_rejected() {
        let error = TrayMenu::parse(r#"{"popover":{"title":"Totum"}}"#)
            .expect_err("a file without `tray` must not be accepted");
        assert!(error.to_string().contains("tray"));
    }
}
