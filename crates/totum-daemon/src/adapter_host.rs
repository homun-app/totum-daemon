//! Host dell'adapter fuori processo (D6).
//!
//! L'host avvia un eseguibile scelto dal chiamante con un percorso assoluto,
//! senza shell e senza ricerca in `PATH`, e parla la superficie C su standard
//! input e standard output con la cornice bounded condivisa. Standard error è
//! drenato da un thread separato con memoria limitata: il contenuto non viene
//! registrato né mostrato e un superamento del limite mette in errore la
//! generazione.
//!
//! Regole dell'incremento:
//!
//! - ogni avvio crea una generazione; il processo precedente viene terminato e
//!   i suoi canali chiusi, quindi un messaggio tardivo non raggiunge la nuova
//!   generazione. Il numero di generazione non entra nell'envelope pubblico;
//! - l'handshake è negoziato con [`totum_contract::negotiate_adapter_handshake`]
//!   entro il limite dichiarato; prodotto e superficie attesi sono verificati
//!   prima di qualsiasi discovery o operazione;
//! - discovery, attach ed eventi sono validati anche nel contesto: sessioni
//!   note, attaccate e con revisioni monotone; un contenuto incoerente mette in
//!   quarantena la generazione, a meno che [`HostConfig::quarantine`] sia falso:
//!   allora il processo viene terminato e l'host resta `Stopped`, perché la
//!   politica di riavvio appartiene a chi lo supervisiona (M2.3);
//! - un'operazione distingue accettazione e esito; se il canale cade dopo
//!   l'accettazione l'esito è [`HostError::OutcomeUnknown`] e non viene
//!   ritentato;
//! - i messaggi che l'adapter produce da sé — `sessionEvent`, `requestRaised`
//!   e `requestResolved`, e dal M5.1 anche `discoveryHint` — sono consegnati
//!   da [`AdapterHost::next_adapter_event`] nell'ordine di arrivo e senza
//!   perderli, anche quando arrivano mentre l'host attende la risposta a una
//!   discovery, a un'operazione o a un ping (M2.2). L'host non interpreta le
//!   richieste né gli avvisi: la provenienza e le decisioni appartengono
//!   all'hub, e la discovery da rifare a chi lo supervisiona (M5.1);
//! - l'attesa di una risposta o di un evento dura fino al limite richiesto: la
//!   fetta di lettura serve a ricontrollare standard error e scadenza, non a
//!   interrompere l'attesa, e [`HostError::Timeout`] porta il limite richiesto;
//!   un'attesa zero è un sondaggio della coda, che non blocca mai;
//! - l'avvio di una sessione (N3, AD-059) è [`AdapterHost::session_start`]:
//!   l'host non lo manda a un adapter che non ha dichiarato `startTask`
//!   nell'hello, attende al più i due secondi di sempre l'accettazione o il
//!   rifiuto e **non attende l'esito**, che l'adapter comunica più tardi con
//!   `sessionStartResult` e che [`AdapterHost::next_adapter_event`] consegna
//!   come [`AdapterEvent::SessionStartResult`], senza interpretarlo; un
//!   risultato che precede l'accettazione è rifiutato come per le operazioni;
//!   [`AdapterHost::declare_session`] rende collegabile una sessione che il
//!   catalogo ha appreso da quel risultato, con la stessa verifica delle
//!   capability dichiarate che vale per una discovery;
//! - i limiti di prova, il backoff e la quarantena sono costanti di questo
//!   incremento, non default di prodotto.
//!
//! L'host non apre listener e non è una sandbox: un processo dello stesso
//! account resta in grado di leggere i file dell'utente, come dichiarato in
//! ADR-012. Dal M2.3 il daemon residente lo usa per l'adapter di riferimento
//! abilitato in `adapters.json`, senza quarantena.

use std::collections::{HashMap, HashSet, VecDeque};
use std::error::Error;
use std::ffi::OsString;
use std::fmt;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{
    Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError, TrySendError, channel,
    sync_channel,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use totum_contract::envelope::{ApiSurface, Envelope};
use totum_contract::error::{DecodeError, EncodeError, ProtocolError};
use totum_contract::frame::{read_frame, write_frame};
use totum_contract::ids::{
    CapabilityId, DiscoveryId, MessageId, OperationId, ProductId, SessionId, TechnicalSurfaceId,
};
use totum_contract::message::{AdapterMessage, Body, Message};
use totum_contract::surface_c::{
    AdapterHello, Attach, Detach, Discover, DiscoveryHint, DiscoveryResult, Health, Operation,
    OperationBody, OperationOutcome, Ping, Pong, RequestRaised, RequestResolved, SessionEvent,
    SessionStart, SessionStartResult, Shutdown, ShutdownReason,
};
use totum_contract::version::ADAPTER_SURFACE_VERSION;

#[cfg(test)]
use totum_contract::surface_c::{
    OperationAccepted, OperationResult, ProjectDescriptor, SessionStartOutcome,
};

/// Capability con cui un adapter può ricevere un `sessionStart` (N3, AD-059):
/// va dichiarata nell'hello, altrimenti l'host non glielo manda.
const START_TASK: &str = "startTask";

/// Limite per il primo `adapterHello`.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(2);

/// Limite per una risposta dell'adapter a un messaggio dell'host.
pub const RESPONSE_TIMEOUT: Duration = Duration::from_secs(2);

/// Tempo concesso all'arresto cooperativo dopo `shutdown`.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// Frame in coda verso l'adapter prima di segnalare backpressure.
pub const MAX_QUEUED_FRAMES: usize = 16;

/// Byte di standard error drenati prima di mettere in errore la generazione.
pub const MAX_STDERR_BYTES: usize = 64 * 1024;

/// Backoff della campagna di prova, in millisecondi.
pub const TEST_BACKOFF_MS: [u64; 5] = [100, 200, 400, 800, 1600];

/// Tentativi massimi della campagna di prova prima della quarantena.
pub const MAX_RESTARTS: usize = 5;

/// Fetta massima di attesa sulla coda in arrivo, così lo standard error e la
/// scadenza vengono ricontrollati senza attendere il limite intero. Una fetta
/// che scade senza messaggi non è un timeout: l'attesa continua fino alla
/// scadenza complessiva.
const RECEIVE_SLICE: Duration = Duration::from_millis(50);

/// Stato interno dell'host, distinto dallo stato di sessione.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostState {
    Stopped,
    Starting,
    Negotiating,
    Ready,
    Stopping,
    Backoff,
    Quarantined,
}

/// Esito immediato di un'operazione: accettazione o rifiuto, mai l'esito.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OperationResolution {
    Accepted,
    Rejected(ProtocolError),
}

/// Messaggio che l'adapter produce da sé e l'host consegna nell'ordine di
/// arrivo (M2.2): un evento di sessione, oppure la richiesta del runtime che
/// si apre o si chiude. Gli ultimi due non sono interpretati dall'host: la
/// provenienza si verifica nell'hub. Dal M5.1 anche l'avviso con cui l'adapter
/// chiede una discovery presto: l'host lo consegna e basta, perché la
/// decisione di rifarla non è sua.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdapterEvent {
    Session(SessionEvent),
    RequestRaised(RequestRaised),
    RequestResolved(RequestResolved),
    /// Avviso di discovery (M5.1): le capability o l'elenco di alcune
    /// sessioni sono cambiati. `sessionIds` è informativo e nessuno lo
    /// verifica.
    DiscoveryHint(DiscoveryHint),
    /// Esito di un avvio di sessione, comunicato più tardi dall'adapter (N3,
    /// AD-059): non è interpretato dall'host. Che l'operazione sia in corso
    /// e che il descrittore sia coerente con l'operazione lo verifica l'hub,
    /// che solo conosce il catalogo.
    SessionStartResult(SessionStartResult),
}

/// Configurazione dell'host.
#[derive(Clone, Debug)]
pub struct HostConfig {
    pub executable: PathBuf,
    pub arguments: Vec<OsString>,
    pub product_id: ProductId,
    pub technical_surface_id: TechnicalSurfaceId,
    /// Vero con [`HostConfig::new`], come nelle prove di D6: dopo
    /// [`MAX_RESTARTS`] fallimenti consecutivi, o davanti a un evento per una
    /// sessione non collegata o con revisione regressiva, la generazione
    /// entra in `Quarantined` e l'host non riparte più. Con `false` l'host non
    /// entra mai in `Quarantined`: un avvio fallito o un contenuto incoerente
    /// terminano il processo e lasciano l'host `Stopped`, così chi lo
    /// supervisiona decide se e quando riprovare (M2.3).
    pub quarantine: bool,
}

