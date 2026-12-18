//! Avvio al login (DA5): un interruttore, due registrazioni per account.
//!
//! Acceso vuol dire che all'accesso partono il daemon e l'applicazione —
//! l'icona nella barra dei menu — ciascuno con il meccanismo del proprio
//! sistema, senza privilegi amministrativi:
//!
//! - **il daemon** con le primitive di [`totum_daemon::autostart`] che già
//!   usano `totum autostart install|remove|status`: un Launch Agent su macOS,
//!   un'unità systemd utente su Linux, un valore in `HKCU\…\Run` su Windows,
//!   sul binario `totum-daemon` trovato come in DA2 ([`daemon`]);
//! - **l'applicazione** su se stessa: su macOS 13 e successivi
//!   `SMAppService.mainApp` ([`service`]), che la fa comparire con il proprio
//!   nome fra gli elementi di accesso; su Linux il file XDG
//!   `autostart/totum.desktop` ([`desktop`]); su Windows il valore `Totum`
//!   della stessa chiave `Run`, distinto da quello del daemon
//!   ([`run_value`]).
//!
//! Lo stato è letto dal sistema a ogni domanda e [`combine`] lo riduce a ciò
//! che l'interruttore mostra: acceso se almeno una registrazione c'è, con la
//! riga di un'impostazione parziale se ne manca una, spento altrimenti. Una
//! registrazione che qui non si può avere — fuori da un pacchetto `.app`, su
//! un sistema senza il meccanismo — è dichiarata e non conta come mancante.
//! Accendere rifà ciò che manca, spegnere toglie entrambe e non ferma il
//! daemon in esecuzione. Come le primitive della libreria, un oggetto che
//! porta il nome della registrazione di Totum ma non è stato scritto da Totum
//! non viene mai sovrascritto né rimosso: è un errore con la sua diagnosi.
//!
//! Le funzioni sono bloccanti — leggono e scrivono file e registro — e girano
//! fuori dal thread dell'interfaccia, come gli altri comandi. Le prove usano
//! cartelle temporanee e i `Layout` della libreria, mai il profilo reale, e
//! su macOS non chiamano mai `SMAppService`: lo si chiama soltanto da un
//! pacchetto `.app`.

#[cfg(any(target_os = "macos", test))]
mod bundle;
mod daemon;
#[cfg(any(target_os = "linux", all(test, unix)))]
mod desktop;
#[cfg(any(windows, test))]
mod run_value;
#[cfg(target_os = "macos")]
mod service;

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;
use totum_daemon::platform::PlatformError;

use self::daemon::Daemon;
use crate::daemon::ErrorKind;
use crate::daemon::error::DaemonError;

/// Una delle due registrazioni dell'avvio al login.
///
/// Lo stato è sempre letto dal sistema: l'applicazione non tiene una copia
/// di ciò che dovrebbe esserci, così ciò che l'utente o un altro programma
/// hanno cambiato si vede alla domanda successiva.
trait Registration: Send + Sync {
    /// Come sta la registrazione.
    fn status(&self) -> Result<Part, Error>;
    /// La fa esistere, se manca; se c'è già non cambia nulla.
    fn install(&self) -> Result<(), Error>;
    /// La toglie, se c'è; se manca già non cambia nulla.
    fn remove(&self) -> Result<(), Error>;
}

/// Come sta una registrazione, letta dal sistema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    /// C'è, e avvia `program`: il daemon oppure l'eseguibile
    /// dell'applicazione.
    Registered { program: PathBuf },
    /// Non c'è.
    Absent,
    /// Qualcosa porta il nome della registrazione ma non è una registrazione
    /// di Totum che funziona: un oggetto estraneo, oppure uno di Totum
    /// incompleto. Conta come mancante — accendere rifà ciò che manca, se
    /// l'oggetto lo permette — e la diagnosi dice com'è.
    Incompatible { detail: String },
    /// Qui non si può avere, per il motivo dato.
    Unavailable(Unavailable),
    /// C'è, ma l'utente l'ha spenta nelle impostazioni di sistema: Totum non
    /// può riaccenderla, può soltanto accompagnarlo dove si riaccende.
    RequiresApproval,
}

/// Perché una registrazione qui non si può avere.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Unavailable {
    /// L'eseguibile non sta in un pacchetto `.app`: in sviluppo la
    /// registrazione dell'applicazione non si tenta.
    NotInBundle,
    /// Il sistema non ha il meccanismo: un macOS prima della 13, un Linux
    /// senza systemd.
    UnsupportedSystem,
}

/// Le due registrazioni come le vede la webview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutostartView {
    /// L'interruttore è acceso: almeno una registrazione c'è.
    pub enabled: bool,
    /// Ne manca una: l'impostazione è parziale e «Repair» rifà quella che
    /// manca.
    pub partial: bool,
    pub daemon: PartView,
    pub app: PartView,
}

