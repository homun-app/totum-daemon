//! Diagnostica dell'applicazione (DA6): i controlli, il problema in evidenza,
//! il log del daemon e il report.
//!
//! I controlli sono composti da dati già letti ([`Inputs`]) da funzioni pure:
//! ciò che l'applicazione mostra è tipizzato — uno stato e un dettaglio con un
//! numero finito di casi — e la webview lo traduce con i file di lingua. Il
//! dettaglio di `totum doctor` non passa mai, perché è in italiano e nomina il
//! percorso della radice: della cartella di stato entrano soltanto i livelli
//! dei suoi controlli. Lo stesso vale per gli errori: la categoria, mai il
//! messaggio.
//!
//! - [`compose`]: dai dati ai controlli e al problema in evidenza, quello più
//!   grave;
//! - [`log`]: la tabella del log e «Last unexpected stop»;
//! - [`report`]: il documento del report e la sua esportazione.
//!
//! I controlli girano nel processo Rust, in sola lettura e senza lock —
//! l'unica eccezione è il log a daemon fermo, che la libreria legge sotto il
//! lock come `totum log` — e sono bloccanti: i comandi li chiamano da un
//! thread di lavoro.

mod log;
mod report;

use serde::Serialize;
use totum_contract::surface_a::LogRecord;
use totum_daemon::diagnostics::events;
use totum_daemon::doctor;
use totum_daemon::platform::PlatformError;

use crate::autostart::{self, AutostartView, PartView, Unavailable};
use crate::daemon::{
    self, AdapterState, ChannelConfigView, ChannelView, DaemonError, DaemonView, ErrorKind,
    HubView, Monitor,
};

pub use log::{Cause, LogFilter, LogReadError, LogRecordView, LogView, UnexpectedStop, table};
pub(crate) use report::export;
pub use report::{Report, accepted, file_name};

/// La versione dell'applicazione, quella del suo pacchetto.
pub const APP_VERSION: &str = crate::VERSION;

/// Quanti codici del log entrano nel report: gli ultimi, come la tabella.
pub const REPORT_CODES: usize = events::DEFAULT_LIMIT as usize;

/// Lo stato di un controllo: il segno davanti alla riga.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Ok,
    /// Uno stato legittimo che non richiede nulla: il daemon spento, il
    /// canale spento, una verifica che qui non si applica.
    Note,
    Warning,
    Failure,
}

/// Un controllo: lo stato e ciò che significa, in un valore tipizzato.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Check<T> {
    pub status: Status,
    pub detail: T,
}

/// I sei controlli della pagina, nell'ordine in cui li elenca.
pub const CHECKS_IN_ORDER: [&str; 6] = [
    "daemon",
    "adminChannel",
    "stateFolder",
    "phoneChannel",
    "agents",
    "login",
];
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Checks {
    pub daemon: Check<DaemonDetail>,
    pub admin_channel: Check<AdminChannelDetail>,
    pub state_folder: Check<StateFolderDetail>,
    pub phone_channel: Check<PhoneChannelDetail>,
    pub agents: Check<AgentsDetail>,
    pub login: Check<LoginDetail>,
}

