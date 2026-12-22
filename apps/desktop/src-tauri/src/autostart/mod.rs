//! Avvio al login (DA5): un interruttore, due registrazioni per account.
//!
//! Acceso vuol dire che all'accesso partono il daemon e l'applicazione —
//! l'icona nella barra dei menu — ciascuno con il meccanismo del proprio
//! sistema, senza privilegi amministrativi:
//!
//! - **il daemon** con le primitive di [`totum_daemon::autostart`] che già
//!   usano `totum autostart install|remove|status`: un Launch Agent su macOS,
//!   un'unità systemd utente su Linux, un valore in `HKCU\…\Run` su Windows,
//!   sul binario `totum-daemon` trovato come in DA2 ([`daemon`]) — salvo su
//!   macOS in pacchetto, dove da DA7e è un agente di `SMAppService` col plist
//!   nel pacchetto ([`agent`]);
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
//! Accendere rifà ciò che manca, spegnere toglie entrambe. Come le primitive
//! della libreria, un oggetto che porta il nome della registrazione di Totum
//! ma non è stato scritto da Totum non viene mai sovrascritto né rimosso: è
//! un errore con la sua diagnosi.
//!
//! Da DA7e ([`agent`], [`startup`]), su macOS in pacchetto, il daemon è un
//! agente di `SMAppService`: registrarlo lo avvia — launchd lo fa partire,
//! subito ma per conto suo — e deregistrarlo lo termina, quindi l'interruttore
//! — in entrambe le direzioni — ferma prima in modo ordinato un daemon che
//! risponde ([`Registration::set`], con il [`DaemonControl`] che il comando
//! gli passa), e se la registrazione non cambia lo riporta com'era; altrove
//! registrare non attiva la sessione corrente, come in DA5. Il Launch Agent di
//! DA5 migra all'avvio: se c'è, il daemon che risponde è fermato, l'agente è
//! registrato — e lo riavvia —, il Launch Agent è tolto; lo stato lo conta
//! come presente e da riparare finché resta. Dopo un aggiornamento l'agente
//! registrato si registra di nuovo, come chiede l'SDK quando l'eseguibile è
//! cambiato, e il daemon torna allo stato di prima.
//!
//! Le funzioni sono bloccanti — leggono e scrivono file e registro — e girano
//! fuori dal thread dell'interfaccia, come gli altri comandi. Le prove usano
//! cartelle temporanee e i `Layout` della libreria, mai il profilo reale, e
//! su macOS non chiamano mai `SMAppService`: lo si chiama soltanto da un
//! pacchetto `.app`.

mod agent;
pub(crate) mod bundle;
mod daemon;
#[cfg(any(target_os = "linux", all(test, unix)))]
mod desktop;
#[cfg(any(windows, test))]
mod run_value;
#[cfg(target_os = "macos")]
mod service;
mod startup;

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::AtomicU32;
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use totum_daemon::platform::PlatformError;

use self::daemon::Daemon;
use crate::daemon::error::DaemonError;
use crate::daemon::{Binary, ErrorKind, Monitor};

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
    /// Accende o spegne la registrazione avendo mano al daemon in esecuzione
    /// ([`Autostart::set`]): è [`install`](Self::install) o
    /// [`remove`](Self::remove) per chi non lo tocca — altrove registrare non
    /// attiva la sessione corrente, come in DA5 — e qualcosa in più per
    /// l'agente di macOS in pacchetto ([`agent`]), da DA7e: registrarlo avvia
    /// il daemon e toglierlo lo termina, così un daemon che risponde è fermato
    /// prima in modo ordinato, se non si ferma nulla cambia, e se poi la
    /// registrazione non cambia torna com'era.
    fn set(&self, enabled: bool, _daemon: &mut dyn DaemonControl) -> Result<(), Error> {
        if enabled {
            self.install()
        } else {
            self.remove()
        }
    }
    /// Se spegnere questa registrazione ferma il daemon in esecuzione: lo dice
    /// la didascalia dell'interruttore (DA7e).
    fn stops_daemon(&self) -> bool {
        false
    }
}