impl HostConfig {
    /// Costruisce la configurazione rifiutando un percorso non assoluto. La
    /// quarantena è attiva, come nelle prove di D6.
    pub fn new(
        executable: impl Into<PathBuf>,
        product_id: ProductId,
        technical_surface_id: TechnicalSurfaceId,
    ) -> Result<Self, HostError> {
        let executable = executable.into();
        if !executable.is_absolute() {
            return Err(HostError::InvalidExecutable { path: executable });
        }
        Ok(Self {
            executable,
            arguments: Vec::new(),
            product_id,
            technical_surface_id,
            quarantine: true,
        })
    }
}

/// Guasto dell'host o della generazione corrente.
#[derive(Debug)]
pub enum HostError {
    InvalidExecutable {
        path: PathBuf,
    },
    Spawn {
        detail: String,
    },
    ThreadUnavailable {
        detail: String,
    },
    Encode(EncodeError),
    Decode(DecodeError),
    Frame {
        detail: String,
    },
    Timeout {
        phase: &'static str,
        limit: Duration,
    },
    ChannelClosed,
    UnexpectedMessage {
        expected: &'static str,
        found: String,
    },
    UnexpectedProduct {
        expected: String,
        found: String,
    },
    UnexpectedSurface {
        expected: String,
        found: String,
    },
    Handshake(ProtocolError),
    Backpressure,
    StderrOverflow {
        limit: usize,
    },
    UnknownSession {
        session_id: String,
    },
    UnsupportedCapability {
        capability: &'static str,
    },
    EventForUnattachedSession {
        session_id: String,
    },
    RegressiveRevision {
        session_id: String,
        revision: u64,
        previous: u64,
    },
    UnknownOperationResult {
        operation_id: String,
    },
    ResultBeforeAcceptance {
        operation_id: String,
    },
    OutcomeUnknown {
        operation_id: String,
    },
    Quarantined,
    AlreadyRunning,
    NotRunning,
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidExecutable { path } => write!(
                f,
                "l'eseguibile dell'adapter deve avere un percorso assoluto ({})",
                path.display()
            ),
            Self::Spawn { detail } => write!(f, "avvio dell'adapter fallito: {detail}"),
            Self::ThreadUnavailable { detail } => {
                write!(f, "thread dell'host non creato: {detail}")
            }
            Self::Encode(error) => write!(f, "codifica del messaggio fallita: {error}"),
            Self::Decode(error) => write!(f, "decodifica del messaggio fallita: {error}"),
            Self::Frame { detail } => write!(f, "cornice non valida: {detail}"),
            Self::Timeout { phase, limit } => {
                write!(f, "nessuna risposta dell'adapter entro {limit:?} ({phase})")
            }
            Self::ChannelClosed => write!(f, "canale dell'adapter chiuso"),
            Self::UnexpectedMessage { expected, found } => {
                write!(f, "atteso {expected}, ricevuto {found}")
            }
            Self::UnexpectedProduct { expected, found } => write!(
                f,
                "prodotto dell'adapter inatteso: atteso {expected}, dichiarato {found}"
            ),
            Self::UnexpectedSurface { expected, found } => write!(
                f,
                "superficie tecnica dell'adapter inattesa: attesa {expected}, dichiarata {found}"
            ),
            Self::Handshake(error) => write!(f, "handshake rifiutato: {error}"),
            Self::Backpressure => write!(f, "coda verso l'adapter piena"),
            Self::StderrOverflow { limit } => write!(
                f,
                "standard error dell'adapter oltre il limite di {limit} byte"
            ),
            Self::UnknownSession { session_id } => {
                write!(f, "sessione non nota o non attaccata: {session_id}")
            }
            Self::UnsupportedCapability { capability } => {
                write!(
                    f,
                    "capability non dichiarata per questa operazione: {capability}"
                )
            }
            Self::EventForUnattachedSession { session_id } => {
                write!(f, "evento per una sessione non attaccata: {session_id}")
            }
            Self::RegressiveRevision {
                session_id,
                revision,
                previous,
            } => write!(
                f,
                "revisione {revision} non successiva a {previous} per la sessione {session_id}"
            ),
            Self::UnknownOperationResult { operation_id } => write!(
                f,
                "risultato per un'operazione non accettata: {operation_id}"
            ),
            Self::ResultBeforeAcceptance { operation_id } => write!(
                f,
                "risultato prima dell'accettazione per l'operazione {operation_id}"
            ),
            Self::OutcomeUnknown { operation_id } => write!(
                f,
                "canale perso dopo l'accettazione: esito dell'operazione {operation_id} indeterminato"
            ),
            Self::Quarantined => write!(f, "generazione in quarantena"),
            Self::AlreadyRunning => write!(f, "host già avviato"),
            Self::NotRunning => write!(f, "host non avviato"),
        }
    }
}

impl Error for HostError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Encode(error) => Some(error),
            Self::Decode(error) => Some(error),
            Self::Handshake(error) => Some(error),
            _ => None,
        }
    }
}

struct Outbound {
    document: Vec<u8>,
    ack: Sender<Result<(), String>>,
}

enum Inbound {
    Message(AdapterMessage),
    Fault(Fault),
}

enum Fault {
    Decode(DecodeError),
    Role(String),
    Frame(String),
}

impl Fault {
    fn into_host_error(self) -> HostError {
        match self {
            Self::Decode(error) => HostError::Decode(error),
            Self::Role(detail) => HostError::UnexpectedMessage {
                expected: "un messaggio della superficie C",
                found: detail,
            },
            Self::Frame(detail) => HostError::Frame { detail },
        }
    }
}

/// Host di una generazione di adapter.
pub struct AdapterHost {
    config: HostConfig,
    child: Option<Child>,
    outbound: Option<SyncSender<Outbound>>,
    inbound: Option<Receiver<Inbound>>,
    reader: Option<JoinHandle<()>>,
    stderr_reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
    stderr_bytes: Arc<AtomicUsize>,
    stderr_truncated: Arc<AtomicBool>,
    state: HostState,
    generation: u64,
    next_message_id: u64,
    hello: Option<AdapterHello>,
    recognized: HashSet<String>,
    discovered: HashSet<String>,
    session_capabilities: HashMap<String, HashSet<String>>,
    attached: HashSet<String>,
    revisions: HashMap<String, u64>,
    /// Messaggi dell'adapter già letti e non ancora consegnati, nell'ordine di
    /// arrivo: riempita anche mentre l'host attende la risposta a una
    /// discovery, a un'operazione o a un ping.
    pending: VecDeque<AdapterEvent>,
    pending_operations: HashSet<String>,
    last_health: Option<Health>,
    consecutive_failures: usize,
    /// Vero quando la generazione corrente ha avviato il proprio processo:
    /// falso dopo un avvio fallito prima del processo (D16).
    spawned: bool,
}

impl AdapterHost {
    /// Crea l'host senza avviare il processo.
    pub fn new(config: HostConfig) -> Self {
        Self {
            config,
            child: None,
            outbound: None,
            inbound: None,
            reader: None,
            stderr_reader: None,
            writer: None,
            stderr_bytes: Arc::new(AtomicUsize::new(0)),
            stderr_truncated: Arc::new(AtomicBool::new(false)),
            state: HostState::Stopped,
            generation: 0,
            next_message_id: 0,
            hello: None,
            recognized: HashSet::new(),
            discovered: HashSet::new(),
            session_capabilities: HashMap::new(),
            attached: HashSet::new(),
            revisions: HashMap::new(),
            pending: VecDeque::new(),
            pending_operations: HashSet::new(),
            last_health: None,
            consecutive_failures: 0,
            spawned: false,
        }
    }