/// Come sta una registrazione verso la webview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PartView {
    Registered,
    Absent,
    Incompatible {
        detail: String,
    },
    Unavailable {
        reason: Unavailable,
    },
    RequiresApproval,
    /// Leggerla o cambiarla non è riuscito: la categoria dice che cosa
    /// mostrare, il messaggio è il dettaglio tecnico.
    Failed {
        kind: ErrorKind,
        message: String,
    },
}

impl PartView {
    fn of(result: &Result<Part, Error>) -> Self {
        match result {
            Ok(Part::Registered { .. }) => Self::Registered,
            Ok(Part::Absent) => Self::Absent,
            Ok(Part::Incompatible { detail }) => Self::Incompatible {
                detail: detail.clone(),
            },
            Ok(Part::Unavailable(reason)) => Self::Unavailable { reason: *reason },
            Ok(Part::RequiresApproval) => Self::RequiresApproval,
            Err(error) => Self::Failed {
                kind: error.kind(),
                message: error.to_string(),
            },
        }
    }
}

/// Le due registrazioni dell'account, lette e cambiate insieme.
pub struct Autostart {
    daemon: Box<dyn Registration>,
    app: Box<dyn Registration>,
}

impl Autostart {
    /// Le registrazioni date: così le prove le portano su cartelle temporanee.
    #[cfg(all(test, unix))]
    fn new(daemon: Box<dyn Registration>, app: Box<dyn Registration>) -> Self {
        Self { daemon, app }
    }

    /// Le registrazioni di questo account. Il binario del daemon si risolve
    /// soltanto quando serve registrarlo — come in DA2 — così lo stato si
    /// legge anche dove il binario non c'è.
    pub fn current(
        daemon_binary: impl Fn() -> Result<PathBuf, DaemonError> + Send + Sync + 'static,
    ) -> Result<Self, DaemonError> {
        let layout = totum_daemon::autostart::Layout::for_current_user()
            .map_err(|error| DaemonError::Autostart(Error::Daemon(error)))?;
        let daemon = Box::new(Daemon::new(layout, std::sync::Arc::new(daemon_binary)));
        let executable = std::env::current_exe()
            .map_err(|source| DaemonError::Autostart(Error::Current(source)))?;
        let app = app_registration(&executable).map_err(DaemonError::Autostart)?;
        Ok(Self { daemon, app })
    }

    /// Lo stato letto ora dal sistema.
    pub fn status(&self) -> AutostartView {
        combine(&self.daemon.status(), &self.app.status())
    }

    /// Accende o spegne l'avvio al login.
    ///
    /// Entrambe le registrazioni sono tentate, anche dopo un errore della
    /// prima: quello che si può togliere o rifare lo si toglie o si rifà, e
    /// l'errore — il primo — è restituito a chi lo mostra. Spegnere non ferma
    /// il daemon in esecuzione: toglie soltanto le registrazioni.
    pub fn set(&self, enabled: bool) -> Result<(), Error> {
        let (daemon, app) = if enabled {
            (self.daemon.install(), self.app.install())
        } else {
            (self.daemon.remove(), self.app.remove())
        };
        daemon.and(app)
    }
}

/// Lo stato dell'interruttore dalle due registrazioni lette.
///
/// Acceso se almeno una registrazione c'è — anche se l'utente l'ha spenta
/// nelle impostazioni di sistema, perché esiste e va mostrata con la sua
/// riga — e parziale se una delle due manca. Manca anche quella al posto
/// della quale c'è un oggetto che non si riconosce: accendere lo rifà, se il
/// oggetto lo permette. Ciò che qui non si può avere, o che non si è potuto
/// leggere, non è «mancante»: non c'è nulla da riparare.
pub fn combine(daemon: &Result<Part, Error>, app: &Result<Part, Error>) -> AutostartView {
    let present = |result: &Result<Part, Error>| {
        matches!(result, Ok(Part::Registered { .. } | Part::RequiresApproval))
    };
    let missing = |result: &Result<Part, Error>| {
        matches!(result, Ok(Part::Absent | Part::Incompatible { .. }))
    };
    let enabled = present(daemon) || present(app);
    AutostartView {
        enabled,
        partial: enabled && (missing(daemon) || missing(app)),
        daemon: PartView::of(daemon),
        app: PartView::of(app),
    }
}

/// Apre la pagina degli elementi di accesso delle impostazioni di sistema,
/// dove l'utente può riaccendere Totum. Su macOS è l'unica via quando la
/// registrazione è `requiresApproval`; sugli altri sistemi non c'è nulla da
/// aprire e non accade nulla.
pub fn open_login_items() -> Result<(), Error> {
    #[cfg(target_os = "macos")]
    {
        let executable = std::env::current_exe().map_err(Error::Current)?;
        service::open_system_settings(&executable)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(())
    }
}

