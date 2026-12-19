//! Eventi del log del daemon residente (D16, AD-058).
//!
//! [`Diagnostics`] è la libreria di D10; questo modulo è il suo collegamento
//! al processo residente, con le regole della specifica:
//!
//! - [`LogService::start`] apre il log subito dopo il lock e la verifica
//!   della radice, scrive l'eventuale arresto inatteso dell'esecuzione
//!   precedente e affida l'oggetto a un thread dedicato, che ne resta l'unico
//!   proprietario. Chi produce un evento riceve un [`EventLog`], un canale
//!   verso quel thread: nessuna scrittura avviene nel thread di chi lo produce
//!   e quindi mai sotto il lock di un altro componente. Il tempo è quello
//!   dell'hub, letto quando l'evento viene prodotto;
//! - una scrittura che fallisce non ferma mai il daemon: l'errore è contato e
//!   riportato una sola volta su standard error, e i record seguenti si
//!   tentano di nuovo. Un'apertura che fallisce lascia il daemon senza log:
//!   l'errore torna al chiamante, che lo segnala e non ha alcun `EventLog`;
//! - [`Event::Stopped`] è l'ultimo record del processo: [`LogService::finish`]
//!   lo scrive, attende che il thread l'abbia scritto e chiude; quel che
//!   arriva dopo non viene scritto;
//! - la lettura non passa dal thread: [`EventLog::read`] e [`read_stopped`]
//!   leggono i file dalla radice, con lo stesso filtro di livello e lo stesso
//!   limite, e restituiscono il corpo `logRecords` del contratto.
//!
//! Un evento porta un codice della tabella di D16, il suo livello e al più un
//! identificativo opaco — il nome dell'adapter o l'identificativo di un
//! controller —, mai testo libero, percorsi, porte o impronte: non esiste un
//! costruttore che accetti altro.

use std::fmt;
use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use totum_contract::limits;
use totum_contract::surface_a::LogRecord;
pub use totum_contract::surface_a::{LogLevel, LogMinLevel, LogRecords};

use super::{Diagnostics, DiagnosticsError, Id, Level, LogCode, Record, StoredRecord};
use crate::platform::{self, PlatformError, SharedRoot, VerifiedRoot};

/// Attesa fra due controlli della fine del thread del log nella chiusura.
const RELEASE_POLL: Duration = Duration::from_millis(10);

/// I limiti di un `readLog` del contratto con i nomi di chi legge: il
/// predefinito di `limit` e il suo massimo.
pub use totum_contract::limits::{
    DEFAULT_LOG_RECORDS as DEFAULT_LIMIT, MAX_LOG_RECORDS as MAX_LIMIT,
};

/// Evento del daemon residente che viene scritto nel log.
///
/// Ogni variante è una riga della tabella dei codici di D16: il codice e il
/// livello sono fissi, e l'identificativo è quello della tabella chiusa degli
/// adapter oppure l'identificativo opaco di un controller nel registro.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Prontezza raggiunta.
    Started,
    /// Arresto ordinato completato: l'ultimo record del processo.
    Stopped,
    /// `shutdown` dal canale amministrativo oppure un segnale.
    StopRequested,
    /// All'avvio, l'ultimo record conservato dell'esecuzione precedente non è
    /// `daemon.stopped`.
    UncleanStop,
    /// Errore che termina il residente dopo la prontezza.
    Fatal,
    /// Scrittura del journal fallita.
    JournalWriteFailed,
    /// Listener TLS aperto.
    ChannelListening,
    /// Listener TLS non aperto: oggi impedisce l'avvio.
    ChannelBindFailed,
    /// Processo dell'adapter avviato.
    AdapterStarted(String),
    /// Adapter pronto.
    AdapterReady(String),
    /// Uscita non richiesta dell'adapter.
    AdapterExited(String),
    /// L'adapter attende un nuovo tentativo.
    AdapterBackoff(String),
    /// Controller collegato al canale.
    ControllerConnected(String),
    /// Controller scollegato dal canale.
    ControllerDisconnected(String),
    /// Controller revocato.
    ControllerRevoked(String),
    /// Finestra di pairing aperta.
    PairingOpened,
    /// Pairing confermato, con l'identificativo del controller associato.
    PairingConfirmed(String),
    /// Pairing rifiutato o annullato.
    PairingDeclined,
    /// Finestra di pairing scaduta.
    PairingExpired,
    /// Modifica amministrativa applicata: abilitazione, disabilitazione,
    /// grant, policy, canale o — da N2 — elenco dei progetti.
    AdminChanged(Change),
    /// Una sessione è nata da un avvio dal controller e il primo prompt è
    /// stato preso in carico (N3, AD-059).
    SessionStarted(SessionStart),
    /// Un avvio dal controller è concluso con un fallimento certo (N3).
    SessionStartFailed(SessionStart),
    /// Un avvio dal controller è concluso con esito incerto: dichiarato
    /// dall'adapter, per una violazione di provenienza o per la perdita
    /// dell'adapter con l'avvio in corso (N3).
    SessionStartUncertain(SessionStart),
}

/// Identificativi di un avvio di sessione dal controller (N3, AD-059): chi
/// ha avviato, l'adapter, il progetto dell'elenco e la sessione, se è nata.
/// Mai il percorso della cartella né il prompt, che non hanno un posto nel
/// record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionStart {
    /// Identificativo opaco del controller nel registro.
    pub controller: String,
    /// Nome dell'adapter nella tabella chiusa.
    pub adapter: String,
    /// Identificativo `prj.…` del progetto nell'elenco.
    pub project: String,
    /// Identificatore Totum della sessione, quando l'esito ne dichiara una.
    pub session: Option<String>,
}

/// Ciò che una modifica amministrativa ha cambiato. Gli identificativi sono
/// gli unici che il record porta: una policy e il canale non hanno soggetto.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Il nome nella tabella chiusa degli adapter, per abilitazione e
    /// disabilitazione.
    Adapter(String),
    /// L'identificativo del controller nel registro, per nome, grant,
    /// abilitazione e disabilitazione di `local-test`.
    Controller(String),
    /// La policy locale.
    Policy,
    /// L'ascolto del canale del controller.
    Channel,
    /// L'identificativo del progetto nell'elenco dei progetti consentiti, per
    /// un'aggiunta o una rimozione (N2, AD-059). Mai il percorso.
    Project(String),
}

impl Event {
    /// Un evento per ogni codice della tabella di D16, senza identificativi.
    pub const ALL: [Event; 22] = [
        Event::Started,
        Event::Stopped,
        Event::StopRequested,
        Event::UncleanStop,
        Event::Fatal,
        Event::JournalWriteFailed,
        Event::ChannelListening,
        Event::ChannelBindFailed,
        Event::AdapterStarted(String::new()),
        Event::AdapterReady(String::new()),
        Event::AdapterExited(String::new()),
        Event::AdapterBackoff(String::new()),
        Event::ControllerConnected(String::new()),
        Event::ControllerDisconnected(String::new()),
        Event::ControllerRevoked(String::new()),
        Event::PairingOpened,
        Event::PairingConfirmed(String::new()),
        Event::PairingDeclined,
        Event::PairingExpired,
        Event::SessionStarted(SessionStart {
            controller: String::new(),
            adapter: String::new(),
            project: String::new(),
            session: None,
        }),
        Event::SessionStartFailed(SessionStart {
            controller: String::new(),
            adapter: String::new(),
            project: String::new(),
            session: None,
        }),
        Event::SessionStartUncertain(SessionStart {
            controller: String::new(),
            adapter: String::new(),
            project: String::new(),
            session: None,
        }),
    ];

