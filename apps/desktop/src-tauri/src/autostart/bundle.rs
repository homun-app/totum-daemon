//! Se l'eseguibile sta in un pacchetto `.app`, e quale.
//!
//! `SMAppService` registra l'applicazione principale e l'agente del daemon
//! soltanto dal loro pacchetto: fuori — un eseguibile avviato da `cargo` o da
//! `pnpm tauri dev` — la registrazione non si tenta. È il caso anche del
//! `UNUserNotificationCenter` (DA7e), che fuori da un pacchetto non ha
//! un'applicazione a cui chiedere. È una lettura del percorso, non del
//! sistema, così si decide prima di chiamare il servizio.

use std::path::Path;

/// Vero se una delle cartelle che contengono l'eseguibile è un pacchetto
/// `.app`: `/Applications/Totum.app/Contents/MacOS/totum-desktop` sta in
/// `Totum.app`, un eseguibile in `target/debug` no.
pub(crate) fn in_bundle(executable: &Path) -> bool {
    is_bundle(executable).is_some()
}

/// Il pacchetto `.app` che contiene l'eseguibile, se c'è: la cartella il cui
/// nome finisce con `.app` e ha un nome prima. Lo nominano l'agente e le
/// prove: fuori da macOS non c'è nulla nel pacchetto da cercare.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn root(executable: &Path) -> Option<&Path> {
    is_bundle(executable)
}

/// La prima cartella che contiene l'eseguibile con un nome di pacchetto.
fn is_bundle(executable: &Path) -> Option<&Path> {
    executable.ancestors().skip(1).find(|ancestor| {
        ancestor.file_name().is_some_and(|name| {
            // `.app` da solo non è un nome di pacchetto.
            name.to_str()
                .and_then(|name| name.strip_suffix(".app"))
                .is_some_and(|stem| !stem.is_empty() && stem != ".")
        })
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{in_bundle, root};

    #[test]
    fn an_executable_inside_an_app_bundle_is_in_a_bundle() {
        for text in [
            "/Applications/Totum.app/Contents/MacOS/totum-desktop",
            "/Users/a/Downloads/Totum 2.app/Contents/MacOS/totum-desktop",
            "/Volumes/Esterno/App/Totum.app/Contents/Frameworks/x",
        ] {
            assert!(in_bundle(Path::new(text)), "{text}");
        }
        // Il pacchetto è la prima cartella con il suffisso, non una qualunque
        // delle sue antenate.
        for (text, expected) in [
            (
                "/Applications/Totum.app/Contents/MacOS/totum-desktop",
                "/Applications/Totum.app",
            ),
            (
                "/Users/a/Applications/Nested.app/Contents/MacOS/totum-desktop",
                "/Users/a/Applications/Nested.app",
            ),
        ] {
            assert_eq!(root(Path::new(text)), Some(Path::new(expected)), "{text}");
        }
    }

    #[test]
    fn an_executable_outside_any_app_bundle_is_not() {
        for text in [
            "/Users/a/target/debug/totum-desktop",
            "/Users/a/dev/apps/desktop/src-tauri/target/debug/totum-desktop",
            "/usr/local/bin/totum-desktop",
            "/Applications/totum-desktop",
            // Un file `.app` accanto all'eseguibile non è un pacchetto che lo
            // contiene, e `.app` da solo non è un nome di pacchetto.
            "/opt/x.app",
            "/opt/.app/Contents/MacOS/totum-desktop",
        ] {
            assert!(!in_bundle(Path::new(text)), "{text}");
            assert_eq!(root(Path::new(text)), None, "{text}");
        }
    }
}
