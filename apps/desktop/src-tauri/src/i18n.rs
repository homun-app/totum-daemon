//! I file di lingua della webview sono l'unica fonte di ogni testo visibile,
//! comprese le voci del menu nativo della barra dei menu e il titolo della
//! finestra Connections: qui vengono letti con `serde_json` allo stesso modo
//! in cui `src/i18n/index.ts` li importa.

use serde::Deserialize;
use tauri::Result;

const ENGLISH: &str = include_str!("../../src/i18n/locales/en.json");

/// I testi che il processo Rust mostra fuori dalla webview.
#[derive(Debug, PartialEq, Eq)]
pub struct Labels {
    /// Voce del menu che apre la finestra Connections.
    pub open: String,
    /// Voce del menu che chiude l'applicazione, senza toccare il daemon.
    pub quit: String,
    /// Titolo della finestra Connections.
    pub connections: String,
}

/// Il tratto di file di lingua che serve al processo Rust; le altre sezioni
/// (quelle del popover e della finestra) restano della webview e qui vengono
/// ignorate.
#[derive(Deserialize)]
struct Messages {
    tray: TrayKeys,
    windows: WindowKeys,
}

#[derive(Deserialize)]
struct TrayKeys {
    open: String,
    quit: String,
}

#[derive(Deserialize)]
struct WindowKeys {
    connections: String,
}

impl Labels {
    /// In DA2 la lingua è sempre l'inglese, come nella webview.
    pub fn english() -> Result<Self> {
        Self::parse(ENGLISH)
    }

    fn parse(document: &str) -> Result<Self> {
        let messages: Messages = serde_json::from_str(document)?;
        Ok(Self {
            open: messages.tray.open,
            quit: messages.tray.quit,
            connections: messages.windows.connections,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Labels;

    const ENGLISH: &str = include_str!("../../src/i18n/locales/en.json");
    const ITALIAN: &str = include_str!("../../src/i18n/locales/it.json");

    #[test]
    fn english_labels_are_those_of_the_specification() {
        let labels = Labels::parse(ENGLISH).expect("en.json must contain the tray menu");
        assert_eq!(labels.open, "Open Totum");
        assert_eq!(labels.quit, "Quit Totum");
        assert_eq!(labels.connections, "Connections");
    }

    #[test]
    fn every_language_has_non_empty_labels() {
        for document in [ENGLISH, ITALIAN] {
            let labels =
                Labels::parse(document).expect("the language file must contain the native texts");
            for text in [&labels.open, &labels.quit, &labels.connections] {
                assert!(!text.trim().is_empty(), "{labels:?}");
            }
            assert_ne!(labels.open, labels.quit);
        }
    }

    #[test]
    fn a_language_file_without_the_native_texts_is_rejected() {
        for (document, missing) in [
            (r#"{"tray":{"open":"Open","quit":"Quit"}}"#, "windows"),
            (r#"{"windows":{"connections":"Connections"}}"#, "tray"),
            (r#"{"popover":{"title":"Totum"}}"#, "tray"),
        ] {
            let error =
                Labels::parse(document).expect_err("a file without the keys must not be accepted");
            assert!(error.to_string().contains(missing), "{error}");
        }
    }
}