    pub const STARTED: &'static str = "daemon.started";
    pub const STOPPED: &'static str = "daemon.stopped";
    pub const STOP_REQUESTED: &'static str = "daemon.stop_requested";
    pub const UNCLEAN_STOP: &'static str = "daemon.unclean_stop";
    pub const FATAL: &'static str = "daemon.fatal";
    pub const JOURNAL_WRITE_FAILED: &'static str = "journal.write_failed";
    pub const CHANNEL_LISTENING: &'static str = "channel.listening";
    pub const CHANNEL_BIND_FAILED: &'static str = "channel.bind_failed";
    pub const ADAPTER_STARTED: &'static str = "adapter.started";
    pub const ADAPTER_READY: &'static str = "adapter.ready";
    pub const ADAPTER_EXITED: &'static str = "adapter.exited";
    pub const ADAPTER_BACKOFF: &'static str = "adapter.backoff";
    pub const CONTROLLER_CONNECTED: &'static str = "controller.connected";
    pub const CONTROLLER_DISCONNECTED: &'static str = "controller.disconnected";
    pub const CONTROLLER_REVOKED: &'static str = "controller.revoked";
    pub const PAIRING_OPENED: &'static str = "pairing.opened";
    pub const PAIRING_CONFIRMED: &'static str = "pairing.confirmed";
    pub const PAIRING_DECLINED: &'static str = "pairing.declined";
    pub const PAIRING_EXPIRED: &'static str = "pairing.expired";
    pub const ADMIN_CHANGED: &'static str = "admin.changed";
    pub const SESSION_STARTED: &'static str = "session.started";
    pub const SESSION_START_FAILED: &'static str = "session.start_failed";
    pub const SESSION_START_UNCERTAIN: &'static str = "session.start_uncertain";

    /// I codici della tabella, per chi li confronta con un record letto.
    pub const CODES: [&'static str; 22] = [
        Self::STARTED,
        Self::STOPPED,
        Self::STOP_REQUESTED,
        Self::UNCLEAN_STOP,
        Self::FATAL,
        Self::JOURNAL_WRITE_FAILED,
        Self::CHANNEL_LISTENING,
        Self::CHANNEL_BIND_FAILED,
        Self::ADAPTER_STARTED,
        Self::ADAPTER_READY,
        Self::ADAPTER_EXITED,
        Self::ADAPTER_BACKOFF,
        Self::CONTROLLER_CONNECTED,
        Self::CONTROLLER_DISCONNECTED,
        Self::CONTROLLER_REVOKED,
        Self::PAIRING_OPENED,
        Self::PAIRING_CONFIRMED,
        Self::PAIRING_DECLINED,
        Self::PAIRING_EXPIRED,
        Self::SESSION_STARTED,
        Self::SESSION_START_FAILED,
        Self::SESSION_START_UNCERTAIN,
    ];

    /// Il codice stabile, come compare nel record.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Started => Self::STARTED,
            Self::Stopped => Self::STOPPED,
            Self::StopRequested => Self::STOP_REQUESTED,
            Self::UncleanStop => Self::UNCLEAN_STOP,
            Self::Fatal => Self::FATAL,
            Self::JournalWriteFailed => Self::JOURNAL_WRITE_FAILED,
            Self::ChannelListening => Self::CHANNEL_LISTENING,
            Self::ChannelBindFailed => Self::CHANNEL_BIND_FAILED,
            Self::AdapterStarted(_) => Self::ADAPTER_STARTED,
            Self::AdapterReady(_) => Self::ADAPTER_READY,
            Self::AdapterExited(_) => Self::ADAPTER_EXITED,
            Self::AdapterBackoff(_) => Self::ADAPTER_BACKOFF,
            Self::ControllerConnected(_) => Self::CONTROLLER_CONNECTED,
            Self::ControllerDisconnected(_) => Self::CONTROLLER_DISCONNECTED,
            Self::ControllerRevoked(_) => Self::CONTROLLER_REVOKED,
            Self::PairingOpened => Self::PAIRING_OPENED,
            Self::PairingConfirmed(_) => Self::PAIRING_CONFIRMED,
            Self::PairingDeclined => Self::PAIRING_DECLINED,
            Self::PairingExpired => Self::PAIRING_EXPIRED,
            Self::AdminChanged(_) => Self::ADMIN_CHANGED,
            Self::SessionStarted(_) => Self::SESSION_STARTED,
            Self::SessionStartFailed(_) => Self::SESSION_START_FAILED,
            Self::SessionStartUncertain(_) => Self::SESSION_START_UNCERTAIN,
        }
    }

    /// Il livello fissato dalla tabella.
    pub fn level(&self) -> Level {
        match self {
            Self::AdapterExited(_)
            | Self::AdapterBackoff(_)
            | Self::UncleanStop
            | Self::SessionStartFailed(_)
            | Self::SessionStartUncertain(_) => Level::Warn,
            Self::Fatal | Self::JournalWriteFailed | Self::ChannelBindFailed => Level::Error,
            _ => Level::Info,
        }
    }

    /// Il record da scrivere: livello, codice e l'identificativo dell'evento.
    ///
    /// Un identificativo che non rispetta il formato del log — e quindi non
    /// può essere né un nome della tabella né un identificativo del registro —
    /// è rifiutato qui, prima di toccare il file.
    pub fn record(&self) -> Result<Record, DiagnosticsError> {
        let mut record = Record::new(self.level(), LogCode::new(self.code())?);
        // Un avvio di sessione (N3) porta fino a quattro identificativi, uno
        // per campo: controller, adapter, progetto e — se è nata — la sessione.
        // Un identificativo fuori formato è rifiutato prima di toccare il file:
        // un percorso o un prompt non possono diventare un record.
        if let Self::SessionStarted(start)
        | Self::SessionStartFailed(start)
        | Self::SessionStartUncertain(start) = self
        {
            let record = record
                .with_controller(Id::new(start.controller.clone())?)
                .with_adapter(Id::new(start.adapter.clone())?)
                .with_project(Id::new(start.project.clone())?);
            return Ok(match &start.session {
                Some(session) => record.with_session(Id::new(session.clone())?),
                None => record,
            });
        }
        let (field, value) = match self {
            Self::AdapterStarted(name)
            | Self::AdapterReady(name)
            | Self::AdapterExited(name)
            | Self::AdapterBackoff(name)
            | Self::AdminChanged(Change::Adapter(name)) => (Field::Adapter, Some(name)),
            Self::ControllerConnected(id)
            | Self::ControllerDisconnected(id)
            | Self::ControllerRevoked(id)
            | Self::PairingConfirmed(id)
            | Self::AdminChanged(Change::Controller(id)) => (Field::Controller, Some(id)),
            Self::AdminChanged(Change::Project(id)) => (Field::Project, Some(id)),
            _ => (Field::Adapter, None),
        };
        if let Some(value) = value {
            let id = Id::new(value.clone())?;
            record = match field {
                Field::Adapter => record.with_adapter(id),
                Field::Controller => record.with_controller(id),
                Field::Project => record.with_project(id),
            };
        }
        Ok(record)
    }
}