/// La registrazione dell'applicazione per questo sistema.
fn app_registration(executable: &Path) -> Result<Box<dyn Registration>, Error> {
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(service::MainApp::new(executable)))
    }
    #[cfg(target_os = "linux")]
    {
        Ok(Box::new(desktop::DesktopFile::current(executable)?))
    }
    #[cfg(windows)]
    {
        Ok(Box::new(run_value::RunValue::production(executable)))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = executable;
        Ok(Box::new(Unsupported))
    }
}

/// Il sistema non ha un meccanismo per l'applicazione.
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
struct Unsupported;

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
impl Registration for Unsupported {
    fn status(&self) -> Result<Part, Error> {
        Ok(Part::Unavailable(Unavailable::UnsupportedSystem))
    }

    fn install(&self) -> Result<(), Error> {
        Ok(())
    }

    fn remove(&self) -> Result<(), Error> {
        Ok(())
    }
}

/// Come dalla libreria: chi scrive con privilegi elevati è rifiutato, perché
/// l'avvio al login è per account e non ne usa.
fn refuse_elevated() -> Result<(), Error> {
    match totum_daemon::platform::is_elevated() {
        Ok(false) => Ok(()),
        Ok(true) => Err(Error::Platform(PlatformError::ElevatedExecution)),
        Err(error) => Err(Error::Platform(error)),
    }
}

/// Errore dell'avvio al login, prima di diventare un valore per la webview.
#[derive(Debug)]
pub enum Error {
    /// Le primitive della libreria hanno rifiutato la registrazione del
    /// daemon oppure non sono riuscite.
    Daemon(totum_daemon::autostart::AutostartError),
    /// Il binario del daemon non è dove l'applicazione lo cercava.
    BinaryMissing {
        path: PathBuf,
    },
    /// Un oggetto che porta il nome della registrazione di Totum non è stato
    /// scritto da Totum, o non si riconosce, e non si tocca.
    Foreign {
        path: PathBuf,
        detail: String,
    },
    /// Il percorso dell'eseguibile dell'applicazione non si può registrare.
    Program {
        path: PathBuf,
        detail: String,
    },
    /// Una variabile d'ambiente da cui dipende il percorso della
    /// registrazione manca o non è valida.
    Environment {
        variable: &'static str,
        reason: &'static str,
    },
    /// Il servizio di sistema — o un'altra causa senza categoria propria —
    /// ha rifiutato o non è riuscito, con la sua diagnosi.
    Detail(String),
    /// Il percorso dell'eseguibile dell'applicazione non si legge.
    Current(io::Error),
    Io {
        path: PathBuf,
        source: io::Error,
    },
    Platform(PlatformError),
}

impl Error {
    /// La categoria verso la webview: è ciò che l'interfaccia traduce in
    /// un'etichetta, mentre il testo resta un dettaglio.
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Daemon(error) => daemon::kind(error),
            Self::BinaryMissing { .. } => ErrorKind::BinaryMissing,
            Self::Foreign { .. } => ErrorKind::AutostartForeign,
            Self::Program { .. }
            | Self::Environment { .. }
            | Self::Detail(_)
            | Self::Current(_)
            | Self::Io { .. } => ErrorKind::Autostart,
            Self::Platform(error) => platform_kind(error),
        }
    }
}

/// Un rifiuto della piattaforma: l'esecuzione elevata e il sistema senza
/// meccanismo hanno una categoria propria, il resto è l'oggetto che non si
/// può usare.
fn platform_kind(error: &PlatformError) -> ErrorKind {
    match error {
        PlatformError::ElevatedExecution => ErrorKind::Elevated,
        PlatformError::UnsupportedPlatform => ErrorKind::Unsupported,
        _ => ErrorKind::Platform,
    }
}

impl From<DaemonError> for Error {
    fn from(error: DaemonError) -> Self {
        match error {
            DaemonError::BinaryMissing { path } => Self::BinaryMissing { path },
            other => Self::Detail(other.to_string()),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Daemon(error) => write!(f, "{error}"),
            Self::BinaryMissing { path } => write!(f, "{}", path.display()),
            Self::Foreign { path, detail } | Self::Program { path, detail } => {
                write!(f, "{}: {detail}", path.display())
            }
            Self::Environment { variable, reason } => {
                write!(f, "variabile d'ambiente {variable}: {reason}")
            }
            Self::Detail(detail) => write!(f, "{detail}"),
            Self::Current(source) => write!(f, "percorso dell'eseguibile illeggibile: {source}"),
            Self::Io { path, source } => write!(f, "errore di I/O su {}: {source}", path.display()),
            Self::Platform(error) => write!(f, "{error}"),
        }
    }
}

#[cfg(test)]
mod tests;