    pub fn state(&self) -> HostState {
        self.state
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Vero se la generazione corrente ha avviato il proprio processo, anche
    /// se poi l'ha perso o fermato; falso prima del primo avvio e dopo un
    /// avvio fallito prima di creare il processo.
    pub fn spawned(&self) -> bool {
        self.spawned
    }

    pub fn hello(&self) -> Option<&AdapterHello> {
        self.hello.as_ref()
    }

    pub fn last_health(&self) -> Option<&Health> {
        self.last_health.as_ref()
    }

    pub fn stderr_bytes(&self) -> usize {
        self.stderr_bytes.load(Ordering::Relaxed)
    }

    pub fn stderr_truncated(&self) -> bool {
        self.stderr_truncated.load(Ordering::Relaxed)
    }

    /// Avvia una nuova generazione e completa l'handshake.
    pub fn start(&mut self) -> Result<(), HostError> {
        if self.child.is_some()
            || matches!(
                self.state,
                HostState::Starting | HostState::Negotiating | HostState::Ready
            )
        {
            return Err(HostError::AlreadyRunning);
        }
        if self.state == HostState::Quarantined {
            return Err(HostError::Quarantined);
        }
        self.generation += 1;
        self.state = HostState::Starting;
        self.spawned = false;
        match self.spawn_process() {
            Ok(()) => {}
            Err(error) => {
                self.note_failure();
                return Err(error);
            }
        }
        self.spawned = true;
        self.state = HostState::Negotiating;
        match self.handshake() {
            Ok(()) => {
                self.consecutive_failures = 0;
                self.state = HostState::Ready;
                Ok(())
            }
            Err(error) => {
                self.terminate_process();
                self.note_failure();
                Err(error)
            }
        }
    }

    /// Ferma la generazione corrente e ne avvia una nuova dopo il backoff.
    pub fn restart(&mut self) -> Result<(), HostError> {
        if self.state == HostState::Quarantined
            || (self.config.quarantine && self.consecutive_failures >= MAX_RESTARTS)
        {
            self.state = HostState::Quarantined;
            return Err(HostError::Quarantined);
        }
        self.stop().ok();
        let index = self.consecutive_failures.min(TEST_BACKOFF_MS.len() - 1);
        self.state = HostState::Backoff;
        thread::sleep(Duration::from_millis(TEST_BACKOFF_MS[index]));
        self.start()
    }

    /// Richiede l'arresto cooperativo, poi termina entro il secondo limite.
    ///
    /// Dal D15 (AD-051), subito dopo il messaggio `shutdown` lo standard input
    /// dell'adapter viene chiuso ([`Self::close_stdin`]): un adapter che attende
    /// il messaggio successivo vede la fine del canale invece di restare in
    /// attesa, e uno che risponde soltanto alla fine del canale esce lo stesso.
    /// Seguono l'attesa breve ([`SHUTDOWN_GRACE`]) e, se il processo non è
    /// uscito, `kill` e `wait`.
    pub fn stop(&mut self) -> Result<(), HostError> {
        if self.child.is_none() {
            if self.state != HostState::Quarantined {
                self.state = HostState::Stopped;
            }
            self.cleanup_threads();
            return Ok(());
        }
        self.state = HostState::Stopping;
        let _ = self.send(AdapterMessage::Shutdown(Shutdown {
            reason: ShutdownReason::Requested,
        }));
        self.close_stdin();
        if !self.wait_for_exit(SHUTDOWN_GRACE) {
            self.terminate_process();
        } else {
            self.cleanup_after_exit();
        }
        self.state = HostState::Stopped;
        Ok(())
    }

    /// Chiude lo standard input della generazione corrente (D15).
    ///
    /// Il messaggio di arresto è già scritto — `send` attende la conferma
    /// della scrittura — quindi la fine del canale arriva dopo di lui. Il thread
    /// che scrive conclude la coda, anch'essa ormai vuota, e rilascia lo
    /// standard input: da qui l'adapter legge la fine del file. Una chiamata
    /// senza processo non fa nulla.
    fn close_stdin(&mut self) {
        self.outbound = None;
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }

    /// Richiede una discovery e valida i riferimenti contestuali.
    pub fn discover(&mut self, discovery_id: DiscoveryId) -> Result<DiscoveryResult, HostError> {
        self.require_ready()?;
        self.send(AdapterMessage::Discover(Discover {
            discovery_id: discovery_id.clone(),
        }))?;
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        let result = loop {
            let message = self.receive(deadline, "discovery", RESPONSE_TIMEOUT)?;
            match message {
                AdapterMessage::DiscoveryResult(result) => break result,
                other => self.park(other, "discoveryResult")?,
            }
        };
        if result.discovery_id != discovery_id {
            return Err(HostError::UnexpectedMessage {
                expected: "discoveryResult con la discovery richiesta",
                found: result.discovery_id.to_string(),
            });
        }
        let mut executions = HashSet::new();
        let mut discovered = HashSet::new();
        let mut capabilities = HashMap::new();
        for session in &result.sessions {
            if !executions.insert(session.execution.execution_id.as_str().to_owned()) {
                return Err(HostError::UnexpectedMessage {
                    expected: "un'identità di esecuzione distinta per ogni sessione",
                    found: session.execution.execution_id.to_string(),
                });
            }
            let mut declared = HashSet::new();
            for capability in &session.declared_capabilities {
                if !self.recognized.contains(capability.as_str()) {
                    return Err(HostError::UnexpectedMessage {
                        expected: "capability dichiarate nell'handshake",
                        found: capability.to_string(),
                    });
                }
                declared.insert(capability.as_str().to_owned());
            }
            discovered.insert(session.session_id.as_str().to_owned());
            capabilities.insert(session.session_id.as_str().to_owned(), declared);
        }
        self.discovered = discovered;
        self.session_capabilities = capabilities;
        self.attached
            .retain(|session| self.discovered.contains(session));
        Ok(result)
    }

    /// Attacca una sessione scoperta. Ripetere la chiamata non cambia lo stato.
    pub fn attach(&mut self, session_id: &SessionId) -> Result<(), HostError> {
        self.require_ready()?;
        if !self.discovered.contains(session_id.as_str()) {
            return Err(HostError::UnknownSession {
                session_id: session_id.to_string(),
            });
        }
        if self.attached.contains(session_id.as_str()) {
            return Ok(());
        }
        self.send(AdapterMessage::Attach(Attach {
            session_id: session_id.clone(),
        }))?;
        self.attached.insert(session_id.as_str().to_owned());
        Ok(())
    }

    /// Vero se la sessione è collegata nella generazione corrente.
    pub fn is_attached(&self, session_id: &SessionId) -> bool {
        self.attached.contains(session_id.as_str())
    }

    /// Scollega una sessione attaccata.
    pub fn detach(&mut self, session_id: &SessionId) -> Result<(), HostError> {
        self.require_ready()?;
        if !self.attached.remove(session_id.as_str()) {
            return Ok(());
        }
        self.send(AdapterMessage::Detach(Detach {
            session_id: session_id.clone(),
        }))
    }

    /// Legge il prossimo evento delle sessioni attaccate, attendendo al più
    /// `timeout`.
    ///
    /// Il comportamento è quello di D6: `requestRaised`, `requestResolved` e
    /// `discoveryHint` restano per questo metodo un messaggio inatteso e
    /// mettono la generazione in quarantena. Chi legge anche le richieste del
    /// runtime e gli avvisi di discovery usa [`Self::next_adapter_event`], di
    /// cui condivide l'attesa.
    pub fn next_event(&mut self, timeout: Duration) -> Result<SessionEvent, HostError> {
        match self.next_adapter_event(timeout)? {
            AdapterEvent::Session(event) => Ok(event),
            other => {
                self.quarantine();
                Err(HostError::UnexpectedMessage {
                    expected: "sessionEvent",
                    found: format!("{other:?}"),
                })
            }
        }
    }

    /// Consegna il prossimo messaggio che l'adapter ha prodotto da sé, in
    /// ordine di arrivo e senza perderne nessuno (M2.2).
    ///
    /// I messaggi arrivati mentre l'host attendeva una discovery, un'operazione
    /// o un ping vengono esauriti per prima dalla coda interna. Gli eventi di
    /// sessione passano dalla validazione contestuale di D6: una sessione non
    /// collegata o una revisione regressiva mettono la generazione in
    /// quarantena. Le richieste del runtime e gli avvisi di discovery (M5.1)
    /// non sono interpretati. Un aggiornamento di salute non è un evento:
    /// aggiorna l'ultimo stato ricevuto e la lettura continua.
    ///
    /// L'attesa dura fino a `timeout`: una fetta di lettura che scade senza
    /// messaggi non la interrompe, e solo alla scadenza complessiva l'esito è
    /// [`HostError::Timeout`] con il limite richiesto. Con attesa zero la
    /// chiamata è un sondaggio: legge soltanto ciò che è già in coda, senza
    /// bloccare mai, e consegna al massimo un evento.
    pub fn next_adapter_event(&mut self, timeout: Duration) -> Result<AdapterEvent, HostError> {
        self.require_ready()?;
        if let Some(event) = self.pending.pop_front() {
            return Ok(event);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let message = if timeout.is_zero() {
                self.receive_slice(Duration::ZERO, "event", timeout)?
            } else {
                self.receive(deadline, "event", timeout)?
            };
            match self.interpret(message, "sessionEvent") {
                Ok(Some(event)) => return Ok(event),
                Ok(None) => {}
                Err(error @ HostError::UnexpectedMessage { .. }) => {
                    self.quarantine();
                    return Err(error);
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Interpreta un messaggio dell'adapter letto mentre l'host attendeva
    /// altro. Eventi di sessione, richieste del runtime e avvisi di discovery
    /// (M5.1) diventano il prossimo evento da consegnare, nell'ordine di
    /// arrivo; la salute aggiorna l'ultimo stato ricevuto e non è un evento;
    /// ogni altro tipo è inatteso e viene nominato da `expected`. Un tipo
    /// inatteso non mette qui la generazione in quarantena: lo decide chi ha
    /// chiesto la lettura.
    fn interpret(
        &mut self,
        message: AdapterMessage,
        expected: &'static str,
    ) -> Result<Option<AdapterEvent>, HostError> {
        let event = match message {
            AdapterMessage::SessionEvent(event) => self.record_session_event(event)?,
            AdapterMessage::RequestRaised(raised) => AdapterEvent::RequestRaised(raised),
            AdapterMessage::RequestResolved(resolved) => AdapterEvent::RequestResolved(resolved),
            AdapterMessage::DiscoveryHint(hint) => AdapterEvent::DiscoveryHint(hint),
            AdapterMessage::SessionStartResult(result) => AdapterEvent::SessionStartResult(result),
            AdapterMessage::Health(health) => {
                self.last_health = Some(health);
                return Ok(None);
            }
            other => {
                return Err(HostError::UnexpectedMessage {
                    expected,
                    found: format!("{other:?}"),
                });
            }
        };
        Ok(Some(event))
    }

    /// Messaggio arrivato mentre l'host attende una risposta: resta in coda
    /// per il prossimo giro di eventi, oppure è inatteso.
    fn park(&mut self, message: AdapterMessage, expected: &'static str) -> Result<(), HostError> {
        if let Some(event) = self.interpret(message, expected)? {
            self.pending.push_back(event);
        }
        Ok(())
    }

    /// Valuta un evento di sessione nel contesto della generazione e ne
    /// registra la revisione. Un evento per una sessione non collegata o con
    /// revisione non successiva alla precedente mette la generazione in
    /// quarantena.
    fn record_session_event(&mut self, event: SessionEvent) -> Result<AdapterEvent, HostError> {
        if !self.attached.contains(event.session_id.as_str()) {
            self.quarantine();
            return Err(HostError::EventForUnattachedSession {
                session_id: event.session_id.to_string(),
            });
        }
        let previous = self
            .revisions
            .get(event.session_id.as_str())
            .copied()
            .unwrap_or(0);
        if event.revision <= previous {
            self.quarantine();
            return Err(HostError::RegressiveRevision {
                session_id: event.session_id.to_string(),
                revision: event.revision,
                previous,
            });
        }
        self.revisions
            .insert(event.session_id.as_str().to_owned(), event.revision);
        Ok(AdapterEvent::Session(event))
    }

    /// Invia un'operazione sintetica e attende accettazione o rifiuto.
    pub fn operation(
        &mut self,
        session_id: &SessionId,
        operation_id: OperationId,
        operation: OperationBody,
    ) -> Result<OperationResolution, HostError> {
        self.require_ready()?;
        if !self.attached.contains(session_id.as_str()) {
            return Err(HostError::UnknownSession {
                session_id: session_id.to_string(),
            });
        }
        if let Some(capability) = capability_for(&operation) {
            let declared = self
                .session_capabilities
                .get(session_id.as_str())
                .is_some_and(|capabilities| capabilities.contains(capability));
            if !declared {
                return Err(HostError::UnsupportedCapability { capability });
            }
        }
        self.send(AdapterMessage::Operation(Operation {
            operation_id: operation_id.clone(),
            session_id: session_id.clone(),
            expires_at_unix_ms: None,
            operation,
        }))?;
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        loop {
            let message = self.receive(deadline, "operation", RESPONSE_TIMEOUT)?;
            match message {
                AdapterMessage::OperationAccepted(accepted)
                    if accepted.operation_id == operation_id =>
                {
                    self.pending_operations
                        .insert(operation_id.as_str().to_owned());
                    return Ok(OperationResolution::Accepted);
                }
                AdapterMessage::OperationRejected(rejected)
                    if rejected.operation_id == operation_id =>
                {
                    return Ok(OperationResolution::Rejected(rejected.error));
                }
                AdapterMessage::OperationResult(result) if result.operation_id == operation_id => {
                    return Err(HostError::ResultBeforeAcceptance {
                        operation_id: result.operation_id.to_string(),
                    });
                }
                other => self.park(other, "operationAccepted o operationRejected")?,
            }
        }
    }

    /// Attende l'esito di un'operazione già accettata.
    ///
    /// Una caduta del canale produce [`HostError::OutcomeUnknown`]: l'esito non
    /// è determinabile e l'operazione non viene ritentata.
    pub fn operation_result(
        &mut self,
        operation_id: &OperationId,
    ) -> Result<OperationOutcome, HostError> {
        self.require_ready()?;
        if !self.pending_operations.contains(operation_id.as_str()) {
            return Err(HostError::UnknownOperationResult {
                operation_id: operation_id.to_string(),
            });
        }
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        loop {
            let message = match self.receive(deadline, "operation result", RESPONSE_TIMEOUT) {
                Ok(message) => message,
                Err(HostError::ChannelClosed)
                | Err(HostError::Frame { .. })
                | Err(HostError::Decode(_)) => {
                    return Err(HostError::OutcomeUnknown {
                        operation_id: operation_id.to_string(),
                    });
                }
                Err(error) => return Err(error),
            };
            match message {
                AdapterMessage::OperationResult(result) if result.operation_id == *operation_id => {
                    self.pending_operations.remove(operation_id.as_str());
                    return Ok(result.outcome);
                }
                AdapterMessage::OperationResult(result) => {
                    return Err(HostError::UnknownOperationResult {
                        operation_id: result.operation_id.to_string(),
                    });
                }
                other => self.park(other, "operationResult")?,
            }
        }
    }

    /// Invia un avvio di sessione e attende, entro i due secondi di sempre,
    /// l'accettazione o il rifiuto dell'adapter (N3, AD-059).
    ///
    /// L'host rifiuta di mandare un `sessionStart` a un adapter che non ha
    /// dichiarato `startTask` nell'hello. L'esito non si attende: arriva più
    /// tardi come `sessionStartResult` e la lettura degli eventi lo consegna
    /// come [`AdapterEvent::SessionStartResult`]. Un risultato che precede
    /// l'accettazione è rifiutato, come per le operazioni; i messaggi che
    /// l'adapter produce da sé mentre l'host attende restano in coda.
    pub fn session_start(&mut self, start: SessionStart) -> Result<OperationResolution, HostError> {
        self.require_ready()?;
        let declared = self.hello.as_ref().is_some_and(|hello| {
            hello
                .declared_capabilities
                .iter()
                .any(|capability| capability.as_str() == START_TASK)
        });
        if !declared {
            return Err(HostError::UnsupportedCapability {
                capability: START_TASK,
            });
        }
        let operation_id = start.operation_id.clone();
        self.send(AdapterMessage::SessionStart(start))?;
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        loop {
            let message = self.receive(deadline, "sessionStart", RESPONSE_TIMEOUT)?;
            match message {
                AdapterMessage::OperationAccepted(accepted)
                    if accepted.operation_id == operation_id =>
                {
                    return Ok(OperationResolution::Accepted);
                }
                AdapterMessage::OperationRejected(rejected)
                    if rejected.operation_id == operation_id =>
                {
                    return Ok(OperationResolution::Rejected(rejected.error));
                }
                AdapterMessage::SessionStartResult(result)
                    if result.operation_id == operation_id =>
                {
                    return Err(HostError::ResultBeforeAcceptance {
                        operation_id: result.operation_id.to_string(),
                    });
                }
                other => self.park(other, "operationAccepted o operationRejected")?,
            }
        }
    }

    /// Dichiara all'host una sessione che il catalogo ha appreso da un
    /// `sessionStartResult` (N3, AD-059): da qui è collegabile, e riceve
    /// eventi e operazioni, come una sessione scoperta. È una modifica della
    /// sola contabilità dell'host: l'hub la chiude nel catalogo e la journala
    /// subito dopo. Le capability dichiarate devono essere state dichiarate
    /// nell'handshake, come per una discovery: una capability sconosciuta è
    /// rifiutata prima che la sessione entri nel catalogo. Ripeterla non
    /// cambia nulla.
    pub fn declare_session(
        &mut self,
        session_id: &SessionId,
        declared: &[CapabilityId],
    ) -> Result<(), HostError> {
        let mut capabilities = HashSet::new();
        for capability in declared {
            if !self.recognized.contains(capability.as_str()) {
                return Err(HostError::UnexpectedMessage {
                    expected: "capability dichiarate nell'handshake",
                    found: capability.to_string(),
                });
            }
            capabilities.insert(capability.as_str().to_owned());
        }
        self.discovered.insert(session_id.as_str().to_owned());
        self.session_capabilities
            .insert(session_id.as_str().to_owned(), capabilities);
        Ok(())
    }

    /// Invia un ping e attende il pong con lo stesso nonce.
    pub fn ping(&mut self, nonce: u64) -> Result<(), HostError> {
        self.require_ready()?;
        self.send(AdapterMessage::Ping(Ping { nonce }))?;
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        loop {
            let message = self.receive(deadline, "pong", RESPONSE_TIMEOUT)?;
            match message {
                AdapterMessage::Pong(Pong { nonce: received }) if received == nonce => {
                    return Ok(());
                }
                AdapterMessage::Pong(Pong { nonce: received }) => {
                    return Err(HostError::UnexpectedMessage {
                        expected: "pong con il nonce inviato",
                        found: received.to_string(),
                    });
                }
                other => self.park(other, "pong")?,
            }
        }
    }

    fn require_ready(&self) -> Result<(), HostError> {
        match self.state {
            HostState::Ready => Ok(()),
            HostState::Quarantined => Err(HostError::Quarantined),
            _ => Err(HostError::NotRunning),
        }
    }

    fn spawn_process(&mut self) -> Result<(), HostError> {
        let mut command = Command::new(&self.config.executable);
        command
            .args(&self.config.arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env_clear();
        #[cfg(windows)]
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", system_root);
        }
        // D15: il daemon blocca SIGTERM, SIGINT e SIGHUP in tutti i suoi thread
        // e un figlio eredita la maschera del thread che lo avvia. Nel figlio la
        // maschera torna quella predefinita, così l'adapter resta fermabile da
        // `launchd`, `systemd` o dall'utente come qualunque processo.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        crate::shutdown::signals::clear_mask_in_child(&mut command);

        let mut child = command.spawn().map_err(|error| HostError::Spawn {
            detail: error.to_string(),
        })?;
        let stdin = child.stdin.take().expect("standard input incanalato");
        let mut stdout = child.stdout.take().expect("standard output incanalato");
        let mut stderr = child.stderr.take().expect("standard error incanalato");

        let (inbound_tx, inbound_rx) = channel();
        let reader = thread::Builder::new()
            .name("totum-adapter-stdout".to_owned())
            .spawn(move || {
                loop {
                    match read_frame(&mut stdout) {
                        Ok(document) => match totum_contract::decode(&document) {
                            Ok(message) => match message.body {
                                Body::Adapter(body) => {
                                    if inbound_tx.send(Inbound::Message(body)).is_err() {
                                        break;
                                    }
                                }
                                Body::Admin(_) => {
                                    let _ = inbound_tx.send(Inbound::Fault(Fault::Role(
                                        "messaggio della superficie amministrativa".to_owned(),
                                    )));
                                    break;
                                }
                                Body::Controller(_) => {
                                    let _ = inbound_tx.send(Inbound::Fault(Fault::Role(
                                        "messaggio della superficie del controller".to_owned(),
                                    )));
                                    break;
                                }
                            },
                            Err(error) => {
                                let _ = inbound_tx.send(Inbound::Fault(Fault::Decode(error)));
                                break;
                            }
                        },
                        Err(error) => {
                            let _ =
                                inbound_tx.send(Inbound::Fault(Fault::Frame(error.to_string())));
                            break;
                        }
                    }
                }
            })
            .map_err(|error| {
                let _ = child.kill();
                let _ = child.wait();
                HostError::ThreadUnavailable {
                    detail: error.to_string(),
                }
            })?;

        let stderr_bytes = Arc::clone(&self.stderr_bytes);
        let stderr_truncated = Arc::clone(&self.stderr_truncated);
        stderr_bytes.store(0, Ordering::Relaxed);
        stderr_truncated.store(false, Ordering::Relaxed);
        let stderr_reader = thread::Builder::new()
            .name("totum-adapter-stderr".to_owned())
            .spawn(move || {
                let mut buffer = [0u8; 8192];
                let mut total = 0usize;
                loop {
                    match stderr.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(read) => {
                            total = total.saturating_add(read);
                            stderr_bytes.store(total, Ordering::Relaxed);
                            if total > MAX_STDERR_BYTES {
                                stderr_truncated.store(true, Ordering::Relaxed);
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            })
            .map_err(|error| {
                let _ = child.kill();
                let _ = child.wait();
                HostError::ThreadUnavailable {
                    detail: error.to_string(),
                }
            })?;

        let (outbound_tx, outbound_rx) = sync_channel::<Outbound>(MAX_QUEUED_FRAMES);
        let writer = thread::Builder::new()
            .name("totum-adapter-stdin".to_owned())
            .spawn(move || {
                let mut stdin = stdin;
                for job in outbound_rx {
                    let result =
                        write_frame(&mut stdin, &job.document).map_err(|error| error.to_string());
                    let failed = result.is_err();
                    let _ = job.ack.send(result);
                    if failed {
                        break;
                    }
                }
            })
            .map_err(|error| {
                let _ = child.kill();
                let _ = child.wait();
                HostError::ThreadUnavailable {
                    detail: error.to_string(),
                }
            })?;

        self.child = Some(child);
        self.outbound = Some(outbound_tx);
        self.inbound = Some(inbound_rx);
        self.reader = Some(reader);
        self.stderr_reader = Some(stderr_reader);
        self.writer = Some(writer);
        self.hello = None;
        self.recognized.clear();
        self.discovered.clear();
        self.session_capabilities.clear();
        self.attached.clear();
        self.revisions.clear();
        self.pending.clear();
        self.pending_operations.clear();
        self.last_health = None;
        Ok(())
    }

    fn handshake(&mut self) -> Result<(), HostError> {
        let deadline = Instant::now() + HELLO_TIMEOUT;
        let hello = match self.receive(deadline, "adapterHello", HELLO_TIMEOUT)? {
            AdapterMessage::AdapterHello(hello) => hello,
            other => {
                return Err(HostError::UnexpectedMessage {
                    expected: "adapterHello",
                    found: format!("{other:?}"),
                });
            }
        };
        if hello.product_id != self.config.product_id {
            return Err(HostError::UnexpectedProduct {
                expected: self.config.product_id.to_string(),
                found: hello.product_id.to_string(),
            });
        }
        if hello.technical_surface_id != self.config.technical_surface_id {
            return Err(HostError::UnexpectedSurface {
                expected: self.config.technical_surface_id.to_string(),
                found: hello.technical_surface_id.to_string(),
            });
        }
        let hub_hello = totum_contract::negotiate_adapter_handshake(
            &hello,
            totum_contract::ADAPTER_SUPPORTED_RANGE,
        )
        .map_err(HostError::Handshake)?;
        self.recognized = hub_hello
            .recognized_capabilities
            .iter()
            .map(|capability| capability.as_str().to_owned())
            .collect();
        self.send(AdapterMessage::HubHello(hub_hello))?;
        self.hello = Some(hello);
        Ok(())
    }

    fn send(&mut self, body: AdapterMessage) -> Result<(), HostError> {
        let sender = self.outbound.as_ref().ok_or(HostError::NotRunning)?;
        self.next_message_id += 1;
        let id = MessageId::new(format!("hub-{}-{}", self.generation, self.next_message_id))
            .expect("message id sintetico valido");
        let message = Message {
            envelope: Envelope::new(
                ApiSurface::Adapter,
                ADAPTER_SURFACE_VERSION,
                id,
                body.message_type(),
            ),
            body: Body::Adapter(body),
        };
        let document = totum_contract::encode(&message)
            .map_err(HostError::Encode)?
            .into_bytes();
        let (ack_tx, ack_rx) = channel();
        match sender.try_send(Outbound {
            document,
            ack: ack_tx,
        }) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => return Err(HostError::Backpressure),
            Err(TrySendError::Disconnected(_)) => return Err(HostError::ChannelClosed),
        }
        match ack_rx.recv_timeout(RESPONSE_TIMEOUT) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(detail)) => Err(HostError::Frame { detail }),
            Err(RecvTimeoutError::Timeout) => Err(HostError::Timeout {
                phase: "scrittura",
                limit: RESPONSE_TIMEOUT,
            }),
            Err(RecvTimeoutError::Disconnected) => Err(HostError::ChannelClosed),
        }
    }

    /// Attende un messaggio sulla coda in arrivo fino alla scadenza, una fetta
    /// alla volta: lo standard error e la scadenza vengono ricontrollati senza
    /// attendere il limite intero. È l'unico ciclo di attesa di handshake,
    /// discovery, operazione, esito, ping ed eventi: una fetta che scade senza
    /// messaggi non interrompe l'attesa e il timeout arriva solo alla scadenza.
    fn receive(
        &self,
        deadline: Instant,
        phase: &'static str,
        limit: Duration,
    ) -> Result<AdapterMessage, HostError> {
        loop {
            if self.stderr_truncated.load(Ordering::Relaxed) {
                return Err(HostError::StderrOverflow {
                    limit: MAX_STDERR_BYTES,
                });
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(HostError::Timeout { phase, limit });
            }
            let slice = (deadline - now).min(RECEIVE_SLICE);
            match self.read_inbound(slice, phase, limit) {
                Err(HostError::Timeout { .. }) => {}
                other => return other,
            }
        }
    }

    /// Una sola lettura della coda in arrivo, al massimo per `slice`. Con
    /// attesa zero non blocca: è il sondaggio che legge ciò che è già in coda.
    fn receive_slice(
        &self,
        slice: Duration,
        phase: &'static str,
        limit: Duration,
    ) -> Result<AdapterMessage, HostError> {
        if self.stderr_truncated.load(Ordering::Relaxed) {
            return Err(HostError::StderrOverflow {
                limit: MAX_STDERR_BYTES,
            });
        }
        self.read_inbound(slice, phase, limit)
    }

    fn read_inbound(
        &self,
        slice: Duration,
        phase: &'static str,
        limit: Duration,
    ) -> Result<AdapterMessage, HostError> {
        let receiver = self.inbound.as_ref().ok_or(HostError::NotRunning)?;
        let received = if slice.is_zero() {
            receiver.try_recv().map_err(|error| match error {
                TryRecvError::Empty => RecvTimeoutError::Timeout,
                TryRecvError::Disconnected => RecvTimeoutError::Disconnected,
            })
        } else {
            receiver.recv_timeout(slice)
        };
        match received {
            Ok(Inbound::Message(message)) => Ok(message),
            Ok(Inbound::Fault(fault)) => Err(fault.into_host_error()),
            Err(RecvTimeoutError::Timeout) => Err(HostError::Timeout { phase, limit }),
            Err(RecvTimeoutError::Disconnected) => Err(HostError::ChannelClosed),
        }
    }

    fn wait_for_exit(&mut self, grace: Duration) -> bool {
        let Some(child) = self.child.as_mut() else {
            return true;
        };
        let deadline = Instant::now() + grace;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return true,
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(10));
                }
                Ok(None) => return false,
                Err(_) => return false,
            }
        }
    }

    fn terminate_process(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.cleanup_after_exit();
    }

    fn cleanup_after_exit(&mut self) {
        self.child = None;
        self.cleanup_threads();
    }

    fn cleanup_threads(&mut self) {
        self.outbound = None;
        self.inbound = None;
        for handle in [
            self.reader.take(),
            self.stderr_reader.take(),
            self.writer.take(),
        ]
        .into_iter()
        .flatten()
        {
            let _ = handle.join();
        }
        self.hello = None;
        self.recognized.clear();
        self.discovered.clear();
        self.session_capabilities.clear();
        self.attached.clear();
        self.revisions.clear();
        self.pending.clear();
        self.pending_operations.clear();
        self.last_health = None;
    }

    /// Termina il processo della generazione. Con la quarantena attiva la
    /// generazione diventa `Quarantined` e l'host non riparte più; senza, come
    /// nel daemon residente, l'host resta `Stopped` e un nuovo avvio è ammesso.
    fn quarantine(&mut self) {
        self.terminate_process();
        self.state = if self.config.quarantine {
            HostState::Quarantined
        } else {
            HostState::Stopped
        };
    }

    fn note_failure(&mut self) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.config.quarantine && self.consecutive_failures >= MAX_RESTARTS {
            self.state = HostState::Quarantined;
        } else {
            self.state = HostState::Stopped;
        }
    }
}

