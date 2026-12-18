//! I file di lingua della webview sono l'unica fonte di ogni testo visibile,
//! comprese le voci del menu nativo della barra dei menu, i titoli delle
//! finestre Connections e di pairing e le notifiche di sistema: qui vengono
//! letti con `serde_json` allo stesso modo in cui `src/i18n/index.ts` li
//! importa.
//!
//! Da DA4 la lingua è quella delle preferenze dell'applicazione: [`labels`]
//! legge i testi nella lingua davvero in uso, così il menu, i titoli e le
//! notifiche cambiano insieme alla webview.
//!
//! Le notifiche sono composte nel processo Rust: [`interpolate`] sostituisce i
//! segnaposto `{{nome}}` di i18next e [`plural`] sceglie la forma `_one` o
//! `_other` come fa la webview.

use std::sync::Arc;

use serde::Deserialize;
use tauri::{AppHandle, Manager, Result, Runtime};

use crate::settings;

const ENGLISH: &str = include_str!("../../src/i18n/locales/en.json");
const ITALIAN: &str = include_str!("../../src/i18n/locales/it.json");

/// I testi che il processo Rust mostra fuori dalla webview.
#[derive(Debug, PartialEq, Eq)]
pub struct Labels {
    /// Le voci del menu che il clic destro apre sull'icona.
    pub menu: MenuLabels,
    /// I titoli delle finestre con decorazioni.
    pub windows: WindowLabels,
    /// I testi delle notifiche di sistema.
    pub notifications: Notices,
}

#[derive(Debug, PartialEq, Eq)]
pub struct MenuLabels {
    /// Voce che apre la finestra Connections.
    pub open: String,
    /// Voce che apre la finestra sulla pagina delle impostazioni.
    pub settings: String,
    /// Voce che chiude l'applicazione, senza toccare il daemon.
    pub quit: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct WindowLabels {
    /// Titolo della finestra Connections.
    pub connections: String,
    /// Titolo della stessa finestra sulla pagina degli agenti (DA4b).
    pub agents: String,
    /// Titolo della stessa finestra sulla pagina delle impostazioni.
    pub settings: String,
    /// Titolo della finestra di pairing.
    pub pairing: String,
    /// Titolo della finestra di benvenuto (DA5).
    pub welcome: String,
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
    settings: String,
    quit: String,
}

#[derive(Deserialize)]
struct WindowKeys {
    connections: String,
    agents: String,
    settings: String,
    pairing: String,
    welcome: String,
}

/// Il documento di una delle lingue incluse; qualunque altra è l'inglese, che è
/// anche la lingua di ripiego.
fn document(language: &str) -> &'static str {
    match language {
        "it" => ITALIAN,
        _ => ENGLISH,
    }
}

impl Labels {
    /// I testi nella lingua data, una di quelle incluse.
    pub fn for_language(language: &str) -> Result<Self> {
        Self::parse(document(language)).map_err(Into::into)
    }

    pub(crate) fn parse(document: &str) -> std::result::Result<Self, serde_json::Error> {
        let messages: Messages = serde_json::from_str(document)?;
        Ok(Self {
            menu: MenuLabels {
                open: messages.tray.open,
                settings: messages.tray.settings,
                quit: messages.tray.quit,
            },
            windows: WindowLabels {
                connections: messages.windows.connections,
                agents: messages.windows.agents,
                settings: messages.windows.settings,
                pairing: messages.windows.pairing,
                welcome: messages.windows.welcome,
            },
            notifications: messages.notifications,
        })
    }
}

