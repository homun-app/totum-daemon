//! Dove sta l'eseguibile dell'applicazione (DA7d): in un pacchetto installato
//! dove l'aggiornamento può sostituirlo, in un pacchetto da una posizione
//! instabile o fuori da un pacchetto.
//!
//! L'updater di Tauri sostituisce il pacchetto al suo posto, quindi su macOS
//! si aggiorna soltanto `Totum.app` in `/Applications` o in `~/Applications`:
//! dal disco immagine montato in `/Volumes` l'applicazione sparisce allo
//! smontaggio, e alla posizione provvisoria in cui il sistema esegue un'app
//! appena scaricata — App Translocation, una cartella `AppTranslocation` nella
//! cartella temporanea — non sopravvive al prossimo avvio. Fuori da un
//! pacchetto, come con `pnpm tauri dev`, non c'è nulla da sostituire. Su
//! Windows e su Linux il pacchetto si riconosce da ciò che porta con sé: il
//! binario del daemon accanto all'eseguibile, dove lo mettono l'installer e i
//! pacchetti di DA7a.
//!
//! [`classify`] è pura — un percorso, la casa dell'account e se il daemon è
//! accanto all'eseguibile — così si prova su ogni sistema; [`current`] la
//! applica all'eseguibile in esecuzione. La stessa classificazione servirà a
//! DA7e, che dell'eseguibile in pacchetto ha bisogno per registrare l'agente.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::daemon::DAEMON_FILE_NAME;

/// La cartella temporanea in cui il sistema porta un'app appena scaricata
/// prima di eseguirla: una sua componente del percorso la nomina.
const TRANSLOCATION: &str = "AppTranslocation";

/// Il punto di montaggio dei dischi immagine di Finder.
const VOLUMES: &str = "Volumes";

/// Dove le applicazioni si installano: la cartella di sistema e quella
/// dell'account.
const APPLICATIONS: &str = "Applications";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Location {
    /// Nel pacchetto installato, dove l'aggiornamento lo sostituisce.
    Installed,
    /// Fuori da un pacchetto, come in sviluppo.
    Unbundled,
    /// In un pacchetto, ma da una posizione da cui non si aggiorna.
    Unstable(Unstable),
}

/// Una posizione instabile per un pacchetto.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Unstable {
    /// Dal disco immagine montato.
    DiskImage,
    /// Dalla posizione provvisoria di App Translocation.
    Translocated,
    /// In una cartella che non è Applicazioni.
    NotApplications,
}

/// La posizione dell'eseguibile dato: su macOS dal suo percorso e dalla casa
/// dell'account, altrove dal daemon che gli sta accanto o no.
pub fn classify(executable: &Path, home: Option<&Path>, daemon_beside: bool) -> Location {
    if cfg!(target_os = "macos") {
        return classify_bundle(executable, home);
    }
    if daemon_beside {
        Location::Installed
    } else {
        Location::Unbundled
    }
}

/// La posizione dell'eseguibile in esecuzione. Senza il percorso
/// dell'eseguibile non c'è pacchetto.
pub fn current(home: Option<PathBuf>) -> Location {
    let Ok(executable) = std::env::current_exe() else {
        return Location::Unbundled;
    };
    let daemon_beside = executable
        .parent()
        .is_some_and(|directory| directory.join(DAEMON_FILE_NAME).is_file());
    classify(&executable, home.as_deref(), daemon_beside)
}

/// Su macOS: la posizione provvisoria viene prima, perché il sistema vi
/// esegue il pacchetto senza il suffisso `.app`; poi il pacchetto, stabile
/// soltanto in Applicazioni, e instabile altrove — alla radice di un volume
/// montato, com'è un disco immagine, o in un'altra cartella.
fn classify_bundle(executable: &Path, home: Option<&Path>) -> Location {
    let parts = names(executable);
    if parts.contains(&TRANSLOCATION) {
        return Location::Unstable(Unstable::Translocated);
    }
    // Il pacchetto è una cartella che contiene l'eseguibile: un `.app` che è
    // l'eseguibile stesso non lo è.
    let Some(bundle) = parts
        .iter()
        .position(|name| is_bundle(name))
        .filter(|bundle| bundle + 1 < parts.len())
    else {
        return Location::Unbundled;
    };
    let parent = &parts[..bundle];
    // Un disco immagine montato da Finder mostra l'applicazione alla radice
    // del volume, pronta da trascinare.
    if parent.first() == Some(&VOLUMES) && parent.len() == 2 {
        return Location::Unstable(Unstable::DiskImage);
    }
    let own = home.is_some_and(|home| {
        let mut applications = names(home);
        applications.push(APPLICATIONS);
        *parent == applications[..]
    });
    if parent == [APPLICATIONS] || own {
        Location::Installed
    } else {
        Location::Unstable(Unstable::NotApplications)
    }
}