/// Il daemon in esecuzione, per chi cambia una registrazione (DA7e): ciò che
/// serve per non lasciare due istanze a contendersi il lock della radice —
/// registrare l'agente ne avvia una — e per non lasciare il daemon in uno
/// stato che l'utente non ha scelto.
pub trait DaemonControl {
    /// Il daemon risponde, o tiene ancora l'endpoint: c'è da fermarlo.
    fn occupied(&self) -> bool;
    /// Lo ferma in modo ordinato — il percorso di «Stop daemon» — e attende
    /// che l'endpoint sparisca.
    fn stop(&mut self) -> Result<(), DaemonError>;
    /// Lo avvia e attende la prontezza — il percorso di «Start daemon».
    fn start(&mut self) -> Result<(), DaemonError>;
    /// Attende, entro la scadenza, che il daemon venga a occupare l'endpoint:
    /// launchd sta per avviarlo. Vero se nel frattempo risponde.
    fn await_occupied(&mut self, timeout: Duration) -> bool;
}

/// Quanto attendere che launchd faccia partire il daemon dopo una
/// registrazione: l'avvio di DA2 attende lo stesso per la prontezza.
pub const LAUNCH_TIMEOUT: Duration = crate::daemon::START_TIMEOUT;

/// Cambia una registrazione che porta con sé il daemon in esecuzione (DA7e):
/// l'agente di macOS in pacchetto, quando sta per avviare un daemon nuovo o
/// per terminare quello in corso ([`agent::handover`]).
///
/// Con `stop_first`, un daemon che risponde è fermato prima in modo ordinato,
/// e se non si ferma nulla cambia. Poi `change` fa la sua parte; se non
/// riesce e il daemon era stato fermato, la registrazione è com'era e il
/// daemon torna com'era, con l'avvio di DA2 — un fallimento che non si può
/// restituire accanto al primo è detto sullo standard error. Il resto — la
/// pulizia che non tocca il daemon — viene dopo, da chi chiama.
pub fn change_with_daemon(
    stop_first: bool,
    daemon: &mut dyn DaemonControl,
    change: impl FnOnce() -> Result<(), Error>,
) -> Result<(), Error> {
    let stopped = stop_first && daemon.occupied();
    if stopped {
        daemon
            .stop()
            .map_err(|error| Error::Stop(Box::new(error)))?;
    }
    let outcome = change();
    if let Err(error) = &outcome
        && stopped
        && let Err(restore) = daemon.start()
    {
        eprintln!(
            "totum-desktop: autostart: la registrazione non è cambiata ({error}) \
             e il daemon non è tornato com'era: {restore}"
        );
    }
    outcome
}

/// Nessun daemon da governare: per chi cambia le registrazioni quando il
/// daemon non risponde, come le prove e la disinstallazione — che lo ferma
/// prima.
pub struct NoDaemon;

impl DaemonControl for NoDaemon {
    fn occupied(&self) -> bool {
        false
    }

    fn stop(&mut self) -> Result<(), DaemonError> {
        Ok(())
    }

    fn start(&mut self) -> Result<(), DaemonError> {
        Err(DaemonError::internal("nessun daemon da avviare"))
    }

    fn await_occupied(&mut self, _timeout: Duration) -> bool {
        false
    }
}

/// Il daemon di questo processo per chi cambia le registrazioni o le
/// riconcilia (DA7e): la presenza è quella dell'endpoint, l'arresto quello di
/// «Stop daemon» e l'avvio quello di DA2.
pub(crate) struct ProcessDaemon<'a> {
    pub monitor: &'a Monitor,
    pub binary: &'a Binary,
}

impl DaemonControl for ProcessDaemon<'_> {
    fn occupied(&self) -> bool {
        !matches!(crate::daemon::presence(), crate::daemon::Presence::Absent)
    }

    fn stop(&mut self) -> Result<(), DaemonError> {
        crate::daemon::stop(self.monitor).map(|_| ())
    }

    fn start(&mut self) -> Result<(), DaemonError> {
        crate::daemon::start_with(self.monitor, self.binary).map(|_| ())
    }

    fn await_occupied(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.occupied() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            // La stessa cadenza con cui l'avvio di DA2 attende la prontezza.
            thread::sleep(crate::daemon::channel::launch::POLL);
        }
    }
}