/// I testi nella lingua che l'applicazione usa davvero: quella delle preferenze,
/// se il processo le ha già caricate, altrimenti l'inglese.
pub fn labels<R: Runtime>(app: &AppHandle<R>) -> Result<Labels> {
    let language = app
        .try_state::<Arc<settings::Store>>()
        .map_or(settings::DEFAULT_LANGUAGE.to_owned(), |store| {
            store.view().effective_language
        });
    Labels::for_language(&language)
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
    use super::{ITALIAN, Labels, document, interpolate, plural};

    const ENGLISH: &str = include_str!("../../src/i18n/locales/en.json");

    #[test]
    fn english_labels_are_those_of_the_specification() {
        let labels = Labels::parse(ENGLISH).expect("en.json must contain the tray menu");
        assert_eq!(labels.menu.open, "Open Totum");
        assert_eq!(labels.menu.settings, "Settings…");
        assert_eq!(labels.menu.quit, "Quit Totum");
        assert_eq!(labels.windows.connections, "Connections");
        assert_eq!(labels.windows.agents, "Agents");
        assert_eq!(labels.windows.settings, "Settings");
        assert_eq!(labels.windows.pairing, "Pair a phone");
        assert_eq!(labels.windows.welcome, "Welcome to Totum");
    }

    #[test]
    fn every_language_has_non_empty_labels() {
        for document in [ENGLISH, ITALIAN] {
            let labels =
                Labels::parse(document).expect("the language file must contain the native texts");
            for text in [
                &labels.menu.open,
                &labels.menu.settings,
                &labels.menu.quit,
                &labels.windows.connections,
                &labels.windows.agents,
                &labels.windows.settings,
                &labels.windows.pairing,
                &labels.windows.welcome,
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
            // Ogni voce del menu e ogni titolo si distinguono.
            assert_ne!(labels.menu.open, labels.menu.quit);
            assert_ne!(labels.menu.open, labels.menu.settings);
            assert_ne!(labels.menu.settings, labels.menu.quit);
            assert_ne!(labels.windows.connections, labels.windows.pairing);
            assert_ne!(labels.windows.connections, labels.windows.agents);
            assert_ne!(labels.windows.connections, labels.windows.settings);
            assert_ne!(labels.windows.agents, labels.windows.settings);
            assert_ne!(labels.windows.agents, labels.windows.pairing);
            assert_ne!(labels.windows.settings, labels.windows.pairing);
            assert_ne!(labels.windows.welcome, labels.windows.pairing);
            assert_ne!(labels.windows.welcome, labels.windows.connections);
        }
    }

    #[test]
    fn the_labels_follow_the_language_in_use() {
        assert_eq!(document("en"), ENGLISH);
        assert_eq!(document("it"), ITALIAN);
        // Una lingua che non c'è ricade sull'inglese, come fa la webview.
        assert_eq!(document("fr"), ENGLISH);
        assert_eq!(document(""), ENGLISH);
        let italian = Labels::for_language("it").expect("it.json ha i testi nativi");
        assert_eq!(italian.menu.open, "Apri Totum");
        assert_eq!(italian.menu.settings, "Impostazioni…");
        assert_eq!(italian.windows.agents, "Agenti");
        assert_eq!(italian.windows.settings, "Impostazioni");
        assert_eq!(italian.windows.welcome, "Benvenuto in Totum");
        // Il nome delle lingue è lo stesso del file di lingua dell'interfaccia.
        assert_eq!(
            Labels::for_language("xx").expect("ripiego").menu.open,
            "Open Totum"
        );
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
        // Le tre notifiche, con i soli campi che il processo Rust legge, e i
        // titoli delle finestre con quello degli agenti.
        const NOTICES: &str = r#""notifications":{"daemonStopped":{"title":"t","body":"b"},"agentWontStart":{"title":"t","body_one":"x","body_other":"y"},"phoneWaiting":{"title":"t","body":"b"}}"#;
        const TRAY: &str = r#""tray":{"open":"Open","settings":"Settings","quit":"Quit"},"windows":{"connections":"Connections","agents":"Agents","settings":"Settings","pairing":"Pair","welcome":"Welcome"}"#;
        let cases: [(&str, &str); 12] = [
            // Manca tutta la sezione delle notifiche.
            (
                r#"{"tray":{"open":"Open","settings":"Settings","quit":"Quit"},"windows":{"connections":"Connections","agents":"Agents","settings":"Settings","pairing":"Pair","welcome":"Welcome"}}"#,
                "notifications",
            ),
            // Manca il titolo di una finestra.
            (
                r#"{"tray":{"open":"Open","settings":"Settings","quit":"Quit"},"windows":{"connections":"Connections","agents":"Agents","pairing":"Pair","welcome":"Welcome"},NOTICES}"#,
                "settings",
            ),
            // Manca il titolo della pagina degli agenti.
            (
                r#"{"tray":{"open":"Open","settings":"Settings","quit":"Quit"},"windows":{"connections":"Connections","settings":"Settings","pairing":"Pair","welcome":"Welcome"},NOTICES}"#,
                "agents",
            ),
            // Manca una voce del menu.
            (
                r#"{"tray":{"open":"Open","quit":"Quit"},"windows":{"connections":"Connections","agents":"Agents","settings":"Settings","pairing":"Pair","welcome":"Welcome"},NOTICES}"#,
                "settings",
            ),
            // Manca il menu.
            (
                r#"{"windows":{"connections":"Connections","agents":"Agents","settings":"Settings","pairing":"Pair","welcome":"Welcome"},NOTICES}"#,
                "tray",
            ),
            // Manca una notifica.
            (
                r#"{"tray":{"open":"Open","settings":"Settings","quit":"Quit"},"windows":{"connections":"Connections","agents":"Agents","settings":"Settings","pairing":"Pair","welcome":"Welcome"},"notifications":{"daemonStopped":{"title":"t","body":"b"},"phoneWaiting":{"title":"t","body":"b"}}}"#,
                "agentWontStart",
            ),
            // Manca la forma plurale di una notifica.
            (
                r#"{"tray":{"open":"Open","settings":"Settings","quit":"Quit"},"windows":{"connections":"Connections","agents":"Agents","settings":"Settings","pairing":"Pair","welcome":"Welcome"},"notifications":{"agentWontStart":{"title":"t","body_other":"y"}}}"#,
                "body_one",
            ),
            // Manca una notifica intera.
            (
                r#"{"tray":{"open":"Open","settings":"Settings","quit":"Quit"},"windows":{"connections":"Connections","agents":"Agents","settings":"Settings","pairing":"Pair","welcome":"Welcome"},"notifications":{"agentWontStart":{"title":"t","body_one":"x","body_other":"y"},"phoneWaiting":{"title":"t","body":"b"}}}"#,
                "daemonStopped",
            ),
            (r#"{"popover":{"title":"Totum"}}"#, "tray"),
            // Il menu senza la voce delle impostazioni.
            (r#"{"tray":{"open":"Open","quit":"Quit"}}"#, "settings"),
            // La finestra senza i titoli.
            (
                r#"{"tray":{"open":"Open","settings":"Settings","quit":"Quit"}}"#,
                "windows",
            ),
            // Manca il titolo del benvenuto (DA5).
            (
                r#"{"tray":{"open":"Open","settings":"Settings","quit":"Quit"},"windows":{"connections":"Connections","agents":"Agents","settings":"Settings","pairing":"Pair"},NOTICES}"#,
                "welcome",
            ),
        ];
        for (document, missing) in cases {
            let document = document.replace("NOTICES", NOTICES).replace("TRAY", TRAY);
            let error =
                Labels::parse(&document).expect_err("a file without the keys must not be accepted");
            assert!(error.to_string().contains(missing), "{error}");
        }
        // Con tutto al suo posto, anche scritto con le costanti, si accetta.
        Labels::parse(&format!("{{{TRAY},{NOTICES}}}")).expect("il documento completo è accettato");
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
        assert_eq!(
            Labels::for_language("en").expect("inglese").windows.pairing,
            "Pair a phone"
        );
    }
}