/// Il daemon, dallo stato osservato e da ciò che il processo ricorda dell'
/// ultimo avvio.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum DaemonDetail {
    Running,
    Starting,
    Stopping,
    Stopped,
    /// L'account non ha mai fatto girare il daemon: nessuna radice di stato.
    NotSetUp,
    /// L'ultimo avvio non è riuscito, per la categoria data: è tutto ciò che
    /// resta dell'errore dopo che il comando l'ha restituito.
    WontStart {
        kind: ErrorKind,
    },
    /// L'endpoint c'è ma non dà uno stato chiaro.
    Error {
        kind: ErrorKind,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AdminChannelDetail {
    /// Il daemon ha risposto e il client ha verificato che è dello stesso
    /// account: è ciò che ogni scambio fa prima di chiedere.
    Reachable,
    DaemonStopped,
    NotSetUp,
    /// Il processo che risponde appartiene a un altro account.
    ForeignAccount,
    Unreachable {
        kind: ErrorKind,
    },
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum StateFolderDetail {
    /// Radice e file di stato hanno le protezioni che il daemon esige: li
    /// legge soltanto il proprietario.
    OwnerOnly,
    NotSetUp,
    /// Una protezione non è quella che il daemon esige: la correzione è
    /// dell'utente, con `totum doctor`.
    WrongProtections,
    Unreadable {
        kind: ErrorKind,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PhoneChannelDetail {
    Listening {
        port: u16,
    },
    Off,
    /// A daemon fermo `channel.json` dice che all'avvio ascolterà.
    Configured {
        port: u16,
    },
    /// Il daemon non dichiara il canale.
    NotReported,
    Unreadable {
        kind: ErrorKind,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AgentsDetail {
    /// Quanti adapter sono pronti, su quanti, e quanti aspettano un nuovo
    /// tentativo.
    Count {
        ready: u64,
        total: u64,
        retrying: u64,
    },
    /// Il riepilogo non elenca adapter.
    None,
    NotRunning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LoginDetail {
    On,
    /// Manca una delle due registrazioni.
    Partial,
    /// L'utente ha spento Totum fra gli elementi di accesso di sistema.
    RequiresApproval,
    Off,
    Unavailable {
        reason: Unavailable,
    },
    Unreadable {
        kind: ErrorKind,
    },
}

/// Il problema più grave fra i controlli, con ciò che la riga nomina.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "problem",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Headline {
    None,
    DaemonStopped,
    DaemonWontStart {
        kind: ErrorKind,
    },
    /// L'endpoint c'è ma non dà uno stato chiaro, o è di un altro account.
    DaemonError {
        kind: ErrorKind,
    },
    AgentBackoff {
        retrying: u64,
    },
    StateProtections,
}

/// Un adapter del riepilogo dell'hub, per il riassunto e per il report: il
/// nome della tabella chiusa, lo stato e le cadute di fila.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterSummary {
    pub name: String,
    pub state: AdapterState,
    pub consecutive_failures: u64,
}

/// Il sistema su cui gira l'applicazione: nome e architettura, nient'altro —
/// il nome del computer può portare quello dell'utente.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct System {
    pub os: &'static str,
    pub arch: &'static str,
}

impl System {
    pub fn current() -> Self {
        Self {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        }
    }
}

/// La diagnostica come la vede la webview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsView {
    /// Quando i controlli sono stati letti.
    pub checked_at_ms: u64,
    pub app_version: &'static str,
    /// La versione del daemon che risponde; `None` se non risponde.
    pub daemon_version: Option<String>,
    pub system: System,
    pub checks: Checks,
    pub headline: Headline,
    pub adapters: Vec<AdapterSummary>,
    /// Falso quando il log non si è potuto leggere.
    pub log_available: bool,
    pub unexpected_stop: Option<UnexpectedStop>,
}

/// Ciò che i controlli leggono, già risolto: da qui in avanti è tutto puro.
#[derive(Debug)]
pub struct Inputs {
    pub view: DaemonView,
    /// La categoria dell'ultimo avvio fallito, se il daemon non ha più
    /// risposto `running` da allora ([`Monitor::start_failure`]).
    pub start_failure: Option<ErrorKind>,
    pub state_folder: StateFolder,
    /// L'ascolto configurato, per quando il daemon non dichiara il canale.
    pub channel: Result<ChannelConfigView, ErrorKind>,
    /// I telefoni associati, letti dal registro; `None` se non si è potuto.
    pub phones: Option<u64>,
    pub login: Result<AutostartView, ErrorKind>,
    pub log: Result<Vec<LogRecord>, ()>,
    pub checked_at_ms: u64,
}

/// La cartella di stato, dal livello dei controlli `radice` e `protezioni` di
/// `totum doctor`: il loro dettaglio resta nel processo, perché nomina il
/// percorso.
#[derive(Debug, PartialEq, Eq)]
pub enum StateFolder {
    NotSetUp,
    /// La piattaforma ha rifiutato la radice per le sue protezioni —
    /// proprietario, modalità o ACL —, prima ancora di `totum doctor`.
    WrongProtections,
    Unreadable(ErrorKind),
    Checked(Vec<(String, doctor::Level)>),
}

/// La diagnostica letta: la vista per la webview e ciò che serve al report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostics {
    pub view: DiagnosticsView,
    pub phones: Option<u64>,
    /// Gli ultimi codici del log: è tutto ciò che del log entra nel report.
    pub codes: Vec<String>,
}

impl Diagnostics {
    /// Il report di questa lettura.
    pub fn report(&self) -> Report {
        Report::of(self)
    }
}

/// Legge tutto ciò che i controlli guardano e compone la diagnostica.
pub fn collect(monitor: &Monitor) -> Diagnostics {
    compose(&gather(monitor))
}

/// Le letture, in sola lettura e senza lock: la vista e il ricordo del
/// monitor, i controlli di `totum doctor`, l'ascolto configurato, il registro
/// dei controller, le registrazioni dell'avvio al login e il log — questo, a
/// daemon fermo, sotto il lock della radice come `totum log`.
fn gather(monitor: &Monitor) -> Inputs {
    let minimum = LogFilter::All.minimum();
    Inputs {
        view: monitor.current(),
        start_failure: monitor.start_failure(),
        state_folder: state_folder(),
        channel: daemon::channel_config().map_err(|error| error.kind()),
        phones: daemon::paired_phones()
            .ok()
            .map(|phones| u64::try_from(phones.len()).unwrap_or(u64::MAX)),
        login: autostart::Autostart::current(daemon::daemon_binary)
            .map(|autostart| autostart.status())
            .map_err(|error| error.kind()),
        log: log::read(minimum, events::MAX_LIMIT)
            .map(|records| records.records)
            .map_err(|_| ()),
        checked_at_ms: now_ms(),
    }
}

/// I controlli `radice` e `protezioni` di `totum doctor` con i loro livelli.
fn state_folder() -> StateFolder {
    let root = match daemon::open_state_root() {
        Ok(Some(root)) => root,
        Ok(None) => return StateFolder::NotSetUp,
        Err(error) => return refused(&error),
    };
    let report = doctor::diagnose(&root);
    StateFolder::Checked(
        report
            .checks()
            .iter()
            .filter(|check| is_protection(&check.name))
            .map(|check| (check.name.clone(), check.level))
            .collect(),
    )
}

/// La cartella di stato che la piattaforma ha rifiutato: se il rifiuto dice
/// che una protezione non è quella attesa è il caso della specifica — le
/// correzioni sono dell'utente —, altrimenti è una cartella che non si può
/// controllare, con la sola categoria del rifiuto.
pub fn refused(error: &DaemonError) -> StateFolder {
    match error {
        DaemonError::Platform(cause) if is_wrong_protection(cause) => StateFolder::WrongProtections,
        other => StateFolder::Unreadable(other.kind()),
    }
}

/// Vero per i rifiuti della piattaforma che dicono che una protezione non è
/// quella attesa: proprietario, modalità o ACL, o una protezione che non si
/// può nemmeno verificare.
pub fn is_wrong_protection(error: &PlatformError) -> bool {
    matches!(
        error,
        PlatformError::WrongOwner { .. }
            | PlatformError::WrongMode { .. }
            | PlatformError::AclViolation { .. }
            | PlatformError::UnverifiableProtection { .. }
    )
}

/// Vero per i controlli di `totum doctor` che riguardano la cartella di stato
/// e le sue protezioni: la radice, il suo modo, quello dei file di stato e,
/// su Windows, la nota sulle ACL. Gli altri — identità, configurazione, log,
/// journal, endpoint, avvio automatico — hanno i loro controlli o non
/// riguardano le protezioni.
pub fn is_protection(name: &str) -> bool {
    name == "radice"
        || name.starts_with("radice:")
        || name.ends_with(": modo")
        || name == "protezioni"
}

/// Dalle letture ai controlli, al problema in evidenza e al report.
pub fn compose(inputs: &Inputs) -> Diagnostics {
    let checks = Checks {
        daemon: daemon_check(&inputs.view, inputs.start_failure),
        admin_channel: admin_channel_check(&inputs.view),
        state_folder: state_folder_check(&inputs.state_folder),
        phone_channel: phone_channel_check(&inputs.view, &inputs.channel),
        agents: agents_check(&inputs.view),
        login: login_check(&inputs.login),
    };
    let adapters: Vec<AdapterSummary> = hub_of(&inputs.view)
        .map(|hub| {
            hub.adapters
                .iter()
                .map(|adapter| AdapterSummary {
                    name: name(&adapter.name),
                    state: adapter.state,
                    consecutive_failures: adapter.consecutive_failures,
                })
                .collect()
        })
        .unwrap_or_default();
    let records = inputs.log.as_ref().map(Vec::as_slice).unwrap_or_default();
    let view = DiagnosticsView {
        checked_at_ms: inputs.checked_at_ms,
        app_version: APP_VERSION,
        daemon_version: match &inputs.view {
            DaemonView::Running { hub_version, .. } => version(hub_version),
            _ => None,
        },
        system: System::current(),
        headline: headline(&checks),
        adapters,
        log_available: inputs.log.is_ok(),
        unexpected_stop: log::unexpected_stop(records),
        checks,
    };
    Diagnostics {
        phones: inputs.phones,
        codes: log::codes(records, REPORT_CODES),
        view,
    }
}

fn ok<T>(detail: T) -> Check<T> {
    Check {
        status: Status::Ok,
        detail,
    }
}

fn note<T>(detail: T) -> Check<T> {
    Check {
        status: Status::Note,
        detail,
    }
}

fn warning<T>(detail: T) -> Check<T> {
    Check {
        status: Status::Warning,
        detail,
    }
}

fn failure<T>(detail: T) -> Check<T> {
    Check {
        status: Status::Failure,
        detail,
    }
}

fn daemon_check(view: &DaemonView, start_failure: Option<ErrorKind>) -> Check<DaemonDetail> {
    // Un avvio fallito pesa più di ciò che il canale dice ora: dopo l'errore
    // la vista mostra soltanto un daemon fermo o un endpoint che non risponde.
    if !matches!(view, DaemonView::Running { .. })
        && let Some(kind) = start_failure
    {
        return failure(DaemonDetail::WontStart { kind });
    }
    match view {
        DaemonView::Running { .. } => ok(DaemonDetail::Running),
        DaemonView::Starting => note(DaemonDetail::Starting),
        DaemonView::Stopping => note(DaemonDetail::Stopping),
        DaemonView::Stopped => warning(DaemonDetail::Stopped),
        DaemonView::Error {
            kind: ErrorKind::StateAbsent,
            ..
        } => warning(DaemonDetail::NotSetUp),
        DaemonView::Error { kind, .. } => failure(DaemonDetail::Error { kind: *kind }),
    }
}

fn admin_channel_check(view: &DaemonView) -> Check<AdminChannelDetail> {
    match view {
        DaemonView::Running { .. } => ok(AdminChannelDetail::Reachable),
        DaemonView::Stopped | DaemonView::Starting | DaemonView::Stopping => {
            note(AdminChannelDetail::DaemonStopped)
        }
        DaemonView::Error {
            kind: ErrorKind::StateAbsent,
            ..
        } => note(AdminChannelDetail::NotSetUp),
        DaemonView::Error {
            kind: ErrorKind::Unsupported,
            ..
        } => note(AdminChannelDetail::Unsupported),
        DaemonView::Error {
            kind: ErrorKind::ForeignServer,
            ..
        } => failure(AdminChannelDetail::ForeignAccount),
        DaemonView::Error { kind, .. } => failure(AdminChannelDetail::Unreachable { kind: *kind }),
    }
}

fn state_folder_check(state: &StateFolder) -> Check<StateFolderDetail> {
    match state {
        StateFolder::NotSetUp => note(StateFolderDetail::NotSetUp),
        StateFolder::WrongProtections => failure(StateFolderDetail::WrongProtections),
        StateFolder::Unreadable(kind) => failure(StateFolderDetail::Unreadable { kind: *kind }),
        StateFolder::Checked(checks) => {
            // I file di stato che mancano sono una nota di `doctor`, non un
            // problema: l'unico livello che conta è quello di una protezione
            // sbagliata.
            // `Level` non è ordinato: il rango lo si conta qui.
            let rank = |level: doctor::Level| match level {
                doctor::Level::Ok => 0,
                doctor::Level::Note => 1,
                doctor::Level::Warning => 2,
                doctor::Level::Failure => 3,
            };
            let worst = checks
                .iter()
                .map(|(_, level)| *level)
                .max_by_key(|level| rank(*level))
                .unwrap_or(doctor::Level::Ok);
            match worst {
                doctor::Level::Ok | doctor::Level::Note => ok(StateFolderDetail::OwnerOnly),
                doctor::Level::Warning => warning(StateFolderDetail::WrongProtections),
                doctor::Level::Failure => failure(StateFolderDetail::WrongProtections),
            }
        }
    }
}

fn phone_channel_check(
    view: &DaemonView,
    configured: &Result<ChannelConfigView, ErrorKind>,
) -> Check<PhoneChannelDetail> {
    if let DaemonView::Running { channel, .. } = view {
        return match channel {
            Some(ChannelView::Listening { port }) => {
                ok(PhoneChannelDetail::Listening { port: *port })
            }
            Some(ChannelView::Off) => note(PhoneChannelDetail::Off),
            None => note(PhoneChannelDetail::NotReported),
        };
    }
    match configured {
        Ok(config) if config.enabled => match config.port {
            Some(port) => note(PhoneChannelDetail::Configured { port }),
            None => note(PhoneChannelDetail::Off),
        },
        Ok(_) => note(PhoneChannelDetail::Off),
        Err(kind) => failure(PhoneChannelDetail::Unreadable { kind: *kind }),
    }
}

fn agents_check(view: &DaemonView) -> Check<AgentsDetail> {
    let Some(hub) = hub_of(view) else {
        return note(AgentsDetail::NotRunning);
    };
    if hub.adapters.is_empty() {
        return note(AgentsDetail::None);
    }
    let count = |state: AdapterState| hub.adapters.iter().filter(|a| a.state == state).count();
    let ready = u64::try_from(count(AdapterState::Ready)).unwrap_or(u64::MAX);
    let total = u64::try_from(hub.adapters.len()).unwrap_or(u64::MAX);
    let retrying = u64::try_from(count(AdapterState::Backoff)).unwrap_or(u64::MAX);
    let detail = AgentsDetail::Count {
        ready,
        total,
        retrying,
    };
    // Non tutti pronti: chi aspetta un nuovo tentativo è un avvertimento, e
    // lo è anche chi sta ancora avviando quando gli altri sono già pronti.
    if ready == total {
        ok(detail)
    } else {
        warning(detail)
    }
}

fn login_check(login: &Result<AutostartView, ErrorKind>) -> Check<LoginDetail> {
    let view = match login {
        Err(kind) => return failure(LoginDetail::Unreadable { kind: *kind }),
        Ok(view) => view,
    };
    let failed = [&view.daemon, &view.app]
        .into_iter()
        .find_map(|part| match part {
            PartView::Failed { kind, .. } => Some(*kind),
            _ => None,
        });
    if let Some(kind) = failed {
        return failure(LoginDetail::Unreadable { kind });
    }
    if view.partial {
        return warning(LoginDetail::Partial);
    }
    // Anche l'agente del daemon, su macOS in pacchetto (DA7e), si spegne
    // dalle impostazioni di sistema, e separatamente dall'applicazione.
    if matches!(view.daemon, PartView::RequiresApproval)
        || matches!(view.app, PartView::RequiresApproval)
    {
        return warning(LoginDetail::RequiresApproval);
    }
    if view.enabled {
        return ok(LoginDetail::On);
    }
    match &view.daemon {
        PartView::Unavailable { reason } => note(LoginDetail::Unavailable { reason: *reason }),
        _ => note(LoginDetail::Off),
    }
}

/// Il problema più grave fra i controlli, nell'ordine di gravità: le
/// protezioni della cartella di stato, poi un daemon che non parte, poi uno
/// che non si può leggere, poi il daemon fermo, poi un agente che aspetta un
/// nuovo tentativo. Il canale spento e l'avvio al login non sono problemi in
/// evidenza: sono scelte, con la loro riga e la loro pagina.
fn headline(checks: &Checks) -> Headline {
    if let StateFolderDetail::WrongProtections = checks.state_folder.detail {
        return Headline::StateProtections;
    }
    match checks.daemon.detail {
        DaemonDetail::WontStart { kind } => return Headline::DaemonWontStart { kind },
        DaemonDetail::Error { kind } => return Headline::DaemonError { kind },
        DaemonDetail::Stopped | DaemonDetail::NotSetUp => return Headline::DaemonStopped,
        DaemonDetail::Running | DaemonDetail::Starting | DaemonDetail::Stopping => {}
    }
    if let AgentsDetail::Count {
        ready,
        total,
        retrying,
    } = checks.agents.detail
        && ready < total
    {
        return Headline::AgentBackoff { retrying };
    }
    Headline::None
}

fn hub_of(view: &DaemonView) -> Option<&HubView> {
    match view {
        DaemonView::Running { hub: Some(hub), .. } => Some(hub),
        _ => None,
    }
}

/// Un nome di adapter che può uscire dall'applicazione: è quello della tabella
/// chiusa, cioè un codice del log — minuscole, cifre, `.`, `-` e `_`. Altro
/// non è un nome che Totum riconosce.
pub fn name(value: &str) -> String {
    totum_daemon::diagnostics::LogCode::new(value)
        .map(|code| code.as_str().to_owned())
        .unwrap_or_else(|_| "unknown".to_owned())
}

/// Una versione che può uscire dall'applicazione: comincia con una cifra e
/// continua con lettere, cifre, `.`, `-` e `+`, come una versione semantica.
/// Altro — un nome, un percorso — non è una versione, e non esce.
pub fn version(value: &str) -> Option<String> {
    let first = value.chars().next()?;
    (value.len() <= 32 && first.is_ascii_digit())
        .then(|| value.to_owned())
        .filter(|version| {
            version.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '+')
            }) && !version.contains("..")
        })
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