/// Identificativo che un evento porta nella tabella di D16.
#[derive(Clone, Copy, Debug)]
enum Field {
    Adapter,
    Controller,
    Project,
}

/// Come l'esecuzione precedente del daemon si è conclusa, letta dal log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviousStop {
    /// Il log non conserva record del daemon: prima esecuzione, oppure
    /// soltanto modifiche applicate a daemon fermo.
    None,
    /// L'ultimo record del daemon è `daemon.stopped`.
    Orderly,
    /// L'ultimo record del daemon è qualsiasi altro codice.
    Unclean,
}

/// Legge dal log come si è conclusa l'esecuzione precedente del daemon (D16):
/// `daemon.unclean_stop` si scrive soltanto per [`PreviousStop::Unclean`].
///
/// L'ultimo record è quello del daemon: si saltano i codici che anche un
/// processo non residente scrive con il daemon fermo — una modifica
/// amministrativa dalla CLI o dall'applicazione desktop, una revoca a daemon
/// fermo —, perché non dicono come l'esecuzione si è conclusa e seguono
/// soltanto uno stop o una caduta.
pub fn previous_stop(diagnostics: &Diagnostics) -> Result<PreviousStop, DiagnosticsError> {
    let Some(last) =
        diagnostics.last_retained(|record| !written_while_stopped(record.code().as_str()))?
    else {
        return Ok(PreviousStop::None);
    };
    Ok(if last.record().code().as_str() == Event::STOPPED {
        PreviousStop::Orderly
    } else {
        PreviousStop::Unclean
    })
}

/// Vero per i codici che la CLI o l'applicazione desktop scrivono nel log
/// della radice con il daemon fermo.
fn written_while_stopped(code: &str) -> bool {
    code == Event::ADMIN_CHANGED || code == Event::CONTROLLER_REVOKED
}

/// Ciò che il thread del log riceve: un record da scrivere, l'ultimo record —
/// dopo il quale il thread termina — oppure la barriera di
/// [`EventLog::flush`].
enum Entry {
    Record { at: SystemTime, event: Event },
    Close { at: SystemTime, event: Event },
    Reached { done: SyncSender<()> },
}

#[derive(Debug)]
struct Shared {
    entries: Sender<Entry>,
    /// Vero da [`LogService::finish`]: da lì [`EventLog::record`] lascia
    /// perdere ogni evento, e l'ultimo record arriva al thread con un
    /// messaggio suo.
    closing: Arc<AtomicBool>,
    root: SharedRoot,
}

/// Canale verso il proprietario dell'oggetto [`Diagnostics`]: si clona fra
/// i componenti e non scrive mai nel thread di chi lo usa.
#[derive(Clone, Debug)]
pub struct EventLog(Arc<Shared>);

impl EventLog {
    /// Affida un evento al thread del log, con il tempo dell'hub letto adesso.
    ///
    /// Non fallisce e non blocca: con il thread terminato o durante la
    /// chiusura l'evento è lasciato perdere, perché un log che non c'è non
    /// può cambiare il comportamento di nessun componente.
    pub fn record(&self, event: Event) {
        if self.0.closing.load(Ordering::Acquire) {
            return;
        }
        let _ = self.0.entries.send(Entry::Record {
            at: SystemTime::now(),
            event,
        });
    }

    /// Attende che il thread abbia scritto ogni evento affidato finora.
    ///
    /// Vero quando la barriera è stata raggiunta entro `timeout`; falso se il
    /// thread è terminato o non ha fatto in tempo. Serve a chi deve dichiarare
    /// uno stato osservabile — la prontezza — soltanto dopo che il log lo
    /// racconta.
    pub fn flush(&self, timeout: Duration) -> bool {
        let (done, reached) = mpsc::sync_channel(1);
        if self.0.entries.send(Entry::Reached { done }).is_err() {
            return false;
        }
        reached.recv_timeout(timeout).is_ok()
    }

    /// Gli ultimi record conservati che superano il livello minimo, letti
    /// dalla radice senza passare dal thread: è il corpo di `logRecords`.
    pub fn read(&self, limit: u32, min_level: LogMinLevel) -> Result<LogRecords, DiagnosticsError> {
        select(self.0.root.verified_root(), limit, min_level)
    }
}

/// Il corpo `logRecords` come documento JSON, per chi — la CLI con `--json` —
/// non ha una dipendenza dai documenti.
pub fn document(records: &LogRecords) -> Result<String, DiagnosticsError> {
    serde_json::to_string(records).map_err(DiagnosticsError::Encode)
}

/// Ultimi record conservati che superano `min_level`, al più `limit` dal più
/// vecchio al più recente, nella forma del contratto.
fn select(
    root: &VerifiedRoot,
    limit: u32,
    min_level: LogMinLevel,
) -> Result<LogRecords, DiagnosticsError> {
    let minimum = match min_level {
        LogMinLevel::Info => Level::Info,
        LogMinLevel::Warn => Level::Warn,
        LogMinLevel::Error => Level::Error,
    };
    let (stored, dropped) = super::read_filtered(
        root,
        usize::try_from(limit).unwrap_or(usize::MAX),
        |record| record.level().at_least(minimum),
    )?;
    Ok(LogRecords {
        records: stored.iter().map(view).collect(),
        truncated: dropped > 0,
    })
}

/// La vista del contratto di un record letto.
fn view(stored: &StoredRecord) -> LogRecord {
    let record = stored.record();
    let text = |id: Option<&Id>| id.map(|id| id.as_str().to_owned());
    LogRecord {
        timestamp_ms: stored.timestamp_ms(),
        level: match record.level() {
            Level::Error => totum_contract::surface_a::LogLevel::Error,
            Level::Warn => totum_contract::surface_a::LogLevel::Warn,
            Level::Info => totum_contract::surface_a::LogLevel::Info,
            Level::Debug => totum_contract::surface_a::LogLevel::Debug,
        },
        code: record.code().as_str().to_owned(),
        session: text(record.session()),
        request: text(record.request()),
        controller: text(record.controller()),
        adapter: text(record.adapter()),
        project: text(record.project()),
    }
}

/// Il log del processo residente: l'oggetto `Diagnostics` con il thread che
/// lo possiede.
///
/// Si ottiene soltanto da [`LogService::start`]. [`LogService::log`] consegna
/// il canale da dare ai componenti; [`LogService::finish`] scrive l'ultimo
/// record e chiude.
pub struct LogService {
    log: EventLog,
    thread: Option<JoinHandle<()>>,
}

