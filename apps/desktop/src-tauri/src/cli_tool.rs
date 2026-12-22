//! «Install command line tool» (AD-071): il collegamento a `totum` nella
//! cartella dell'account, per chi ha l'applicazione in pacchetto su macOS —
//! dove il comando viaggia in `Totum.app/Contents/MacOS/` e non sta nel
//! `PATH` di nessuna shell — e su Linux dall'AppImage; con il `.deb` è già in
//! `/usr/bin`.
//!
//! Il collegamento è `~/.local/bin/totum` verso il `totum` del pacchetto,
//! accanto all'eseguibile dell'applicazione (DA2): senza privilegi
//! d'amministratore, con un aggancio che sopravvive all'aggiornamento del
//! pacchetto — il percorso resta, l'applicazione sostituisce il file — e che
//! smette di funzionare, senza fare danni, se l'applicazione viene cancellata.
//! Un file o una cartella che non è il collegamento di Totum non si tocca
//! mai: è un rifiuto, e il percorso lo dice. Su Windows non c'è una cartella
//! dell'account nel `PATH` per comune accordo: l'applicazione dice dov'è
//! `totum.exe` e come aggiungere la cartella al `PATH`, e non scrive nel
//! registro.
//!
//! Le decisioni — che cosa fare con lo stato trovato — sono pure e provate su
//! ogni sistema; il collegamento vero è provato su una `HOME` temporanea,
//! mai quella dell'account che esegue le prove.

use std::path::{Path, PathBuf};

use serde::Serialize;

/// Lo stato del collegamento verso la webview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliToolView {
    /// L'installazione si può fare su questo sistema e da questa esecuzione.
    pub available: bool,
    /// Il collegamento c'è già e punta al `totum` di questa applicazione.
    pub installed: bool,
    /// Il collegamento, quando si può fare: `~/.local/bin/totum`.
    pub link: Option<String>,
    /// Il `totum` del pacchetto, com'è il suo percorso su questo computer.
    pub binary: Option<String>,
    /// Perché non si può: `unsupported` (Windows), `noBundle` (fuori da un
    /// pacchetto, come in sviluppo), `occupied` (c'è altro al posto del
    /// collegamento) oppure `internal`.
    pub reason: Option<Reason>,
}

/// Perché «Install command line tool» non si può.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Reason {
    /// Il sistema non ha una cartella dell'account nel `PATH`.
    Unsupported,
    /// L'eseguibile non sta in un pacchetto con `totum` accanto.
    NoBundle,
    /// Al posto del collegamento c'è qualche cosa d'altro, che non si tocca.
    Occupied,
    /// Lo stato non si è potuto leggere, o il collegamento non si è potuto
    /// creare.
    Internal,
}

/// Dove sta il collegamento: `~/.local/bin/totum`. Su Windows non c'è.
pub fn link_path(home: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let _ = home;
        PathBuf::new()
    }
    #[cfg(not(windows))]
    {
        home.join(".local").join("bin").join("totum")
    }
}

/// Il `totum` del pacchetto: accanto all'eseguibile dell'applicazione, dove
/// lo mette DA7a. `None` se non c'è.
///
/// Dentro un'AppImage l'eseguibile vive in un montaggio temporaneo che sparisce
/// alla chiusura: un collegamento persistente lì punterebbe a una cartella
/// temporanea che altri possono ricreare, quindi l'azione non è offerta.
pub fn bundled_binary(executable_directory: Option<&Path>) -> Option<PathBuf> {
    let directory = executable_directory?;
    let temporary = directory.components().any(|component| {
        component
            .as_os_str()
            .to_str()
            .is_some_and(|name| name.starts_with(".mount_"))
    });
    if temporary || crate::uninstall::app_image() {
        return None;
    }
    #[cfg(windows)]
    let binary = directory.join("totum.exe");
    #[cfg(not(windows))]
    let binary = directory.join("totum");
    binary.is_file().then_some(binary)
}

/// Lo stato del collegamento letto ora.
pub fn status(home: &Path, executable_directory: Option<&Path>) -> CliToolView {
    view(state(home, executable_directory))
}

/// Crea il collegamento, se manca; se c'è già è fatto; se c'è altro al suo
/// posto non si tocca nulla ed è un rifiuto.
pub fn install(home: &Path, executable_directory: Option<&Path>) -> Result<CliToolView, Reason> {
    match state(home, executable_directory) {
        State::Unsupported(binary) => Ok(view(State::Unsupported(binary))),
        State::NoBundle => Ok(view(State::NoBundle)),
        State::Ready {
            ref target,
            ref link,
            found,
        } => {
            match found {
                // Già fatto: non si rifà.
                Found::Linked => {}
                // C'è altro: non si tocca.
                Found::Occupied => return Err(Reason::Occupied),
                Found::Absent | Found::Dangling => {
                    if let Some(parent) = link.parent()
                        && let Err(error) = std::fs::create_dir_all(parent)
                    {
                        eprintln!("totum-desktop: cli: {}: {error}", parent.display());
                        return Err(Reason::Internal);
                    }
                    // Un collegamento che punta altrove — a un'applicazione
                    // cancellata — si sostituisce: non è di nessuno.
                    if found == Found::Dangling
                        && let Err(error) = std::fs::remove_file(link)
                    {
                        eprintln!("totum-desktop: cli: {}: {error}", link.display());
                        return Err(Reason::Internal);
                    }
                    if let Err(error) = make_link(target, link) {
                        eprintln!("totum-desktop: cli: {}: {error}", link.display());
                        return Err(Reason::Internal);
                    }
                }
            }
            Ok(status(home, executable_directory))
        }
    }
}

