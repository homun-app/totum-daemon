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
//!   quarantena la generazione;
//! - un'operazione distingue accettazione e esito; se il canale cade dopo
//!   l'accettazione l'esito è [`HostError::OutcomeUnknown`] e non viene
//!   ritentato;
//! - i limiti di prova, il backoff e la quarantena sono costanti di questo
//!   incremento, non default di prodotto.
//!
//! L'host non è collegato al binario residente, non apre listener e non è una
//! sandbox: un processo dello stesso account resta in grado di leggere i file
//! dell'utente, come dichiarato in ADR-012.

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
    Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError, channel, sync_channel,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use totum_contract::envelope::{ApiSurface, Envelope};
use totum_contract::error::{DecodeError, EncodeError, ProtocolError};
use totum_contract::frame::{read_frame, write_frame};
use totum_contract::ids::{
    DiscoveryId, MessageId, OperationId, ProductId, SessionId, TechnicalSurfaceId,
};
use totum_contract::message::{AdapterMessage, Body, Message};
use totum_contract::surface_c::{
    AdapterHello, Attach, Detach, Discover, DiscoveryResult, Health, Operation, OperationBody,
    OperationOutcome, Ping, Pong, SessionEvent, Shutdown, ShutdownReason,
};
use totum_contract::version::ADAPTER_SURFACE_VERSION;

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

/// Configurazione dell'host.
#[derive(Clone, Debug)]
pub struct HostConfig {
    pub executable: PathBuf,
    pub arguments: Vec<OsString>,
    pub product_id: ProductId,
    pub technical_surface_id: TechnicalSurfaceId,
}

impl HostConfig {
    /// Costruisce la configurazione rifiutando un percorso non assoluto.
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
    pending_events: VecDeque<SessionEvent>,
    pending_operations: HashSet<String>,
    last_health: Option<Health>,
    consecutive_failures: usize,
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
            pending_events: VecDeque::new(),
            pending_operations: HashSet::new(),
            last_health: None,
            consecutive_failures: 0,
        }
    }

    pub fn state(&self) -> HostState {
        self.state
    }

    pub fn generation(&self) -> u64 {
        self.generation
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
        match self.spawn_process() {
            Ok(()) => {}
            Err(error) => {
                self.note_failure();
                return Err(error);
            }
        }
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
        if self.state == HostState::Quarantined || self.consecutive_failures >= MAX_RESTARTS {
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
        if !self.wait_for_exit(SHUTDOWN_GRACE) {
            self.terminate_process();
        } else {
            self.cleanup_after_exit();
        }
        self.state = HostState::Stopped;
        Ok(())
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
                AdapterMessage::SessionEvent(event) => self.record_session_event(event)?,
                AdapterMessage::Health(health) => self.last_health = Some(health),
                other => {
                    return Err(HostError::UnexpectedMessage {
                        expected: "discoveryResult",
                        found: format!("{other:?}"),
                    });
                }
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

    /// Legge il prossimo evento delle sessioni attaccate.
    pub fn next_event(&mut self, timeout: Duration) -> Result<SessionEvent, HostError> {
        self.require_ready()?;
        if let Some(event) = self.pending_events.pop_front() {
            return Ok(event);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let message = self.receive(deadline, "event", timeout)?;
            match message {
                AdapterMessage::SessionEvent(event) => {
                    self.record_session_event(event)?;
                    return Ok(self
                        .pending_events
                        .pop_front()
                        .expect("l'evento appena registrato è in coda"));
                }
                AdapterMessage::Health(health) => self.last_health = Some(health),
                other => {
                    self.quarantine();
                    return Err(HostError::UnexpectedMessage {
                        expected: "sessionEvent",
                        found: format!("{other:?}"),
                    });
                }
            }
        }
    }

    fn record_session_event(&mut self, event: SessionEvent) -> Result<(), HostError> {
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
        self.pending_events.push_back(event);
        Ok(())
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
                AdapterMessage::SessionEvent(event) => self.record_session_event(event)?,
                AdapterMessage::Health(health) => self.last_health = Some(health),
                other => {
                    return Err(HostError::UnexpectedMessage {
                        expected: "operationAccepted o operationRejected",
                        found: format!("{other:?}"),
                    });
                }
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
                AdapterMessage::SessionEvent(event) => self.record_session_event(event)?,
                AdapterMessage::Health(health) => self.last_health = Some(health),
                other => {
                    return Err(HostError::UnexpectedMessage {
                        expected: "operationResult",
                        found: format!("{other:?}"),
                    });
                }
            }
        }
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
                AdapterMessage::SessionEvent(event) => self.record_session_event(event)?,
                AdapterMessage::Health(health) => self.last_health = Some(health),
                other => {
                    return Err(HostError::UnexpectedMessage {
                        expected: "pong",
                        found: format!("{other:?}"),
                    });
                }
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
        self.pending_events.clear();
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
            let slice = (deadline - now).min(Duration::from_millis(50));
            let receiver = self.inbound.as_ref().ok_or(HostError::NotRunning)?;
            match receiver.recv_timeout(slice) {
                Ok(Inbound::Message(message)) => return Ok(message),
                Ok(Inbound::Fault(fault)) => return Err(fault.into_host_error()),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(HostError::ChannelClosed),
            }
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
        self.pending_events.clear();
        self.pending_operations.clear();
        self.last_health = None;
    }

    fn quarantine(&mut self) {
        self.state = HostState::Quarantined;
        self.terminate_process();
    }

    fn note_failure(&mut self) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.consecutive_failures >= MAX_RESTARTS {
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