impl Drop for AdapterHost {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.cleanup_threads();
    }
}

fn capability_for(operation: &OperationBody) -> Option<&'static str> {
    match operation {
        OperationBody::Approve { .. } | OperationBody::Reject { .. } => Some("decideApproval"),
        OperationBody::Reply { .. } => Some("reply"),
        OperationBody::Stop => Some("stop"),
    }
}

/// Lato di prova di un adapter senza processo (vedi [`fake_adapter`]): scrive
/// gli avvisi di discovery al posto dell'adapter e conta le discovery che
/// l'hub gli ha chiesto.
#[cfg(test)]
pub(crate) struct FakePeer {
    feed: Sender<Inbound>,
    discoveries: Arc<AtomicUsize>,
}

#[cfg(test)]
impl FakePeer {
    /// Scrive un avviso di discovery per la sessione indicata, come farebbe
    /// l'adapter: l'host lo consegna al prossimo giro di lettura.
    pub(crate) fn hint(&self, session: &str) {
        let hint = DiscoveryHint {
            session_ids: vec![session.parse().expect("sessione sintetica")],
        };
        self.feed
            .send(Inbound::Message(AdapterMessage::DiscoveryHint(hint)))
            .expect("coda dell'adapter di prova aperta");
    }

    /// Discovery che l'hub ha chiesto all'adapter finora.
    pub(crate) fn discoveries(&self) -> usize {
        self.discoveries.load(Ordering::SeqCst)
    }

