//! Il daemon visto dall'applicazione (DA2).
//!
//! Il processo Rust è l'unico che parla con il daemon: attraverso il client
//! del canale amministrativo della libreria `totum-daemon` e l'avvio staccato
//! condiviso con la CLI. La webview riceve soltanto le viste di [`view`] e
//! chiama i comandi; non apre socket, non legge file del daemon e non riceve
//! chiavi.
//!
//! - [`view`]: i tipi serializzabili verso la webview e le conversioni dai
//!   documenti del contratto;
//! - [`channel`]: il client del canale, oppure la risposta `unsupported` sul
//!   sistema che non lo ha;
//! - [`monitor`]: la vista condivisa, il thread di osservazione e i flussi;
//! - [`offline`]: le modifiche che richiedono il daemon fermo (DA4) — canale
//!   del controller, azzeramento dell'identità e voci di `adapters.json`
//!   (DA4b) —, le letture senza lock e, da DA6, i telefoni associati letti dal
//!   registro e la loro revoca a daemon fermo;
//! - [`error`]: gli errori tipizzati dei comandi;
//! - [`build`]: l'identificativo di build del daemon (AD-072), confrontato con
//!   quello del `totum-daemon` del pacchetto: diverso, il daemon riparte dal
//!   pacchetto — mai durante una cerimonia di pairing.
//!
//! Da AD-071 i permessi e il nome di un telefono si cambiano a caldo, col
//! daemon acceso ([`set_permissions`], [`rename`]): mai fermandolo.
//!
//! Gli agenti che l'applicazione collega — Claude Code e ZCode — sono in
//! [`super::agents`], che usa le funzioni di [`offline`] per le voci; la pagina
//! Projects (N6) è in [`super::projects`], che le riusa per l'elenco. La
//! diagnostica e la disinstallazione (DA6) sono in [`super::diagnostics`] e
//! [`super::uninstall`].

pub(crate) mod build;
pub(crate) mod channel;
pub(crate) mod error;
mod monitor;
pub(crate) mod offline;
mod view;

use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub use build::{Check as BuildCheck, Decision as BuildDecision, RECHECK as BUILD_RECHECK, decide};
pub use channel::Presence;
pub use error::{CommandError, DaemonError, Step};
pub use monitor::{
    Binary, Monitor, OnChange, POLL, START_TIMEOUT, STOP_TIMEOUT, ShutdownOutcome, add_project,
    list_controllers, list_projects, presence, remove_project, rename, restart, revoke,
    set_permissions, shutdown, start, start_with, stop,
};
pub(crate) use offline::LOCK_PATIENCE;
pub use offline::{
    ChannelConfigView, ResetView, adapters_config, channel_config, disable_adapter, enable_adapter,
    open_state_root, paired_phones, reset_identity, revoke_stopped, set_channel, state_root,
};
pub use view::{
    AdapterState, AdapterView, ChannelView, ControllerChangedView, ControllerEntry,
    ControllerListView, ControllerRevokedView, ControllerState, DaemonView, ErrorKind, HubState,
    HubView, IdentityView, LocalProjectView, LocalProjectsView, ProjectChangedView,
    SessionCountsView, SessionStateCountView, phase, waiting,
};

/// Variabile che, in sviluppo, punta al binario del daemon da avviare.
pub const BINARY_VARIABLE: &str = "TOTUM_DAEMON_BIN";

/// Nome del binario del daemon nella cartella dell'eseguibile
/// dell'applicazione: il pacchetto che lo mette lì arriva in DA7.
#[cfg(windows)]
pub const DAEMON_FILE_NAME: &str = "totum-daemon.exe";
#[cfg(not(windows))]
pub const DAEMON_FILE_NAME: &str = "totum-daemon";

/// Da dove viene il binario del daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinarySource {
    /// La variabile [`BINARY_VARIABLE`].
    Variable,
    /// La cartella dell'eseguibile dell'applicazione.
    BesideExecutable,
}

