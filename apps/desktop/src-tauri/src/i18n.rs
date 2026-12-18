//! I file di lingua della webview sono l'unica fonte di ogni testo visibile,
//! comprese le voci del menu nativo della barra dei menu, i titoli delle finestre
//! Connections e di pairing e le notifiche di sistema: qui vengono letti con
//! `serde_json` allo stesso modo in cui `src/i18n/index.ts` li importa.
//!
//! Le notifiche sono composte nel processo Rust: [`interpolate`] sostituisce i
//! segnaposto `{{nome}}` di i18next e [`plural`] sceglie la forma `_one` o
//! `_other` come fa la webview.

use serde::Deserialize;
use tauri::Result;

const ENGLISH: &str = include_str!("../../src/i18n/locales/en.json");
#[cfg(test)]
pub(crate) const ITALIAN: &str = include_str!("../../src/i18n/locales/it.json");

/// I testi che il processo Rust mostra fuori dalla webview.
#[derive(Debug, PartialEq, Eq)]
pub struct Labels {
    /// Voce del menu che apre la finestra Connections.
    pub open: String,
    /// Voce del menu che chiude l'applicazione, senza toccare il daemon.
    pub quit: String,
    /// Titolo della finestra Connections.
    pub connections: String,
    /// Titolo della finestra di pairing.
    pub pairing: String,
    /// I testi delle notifiche di sistema.
    pub notifications: Notices,
}

/// Un testo in due parti: il titolo e il corpo.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Text {
    pub title: String,
    pub body: String,
}

/// Un titolo e un corpo che cambia col conteggio, nelle forme plurali di
/// i18next.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Plural {
    pub title: String,
    pub body_one: String,
    pub body_other: String,
}

/// Le notifiche di DA3.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Notices {
    pub daemon_stopped: Text,
    pub agent_wont_start: Plural,
    pub phone_waiting: Text,
}

/// Il tratto di file di lingua che serve al processo Rust; le altre sezioni
/// (quelle del popover e delle finestre) restano della webview e qui vengono
/// ignorate.
#[derive(Deserialize)]
struct Messages {
    tray: TrayKeys,
    windows: WindowKeys,
    notifications: Notices,
}

#[derive(Deserialize)]
struct TrayKeys {
    open: String,
    quit: String,
}

#[derive(Deserialize)]
struct WindowKeys {
    connections: String,
    pairing: String,
}

impl Labels {
    /// In DA3 la lingua è sempre l'inglese, come nella webview.
    pub fn english() -> Result<Self> {
        Self::parse(ENGLISH).map_err(Into::into)
    }

    pub(crate) fn parse(document: &str) -> std::result::Result<Self, serde_json::Error> {
        let messages: Messages = serde_json::from_str(document)?;
        Ok(Self {
            open: messages.tray.open,
            quit: messages.tray.quit,
            connections: messages.windows.connections,
            pairing: messages.windows.pairing,
            notifications: messages.notifications,
        })
    }
}

/// Sostituisce i segnaposto `{{nome}}` di i18next con i valori dati, in un
/// solo passaggio: un valore che contenga un segnaposto non viene reinterpretato.
pub(crate) fn interpolate(template: &str, values: &[(&str, &str)]) -> String {
    let mut text = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        text.push_str(&rest[..start]);
        let after = &rest[start + "{{".len()..];
        let found = after.find("}}").and_then(|end| {
            values
                .iter()
                .find(|(name, _)| after[..end] == **name)
                .map(|(_, value)| (end, *value))
        });
        match found {
            Some((end, value)) => {
                text.push_str(value);
                rest = &after[end + "}}".len()..];
            }
            None => {
                text.push_str("{{");
                rest = after;
            }
        }
    }
    text.push_str(rest);
    text
}

/// La forma plurale di i18next: `_one` per un conteggio di uno, `_other` per
/// ogni altro conto, come nell'inglese di questi file.
pub(crate) fn plural<'a>(count: u64, one: &'a str, other: &'a str) -> &'a str {
    if count == 1 { one } else { other }
}

#[cfg(test)]
mod tests {
    use super::{ITALIAN, Labels, interpolate, plural};

    const ENGLISH: &str = include_str!("../../src/i18n/locales/en.json");

    #[test]
    fn english_labels_are_those_of_the_specification() {
        let labels = Labels::parse(ENGLISH).expect("en.json must contain the tray menu");
        assert_eq!(labels.open, "Open Totum");
        assert_eq!(labels.quit, "Quit Totum");
        assert_eq!(labels.connections, "Connections");
        assert_eq!(labels.pairing, "Pair a phone");
    }