impl fmt::Debug for LogService {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LogService")
            .field(
                "running",
                &self.thread.as_ref().is_some_and(|t| !t.is_finished()),
            )
            .finish()
    }
}

impl LogService {
    /// Apre il log della radice, scrive l'arresto inatteso dell'esecuzione
    /// precedente e avvia il thread che lo possiede.
    ///
    /// È chiamata subito dopo il lock e la verifica della radice, prima del
    /// journal. Un'apertura che fallisce — un oggetto estraneo con un nome
    /// riservato, protezioni errate — è l'errore restituito: il chiamante
    /// prosegue senza log. L'eventuale `daemon.unclean_stop` è scritto qui,
    /// prima di `daemon.started`, e una sua scrittura fallita è soltanto
    /// riportata, come ogni scrittura del log.
    pub fn start(root: SharedRoot, now: SystemTime) -> Result<Self, DiagnosticsError> {
        let diagnostics = Diagnostics::open(root.clone(), now)?;
        let mut writer = Writer {
            diagnostics,
            failures: 0,
            reported: false,
        };
        match previous_stop(&writer.diagnostics) {
            Ok(PreviousStop::Unclean) => writer.write(now, &Event::UncleanStop),
            Ok(PreviousStop::Orderly | PreviousStop::None) => {}
            Err(error) => writer.failed(&error),
        }
        let (entries, inbox) = mpsc::channel();
        let closing = Arc::new(AtomicBool::new(false));
        let thread = thread::Builder::new()
            .name("totum-log".to_owned())
            .spawn(move || {
                serve(writer, inbox);
            })
            .map_err(|error| {
                DiagnosticsError::Io(io::Error::other(format!(
                    "thread del log non creato: {error}"
                )))
            })?;
        Ok(Self {
            log: EventLog(Arc::new(Shared {
                entries,
                closing,
                root,
            })),
            thread: Some(thread),
        })
    }

    /// Il canale verso il thread del log, da dare ai componenti.
    pub fn log(&self) -> EventLog {
        self.log.clone()
    }

    /// Scrive `last` come ultimo record del processo e attende che il thread
    /// lo abbia scritto, al più fino a `deadline`.
    ///
    /// Dopo `last` il thread termina e nessun altro evento viene scritto,
    /// qualunque ne arrivi: gli eventi affidati prima sono scritti prima,
    /// perché l'ultimo record viaggia nella stessa coda. L'esito dice
    /// soltanto se il thread è terminato entro la scadenza con il record
    /// affidato: una scrittura fallita è riportata dal thread e non è un
    /// errore per il chiamante.
    pub fn finish(mut self, last: Event, deadline: Instant) -> bool {
        // Da qui [`EventLog::record`] non accetta più nulla: ciò che era già
        // in coda resta, e l'ultimo record lo segue nella stessa coda.
        self.log.0.closing.store(true, Ordering::Release);
        let handed = self
            .log
            .0
            .entries
            .send(Entry::Close {
                at: SystemTime::now(),
                event: last,
            })
            .is_ok();
        let thread = self.thread.take();
        drop(self);
        let Some(thread) = thread else {
            return false;
        };
        while !thread.is_finished() {
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(RELEASE_POLL);
        }
        handed && thread.join().is_ok()
    }
}

/// Chi scrive: l'unico proprietario dell'oggetto, con il conteggio delle
/// scritture fallite.
struct Writer {
    diagnostics: Diagnostics,
    failures: u64,
    reported: bool,
}

impl Writer {
    /// Scrive un record e non restituisce mai un errore: una scrittura
    /// fallita è contata e riportata una sola volta, i record seguenti si
    /// tentano di nuovo.
    fn write(&mut self, at: SystemTime, event: &Event) {
        let written = event
            .record()
            .and_then(|record| self.diagnostics.write(at, &record));
        if let Err(error) = written {
            self.failed(&error);
        }
    }

    fn failed(&mut self, error: &DiagnosticsError) {
        self.failures = self.failures.saturating_add(1);
        if self.reported {
            return;
        }
        self.reported = true;
        // Scritto senza poter andare in panico: uno standard error chiuso non
        // deve fermare il thread del log.
        let _ = writeln!(
            io::stderr().lock(),
            "totum-daemon: scrittura del log fallita: {error}; il daemon continua e i record seguenti si tentano di nuovo"
        );
    }
}

/// Il ciclo del thread del log: un evento dopo l'altro, in ordine di arrivo,
/// finché non arriva l'ultimo record — che è scritto e chiude il thread — o
/// non restano mittenti.
fn serve(mut writer: Writer, inbox: Receiver<Entry>) {
    while let Ok(entry) = inbox.recv() {
        match entry {
            Entry::Record { at, event } => writer.write(at, &event),
            Entry::Close { at, event } => {
                writer.write(at, &event);
                break;
            }
            Entry::Reached { done } => {
                let _ = done.send(());
            }
        }
    }
}

/// Scrive un evento nel log della radice da un processo che detiene il lock
/// esclusivo e non è il daemon residente: la CLI o l'applicazione desktop
/// dopo una modifica amministrativa a daemon fermo.
///
/// Il log si apre, riceve il record e si chiude sotto lo stesso lock. Un
/// errore — il log non si apre o non si scrive — non annulla ciò che il
/// chiamante ha già applicato: gli spetta deciderne la segnalazione.
pub fn record_here(
    root: &SharedRoot,
    now: SystemTime,
    event: &Event,
) -> Result<(), DiagnosticsError> {
    let mut diagnostics = Diagnostics::open(root.clone(), now)?;
    diagnostics.write(now, &event.record()?)
}

/// Come [`record_here`], con una scrittura fallita segnalata su standard
/// error e senza esito per il chiamante: è per la libreria che ha appena
/// applicato e pubblicato una modifica e non ha nessuno a cui restituire
/// l'esito del log. La modifica resta applicata.
pub fn note_here(root: &SharedRoot, event: &Event) {
    if let Err(error) = record_here(root, SystemTime::now(), event) {
        // Scritto senza poter andare in panico: uno standard error chiuso non
        // deve trasformare un log non scrivibile in un errore per chi ha
        // appena applicato la modifica.
        let _ = writeln!(
            io::stderr().lock(),
            "log del daemon non scritto dopo la modifica applicata: {error}; la modifica resta applicata"
        );
    }
}

/// Perché una lettura a daemon fermo non riesce.
#[derive(Debug)]
pub enum ReadError {
    /// La radice di stato non si risolve, si verifica o si blocca: con il
    /// lock detenuto dal daemon, il chiamante doveva passare da `readLog`.
    Platform(PlatformError),
    /// Il log non si apre o non si legge.
    Log(DiagnosticsError),
}

impl fmt::Display for ReadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Platform(error) => write!(formatter, "{error}"),
            Self::Log(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for ReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Platform(error) => Some(error),
            Self::Log(error) => Some(error),
        }
    }
}