/// Il binario del daemon da avviare: la variabile se è presente e non vuota,
/// altrimenti `totum-daemon` accanto all'eseguibile dell'applicazione. In
/// entrambi i casi deve essere un file: un percorso che non c'è è un errore
/// chiaro, non un avvio che fallisce dopo.
pub fn resolve_binary(
    variable: Option<OsString>,
    executable_directory: Option<PathBuf>,
) -> Result<(PathBuf, BinarySource), DaemonError> {
    let (candidate, source) = match variable {
        Some(value) if !value.is_empty() => (PathBuf::from(value), BinarySource::Variable),
        _ => {
            let directory = executable_directory.ok_or_else(|| {
                DaemonError::internal("the path of the running application is not readable")
            })?;
            (
                directory.join(DAEMON_FILE_NAME),
                BinarySource::BesideExecutable,
            )
        }
    };
    if !candidate.is_file() {
        return Err(DaemonError::BinaryMissing { path: candidate });
    }
    Ok((candidate, source))
}

/// Il binario del daemon per questa esecuzione dell'applicazione.
pub fn daemon_binary() -> Result<PathBuf, DaemonError> {
    let directory = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf));
    resolve_binary(std::env::var_os(BINARY_VARIABLE), directory).map(|(path, _)| path)
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::{BinarySource, DaemonError, resolve_binary};

    static NEXT: AtomicU32 = AtomicU32::new(0);

    /// Un file eseguibile fittizio in una directory di prova univoca.
    fn fake_binary(directory: &Path, name: &str) -> PathBuf {
        let path = directory.join(format!(
            "totum-desktop-bin-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).expect("directory di prova");
        let binary = path.join(name);
        std::fs::write(&binary, b"#!/bin/sh\nexit 0\n").expect("finto binario");
        binary
    }

    #[test]
    fn the_variable_wins_when_it_points_to_a_file() {
        let directory = std::env::temp_dir();
        let given = fake_binary(&directory, "ovunque");
        let (path, source) = resolve_binary(
            Some(given.clone().into_os_string()),
            Some(directory.join("nessuna")),
        )
        .expect("la variabile è un file");
        assert_eq!(path, given);
        assert_eq!(source, BinarySource::Variable);
        std::fs::remove_dir_all(given.parent().expect("directory")).ok();
    }

    #[test]
    fn without_the_variable_the_daemon_sits_beside_the_executable() {
        let directory = std::env::temp_dir();
        let home = fake_binary(&directory, "home");
        let beside = home.with_file_name(super::DAEMON_FILE_NAME);
        std::fs::write(&beside, b"#!/bin/sh\nexit 0\n").expect("daemon accanto");
        let (path, source) = resolve_binary(
            Some(String::new().into()),
            Some(home.parent().expect("dir").to_path_buf()),
        )
        .expect("il daemon accanto è un file");
        assert_eq!(path, beside);
        assert_eq!(source, BinarySource::BesideExecutable);
        let (path, source) = resolve_binary(None, Some(home.parent().expect("dir").to_path_buf()))
            .expect("il daemon accanto è un file");
        assert_eq!(path, beside);
        assert_eq!(source, BinarySource::BesideExecutable);
        std::fs::remove_dir_all(home.parent().expect("directory")).ok();
    }

    #[test]
    fn a_missing_binary_is_a_clear_error_with_the_searched_path() {
        let directory = std::env::temp_dir();
        let home = fake_binary(&directory, "home");
        let searched = home.with_file_name(super::DAEMON_FILE_NAME);
        let error = resolve_binary(None, Some(home.parent().expect("dir").to_path_buf()))
            .expect_err("nessun daemon accanto");
        assert!(
            matches!(&error, DaemonError::BinaryMissing { path } if *path == searched),
            "{error:?}"
        );
        let error = resolve_binary(Some(home.join("assente").into_os_string()), None)
            .expect_err("la variabile non è un file");
        assert!(matches!(error, DaemonError::BinaryMissing { .. }));
        std::fs::remove_dir_all(home.parent().expect("directory")).ok();
    }

    #[test]
    fn without_an_executable_directory_and_without_a_variable_there_is_no_search() {
        let error = resolve_binary(None, None).expect_err("nessun luogo dove cercare");
        assert!(matches!(error, DaemonError::Internal(_)));
    }
}