    /// Scrive una richiesta come farebbe l'adapter: l'host la consegna al
    /// prossimo giro di lettura dell'hub.
    pub(crate) fn raise(&self, request: RequestRaised) {
        self.feed
            .send(Inbound::Message(AdapterMessage::RequestRaised(request)))
            .expect("coda dell'adapter di prova aperta");
    }
}

/// Catalogo che l'adapter di prova dichiara alla discovery.
#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct FakeDiscovery {
    pub runtimes: Vec<totum_contract::surface_c::RuntimeInstance>,
    pub projects: Vec<totum_contract::surface_c::ProjectDescriptor>,
    pub sessions: Vec<totum_contract::surface_c::SessionDescriptor>,
}

#[cfg(test)]
pub(crate) fn fake_adapter(instance: &str) -> (AdapterHost, FakePeer) {
    fake_adapter_with(instance, Vec::new(), FakeDiscovery::default())
}

/// Host pronto senza processo, che dichiara l'istanza data e le capability
/// indicate, e il lato che recita l'adapter ([`FakePeer`]): per le prove del
/// crate — hub e supervisore — che hanno bisogno di un adapter già pronto senza
/// avviare un binario.
///
/// L'hello è già ricevuto e la generazione è la prima. Al posto del processo,
/// un thread risponde a ogni discovery con il catalogo dato (vuoto per
/// [`fake_adapter`]) e a ogni ping con il pong, contando le discovery; accetta
/// ogni operazione e la chiude con esito `succeeded`, senza toccare nulla. A un
/// `sessionStart` (N3, AD-059) risponde con l'accettazione e subito dopo con
/// l'esito `started` e una sessione nuova, che ogni discovery successiva
/// ridichiara con il suo progetto, come un adapter che l'ha creata. Termina
/// quando l'host viene rilasciato.
#[cfg(test)]
pub(crate) fn fake_adapter_with(
    instance: &str,
    capabilities: Vec<CapabilityId>,
    discovery: FakeDiscovery,
) -> (AdapterHost, FakePeer) {
    let config = HostConfig::new(
        std::env::temp_dir().join("nessun-adapter"),
        ProductId::new("reference").expect("prodotto sintetico"),
        TechnicalSurfaceId::new("synthetic").expect("superficie sintetica"),
    )
    .expect("percorso assoluto");
    let (feed, inbound) = channel();
    let (outbound, jobs) = sync_channel::<Outbound>(MAX_QUEUED_FRAMES);
    let discoveries = Arc::new(AtomicUsize::new(0));
    let answering = feed.clone();
    let counted = Arc::clone(&discoveries);
    // Gli avvii serviti e i loro progetti: ogni discovery successiva li
    // ridichiara, finché vive.
    let mut started: Vec<totum_contract::surface_c::SessionDescriptor> = Vec::new();
    let mut started_projects: Vec<totum_contract::ProjectId> = Vec::new();
    thread::spawn(move || {
        for job in jobs {
            let answers: Vec<AdapterMessage> = match totum_contract::decode(&job.document)
                .ok()
                .map(|message| message.body)
            {
                Some(Body::Adapter(AdapterMessage::Discover(discover))) => {
                    counted.fetch_add(1, Ordering::SeqCst);
                    let mut projects = discovery.projects.clone();
                    for project in &started_projects {
                        if !projects.iter().any(|known| known.project_id == *project) {
                            projects.push(ProjectDescriptor {
                                project_id: project.clone(),
                                label: None,
                            });
                        }
                    }
                    let mut sessions = discovery.sessions.clone();
                    sessions.extend(started.iter().cloned());
                    vec![AdapterMessage::DiscoveryResult(DiscoveryResult {
                        discovery_id: discover.discovery_id,
                        runtimes: discovery.runtimes.clone(),
                        projects,
                        sessions,
                    })]
                }
                Some(Body::Adapter(AdapterMessage::Operation(operation))) => vec![
                    AdapterMessage::OperationAccepted(OperationAccepted {
                        operation_id: operation.operation_id.clone(),
                    }),
                    AdapterMessage::OperationResult(OperationResult {
                        operation_id: operation.operation_id,
                        outcome: OperationOutcome::Succeeded { summary: None },
                    }),
                ],
                Some(Body::Adapter(AdapterMessage::SessionStart(start))) => {
                    // Come un adapter che crea la sessione: la dichiara nel
                    // progetto dell'operazione, sul primo runtime, in modalità
                    // `managed`, senza `startTask` fra le proprie capability.
                    let index = started.len() + 1;
                    let declared: Vec<CapabilityId> = discovery
                        .runtimes
                        .first()
                        .map(|runtime| runtime.declared_capabilities.clone())
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|capability| capability.as_str() != START_TASK)
                        .collect();
                    let descriptor = started_descriptor(index, start.project_id.clone(), declared);
                    started_projects.push(start.project_id);
                    started.push(descriptor.clone());
                    vec![
                        AdapterMessage::OperationAccepted(OperationAccepted {
                            operation_id: start.operation_id.clone(),
                        }),
                        AdapterMessage::SessionStartResult(SessionStartResult {
                            operation_id: start.operation_id,
                            outcome: SessionStartOutcome::Started,
                            session: Some(Box::new(descriptor)),
                        }),
                    ]
                }
                Some(Body::Adapter(AdapterMessage::Ping(ping))) => {
                    vec![AdapterMessage::Pong(Pong { nonce: ping.nonce })]
                }
                _ => Vec::new(),
            };
            // Le risposte entrano in coda prima della conferma della scrittura:
            // l'host le trova già in attesa quando l'invio restituisce.
            for answer in answers {
                let _ = answering.send(Inbound::Message(answer));
            }
            let _ = job.ack.send(Ok(()));
        }
    });
    let mut host = AdapterHost::new(config);
    host.state = HostState::Ready;
    host.generation = 1;
    let hello = AdapterHello {
        adapter_instance_id: instance.parse().expect("istanza sintetica"),
        product_id: "reference".parse().expect("prodotto sintetico"),
        technical_surface_id: "synthetic".parse().expect("superficie sintetica"),
        adapter_version: "0.1.0".to_owned(),
        supported_protocol: totum_contract::ADAPTER_SUPPORTED_RANGE,
        declared_capabilities: capabilities,
    };
    let hub_hello = totum_contract::negotiate_adapter_handshake(
        &hello,
        totum_contract::ADAPTER_SUPPORTED_RANGE,
    )
    .expect("hello sintetico valido");
    host.recognized = hub_hello
        .recognized_capabilities
        .iter()
        .map(|capability| capability.as_str().to_owned())
        .collect();
    host.hello = Some(hello);
    host.inbound = Some(inbound);
    host.outbound = Some(outbound);
    (host, FakePeer { feed, discoveries })
}