/// Il daemon delle prove: risponde o no, e conta quante volte gli si chiede di
/// fermarlo o di avviarlo.
#[cfg(test)]
pub(crate) struct AskedDaemon {
    occupied: bool,
    stops: AtomicU32,
    starts: AtomicU32,
}

#[cfg(test)]
impl AskedDaemon {
    pub(crate) fn new(occupied: bool) -> Self {
        Self {
            occupied,
            stops: AtomicU32::new(0),
            starts: AtomicU32::new(0),
        }
    }

    pub(crate) fn stops(&self) -> u32 {
        self.stops.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn starts(&self) -> u32 {
        self.starts.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[cfg(test)]
impl DaemonControl for AskedDaemon {
    fn occupied(&self) -> bool {
        self.occupied
    }

    fn stop(&mut self) -> Result<(), DaemonError> {
        self.stops
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    fn start(&mut self) -> Result<(), DaemonError> {
        self.starts
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    fn await_occupied(&mut self, _timeout: Duration) -> bool {
        self.occupied
    }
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
    /// La registrazione di una versione precedente — il Launch Agent di DA5,
    /// accanto all'agente di DA7e —: funziona, quindi conta come presente, ma
    /// va sostituita, quindi anche come mancante. «Repair» rifà la migrazione.
    Legacy { detail: String },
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
    /// Su macOS in pacchetto (DA7e): registrare l'agente avvia il daemon e
    /// toglierlo lo ferma, così spegnere l'interruttore ferma il daemon. La
    /// didascalia lo dice; altrove l'interruttore non tocca il daemon.
    pub stops_daemon: bool,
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
    Legacy {
        detail: String,
    },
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
            Ok(Part::Legacy { detail }) => Self::Legacy {
                detail: detail.clone(),
            },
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
    /// legge anche dove il binario non c'è. Su macOS in pacchetto la parte del
    /// daemon è l'agente di `SMAppService` ([`agent`]), che non ha bisogno del
    /// binario: avvia quello del pacchetto.
    pub fn current(
        daemon_binary: impl Fn() -> Result<PathBuf, DaemonError> + Send + Sync + 'static,
    ) -> Result<Self, DaemonError> {
        let layout = totum_daemon::autostart::Layout::for_current_user()
            .map_err(|error| DaemonError::Autostart(Error::Daemon(error)))?;
        let executable = std::env::current_exe()
            .map_err(|source| DaemonError::Autostart(Error::Current(source)))?;
        let daemon = daemon_registration(layout, Arc::new(daemon_binary), &executable)
            .map_err(DaemonError::Autostart)?;
        let app = app_registration(&executable).map_err(DaemonError::Autostart)?;
        Ok(Self { daemon, app })
    }

    /// Lo stato letto ora dal sistema.
    pub fn status(&self) -> AutostartView {
        let mut view = combine(&self.daemon.status(), &self.app.status());
        view.stops_daemon = self.daemon.stops_daemon();
        view
    }

    /// Accende o spegne l'avvio al login.
    ///
    /// Entrambe le registrazioni sono tentate, anche dopo un errore della
    /// prima: quello che si può togliere o rifare lo si toglie o si rifà, e
    /// l'errore — il primo — è restituito a chi lo mostra. Alla parte del
    /// daemon è dato `daemon`, il daemon di questo processo, perché su macOS
    /// in pacchetto cambiarla cambia anche il daemon in esecuzione (DA7e,
    /// [`Registration::set`]); [`NoDaemon`] quando non c'è nulla da governare.
    pub fn set(&self, enabled: bool, daemon: &mut dyn DaemonControl) -> Result<(), Error> {
        let daemon = self.daemon.set(enabled, daemon);
        let app = if enabled {
            self.app.install()
        } else {
            self.app.remove()
        };
        daemon.and(app)
    }
}

/// La registrazione del daemon per questo sistema: le primitive della
/// libreria sul layout dell'account e, su macOS in pacchetto, l'agente di
/// `SMAppService` (DA7e).
fn daemon_registration(
    layout: totum_daemon::autostart::Layout,
    binary: Arc<dyn Fn() -> Result<PathBuf, DaemonError> + Send + Sync>,
    executable: &Path,
) -> Result<Box<dyn Registration>, Error> {
    #[cfg(target_os = "macos")]
    if bundle::in_bundle(executable) {
        return Ok(Box::new(agent::Bundled::new(
            layout,
            agent::Agent::new(executable),
        )));
    }
    #[cfg(not(target_os = "macos"))]
    let _ = executable;
    Ok(Box::new(Daemon::new(layout, binary)))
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
    // La registrazione di una versione precedente (DA7e) è presente — avvia
    // davvero il daemon — e manca — va sostituita: acceso, e da riparare.
    let present = |result: &Result<Part, Error>| {
        matches!(
            result,
            Ok(Part::Registered { .. } | Part::RequiresApproval | Part::Legacy { .. })
        )
    };
    let missing = |result: &Result<Part, Error>| {
        matches!(
            result,
            Ok(Part::Absent | Part::Incompatible { .. } | Part::Legacy { .. })
        )
    };
    let enabled = present(daemon) || present(app);
    AutostartView {
        enabled,
        partial: enabled && (missing(daemon) || missing(app)),
        daemon: PartView::of(daemon),
        app: PartView::of(app),
        stops_daemon: false,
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
    /// L'agente di avvio del daemon non è nel pacchetto: `SMAppService`
    /// risponde `notFound` (DA7e). Si installa Totum di nuovo.
    AgentMissing,
    /// Il servizio di accesso non registra l'agente perché l'utente ha spento
    /// Totum fra gli elementi di accesso (DA7e).
    AgentDenied,
    /// Il servizio di accesso non registra l'agente perché la firma
    /// dell'applicazione non è valida (DA7e).
    AgentSignature,
    /// Il daemon in esecuzione non si è fermato prima di cambiare la
    /// registrazione (DA7e): la categoria è quella dell'arresto fallito.
    /// In una scatola perché [`DaemonError`] porta, a sua volta, questo errore.
    Stop(Box<DaemonError>),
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
            Self::Stop(error) => error.kind(),
            Self::AgentMissing => ErrorKind::AgentMissing,
            Self::AgentDenied => ErrorKind::AutostartApproval,
            Self::AgentSignature => ErrorKind::AgentSignature,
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
            Self::AgentMissing => write!(
                f,
                "SMAppService.agent: il plist {} non è nel pacchetto",
                agent::PLIST
            ),
            Self::AgentDenied => write!(
                f,
                "SMAppService.agent: l'utente ha spento Totum fra gli elementi di accesso"
            ),
            Self::AgentSignature => write!(
                f,
                "SMAppService.agent: la firma dell'applicazione non è valida"
            ),
            Self::Stop(error) => write!(f, "{error}"),
            Self::Current(source) => write!(f, "percorso dell'eseguibile illeggibile: {source}"),
            Self::Io { path, source } => write!(f, "errore di I/O su {}: {source}", path.display()),
            Self::Platform(error) => write!(f, "{error}"),
        }
    }
}

/// L'avvio dell'applicazione (DA7d, DA7e): il daemon torna com'era prima
/// dell'aggiornamento, o della migrazione.
///
/// `after` è ciò che l'avvio ha fatto del segnaposto di DA7d: se c'era, il
/// pacchetto è cambiato e un agente registrato si registra di nuovo. Il
/// Launch Agent di DA5, se c'è, diventa l'agente. In entrambi i casi il daemon
/// è riportato allo stato di prima — acceso se il segnaposto lo dice o se
/// rispondeva, spento altrimenti — con l'avvio di DA2 o con «Stop daemon». Il
/// piano è [`startup::plan`], pura, e le azioni sono quelle del processo.
///
/// Un pacchetto sostituito a mano — un DMG nuovo trascinato in Applicazioni —
/// non passa dal segnaposto di DA7d; che il daemon acceso sia quello del
/// pacchetto lo decide l'identificativo di build ([`crate::daemon::build`],
/// AD-072), che il processo confronta dopo questo passo.
pub fn resume(after: &crate::updater::pending::Consumed, monitor: &Monitor) {
    let found = startup::found(after.after_update(), after.restart_daemon());
    let binary = crate::daemon::daemon_binary;
    let mut actions = startup::Live {
        daemon: ProcessDaemon {
            monitor,
            binary: &binary,
        },
    };
    startup::run(&found, &mut actions, &mut |line: &str| {
        eprintln!("totum-desktop: autostart: {line}");
    });
}

#[cfg(test)]
mod tests;
