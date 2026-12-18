//! Il client del canale amministrativo e l'avvio staccato, presi dalla
//! libreria del daemon sui tre sistemi che li hanno (D5.1, D5.2, D5.3 e D15).
//!
//! Su qualunque altro sistema il client manca: ogni funzione risponde con un
//! errore che diventa la vista `error { kind: "unsupported" }`, così
//! l'applicazione compila e dice il vero invece di fingere uno stato.

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub use supported::*;

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod supported {
    use std::process::ExitStatus;

    use totum_daemon::admin::launch::LaunchError;
    pub use totum_daemon::admin::launch::{self, Presence, presence};
    pub use totum_daemon::admin::{
        AdminError, admin_exchange, log_exchange, pairing_exchange, query_status, request_shutdown,
        status_endpoint,
    };

    use crate::daemon::view::ErrorKind;

    /// Categoria e diagnosi di un errore del client.
    pub fn describe(error: &AdminError) -> (ErrorKind, String) {
        (kind_of(error), error.to_string())
    }

    /// Categoria di un errore del canale, letta dalla sua variante.
    ///
    /// L'assenza dell'endpoint non è un errore — è un daemon fermo — ed è
    /// decisa da chi legge la presenza; qui le varianti restanti si riducono
    /// alle categorie che la webview sa mostrare.
    pub fn kind_of(error: &AdminError) -> ErrorKind {
        use ErrorKind::{
            ForeignServer, Internal, InvalidResponse, Platform, StateAbsent, Timeout, Transport,
        };

        match error {
            AdminError::StateAbsent { .. } => StateAbsent,
            AdminError::ForeignServer { .. } | AdminError::UnverifiedServer { .. } => ForeignServer,
            AdminError::Protocol(_)
            | AdminError::IncompatibleVersion { .. }
            | AdminError::UnexpectedResponse { .. }
            | AdminError::CorrelationMismatch
            | AdminError::EmptyFrame
            | AdminError::OversizedFrame { .. }
            | AdminError::TruncatedFrame => InvalidResponse,
            AdminError::Timeout { .. } => Timeout,
            AdminError::Connect { .. }
            | AdminError::Transport { .. }
            | AdminError::PeerUnavailable { .. } => Transport,
            AdminError::Encode(_) | AdminError::ThreadUnavailable { .. } => Internal,
            // La radice non verificabile, il percorso oltre il limite e le
            // varianti della creazione dell'endpoint: al client arrivano
            // soltanto come guasto della piattaforma.
            _ => Platform,
        }
    }

    /// Categoria e diagnosi di un errore del canale per un comando: l'assenza
    /// del daemon non è un guasto del canale ma un daemon fermo.
    pub fn describe_command(error: &AdminError) -> (ErrorKind, String) {
        let kind = if absent(error) {
            ErrorKind::NotRunning
        } else {
            kind_of(error)
        };
        (kind, error.to_string())
    }

    /// Vero per l'errore con cui il client dice che la radice o l'endpoint
    /// mancano: il daemon non è in esecuzione.
    pub fn absent(error: &AdminError) -> bool {
        matches!(
            error,
            AdminError::StateAbsent { .. } | AdminError::EndpointAbsent { .. }
        )
    }

    /// Categoria e diagnosi di un esito negato dell'avvio.
    pub fn describe_launch(error: &LaunchError) -> (ErrorKind, String) {
        match error {
            LaunchError::Unavailable(error) => describe(error),
            LaunchError::Spawn { detail } => (ErrorKind::SpawnFailed, detail.clone()),
            LaunchError::ExitedBeforeReady { status } => {
                (ErrorKind::ExitedBeforeReady, exit_label(*status))
            }
            LaunchError::ChildUnreadable { pid, detail } => {
                (ErrorKind::Internal, format!("pid {pid}: {detail}"))
            }
            LaunchError::NotReady { pid, last } => (
                ErrorKind::NotReady,
                match last {
                    Some(error) => format!("pid {pid}; {error}"),
                    None => format!("pid {pid}"),
                },
            ),
        }
    }

    /// Uscita di un processo come testo neutro: il codice, oppure il segnale.
    fn exit_label(status: ExitStatus) -> String {
        match status.code() {
            Some(code) => format!("exit code {code}"),
            None => {
                #[cfg(unix)]
                {
                    use std::os::unix::process::ExitStatusExt;

                    match status.signal() {
                        Some(signal) => format!("signal {signal}"),
                        None => "exit status unknown".to_owned(),
                    }
                }
                #[cfg(not(unix))]
                {
                    "exit status unknown".to_owned()
                }
            }
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub use unsupported::*;

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
mod unsupported {
    #![allow(dead_code)]
    use std::fmt;
    use std::path::{Path, PathBuf};

    use totum_contract::{AdminMessage, StatusReport};

    use self::launch::LaunchError;
    use crate::daemon::view::ErrorKind;

    /// L'unico errore del canale: qui non c'è. Ha la stessa forma di quello
    /// vero — debug e testo — così chi lo riceve non distingue il sistema.
    #[derive(Debug)]
    pub struct AdminError;

    impl fmt::Display for AdminError {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str(UNSUPPORTED)
        }
    }

    #[derive(Debug)]
    pub enum Presence {
        Running(PathBuf),
        Absent,
        Failed(AdminError),
    }

    /// Le stesse firme dell'avvio in libreria, senza processo da avviare: il
    /// sistema non ha il canale con cui leggerne la prontezza.
    pub mod launch {
        use std::path::Path;
        use std::time::Duration;

        #[derive(Debug)]
        pub struct LaunchError;
        #[derive(Debug)]
        pub enum Started {
            AlreadyRunning,
            Launched { pid: u32 },
        }

        pub const TIMEOUT: Duration = Duration::from_secs(15);
        pub const POLL: Duration = Duration::from_millis(100);

        pub fn start_detached(_binary: &Path, _timeout: Duration) -> Result<Started, LaunchError> {
            Err(LaunchError)
        }
    }

    const UNSUPPORTED: &str = "the administrative channel has no client on this platform";

    pub fn presence() -> Presence {
        Presence::Failed(AdminError)
    }
    pub fn status_endpoint() -> Result<PathBuf, AdminError> {
        Err(AdminError)
    }
    pub fn query_status(_endpoint: &Path) -> Result<StatusReport, AdminError> {
        Err(AdminError)
    }
    pub fn admin_exchange(_body: AdminMessage) -> Result<AdminMessage, AdminError> {
        Err(AdminError)
    }
    pub fn pairing_exchange(_body: AdminMessage) -> Result<AdminMessage, AdminError> {
        Err(AdminError)
    }
    pub fn log_exchange(_body: AdminMessage) -> Result<AdminMessage, AdminError> {
        Err(AdminError)
    }
    pub fn request_shutdown(_endpoint: &Path) -> Result<(), AdminError> {
        Err(AdminError)
    }
    pub fn absent(_error: &AdminError) -> bool {
        false
    }
    pub fn kind_of(_error: &AdminError) -> ErrorKind {
        ErrorKind::Unsupported
    }
    pub fn describe(_error: &AdminError) -> (ErrorKind, String) {
        (ErrorKind::Unsupported, UNSUPPORTED.to_owned())
    }
    pub fn describe_command(_error: &AdminError) -> (ErrorKind, String) {
        (ErrorKind::Unsupported, UNSUPPORTED.to_owned())
    }
    pub fn describe_launch(_error: &LaunchError) -> (ErrorKind, String) {
        (ErrorKind::Unsupported, UNSUPPORTED.to_owned())
    }
}