/// Il descrittore della sessione che l'adapter di prova dichiara per un
/// `sessionStart` servito (N3): l'esecuzione numero `index` del runtime
/// `rt.one`, nel progetto dell'operazione, in modalità `managed`.
#[cfg(test)]
fn started_descriptor(
    index: usize,
    project: totum_contract::ProjectId,
    declared: Vec<CapabilityId>,
) -> totum_contract::surface_c::SessionDescriptor {
    totum_contract::surface_c::SessionDescriptor {
        session_id: format!("sess.started.{index}")
            .parse()
            .expect("sessione sintetica"),
        project_id: project,
        runtime_id: "rt.one".parse().expect("runtime sintetico"),
        mode: totum_contract::surface_c::SessionMode::Managed,
        state: totum_contract::surface_c::SessionState::Working,
        conversation: totum_contract::surface_c::ConversationRef {
            conversation_id: format!("conv.started.{index}")
                .parse()
                .expect("conversazione"),
        },
        execution: totum_contract::surface_c::ExecutionRef {
            execution_id: format!("exec.started.{index}").parse().expect("esecuzione"),
        },
        declared_capabilities: declared,
        unavailable_capabilities: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use totum_contract::ids::RequestId;
    use totum_contract::surface_b::{ActionDigest, RequestKind, RiskClass, StructuredAction};
    use totum_contract::surface_c::{
        ConversationRef, ExecutionRef, HealthState, OperationAccepted, OperationOutcome,
        OperationResult, ProjectDescriptor, RequestRaised, RuntimeInstance, RuntimeState,
        SessionDescriptor, SessionEventKind, SessionMode, SessionState,
    };

    /// Host pronto la cui coda in arrivo è alimentata direttamente dalla prova:
    /// nessun processo, così un'attesa che scade è osservabile senza dipendere
    /// dai tempi di risposta dell'adapter di riferimento, che risponde subito.
    fn queued_host() -> (AdapterHost, Sender<Inbound>) {
        let config = HostConfig::new(
            std::env::temp_dir().join("nessun-adapter"),
            ProductId::new("reference").expect("prodotto sintetico"),
            TechnicalSurfaceId::new("synthetic").expect("superficie sintetica"),
        )
        .expect("percorso assoluto");
        let (sender, receiver) = channel();
        let mut host = AdapterHost::new(config);
        host.state = HostState::Ready;
        host.inbound = Some(receiver);
        (host, sender)
    }

    fn session_event(revision: u64) -> AdapterMessage {
        AdapterMessage::SessionEvent(SessionEvent {
            session_id: "sess.one".parse().expect("sessione"),
            revision,
            event: SessionEventKind::Updated {
                state: SessionState::Working,
                mode: None,
            },
        })
    }

    fn health() -> AdapterMessage {
        AdapterMessage::Health(Health {
            state: HealthState::Healthy,
            detail: None,
        })
    }

    /// Attesa più lunga di una fetta, con margine perché la scadenza cada fra
    /// due fette e non sul bordo di una.
    fn longer_than_a_slice() -> Duration {
        RECEIVE_SLICE * 3 + Duration::from_millis(40)
    }

    #[test]
    fn the_wait_loop_reaches_its_deadline_instead_of_the_first_slice() {
        // `receive` è l'unico ciclo di attesa di handshake, discovery,
        // operazione, esito e ping: nessuno di quei cicli può finire con la
        // prima fetta.
        let (host, _sender) = queued_host();
        let wait = longer_than_a_slice();
        let started = Instant::now();
        let error = host
            .receive(started + wait, "prova", wait)
            .expect_err("coda vuota");
        assert!(
            matches!(error, HostError::Timeout { phase: "prova", limit } if limit == wait),
            "{error:?}"
        );
        assert!(
            started.elapsed() >= wait,
            "the wait ended after {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn an_event_that_arrives_after_the_first_slice_is_still_delivered() {
        let (mut host, sender) = queued_host();
        host.attached.insert("sess.one".to_owned());
        // L'evento arriva quando la prima fetta è già scaduta.
        let late = thread::spawn(move || {
            thread::sleep(RECEIVE_SLICE * 3);
            // Se la prova è già terminata la coda è chiusa: non c'è più nessuno
            // a cui consegnare.
            let _ = sender.send(Inbound::Message(session_event(1)));
        });
        let event = host
            .next_adapter_event(RECEIVE_SLICE * 10)
            .expect("evento consegnato dopo la prima fetta");
        late.join().expect("mittente terminato");
        assert!(
            matches!(&event, AdapterEvent::Session(event) if event.revision == 1),
            "{event:?}"
        );
        assert_eq!(host.revisions.get("sess.one"), Some(&1));
    }

    #[test]
    fn a_health_update_does_not_end_the_wait() {
        let (mut host, sender) = queued_host();
        sender
            .send(Inbound::Message(health()))
            .expect("coda aperta");
        let wait = longer_than_a_slice();
        let started = Instant::now();
        let error = host
            .next_adapter_event(wait)
            .expect_err("nessun evento in coda");
        assert!(
            matches!(error, HostError::Timeout { limit, .. } if limit == wait),
            "{error:?}"
        );
        assert!(
            started.elapsed() >= wait,
            "the wait ended after {:?}",
            started.elapsed()
        );
        assert_eq!(host.state(), HostState::Ready, "un timeout non è un guasto");
    }

    #[test]
    fn a_zero_timeout_probe_reads_what_is_queued_without_waiting() {
        let (mut host, sender) = queued_host();
        host.attached.insert("sess.one".to_owned());
        // L'aggiornamento di salute viene prima dell'evento: il sondaggio non
        // lo consegna come evento e non lo lascia davanti all'evento.
        sender
            .send(Inbound::Message(health()))
            .expect("coda aperta");
        sender
            .send(Inbound::Message(session_event(1)))
            .expect("coda aperta");

        let started = Instant::now();
        let event = host
            .next_adapter_event(Duration::ZERO)
            .expect("evento già in coda");
        assert!(
            matches!(&event, AdapterEvent::Session(event) if event.revision == 1),
            "{event:?}"
        );
        assert_eq!(
            host.last_health().map(|health| health.state),
            Some(HealthState::Healthy)
        );
        assert!(matches!(
            host.next_adapter_event(Duration::ZERO),
            Err(HostError::Timeout { limit, .. }) if limit == Duration::ZERO
        ));
        assert!(
            started.elapsed() < RECEIVE_SLICE,
            "un sondaggio non attende: {:?}",
            started.elapsed()
        );
    }

    // --- avvisi di discovery (M5.1) ------------------------------------------

    /// Host pronto la cui coda in uscita è servita da un thread che conferma
    /// ogni frame, sempre senza processo: così la prova può attendere una
    /// discovery, un'operazione o un ping con la coda in arrivo alimentata a
    /// mano. L'arresto dell'host chiude la coda e il thread termina.
    fn with_outbound(host: &mut AdapterHost) -> JoinHandle<()> {
        let (sender, receiver) = sync_channel(MAX_QUEUED_FRAMES);
        host.outbound = Some(sender);
        thread::spawn(move || {
            for job in receiver {
                let _ = job.ack.send(Ok(()));
            }
        })
    }

    fn session_id(value: &str) -> SessionId {
        value.parse().expect("identificatore sintetico")
    }

    fn discovery_hint(session_ids: &[&str]) -> AdapterMessage {
        AdapterMessage::DiscoveryHint(DiscoveryHint {
            session_ids: session_ids.iter().map(|id| session_id(id)).collect(),
        })
    }

    fn raised(request: &str) -> AdapterMessage {
        AdapterMessage::RequestRaised(RequestRaised {
            session_id: session_id("sess.one"),
            session_revision: 1,
            request_id: request.parse().expect("richiesta sintetica"),
            kind: RequestKind::Approval,
            action: StructuredAction {
                description: "Run the synthetic test command".to_owned(),
                digest: ActionDigest::new("0123456789abcdef").expect("impronta sintetica"),
            },
            explanation: None,
            expires_at_unix_ms: None,
            reported_risk: Some(RiskClass::Low),
        })
    }

    /// Risultato di discovery con una sola sessione, che dichiara `readStatus`.
    fn one_session_discovery(discovery: &DiscoveryId) -> AdapterMessage {
        let capability = "readStatus".parse().expect("capability sintetica");
        AdapterMessage::DiscoveryResult(DiscoveryResult {
            discovery_id: discovery.clone(),
            runtimes: vec![RuntimeInstance {
                runtime_id: "rt.one".parse().expect("runtime sintetico"),
                product_id: "reference".parse().expect("prodotto sintetico"),
                technical_surface_id: "synthetic".parse().expect("superficie sintetica"),
                runtime_version: "0.1.0".to_owned(),
                state: RuntimeState::Available,
                declared_capabilities: Vec::new(),
            }],
            projects: vec![ProjectDescriptor {
                project_id: "proj.one".parse().expect("progetto sintetico"),
                label: None,
            }],
            sessions: vec![SessionDescriptor {
                session_id: session_id("sess.one"),
                project_id: "proj.one".parse().expect("progetto sintetico"),
                runtime_id: "rt.one".parse().expect("runtime sintetico"),
                mode: SessionMode::Observed,
                state: SessionState::Working,
                conversation: ConversationRef {
                    conversation_id: "conv.one".parse().expect("conversazione sintetica"),
                },
                execution: ExecutionRef {
                    execution_id: "exec.one".parse().expect("esecuzione sintetica"),
                },
                declared_capabilities: vec![capability],
                unavailable_capabilities: Vec::new(),
            }],
        })
    }

    #[test]
    fn a_hint_that_arrives_while_an_operation_is_pending_is_delivered_after_it() {
        let (mut host, sender) = queued_host();
        let acks = with_outbound(&mut host);
        host.attached.insert("sess.one".to_owned());
        host.session_capabilities.insert(
            "sess.one".to_owned(),
            HashSet::from(["decideApproval".to_owned()]),
        );
        let operation: OperationId = "op.one".parse().expect("operazione");
        let request: RequestId = "req.one".parse().expect("richiesta");

        // L'avviso arriva mentre l'host attende l'operazione: prima
        // dell'accettazione e dell'esito, e prima di una richiesta del runtime
        // che lo segue.
        for message in [
            discovery_hint(&["sess.one"]),
            AdapterMessage::OperationAccepted(OperationAccepted {
                operation_id: operation.clone(),
            }),
            AdapterMessage::OperationResult(OperationResult {
                operation_id: operation.clone(),
                outcome: OperationOutcome::Succeeded { summary: None },
            }),
            raised("req.one"),
        ] {
            sender.send(Inbound::Message(message)).expect("coda aperta");
        }

        // L'operazione e il suo esito non ne risentono.
        let resolution = host
            .operation(
                &session_id("sess.one"),
                operation.clone(),
                OperationBody::Approve {
                    request_id: request.clone(),
                    request_revision: 1,
                },
            )
            .expect("operazione");
        assert_eq!(resolution, OperationResolution::Accepted);
        assert!(matches!(
            host.operation_result(&operation).expect("esito"),
            OperationOutcome::Succeeded { .. }
        ));

        // L'avviso è il prossimo evento, e prima della richiesta che lo
        // seguiva: l'ordine di arrivo è conservato.
        let hint = host
            .next_adapter_event(Duration::ZERO)
            .expect("avviso parcheggiato");
        assert_eq!(
            hint,
            AdapterEvent::DiscoveryHint(DiscoveryHint {
                session_ids: vec![session_id("sess.one")]
            })
        );
        assert!(matches!(
            host.next_adapter_event(Duration::ZERO),
            Ok(AdapterEvent::RequestRaised(event)) if event.request_id == request
        ));
        assert!(matches!(
            host.next_adapter_event(Duration::ZERO),
            Err(HostError::Timeout { limit, .. }) if limit == Duration::ZERO
        ));
        assert_eq!(host.state(), HostState::Ready, "un avviso non è un guasto");

        host.stop().expect("arresto");
        acks.join().expect("thread delle conferme terminato");
    }

    #[test]
    fn a_hint_that_arrives_while_a_discovery_or_a_ping_is_pending_is_not_lost() {
        let (mut host, sender) = queued_host();
        let acks = with_outbound(&mut host);
        host.recognized.insert("readStatus".to_owned());
        let discovery: DiscoveryId = "disc.one".parse().expect("discovery");

        // Un avviso prima del risultato di discovery e un altro prima del pong.
        for message in [
            discovery_hint(&["sess.one"]),
            one_session_discovery(&discovery),
            discovery_hint(&["sess.one", "sess.two"]),
            AdapterMessage::Pong(Pong { nonce: 7 }),
        ] {
            sender.send(Inbound::Message(message)).expect("coda aperta");
        }

        assert_eq!(
            host.discover(discovery).expect("discovery").sessions.len(),
            1
        );
        host.ping(7).expect("pong");

        // I due avvisi, nell'ordine di arrivo, poi nulla.
        let first = host
            .next_adapter_event(Duration::ZERO)
            .expect("primo avviso parcheggiato");
        assert_eq!(
            first,
            AdapterEvent::DiscoveryHint(DiscoveryHint {
                session_ids: vec![session_id("sess.one")]
            })
        );
        let second = host
            .next_adapter_event(Duration::ZERO)
            .expect("secondo avviso parcheggiato");
        assert_eq!(
            second,
            AdapterEvent::DiscoveryHint(DiscoveryHint {
                session_ids: vec![session_id("sess.one"), session_id("sess.two")]
            })
        );
        assert!(matches!(
            host.next_adapter_event(Duration::ZERO),
            Err(HostError::Timeout { limit, .. }) if limit == Duration::ZERO
        ));
        assert_eq!(host.state(), HostState::Ready);

        host.stop().expect("arresto");
        acks.join().expect("thread delle conferme terminato");
    }

    #[test]
    fn next_event_still_treats_a_hint_as_an_unexpected_message() {
        // La lettura di D6 consegna soltanto eventi di sessione: per lei un
        // avviso è un messaggio inatteso, come una richiesta del runtime.
        let (mut host, sender) = queued_host();
        host.attached.insert("sess.one".to_owned());
        sender
            .send(Inbound::Message(discovery_hint(&["sess.one"])))
            .expect("coda aperta");
        assert!(matches!(
            host.next_event(Duration::from_secs(1)),
            Err(HostError::UnexpectedMessage {
                expected: "sessionEvent",
                ..
            })
        ));
        assert_eq!(host.state(), HostState::Quarantined);
    }
}