/// I nomi delle cartelle e del file del percorso, dalla radice, senza quella;
/// un nome che non è testo non c'è.
fn names(path: &Path) -> Vec<&str> {
    path.components()
        .filter_map(|component| component.as_os_str().to_str())
        .filter(|name| !name.is_empty() && *name != "/")
        .collect()
}

/// Il nome di un pacchetto: `Totum.app`, non `.app` da solo.
pub(crate) fn is_bundle(name: &str) -> bool {
    name.strip_suffix(".app")
        .is_some_and(|stem| !stem.is_empty() && stem != ".")
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{Location, Unstable, classify, classify_bundle, is_bundle, names};

    const HOME: &str = "/Users/fabio";

    fn macos(executable: &str) -> Location {
        classify_bundle(Path::new(executable), Some(Path::new(HOME)))
    }

    #[test]
    fn on_macos_the_bundle_is_updatable_only_in_applications() {
        for text in [
            "/Applications/Totum.app/Contents/MacOS/totum-desktop",
            "/Users/fabio/Applications/Totum.app/Contents/MacOS/totum-desktop",
        ] {
            assert_eq!(macos(text), Location::Installed, "{text}");
        }
        for text in [
            "/Users/fabio/Desktop/Totum.app/Contents/MacOS/totum-desktop",
            "/Users/fabio/Downloads/Totum.app/Contents/MacOS/totum-desktop",
            "/Applications/Utilities/Totum.app/Contents/MacOS/totum-desktop",
            "/Users/fabia/Applications/Totum.app/Contents/MacOS/totum-desktop",
            "/System/Applications/Totum.app/Contents/MacOS/totum-desktop",
        ] {
            assert_eq!(
                macos(text),
                Location::Unstable(Unstable::NotApplications),
                "{text}"
            );
        }
    }

    #[test]
    fn on_macos_a_disk_image_or_a_translocated_copy_is_unstable() {
        for text in [
            "/Volumes/Totum/Totum.app/Contents/MacOS/totum-desktop",
            "/Volumes/Totum 2/Totum.app/Contents/MacOS/totum-desktop",
        ] {
            assert_eq!(
                macos(text),
                Location::Unstable(Unstable::DiskImage),
                "{text}"
            );
        }
        // Un disco vero, non un'immagine: instabile come ogni altra cartella,
        // ma non è un disco immagine.
        assert_eq!(
            macos("/Volumes/Esterno/Applications/Totum.app/Contents/MacOS/totum-desktop"),
            Location::Unstable(Unstable::NotApplications)
        );
        // App Translocation esegue il pacchetto da una cartella senza il
        // suffisso `.app`: viene riconosciuta prima del pacchetto.
        for text in [
            "/private/var/folders/7h/q8h9v8qd51s5x7m5w5v2j3r00000gn/AppTranslocation/6B8B4A4C-8D8E-4F9A-9B0C-1D2E3F4A5B6C/d/Contents/MacOS/totum-desktop",
            "/var/folders/7h/q8h9v8qd51s5x7m5w5v2j3r00000gn/AppTranslocation/6B8B4A4C-8D8E-4F9A-9B0C-1D2E3F4A5B6C/d/Contents/MacOS/totum-desktop",
            "/private/var/folders/7h/q8h9v8qd51s5x7m5w5v2j3r00000gn/AppTranslocation/6B8B4A4C/Totum.app/Contents/MacOS/totum-desktop",
        ] {
            assert_eq!(
                macos(text),
                Location::Unstable(Unstable::Translocated),
                "{text}"
            );
        }
    }

    #[test]
    fn on_macos_outside_a_bundle_there_is_nothing_to_update() {
        for text in [
            "/Users/fabio/dev/apps/desktop/src-tauri/target/debug/totum-desktop",
            "/usr/local/bin/totum-desktop",
            "/Applications/totum-desktop",
            // Un `.app` che è l'eseguibile stesso non è un pacchetto che lo
            // contiene; `.app` da solo non è un nome di pacchetto.
            "/opt/x.app",
            "/opt/.app/Contents/MacOS/totum-desktop",
            "/private/var/folders/7h/q8h9v8qd51s5x7m5w5v2j3r00000gn/T/totum-desktop",
        ] {
            assert_eq!(macos(text), Location::Unbundled, "{text}");
        }
    }

    #[test]
    fn on_macos_the_home_of_the_account_decides_its_applications() {
        let executable = Path::new("/Users/alice/Applications/Totum.app/Contents/MacOS/x");
        // Senza la casa non c'è `~/Applications`: la posizione è instabile.
        assert_eq!(
            classify_bundle(executable, None),
            Location::Unstable(Unstable::NotApplications)
        );
        assert_eq!(
            classify_bundle(executable, Some(Path::new("/Users/alice"))),
            Location::Installed
        );
        // La casa di un altro account non conta.
        assert_eq!(
            classify_bundle(executable, Some(Path::new("/Users/bob"))),
            Location::Unstable(Unstable::NotApplications)
        );
    }

    #[test]
    fn elsewhere_the_package_is_known_from_the_daemon_beside() {
        let executable = Path::new("/usr/bin/totum-desktop");
        if cfg!(target_os = "macos") {
            // Su macOS la casa e il percorso decidono, e il daemon accanto no.
            assert_eq!(
                classify(executable, Some(Path::new(HOME)), true),
                Location::Unbundled
            );
        } else {
            assert_eq!(
                classify(executable, Some(Path::new(HOME)), true),
                Location::Installed
            );
            assert_eq!(
                classify(executable, Some(Path::new(HOME)), false),
                Location::Unbundled
            );
            // Le forme degli altri pacchetti, lette come testo: non c'è nulla
            // in `classify` che le tratti diversamente.
            assert_eq!(
                classify(
                    Path::new("/tmp/.mount_Ab12Cd/usr/bin/totum-desktop"),
                    None,
                    true
                ),
                Location::Installed
            );
            assert_eq!(
                classify(
                    Path::new(r"C:\Users\a\AppData\Local\Totum\totum-desktop.exe"),
                    None,
                    true
                ),
                Location::Installed
            );
        }
    }

    #[test]
    fn the_names_skip_the_root_and_empty_components() {
        assert_eq!(
            names(Path::new(
                "/Applications/Totum.app/Contents/MacOS/totum-desktop"
            )),
            [
                "Applications",
                "Totum.app",
                "Contents",
                "MacOS",
                "totum-desktop"
            ]
        );
        assert_eq!(
            names(Path::new("/Users/fabio/Applications")),
            ["Users", "fabio", "Applications"]
        );
        assert!(names(Path::new("/")).is_empty());
        assert_eq!(names(Path::new("")), Vec::<&str>::new());
    }

    #[test]
    fn a_bundle_name_has_a_stem_before_the_suffix() {
        for name in ["Totum.app", "Totum 2.app", ".hidden.app", "a.b.app"] {
            assert!(is_bundle(name), "{name}");
        }
        for name in [".app", "..app", "app", "Totum.App", "Totum.app.backup", ""] {
            assert!(!is_bundle(name), "{name:?}");
        }
    }

    #[test]
    fn the_running_executable_is_classified_without_touching_anything() {
        // La lettura è dell'eseguibile corrente: su macOS non sta in un
        // pacchetto — anche quando i prodotti di cargo stanno su un volume
        // montato; altrove dipende da cosa c'è accanto al binario della prova,
        // e in ogni caso è una delle tre posizioni.
        let location = super::current(Some(PathBuf::from(HOME)));
        if cfg!(target_os = "macos") {
            assert_eq!(location, Location::Unbundled);
        }
        assert!(matches!(
            location,
            Location::Installed | Location::Unbundled | Location::Unstable(_)
        ));
    }
}