enum State {
    // Lo stato di Windows: altrove non si costruisce mai.
    #[cfg_attr(not(windows), allow(dead_code))]
    Unsupported(Option<PathBuf>),
    #[cfg_attr(windows, allow(dead_code))]
    NoBundle,
    #[cfg_attr(windows, allow(dead_code))]
    Ready {
        target: PathBuf,
        link: PathBuf,
        found: Found,
    },
}

/// Che cosa c'è al posto del collegamento.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(windows, allow(dead_code))]
enum Found {
    Absent,
    /// Il collegamento c'è e punta al `totum` di questa applicazione.
    Linked,
    /// Un collegamento che punta altrove, a un file che non c'è più.
    Dangling,
    /// Un file o una cartella che non è il collegamento di Totum.
    Occupied,
}

fn state(home: &Path, executable_directory: Option<&Path>) -> State {
    #[cfg(windows)]
    {
        let _ = home;
        State::Unsupported(bundled_binary(executable_directory))
    }
    #[cfg(not(windows))]
    {
        let Some(target) = bundled_binary(executable_directory) else {
            return State::NoBundle;
        };
        let link = link_path(home);
        let found = classify(&link, &target);
        State::Ready {
            target,
            link,
            found,
        }
    }
}

/// La decisione, dallo stato del percorso del collegamento e dal `totum` del
/// pacchetto.
#[cfg_attr(windows, allow(dead_code))]
fn classify(link: &Path, target: &Path) -> Found {
    let Ok(metadata) = std::fs::symlink_metadata(link) else {
        return Found::Absent;
    };
    if metadata.file_type().is_symlink() {
        return match std::fs::read_link(link) {
            Ok(destination) if destination == target => Found::Linked,
            Ok(_) => {
                // Puntava a qualche cosa che non c'è più, oppure a un file che
                // non è il nostro: in entrambi i casi il collegamento non è
                // di questa applicazione. Quello che punta a un file vivo
                // non si tocca; quello che non porta a nulla si sostituisce.
                if link.exists() {
                    Found::Occupied
                } else {
                    Found::Dangling
                }
            }
            Err(_) => Found::Occupied,
        };
    }
    Found::Occupied
}

/// Il collegamento simbolico: Unix. Su Windows non si arriva mai qui —
/// lo stato è `Unsupported` — e la funzione lo dice.
#[cfg(unix)]
fn make_link(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(not(unix))]
fn make_link(_target: &Path, _link: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "no symbolic link on this system",
    ))
}