/// Legge il log con il daemon fermo: apre `Diagnostics` sotto il lock
/// esclusivo della radice di stato dell'account, legge e chiude.
///
/// Senza radice di stato non c'è nulla da leggere e non viene creato nulla.
/// Il lock è richiesto senza attesa: se un altro processo lo detiene — il
/// daemon in esecuzione — l'errore lo dice e la lettura passa da `readLog`.
pub fn read_stopped(limit: u32, min_level: LogMinLevel) -> Result<LogRecords, ReadError> {
    let nominal = platform::state_root().map_err(ReadError::Platform)?;
    if platform::open_root_readonly(&nominal)
        .map_err(ReadError::Platform)?
        .is_none()
    {
        return Ok(LogRecords {
            records: Vec::new(),
            truncated: false,
        });
    }
    let verified = platform::prepare_root(&nominal).map_err(ReadError::Platform)?;
    let locked = platform::lock(verified).map_err(ReadError::Platform)?;
    read_locked(&locked.share(), limit, min_level).map_err(ReadError::Log)
}

/// Come [`read_stopped`], su una radice già bloccata dal chiamante: apre il
/// log — con la sua retention —, legge e chiude.
pub fn read_locked(
    root: &SharedRoot,
    limit: u32,
    min_level: LogMinLevel,
) -> Result<LogRecords, DiagnosticsError> {
    let diagnostics = Diagnostics::open(root.clone(), SystemTime::now())?;
    drop(diagnostics);
    select(root.verified_root(), limit, min_level)
}

