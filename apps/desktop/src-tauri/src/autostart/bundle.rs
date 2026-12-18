//! Se l'eseguibile sta in un pacchetto `.app`.
//!
//! `SMAppService` registra l'applicazione principale soltanto dal suo
//! pacchetto: fuori — un eseguibile avviato da `cargo` o da `pnpm tauri dev` —
//! la registrazione non si tenta. È una lettura del percorso, non del
//! sistema, così si può decidere prima di chiamare il servizio.

use std::path::Path;

/// Vero se una delle cartelle che contengono l'eseguibile è un pacchetto
/// `.app`: `/Applications/Totum.app/Contents/MacOS/totum-desktop` sta in
/// `Totum.app`, un eseguibile in `target/debug` no.
pub(super) fn in_bundle(executable: &Path) -> bool {
    executable.ancestors().skip(1).any(|ancestor| {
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

    use super::in_bundle;

    #[test]
    fn an_executable_inside_an_app_bundle_is_in_a_bundle() {
        for text in [
            "/Applications/Totum.app/Contents/MacOS/totum-desktop",
            "/Users/a/Downloads/Totum 2.app/Contents/MacOS/totum-desktop",
            "/Volumes/Esterno/App/Totum.app/Contents/Frameworks/x",
        ] {
            assert!(in_bundle(Path::new(text)), "{text}");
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
        }
    }
}