    #[test]
    fn every_language_has_non_empty_labels() {
        for document in [ENGLISH, ITALIAN] {
            let labels =
                Labels::parse(document).expect("the language file must contain the native texts");
            for text in [
                &labels.open,
                &labels.quit,
                &labels.connections,
                &labels.pairing,
                &labels.notifications.daemon_stopped.title,
                &labels.notifications.daemon_stopped.body,
                &labels.notifications.agent_wont_start.title,
                &labels.notifications.agent_wont_start.body_one,
                &labels.notifications.agent_wont_start.body_other,
                &labels.notifications.phone_waiting.title,
                &labels.notifications.phone_waiting.body,
            ] {
                assert!(!text.trim().is_empty(), "{labels:?}");
            }
            assert_ne!(labels.open, labels.quit);
            assert_ne!(labels.connections, labels.pairing);
        }
    }

    #[test]
    fn the_notifications_carry_the_placeholders_of_their_notice() {
        for document in [ENGLISH, ITALIAN] {
            let labels = Labels::parse(document).expect("file di lingua");
            let notices = &labels.notifications;
            assert!(notices.agent_wont_start.title.contains("{{agent}}"));
            for body in [
                &notices.agent_wont_start.body_one,
                &notices.agent_wont_start.body_other,
            ] {
                assert!(body.contains("{{count}}"));
            }
            assert!(notices.phone_waiting.body.contains("{{name}}"));
            assert!(notices.phone_waiting.body.contains("{{code}}"));
            // Le notifiche senza dati non hanno segnaposto.
            for text in [
                &notices.daemon_stopped.title,
                &notices.daemon_stopped.body,
                &notices.phone_waiting.title,
            ] {
                assert!(!text.contains("{{"), "{text}");
            }
        }
    }

    #[test]
    fn a_language_file_without_the_native_texts_is_rejected() {
        // Le tre notifiche, con i soli campi che il processo Rust legge.
        const NOTICES: &str = r#""notifications":{"daemonStopped":{"title":"t","body":"b"},"agentWontStart":{"title":"t","body_one":"x","body_other":"y"},"phoneWaiting":{"title":"t","body":"b"}}"#;
        let cases: [(&str, &str); 7] = [
            // Manca tutta la sezione delle notifiche.
            (
                r#"{"tray":{"open":"Open","quit":"Quit"},"windows":{"connections":"Connections","pairing":"Pair"}}"#,
                "notifications",
            ),
            // Manca il titolo di una finestra.
            (
                r#"{"tray":{"open":"Open","quit":"Quit"},"windows":{"connections":"Connections"},NOTICES}"#,
                "pairing",
            ),
            // Manca il menu.
            (
                r#"{"windows":{"connections":"Connections","pairing":"Pair"},NOTICES}"#,
                "tray",
            ),
            // Manca una notifica.
            (
                r#"{"tray":{"open":"Open","quit":"Quit"},"windows":{"connections":"Connections","pairing":"Pair"},"notifications":{"daemonStopped":{"title":"t","body":"b"},"phoneWaiting":{"title":"t","body":"b"}}}"#,
                "agentWontStart",
            ),
            // Manca la forma plurale di una notifica.
            (
                r#"{"tray":{"open":"Open","quit":"Quit"},"windows":{"connections":"Connections","pairing":"Pair"},"notifications":{"agentWontStart":{"title":"t","body_other":"y"}}}"#,
                "body_one",
            ),
            // Manca una notifica intera.
            (
                r#"{"tray":{"open":"Open","quit":"Quit"},"windows":{"connections":"Connections","pairing":"Pair"},"notifications":{"agentWontStart":{"title":"t","body_one":"x","body_other":"y"},"phoneWaiting":{"title":"t","body":"b"}}}"#,
                "daemonStopped",
            ),
            (r#"{"popover":{"title":"Totum"}}"#, "tray"),
        ];
        for (document, missing) in cases {
            let document = document.replace("NOTICES", NOTICES);
            let error =
                Labels::parse(&document).expect_err("a file without the keys must not be accepted");
            assert!(error.to_string().contains(missing), "{error}");
        }
    }

    #[test]
    fn interpolation_and_plurals_follow_i18next() {
        assert_eq!(
            interpolate(
                "“{{name}}” is waiting. Code {{code}}.",
                &[("name", "Pixel 8"), ("code", "4812 0937")]
            ),
            "“Pixel 8” is waiting. Code 4812 0937."
        );
        // Un segnaposto senza valore resta com'è, e un valore non viene
        // reinterpretato come segnaposto.
        assert_eq!(
            interpolate("{{name}} e {{code}}", &[("name", "{{code}}")]),
            "{{code}} e {{code}}"
        );
        assert_eq!(interpolate("{{count}}", &[("count", "3")]), "3");
        assert_eq!(plural(0, "one", "other"), "other");
        assert_eq!(plural(1, "one", "other"), "one");
        assert_eq!(plural(3, "one", "other"), "other");
        assert_eq!(Labels::english().expect("inglese").pairing, "Pair a phone");
    }
}