fn view(state: State) -> CliToolView {
    match state {
        State::Unsupported(binary) => CliToolView {
            available: false,
            installed: false,
            link: None,
            binary: binary.map(|path| path.display().to_string()),
            reason: Some(Reason::Unsupported),
        },
        State::NoBundle => CliToolView {
            available: false,
            installed: false,
            link: None,
            binary: None,
            reason: Some(Reason::NoBundle),
        },
        State::Ready {
            target,
            link,
            found,
        } => CliToolView {
            available: found != Found::Occupied,
            installed: found == Found::Linked,
            link: Some(link.display().to_string()),
            binary: Some(target.display().to_string()),
            reason: (found == Found::Occupied).then_some(Reason::Occupied),
        },
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::{CliToolView, Reason, bundled_binary, install, link_path, status};

    static NEXT: AtomicU32 = AtomicU32::new(0);

    /// Una `HOME` temporanea con un «pacchetto» finto: la cartella
    /// dell'eseguibile con accanto un `totum` di prova, tolta alla fine.
    struct Bundle {
        home: PathBuf,
        app: PathBuf,
    }

    impl Bundle {
        fn new() -> Self {
            let base = std::env::temp_dir().join(format!(
                "totum-desktop-cli-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&base);
            let home = base.join("home");
            let app = base.join("Totum.app/Contents/MacOS");
            std::fs::create_dir_all(&app).expect("cartella di prova");
            std::fs::write(app.join("totum"), b"#!/bin/sh\necho totum\n").expect("totum finto");
            std::fs::write(app.join("totum-desktop"), b"app").expect("app finta");
            Self { home, app }
        }

        fn bundle(&self) -> &Path {
            &self.app
        }
    }

    impl Drop for Bundle {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.home.parent().expect("base"));
        }
    }

    fn text(path: &Option<String>) -> String {
        path.clone().unwrap_or_default()
    }

    #[test]
    fn the_link_lives_in_the_local_bin_of_the_account() {
        assert_eq!(
            link_path(Path::new("/Users/a")),
            PathBuf::from("/Users/a/.local/bin/totum")
        );
        // Il `totum` del pacchetto sta accanto all'eseguibile dell'app.
        let bundle = Bundle::new();
        assert_eq!(
            bundled_binary(Some(bundle.bundle())).as_deref(),
            Some(bundle.app.join("totum").as_path())
        );
        assert_eq!(super::bundled_binary(None), None);
    }

    #[test]
    fn without_the_beside_binary_there_is_nothing_to_link() {
        let bundle = Bundle::new();
        let nowhere = bundle.home.join("da nessuna parte");
        let view = status(&bundle.home, Some(&nowhere));
        assert_eq!(
            view,
            CliToolView {
                available: false,
                installed: false,
                link: None,
                binary: None,
                reason: Some(Reason::NoBundle),
            }
        );
    }

    #[test]
    fn installing_creates_the_link_and_installing_again_changes_nothing() {
        let bundle = Bundle::new();
        // Prima: si può fare, e non è fatto.
        let before = status(&bundle.home, Some(bundle.bundle()));
        assert!(before.available && !before.installed, "{before:?}");
        assert_eq!(before.reason, None);
        assert_eq!(
            text(&before.binary),
            bundle.app.join("totum").display().to_string()
        );
        assert!(!link_path(&bundle.home).exists());

        let installed = install(&bundle.home, Some(bundle.bundle())).expect("installato");
        assert!(installed.available && installed.installed, "{installed:?}");
        let link = link_path(&bundle.home);
        assert_eq!(
            std::fs::read_link(&link).expect("collegamento"),
            bundle.app.join("totum")
        );
        // Lo stato letto di nuovo lo dice.
        assert_eq!(status(&bundle.home, Some(bundle.bundle())), installed);

        // Ripeterlo non rifà nulla: il collegamento è lo stesso.
        let again = install(&bundle.home, Some(bundle.bundle())).expect("installato");
        assert_eq!(again, installed);
        assert_eq!(
            std::fs::read_link(&link).expect("collegamento"),
            bundle.app.join("totum")
        );
    }

    #[test]
    fn something_else_at_the_link_is_never_touched() {
        let bundle = Bundle::new();
        let link = link_path(&bundle.home);
        std::fs::create_dir_all(link.parent().expect("cartella")).expect("cartella");
        // Un file dell'utente: resta com'è, ed è un rifiuto.
        std::fs::write(&link, b"script dell'utente").expect("file estraneo");
        let refused = install(&bundle.home, Some(bundle.bundle()));
        assert_eq!(refused, Err(Reason::Occupied));
        assert_eq!(
            std::fs::read_to_string(&link).expect("intatto"),
            "script dell'utente"
        );
        let view = status(&bundle.home, Some(bundle.bundle()));
        assert!(!view.available && !view.installed, "{view:?}");
        assert_eq!(view.reason, Some(Reason::Occupied));
        // Una cartella al suo posto: come un file.
        std::fs::remove_file(&link).expect("via il file");
        std::fs::create_dir(&link).expect("cartella estranea");
        assert_eq!(
            install(&bundle.home, Some(bundle.bundle())),
            Err(Reason::Occupied)
        );
        assert!(link.is_dir());
        // Un collegamento a un altro file vivo: è di qualcun altro.
        std::fs::remove_dir(&link).expect("via la cartella");
        let other = bundle.home.join("altro");
        std::fs::write(&other, b"altro").expect("altro file");
        std::os::unix::fs::symlink(&other, &link).expect("collegamento estraneo");
        assert_eq!(
            install(&bundle.home, Some(bundle.bundle())),
            Err(Reason::Occupied)
        );
        assert_eq!(std::fs::read_link(&link).expect("intatto"), other);
    }

    #[test]
    fn a_dangling_link_to_a_deleted_app_is_replaced() {
        let bundle = Bundle::new();
        let link = link_path(&bundle.home);
        std::fs::create_dir_all(link.parent().expect("cartella")).expect("cartella");
        // Il collegamento a un'applicazione cancellata: non è di nessuno.
        std::os::unix::fs::symlink(bundle.home.join("AppCancellata/totum"), &link)
            .expect("collegamento senza fine");
        let installed = install(&bundle.home, Some(bundle.bundle())).expect("installato");
        assert!(installed.installed, "{installed:?}");
        assert_eq!(
            std::fs::read_link(&link).expect("collegamento nuovo"),
            bundle.app.join("totum")
        );
    }

    #[test]
    fn the_binary_name_follows_the_platform() {
        let bundle = Bundle::new();
        let view = status(&bundle.home, Some(bundle.bundle()));
        #[cfg(windows)]
        assert!(text(&view.binary).ends_with("totum.exe"), "{view:?}");
        #[cfg(not(windows))]
        assert!(text(&view.binary).ends_with("totum"), "{view:?}");
    }
}