/// Il corpo `logRecords` sta in un messaggio del contratto; se i record letti
/// lo superano, i più vecchi vengono tolti finché ci sta e `truncated` lo
/// dichiara. Nessun record è mai riportato a metà.
pub fn fit(mut records: LogRecords) -> LogRecords {
    let budget = limits::MAX_MESSAGE_BYTES - 1024;
    while !matches!(serde_json::to_vec(&records), Ok(ref bytes) if bytes.len() <= budget) {
        match records.records.first() {
            Some(_) => {
                records.records.remove(0);
                records.truncated = true;
            }
            None => break,
        }
    }
    records
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicU32;
    use std::time::UNIX_EPOCH;

    use totum_contract::surface_a::LogLevel;

    /// Radice di prova temporanea sotto `target`, come le altre prove di
    /// libreria del crate. La radice di stato è una directory figlia, che
    /// `platform` crea con la sua protezione.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let base = Path::new(env!("CARGO_MANIFEST_DIR"))
                .ancestors()
                .nth(2)
                .expect("radice del workspace")
                .join("target/d16-events-tests");
            std::fs::create_dir_all(&base).expect("directory di prova");
            let path = base.join(format!(
                "{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir(&path).expect("directory di prova");
            Self(path)
        }

        fn state(&self) -> PathBuf {
            self.0.join("state")
        }

        fn shared(&self) -> SharedRoot {
            let verified = platform::prepare_root(&self.state()).expect("radice verificata");
            platform::lock(verified).expect("lock della radice").share()
        }

        fn log_file(&self) -> PathBuf {
            self.state().join(super::super::CURRENT_FILE)
        }

        /// I codici di tutti i record conservati, letti senza lock.
        fn codes(&self) -> Vec<String> {
            let root = platform::open_root_readonly(&self.state())
                .expect("radice")
                .expect("radice presente");
            super::super::read_retained(&root, 1_000)
                .expect("lettura")
                .iter()
                .map(|stored| stored.record().code().as_str().to_owned())
                .collect()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn elevated() -> bool {
        platform::is_elevated().expect("elevazione")
    }

    fn patience() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }

    #[test]
    fn an_administrative_change_names_its_subject_in_its_own_field() {
        // N2 (AD-059): la modifica all'elenco dei progetti porta
        // l'identificativo del progetto nel campo `project` — mai il percorso,
        // che un identificativo fuori formato rende impossibile da scrivere.
        let project = Event::AdminChanged(Change::Project("prj.5e1d9c4b7a3028f6".to_owned()));
        let record = project.record().expect("record");
        assert_eq!(record.level(), Level::Info);
        assert_eq!(record.code().as_str(), Event::ADMIN_CHANGED);
        assert_eq!(
            record.project().map(Id::as_str),
            Some("prj.5e1d9c4b7a3028f6")
        );
        assert!(
            record.adapter().is_none()
                && record.controller().is_none()
                && record.session().is_none()
                && record.request().is_none(),
            "un solo identificativo: quello del progetto"
        );
        assert!(matches!(
            Event::AdminChanged(Change::Project("/Users/x/totum-daemon".to_owned())).record(),
            Err(DiagnosticsError::InvalidId)
        ));

        let adapter = Event::AdminChanged(Change::Adapter("reference".to_owned()))
            .record()
            .expect("record");
        assert_eq!(adapter.adapter().map(Id::as_str), Some("reference"));
        assert!(adapter.project().is_none());
        let controller = Event::AdminChanged(Change::Controller("ctrl-1".to_owned()))
            .record()
            .expect("record");
        assert_eq!(controller.controller().map(Id::as_str), Some("ctrl-1"));
        assert!(controller.project().is_none());
        for subject in [
            Event::AdminChanged(Change::Policy),
            Event::AdminChanged(Change::Channel),
        ] {
            let record = subject.record().expect("record");
            assert!(
                record.adapter().is_none()
                    && record.controller().is_none()
                    && record.project().is_none()
            );
        }
    }

    /// Un avvio con tutti gli identificativi, come lo produce l'hub.
    fn session_start() -> SessionStart {
        SessionStart {
            controller: "aa".repeat(16),
            adapter: "reference".to_owned(),
            project: "prj.5e1d9c4b7a3028f6".to_owned(),
            session: Some("totum.session.4".to_owned()),
        }
    }

    fn started(start: &SessionStart) -> Event {
        Event::SessionStarted(start.clone())
    }

    #[test]
    fn every_code_of_the_table_is_a_valid_log_code_with_its_level_and_identifier() {
        let mut codes = std::collections::BTreeSet::new();
        assert_eq!(Event::ALL.len(), Event::CODES.len());
        for (event, expected) in Event::ALL.iter().zip(Event::CODES) {
            let code = event.code();
            assert_eq!(code, expected, "ogni evento ha il suo codice nella tabella");
            // Il codice è valido per `LogCode` ed è unico nella tabella.
            LogCode::new(code).unwrap_or_else(|error| panic!("{code}: {error}"));
            assert!(codes.insert(code), "codice ripetuto: {code}");
            // Senza identificativo l'evento porta livello e codice; con un
            // identificativo vuoto il record è rifiutato, perché un
            // identificativo non può mancare a metà.
            match event.record() {
                Ok(record) => {
                    assert_eq!(record.level(), event.level(), "{code}");
                    assert_eq!(record.code().as_str(), code);
                    assert!(
                        record.adapter().is_none() && record.controller().is_none(),
                        "{code}: senza identificativo non ne porta"
                    );
                    assert!(
                        record.session().is_none()
                            && record.request().is_none()
                            && record.project().is_none(),
                        "{code}: la tabella usa soltanto adapter e controller"
                    );
                }
                Err(DiagnosticsError::InvalidId) => assert!(
                    matches!(
                        event,
                        Event::AdapterStarted(_)
                            | Event::AdapterReady(_)
                            | Event::AdapterExited(_)
                            | Event::AdapterBackoff(_)
                            | Event::ControllerConnected(_)
                            | Event::ControllerDisconnected(_)
                            | Event::ControllerRevoked(_)
                            | Event::PairingConfirmed(_)
                            | Event::AdminChanged(_)
                            | Event::SessionStarted(_)
                            | Event::SessionStartFailed(_)
                            | Event::SessionStartUncertain(_)
                    ),
                    "{code}: rifiutato senza un identificativo da portare"
                ),
                Err(error) => panic!("{code}: {error}"),
            }
        }
        assert_eq!(codes.len(), 22);

        // Livelli e identificativi sono quelli della tabella.
        for (event, level) in [
            (Event::Started, Level::Info),
            (Event::Stopped, Level::Info),
            (Event::StopRequested, Level::Info),
            (Event::UncleanStop, Level::Warn),
            (Event::Fatal, Level::Error),
            (Event::JournalWriteFailed, Level::Error),
            (Event::ChannelListening, Level::Info),
            (Event::ChannelBindFailed, Level::Error),
            (Event::PairingOpened, Level::Info),
            (Event::PairingDeclined, Level::Info),
            (Event::PairingExpired, Level::Info),
            (
                Event::AdminChanged(Change::Adapter("reference".to_owned())),
                Level::Info,
            ),
            (Event::AdapterStarted("reference".to_owned()), Level::Info),
            (Event::AdapterReady("reference".to_owned()), Level::Info),
            (Event::AdapterExited("reference".to_owned()), Level::Warn),
            (Event::AdapterBackoff("reference".to_owned()), Level::Warn),
            (
                Event::ControllerConnected("local-test".to_owned()),
                Level::Info,
            ),
            (
                Event::ControllerDisconnected("local-test".to_owned()),
                Level::Info,
            ),
            (
                Event::ControllerRevoked("local-test".to_owned()),
                Level::Info,
            ),
            (
                Event::PairingConfirmed("local-test".to_owned()),
                Level::Info,
            ),
            (started(&session_start()), Level::Info),
            (Event::SessionStartFailed(session_start()), Level::Warn),
            (Event::SessionStartUncertain(session_start()), Level::Warn),
        ] {
            assert_eq!(event.level(), level, "{}", event.code());
        }

        // N3: l'avvio nomina controller, adapter, progetto e sessione, ciascuno
        // nel proprio campo, e non ammette un percorso o un prompt al posto di
        // un identificativo.
        for event in [
            Event::SessionStarted(session_start()),
            Event::SessionStartFailed(session_start()),
            Event::SessionStartUncertain(session_start()),
        ] {
            let record = event.record().expect("record");
            assert_eq!(
                record.controller().map(Id::as_str),
                Some("aa".repeat(16).as_str())
            );
            assert_eq!(record.adapter().map(Id::as_str), Some("reference"));
            assert_eq!(
                record.project().map(Id::as_str),
                Some("prj.5e1d9c4b7a3028f6")
            );
            assert_eq!(record.session().map(Id::as_str), Some("totum.session.4"));
            assert!(record.request().is_none(), "{}", event.code());
        }
        let mut without_session = session_start();
        without_session.session = None;
        let record = Event::SessionStartUncertain(without_session.clone())
            .record()
            .expect("record");
        assert!(record.session().is_none());
        without_session.project = "/Users/x/totum-daemon".to_owned();
        assert!(matches!(
            Event::SessionStarted(without_session.clone()).record(),
            Err(DiagnosticsError::InvalidId)
        ));
        let mut prompted = session_start();
        prompted.controller = "Spiega cosa cambia in questa branch.".to_owned();
        assert!(matches!(
            Event::SessionStartFailed(prompted).record(),
            Err(DiagnosticsError::InvalidId)
        ));

        for name in ["reference", "claude-code", "zcode"] {
            for event in [
                Event::AdapterStarted(name.to_owned()),
                Event::AdapterReady(name.to_owned()),
                Event::AdapterExited(name.to_owned()),
                Event::AdapterBackoff(name.to_owned()),
                Event::AdminChanged(Change::Adapter(name.to_owned())),
            ] {
                let record = event.record().expect("record");
                assert_eq!(record.adapter().map(Id::as_str), Some(name));
                assert!(record.controller().is_none(), "{}", event.code());
            }
        }
        let controller = "aa".repeat(16);
        for event in [
            Event::ControllerConnected(controller.clone()),
            Event::ControllerDisconnected(controller.clone()),
            Event::ControllerRevoked(controller.clone()),
            Event::PairingConfirmed(controller.clone()),
            Event::AdminChanged(Change::Controller(controller.clone())),
        ] {
            let record = event.record().expect("record");
            assert_eq!(
                record.controller().map(Id::as_str),
                Some(controller.as_str())
            );
            assert!(record.adapter().is_none(), "{}", event.code());
        }
        // Una policy e il canale non hanno soggetto: il record porta soltanto
        // il codice.
        for event in [
            Event::AdminChanged(Change::Policy),
            Event::AdminChanged(Change::Channel),
        ] {
            let record = event.record().expect("record");
            assert_eq!(record.code().as_str(), "admin.changed");
            assert!(
                record.adapter().is_none() && record.controller().is_none(),
                "{event:?}"
            );
        }

        // Un identificativo fuori formato non diventa un record: non esiste
        // una strada per far passare un nome, un percorso o un testo.
        let long = "x".repeat(129);
        for value in [
            "Pixel di prova",
            "/percorso/dell/adapter",
            "C:\\adapter",
            "",
            long.as_str(),
        ] {
            let value = value.to_owned();
            assert!(
                Event::AdapterStarted(value.clone()).record().is_err(),
                "{value:?}"
            );
            assert!(
                Event::ControllerRevoked(value.clone()).record().is_err(),
                "{value:?}"
            );
            assert!(
                Event::AdminChanged(Change::Controller(value.clone()))
                    .record()
                    .is_err(),
                "{value:?}"
            );
        }
    }

    #[test]
    fn an_unclean_stop_is_detected_from_the_last_retained_record() {
        if elevated() {
            eprintln!("prova saltata: esecuzione elevata");
            return;
        }
        let at = |ms: u64| UNIX_EPOCH + Duration::from_millis(ms);
        let record = |event: &Event| event.record().expect("record");

        // Nessun file: prima esecuzione, nessun arresto da segnalare.
        let scratch = Scratch::new();
        let shared = scratch.shared();
        let diagnostics = Diagnostics::open(shared.clone(), at(1_000)).expect("apertura");
        assert_eq!(
            previous_stop(&diagnostics).expect("lettura"),
            PreviousStop::None
        );
        drop(diagnostics);

        // Un file senza record leggibili — soltanto righe estranee o di schema
        // futuro — vale come un log vuoto.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(scratch.log_file())
            .expect("file corrente");
        file.write_all(b"non e' un record\n{\"schemaVersion\":9}\n{\"schemaVersion\":1,")
            .expect("righe estranee");
        drop(file);
        let diagnostics = Diagnostics::open(shared.clone(), at(2_000)).expect("apertura");
        assert_eq!(
            previous_stop(&diagnostics).expect("lettura"),
            PreviousStop::None
        );
        drop(diagnostics);

        // L'esecuzione precedente si è arrestata in ordine.
        let mut diagnostics = Diagnostics::open(shared.clone(), at(3_000)).expect("apertura");
        diagnostics
            .write(at(3_000), &record(&Event::Started))
            .expect("scrittura");
        diagnostics
            .write(at(3_500), &record(&Event::StopRequested))
            .expect("scrittura");
        diagnostics
            .write(at(4_000), &record(&Event::Stopped))
            .expect("scrittura");
        assert_eq!(
            previous_stop(&diagnostics).expect("lettura"),
            PreviousStop::Orderly
        );
        drop(diagnostics);

        // L'ultimo record è un altro codice: arresto inatteso, qualunque sia
        // il codice per cui l'esecuzione si è fermata.
        for last in [
            Event::Fatal,
            Event::JournalWriteFailed,
            Event::ChannelBindFailed,
            Event::Started,
            Event::UncleanStop,
        ] {
            std::fs::remove_file(scratch.log_file()).expect("log rimosso");
            let mut diagnostics = Diagnostics::open(shared.clone(), at(5_000)).expect("apertura");
            diagnostics
                .write(at(5_000), &record(&Event::Stopped))
                .expect("scrittura");
            diagnostics
                .write(at(5_500), &record(&last))
                .expect("scrittura");
            assert_eq!(
                previous_stop(&diagnostics).expect("lettura"),
                PreviousStop::Unclean,
                "ultimo record {}",
                last.code()
            );
            drop(diagnostics);
        }

        // I record che la CLI o l'applicazione scrivono a daemon fermo non
        // contano: seguono uno stop — e uno stop ordinato resta ordinato —
        // oppure una caduta, che resta una caduta; da soli non sono un
        // arresto da segnalare.
        std::fs::remove_file(scratch.log_file()).expect("log rimosso");
        let offline = [
            Event::AdminChanged(Change::Adapter("reference".to_owned())),
            Event::AdminChanged(Change::Policy),
            Event::AdminChanged(Change::Controller("local-test".to_owned())),
            Event::ControllerRevoked("aa".repeat(16)),
        ];
        let mut diagnostics = Diagnostics::open(shared.clone(), at(6_000)).expect("apertura");
        for event in &offline {
            diagnostics
                .write(at(6_500), &record(event))
                .expect("scrittura a daemon fermo");
        }
        assert_eq!(
            previous_stop(&diagnostics).expect("lettura"),
            PreviousStop::None,
            "soltanto modifiche a daemon fermo: nessuna esecuzione precedente"
        );
        drop(diagnostics);

        let mut diagnostics = Diagnostics::open(shared.clone(), at(7_000)).expect("apertura");
        diagnostics
            .write(at(7_000), &record(&Event::Stopped))
            .expect("scrittura");
        for event in &offline {
            diagnostics
                .write(at(7_500), &record(event))
                .expect("scrittura a daemon fermo");
        }
        assert_eq!(
            previous_stop(&diagnostics).expect("lettura"),
            PreviousStop::Orderly,
            "una modifica a daemon fermo non rende inatteso lo stop precedente"
        );
        drop(diagnostics);

        let mut diagnostics = Diagnostics::open(shared, at(8_000)).expect("apertura");
        diagnostics
            .write(at(8_000), &record(&Event::Started))
            .expect("scrittura");
        for event in &offline {
            diagnostics
                .write(at(8_500), &record(event))
                .expect("scrittura a daemon fermo");
        }
        assert_eq!(
            previous_stop(&diagnostics).expect("lettura"),
            PreviousStop::Unclean,
            "una modifica a daemon fermo non nasconde la caduta precedente"
        );
    }

    #[test]
    fn a_failed_write_is_counted_and_never_propagated() {
        if elevated() {
            eprintln!("prova saltata: esecuzione elevata");
            return;
        }
        let scratch = Scratch::new();
        let now = UNIX_EPOCH + Duration::from_millis(1_000);
        let mut writer = Writer {
            diagnostics: Diagnostics::open(scratch.shared(), now).expect("apertura"),
            failures: 0,
            reported: false,
        };
        writer.write(now, &Event::Started);
        assert_eq!((writer.failures, writer.reported), (0, false));
        assert_eq!(scratch.codes(), ["daemon.started"]);

        // Al posto del file corrente un oggetto estraneo: il nome riservato
        // occupato da una directory. La scrittura fallisce senza errore per
        // chi chiama, è contata e riportata una sola volta.
        std::fs::remove_file(scratch.log_file()).expect("file rimosso");
        std::fs::create_dir(scratch.log_file()).expect("directory estranea");
        writer.write(now, &Event::StopRequested);
        writer.write(now, &Event::Stopped);
        assert_eq!((writer.failures, writer.reported), (2, true));

        // Tolto l'oggetto estraneo, i record seguenti si scrivono di nuovo.
        std::fs::remove_dir(scratch.log_file()).expect("directory rimossa");
        writer.write(now, &Event::Stopped);
        assert_eq!((writer.failures, writer.reported), (2, true));
        assert_eq!(scratch.codes(), ["daemon.stopped"]);

        // Anche un evento senza record scrivibile è soltanto contato.
        writer.write(now, &Event::AdapterStarted("non e' un nome".to_owned()));
        assert_eq!((writer.failures, writer.reported), (3, true));
        assert_eq!(scratch.codes(), ["daemon.stopped"]);
    }

    #[test]
    fn the_service_writes_in_order_ends_with_the_last_record_and_reads_with_limit_and_level() {
        if elevated() {
            eprintln!("prova saltata: esecuzione elevata");
            return;
        }
        let scratch = Scratch::new();
        let shared = scratch.shared();
        let service = LogService::start(shared.clone(), UNIX_EPOCH + Duration::from_millis(10))
            .expect("log avviato");
        let log = service.log();

        // Mentre il residente possiede il log, un altro scrittore sulla stessa
        // radice è rifiutato prima di toccare i file: nel daemon le modifiche
        // passano dal canale, e a daemon fermo la radice è libera.
        let error = record_here(&shared, UNIX_EPOCH, &Event::AdminChanged(Change::Policy))
            .expect_err("slot del log occupato");
        assert!(
            matches!(error, DiagnosticsError::AlreadyOpen { .. }),
            "{error:?}"
        );

        log.record(Event::Started);
        log.record(Event::ChannelListening);
        log.record(Event::AdapterStarted("reference".to_owned()));
        log.record(Event::AdapterReady("reference".to_owned()));
        log.record(Event::AdapterExited("reference".to_owned()));
        log.record(Event::AdapterBackoff("reference".to_owned()));
        assert!(
            log.flush(Duration::from_secs(30)),
            "il thread raggiunge la barriera"
        );
        assert_eq!(
            scratch.codes(),
            [
                "daemon.started",
                "channel.listening",
                "adapter.started",
                "adapter.ready",
                "adapter.exited",
                "adapter.backoff",
            ]
        );

        // `limit` conta dal più recente e `minLevel` filtra prima del limite.
        let all = log.read(500, LogMinLevel::Info).expect("lettura");
        assert_eq!(all.records.len(), 6);
        assert!(!all.truncated);
        let last_two = log.read(2, LogMinLevel::Info).expect("lettura");
        assert_eq!(
            last_two
                .records
                .iter()
                .map(|record| record.code.as_str())
                .collect::<Vec<_>>(),
            ["adapter.exited", "adapter.backoff"]
        );
        assert!(last_two.truncated);
        let warnings = log.read(500, LogMinLevel::Warn).expect("lettura");
        assert_eq!(
            warnings
                .records
                .iter()
                .map(|record| (record.code.as_str(), record.level))
                .collect::<Vec<_>>(),
            [
                ("adapter.exited", LogLevel::Warn),
                ("adapter.backoff", LogLevel::Warn),
            ]
        );
        assert!(!warnings.truncated);
        let last_warning = log.read(1, LogMinLevel::Warn).expect("lettura");
        assert_eq!(last_warning.records.len(), 1);
        assert!(last_warning.truncated);
        assert_eq!(last_warning.records[0].code, "adapter.backoff");
        let errors = log.read(500, LogMinLevel::Error).expect("lettura");
        assert!(errors.records.is_empty() && !errors.truncated);
        assert_eq!(
            log.read(0, LogMinLevel::Info)
                .expect("lettura")
                .records
                .len(),
            0
        );

        // La vista porta tempo, livello, codice e identificativi, nient'altro.
        let exited = &warnings.records[0];
        assert_eq!(exited.adapter.as_deref(), Some("reference"));
        assert!(exited.controller.is_none() && exited.session.is_none());
        assert!(exited.timestamp_ms > 0);
        let text = document(&warnings).expect("documento");
        assert!(text.contains("\"code\":\"adapter.exited\""), "{text}");
        assert!(text.contains("\"adapter\":\"reference\""), "{text}");
        assert!(!text.contains("session"), "{text}");

        // Un elenco troppo lungo per un messaggio perde i record più vecchi e
        // lo dichiara; uno che ci sta resta com'è.
        let fitted = fit(LogRecords {
            records: vec![
                LogRecord {
                    timestamp_ms: 1,
                    level: LogLevel::Info,
                    code: "daemon.started".to_owned(),
                    session: Some("s".repeat(120)),
                    request: Some("r".repeat(120)),
                    controller: None,
                    adapter: None,
                    project: None,
                };
                500
            ],
            truncated: false,
        });
        assert!(fitted.truncated);
        assert!(fitted.records.len() < 500);
        assert!(
            serde_json::to_vec(&fitted).expect("documento").len()
                <= limits::MAX_MESSAGE_BYTES - 1024
        );
        assert!(!fit(warnings.clone()).truncated);
        assert_eq!(fit(warnings.clone()), warnings);

        // L'ultimo record chiude il log: ciò che arriva dopo non si scrive.
        let read = log.clone();
        assert!(
            service.finish(Event::Stopped, patience()),
            "thread terminato"
        );
        read.record(Event::Fatal);
        assert!(!read.flush(Duration::from_millis(100)));
        let codes = scratch.codes();
        assert_eq!(codes.len(), 7);
        assert_eq!(codes.last().map(String::as_str), Some("daemon.stopped"));

        // Una lettura a daemon fermo, sotto lo stesso lock, dà lo stesso
        // risultato.
        let stopped = read_locked(&shared, 500, LogMinLevel::Warn).expect("lettura");
        assert_eq!(stopped, warnings);

        // Dopo un arresto ordinato l'avvio seguente non scrive alcun arresto
        // inatteso; dopo `daemon.fatal` sì, come primo record dell'esecuzione.
        let second = LogService::start(shared.clone(), UNIX_EPOCH + Duration::from_millis(20))
            .expect("secondo log");
        assert!(second.finish(Event::Fatal, patience()));
        assert!(!scratch.codes().contains(&"daemon.unclean_stop".to_owned()));
        let third = LogService::start(shared.clone(), UNIX_EPOCH + Duration::from_millis(30))
            .expect("terzo log");
        let codes = scratch.codes();
        assert_eq!(
            codes.last().map(String::as_str),
            Some("daemon.unclean_stop"),
            "l'arresto inatteso è scritto all'avvio: {codes:?}"
        );
        assert!(third.finish(Event::Stopped, patience()));
        let codes = scratch.codes();
        assert_eq!(
            codes
                .iter()
                .filter(|code| code.as_str() == "daemon.unclean_stop")
                .count(),
            1,
            "una sola volta per arresto inatteso: {codes:?}"
        );

        // A daemon fermo la CLI e l'applicazione scrivono nel log sotto il
        // lock, senza togliere nulla alla lettura dell'esecuzione seguente:
        // dopo uno stop ordinato una modifica non è un arresto inatteso.
        let fourth = LogService::start(shared.clone(), UNIX_EPOCH + Duration::from_millis(40))
            .expect("quarto log");
        assert!(fourth.finish(Event::Stopped, patience()));
        note_here(&shared, &Event::AdminChanged(Change::Policy));
        note_here(
            &shared,
            &Event::AdminChanged(Change::Adapter("reference".to_owned())),
        );
        record_here(
            &shared,
            UNIX_EPOCH + Duration::from_millis(50),
            &Event::ControllerRevoked("aa".repeat(16)),
        )
        .expect("scrittura a daemon fermo");
        let codes = scratch.codes();
        assert_eq!(
            codes.last().map(String::as_str),
            Some("controller.revoked"),
            "{codes:?}"
        );
        let fifth = LogService::start(shared.clone(), UNIX_EPOCH + Duration::from_millis(60))
            .expect("quinto log");
        assert!(fifth.finish(Event::Stopped, patience()));
        let codes = scratch.codes();
        assert_eq!(
            codes
                .iter()
                .filter(|code| code.as_str() == "daemon.unclean_stop")
                .count(),
            1,
            "nessun arresto inatteso dopo lo stop ordinato: {codes:?}"
        );

        // L'apertura fallita resta un errore: nessun log finto. L'errore è
        // della piattaforma o di sistema secondo come il sistema presenta
        // l'oggetto estraneo.
        let foreign = Scratch::new();
        let shared = foreign.shared();
        std::fs::create_dir(foreign.log_file()).expect("oggetto estraneo");
        let error = LogService::start(shared, UNIX_EPOCH).expect_err("apertura fallita");
        assert!(
            matches!(
                error,
                DiagnosticsError::Platform(_) | DiagnosticsError::Io(_)
            ),
            "un oggetto estraneo con un nome riservato: {error:?}"
        );
    }
}
