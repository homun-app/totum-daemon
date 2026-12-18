//! Runtime dell'adapter: superficie C verso l'hub, JSON-RPC ACP verso il
//! figlio, e lo stato che tiene insieme i due.
//!
//! Regole che valgono per tutto il modulo:
//!
//! - verso l'hub non parte mai il messaggio di una sessione che l'hub non ha
//!   collegato: un evento per una sessione non collegata mette la generazione
//!   in quarantena e una richiesta per una sessione non collegata sospende
//!   le decisioni dell'adapter;
//! - verso l'agente si scrive soltanto ciò che il protocollo prevede, con una
//!   risposta per ogni richiesta dell'agente, così l'agente non resta mai in
//!   attesa dietro una decisione che non arriva;
//! - dell'agente all'hub arrivano soltanto stati, digest e un unico testo:
//!   il `title` della chiamata di strumento di una richiesta di permesso,
//!   neutralizzato, nella descrizione che legge chi approva. Messaggi,
//!   pensieri, piani, input e output degli strumenti e titoli delle sessioni
//!   non partono mai;
//! - un documento dell'agente che non si capisce degrada il runtime e basta:
//!   nessun panico.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;
use totum_contract::MAX_MESSAGE_BYTES;
use totum_contract::envelope::{ApiSurface, Envelope};
use totum_contract::error::{ErrorCode, ProtocolError};
use totum_contract::frame::{FrameError, HEADER_BYTES, write_frame};
use totum_contract::ids::{
    AdapterInstanceId, CapabilityId, ConversationId, DiscoveryId, ExecutionId, MessageId,
    OperationId, ProductId, ProjectId, RequestId, RuntimeInstanceId, SessionId, TechnicalSurfaceId,
};
use totum_contract::limits::{
    MAX_DISCOVERED_PROJECTS, MAX_DISCOVERED_SESSIONS, MAX_HINTED_SESSIONS, MAX_REPLY_TEXT_CHARS,
};
use totum_contract::message::{AdapterMessage, Body, Message};
use totum_contract::surface_b::{ActionDigest, RequestKind, RiskClass, StructuredAction};
use totum_contract::surface_c::{
    AdapterHello, Attach, ConversationRef, Detach, DiscoveryHint, DiscoveryResult, ExecutionRef,
    Health, HealthState, Operation, OperationAccepted, OperationBody, OperationOutcome,
    OperationRejected, OperationResult, Pong, ProjectDescriptor, RequestRaised, RequestResolution,
    RequestResolved, RuntimeInstance, RuntimeState, SessionDescriptor, SessionEvent,
    SessionEventKind, SessionMode, SessionState, Shutdown, UnavailableCapability,
    UnavailableCapabilityReason, UnknownOutcomeReason,
};
use totum_contract::version::{ADAPTER_SUPPORTED_RANGE, ADAPTER_SURFACE_VERSION};

use crate::acp::{
    self, AgentCapabilities, Inbound, InitializeParams, InitializeResult, ListSessionsParams,
    ListSessionsResult, Malformed, PermissionOption, PermissionOutcome, PromptParams, PromptResult,
    RequestId as AgentRequestId, RequestPermissionParams, RequestPermissionResult, RpcError,
    SessionInfo, SessionNotification, SessionSetupParams, StopReason, ToolCall,
};
use crate::args::{Config, SURFACE};
use crate::child;
use crate::line::{Line, read_bounded_line};
use crate::root::ObserveRoot;
use crate::{action, ids};

/// Capacità dichiarate nell'handshake con l'hub. Sono fisse perché l'hello
/// precede l'handshake con l'agente; la discovery le restringe al runtime e
/// alla sessione in base a ciò che l'agente annuncia.
const ADAPTER_CAPABILITIES: &[&str] = &[
    "discoverSessions",
    "readStatus",
    "receiveApproval",
    "decideApproval",
    "receiveInput",
    "reply",
    "stop",
];

/// Capacità di una sessione che l'adapter sa collegare all'agente.
const SESSION_CAPABILITIES: &[&str] = &[
    "readStatus",
    "receiveApproval",
    "decideApproval",
    "receiveInput",
    "reply",
    "stop",
];

/// Capacità di una sessione che l'adapter non sa collegare: resta la sola
/// lettura dello stato, che è sempre `unknown`.
const OBSERVED_CAPABILITIES: &[&str] = &["readStatus"];

/// Le operazioni che mancano a una sessione non collegabile all'agente.
const OPERATION_CAPABILITIES: &[&str] = &[
    "receiveApproval",
    "decideApproval",
    "receiveInput",
    "reply",
    "stop",
];

/// Capacità che questo incremento non implementa.
const UNAVAILABLE_CAPABILITIES: &[&str] = &[
    "readTimeline",
    "readFiles",
    "readDiff",
    "startTask",
    "pause",
    "resume",
    "retry",
];

/// Tempo concesso a una discovery per aspettare l'handshake dell'agente e
/// leggere tutte le pagine: sta sotto i due secondi che l'hub concede alla
/// risposta.
const DISCOVERY_BUDGET: Duration = Duration::from_millis(1_200);

/// Tempo concesso a un elenco che continua in background dopo che la discovery
/// è stata risposta.
const BACKGROUND_LIST_BUDGET: Duration = Duration::from_secs(5);

/// Tempo concesso all'agente per rispondere a `initialize`.
const AGENT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Tempo concesso a `session/prompt` per rispondere `cancelled` dopo un
/// `stop`: come per la discovery, sta sotto l'attesa dell'hub.
const OPERATION_ACK_TIMEOUT: Duration = Duration::from_millis(1_200);

/// Tempo concesso all'hub per il suo hello.
const HUB_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);

/// Pagine di `session/list` lette per una discovery.
const MAX_LIST_PAGES: usize = 16;

/// Lunghezza massima di un identificativo di sessione dell'agente che viene
/// rappresentato; oltre, la sessione non si dichiara.
const MAX_AGENT_SESSION_ID_BYTES: usize = 1024;

const CHILD_LINE_LIMIT: usize = 8 * 1024 * 1024;

const AUTH_REQUIRED_DETAIL: &str = "the agent requires authentication: sign in to the agent \
    from a terminal, because the adapter never sends authenticate";
const NO_LIST_DETAIL: &str = "the agent does not advertise session/list: discovery stays empty \
    until the agent supports it";
const INPUT_DESCRIPTION: &str = "Scrivi un messaggio a questa sessione";

#[derive(Clone, Debug)]
pub struct Exit {
    pub code: i32,
    pub message: String,
}

impl Exit {
    pub fn usage(message: impl Into<String>) -> Self {
        Self {
            code: 2,
            message: message.into(),
        }
    }

    fn fatal(message: impl Into<String>) -> Self {
        Self {
            code: 1,
            message: message.into(),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self {
            code: 1,
            message: message.into(),
        }
    }
}

struct Peer {
    out: io::StdoutLock<'static>,
    next: u64,
}

impl Peer {
    fn new() -> Self {
        Self {
            out: io::stdout().lock(),
            next: 0,
        }
    }

    fn send(&mut self, body: AdapterMessage) -> Result<(), Exit> {
        self.next += 1;
        let id = MessageId::new(format!("acp-{}-{}", std::process::id(), self.next))
            .map_err(|_| Exit::internal("message id"))?;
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
            .map_err(|_| Exit::internal("message not encodable"))?;
        write_frame(&mut self.out, document.as_bytes())
            .map_err(|_| Exit::fatal("writing to surface C failed"))
    }
}

enum HubFrame {
    Document(Vec<u8>),
    EndOfStream,
}

/// Legge un frame dell'hub. Il primo byte si legge da solo, così la fine dello
/// standard input si distingue da un frame troncato.
fn read_hub_frame(reader: &mut impl Read) -> Result<HubFrame, FrameError> {
    let mut header = [0u8; HEADER_BYTES];
    loop {
        match reader.read(&mut header[..1]) {
            Ok(0) => return Ok(HubFrame::EndOfStream),
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(FrameError::Io(error)),
        }
    }
    read_exact_frame(reader, &mut header[1..])?;
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 {
        return Err(FrameError::Empty);
    }
    if length > MAX_MESSAGE_BYTES {
        return Err(FrameError::Oversized {
            found: length,
            limit: MAX_MESSAGE_BYTES,
        });
    }
    let mut document = vec![0u8; length];
    read_exact_frame(reader, &mut document)?;
    Ok(HubFrame::Document(document))
}

fn read_exact_frame(reader: &mut impl Read, buffer: &mut [u8]) -> Result<(), FrameError> {
    let mut filled = 0;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..]) {
            Ok(0) => {
                return Err(FrameError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated frame",
                )));
            }
            Ok(n) => filled += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(FrameError::Io(error)),
        }
    }
    Ok(())
}

enum MainEvent {
    Hub(HubEvent),
    Child(ChildEvent),
}

enum HubEvent {
    Message(AdapterMessage),
    /// Un'operazione che il contratto rifiuta ma che resta riconoscibile: ha
    /// diritto a un rifiuto esplicito invece della caduta del canale.
    InvalidOperation(OperationId),
    Closed,
    Broken(String),
}

enum ChildEvent {
    Inbound(Inbound),
    Malformed(Malformed),
    Closed,
}

/// Riconosce in un documento che il contratto rifiuta un'operazione a cui
/// rispondere. Serve ai casi in cui è proprio il corpo a non passare la
/// validazione — per esempio una risposta con il testo vuoto — perché l'hub
/// comunque attende un rifiuto o un'accettazione.
fn invalid_operation(document: &[u8]) -> Option<OperationId> {
    let value: Value = serde_json::from_slice(document).ok()?;
    if value.get("type").and_then(Value::as_str) != Some("operation") {
        return None;
    }
    let id = value.get("operationId").and_then(Value::as_str)?;
    OperationId::new(id).ok()
}

fn spawn_hub_reader(tx: Sender<MainEvent>) {
    thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            match read_hub_frame(&mut input) {
                Ok(HubFrame::Document(document)) => match totum_contract::decode(&document) {
                    Ok(message) => match message.body {
                        Body::Adapter(adapter_message) => {
                            if tx
                                .send(MainEvent::Hub(HubEvent::Message(adapter_message)))
                                .is_err()
                            {
                                break;
                            }
                        }
                        _ => {
                            let _ = tx.send(MainEvent::Hub(HubEvent::Broken(
                                "message on the wrong surface".into(),
                            )));
                            break;
                        }
                    },
                    Err(_) => match invalid_operation(&document) {
                        Some(operation_id) => {
                            if tx
                                .send(MainEvent::Hub(HubEvent::InvalidOperation(operation_id)))
                                .is_err()
                            {
                                break;
                            }
                        }
                        None => {
                            let _ = tx.send(MainEvent::Hub(HubEvent::Broken(
                                "invalid contract document".into(),
                            )));
                            break;
                        }
                    },
                },
                Ok(HubFrame::EndOfStream) => {
                    let _ = tx.send(MainEvent::Hub(HubEvent::Closed));
                    break;
                }
                Err(_) => {
                    let _ = tx.send(MainEvent::Hub(HubEvent::Broken("invalid hub frame".into())));
                    break;
                }
            }
        }
    });
}

struct ChildHandle {
    child: Child,
    stdin: ChildStdin,
}

/// Avvia l'agente e il thread che legge il suo standard output, una riga per
/// messaggio, con un limite per riga. Lo standard error del figlio è scartato.
fn spawn_child(
    cfg: &Config,
    root: &ObserveRoot,
    tx: Sender<MainEvent>,
) -> Result<ChildHandle, Exit> {
    let mut child = child::command(cfg, root.path())
        .spawn()
        .map_err(|_| Exit::fatal("could not start the agent"))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| Exit::fatal("agent stdin"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Exit::fatal("agent stdout"))?;
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let malformed = |reason| MainEvent::Child(ChildEvent::Malformed(reason));
        loop {
            match read_bounded_line(&mut reader, CHILD_LINE_LIMIT) {
                Ok(Some(Line::Text(line))) => match acp::parse_line(&line) {
                    Ok(None) => {}
                    Ok(Some(inbound)) => {
                        if tx
                            .send(MainEvent::Child(ChildEvent::Inbound(inbound)))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(reason) => {
                        if tx.send(malformed(reason)).is_err() {
                            break;
                        }
                    }
                },
                Ok(Some(Line::Oversized)) => {
                    if tx.send(malformed(Malformed::Oversized)).is_err() {
                        break;
                    }
                }
                Ok(None) => {
                    let _ = tx.send(MainEvent::Child(ChildEvent::Closed));
                    break;
                }
                Err(_) => {
                    let _ = tx.send(MainEvent::Child(ChildEvent::Closed));
                    break;
                }
            }
        }
    });
    Ok(ChildHandle { child, stdin })
}

enum Agent {
    /// `initialize` è stato inviato e la risposta non è arrivata.
    Initializing {
        deadline: Instant,
    },
    Ready {
        capabilities: AgentCapabilities,
    },
    Unavailable {
        reason: &'static str,
    },
}

/// Legame fra una sessione di Totum e la sessione dell'agente.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Link {
    /// Non ancora chiesto.
    None,
    /// `session/resume` o `session/load` in corso.
    Pending,
    Linked,
    /// L'agente non annuncia né `session/resume` né `session/load`.
    Unsupported,
    /// L'agente ha risposto con un errore.
    Refused,
}

#[derive(Clone, Debug)]
struct PendingPrompt {
    call: u64,
    /// Richiesta di input che attende la prova che il prompt è stato preso.
    input_request: Option<String>,
}

#[derive(Clone, Debug)]
struct PendingStop {
    operation_id: OperationId,
    deadline: Instant,
}

#[derive(Clone, Debug)]
struct SessionEntry {
    acp_id: String,
    totum_id: SessionId,
    conversation_id: ConversationId,
    execution_id: ExecutionId,
    cwd: String,
    listed: bool,
    attached: bool,
    link: Link,
    /// Vero durante `session/load`: gli aggiornamenti replicati si ignorano.
    replaying: bool,
    state: SessionState,
    revision: u64,
    prompt: Option<PendingPrompt>,
    stops: Vec<PendingStop>,
}

impl SessionEntry {
    fn mode(&self) -> SessionMode {
        if self.link == Link::Linked {
            SessionMode::Prepared
        } else {
            SessionMode::Observed
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InteractionKind {
    Approval,
    Input,
}

/// Ciò che l'hub mostra di una richiesta: la descrizione, l'impronta che lega
/// la decisione all'azione e la classe di rischio riportata.
#[derive(Clone, Debug)]
struct RaisedAction {
    description: String,
    digest: String,
    reported_risk: Option<RiskClass>,
}

impl RaisedAction {
    /// L'azione di un permesso ACP: descrizione dal titolo neutro della
    /// categoria e dal `title` della chiamata, neutralizzato; rischio dalla
    /// categoria; impronta dai campi canonici del `toolCall` ricevuto.
    fn permission(session_id: &str, call: &acp::ToolCall, tool_call: &Value) -> Self {
        Self {
            description: action::describe(call.kind, call.title.as_deref()),
            digest: action::permission_digest(session_id, tool_call),
            reported_risk: action::reported_risk(call.kind),
        }
    }

    /// La richiesta di input con cui l'adapter apre una sessione in attesa.
    fn input(session_id: &str) -> Self {
        Self {
            description: ids::short_description(INPUT_DESCRIPTION, 256),
            digest: action::action_digest(&["acp", "input", session_id]),
            reported_risk: None,
        }
    }
}

#[derive(Clone, Debug)]
struct Interaction {
    request_id: String,
    request_id_value: RequestId,
    session_key: String,
    session_id: SessionId,
    kind: InteractionKind,
    description: String,
    digest: String,
    reported_risk: Option<RiskClass>,
    expires_at_unix_ms: u64,
    /// Per un permesso: la scadenza della decisione. Per un input a cui si
    /// è già risposto: il tempo concesso alla prova che il prompt è stato
    /// preso.
    deadline: Instant,
    raised: bool,
    /// Identificatore JSON-RPC della richiesta `session/request_permission`.
    server_id: Option<AgentRequestId>,
    options: Vec<PermissionOption>,
    /// Una risposta è già stata scritta per l'agente.
    decided: bool,
}

enum CallKind {
    Initialize,
    List { generation: u64 },
    Setup { key: String },
    Prompt { key: String },
}

/// Elenco di `session/list` in corso, per una o più discovery in attesa.
struct Listing {
    waiting: Vec<DiscoveryId>,
    deadline: Instant,
    cursor: Option<String>,
    pages: usize,
    seen: BTreeSet<String>,
    cwds: BTreeSet<String>,
    /// La discovery è già stata risposta con questo elenco: a fine elenco
    /// l'hub viene avvisato soltanto se l'elenco è cambiato.
    answered: Option<BTreeSet<String>>,
    /// L'elenco si è fermato a un limite: non c'è un «poi» da annunciare.
    capped: bool,
}

struct Adapter {
    cfg: Config,
    root: ObserveRoot,
    peer: Peer,
    hello: AdapterHello,
    child: Option<ChildHandle>,
    agent: Agent,
    /// Ultima versione dichiarata dall'agente; resta nota anche dopo la sua
    /// perdita.
    agent_version: String,
    /// Difetto di protocollo dell'agente, trattenuto finché una discovery non
    /// lo ha riportato come runtime `degraded`.
    protocol_fault: Option<Malformed>,
    auth_required: bool,
    sessions: BTreeMap<String, SessionEntry>,
    interactions: BTreeMap<String, Interaction>,
    calls: BTreeMap<u64, CallKind>,
    listing: Option<Listing>,
    listing_generation: u64,
    /// Sessioni dichiarate dall'ultimo elenco completato: è la risposta di
    /// riserva quando un elenco nuovo non arriva in tempo.
    last_complete: Option<BTreeSet<String>>,
    next_call: u64,
    next_request: u64,
    last_health: Option<Health>,
    stop: bool,
    exit_notice: Option<String>,
}

impl Adapter {
    fn new(cfg: Config, root: ObserveRoot) -> Result<Self, Exit> {
        let hello = AdapterHello {
            adapter_instance_id: AdapterInstanceId::new(format!(
                "acp-{}-{}",
                cfg.profile.name,
                std::process::id()
            ))
            .map_err(|_| Exit::internal("adapter instance id"))?,
            product_id: ProductId::new(cfg.profile.product)
                .map_err(|_| Exit::internal("product id"))?,
            technical_surface_id: TechnicalSurfaceId::new(SURFACE)
                .map_err(|_| Exit::internal("surface id"))?,
            adapter_version: env!("CARGO_PKG_VERSION").to_string(),
            supported_protocol: ADAPTER_SUPPORTED_RANGE,
            declared_capabilities: capability_list(ADAPTER_CAPABILITIES)?,
        };
        Ok(Self {
            peer: Peer::new(),
            hello,
            cfg,
            root,
            child: None,
            agent: Agent::Unavailable {
                reason: "the agent has not been started",
            },
            agent_version: "unknown".to_string(),
            protocol_fault: None,
            auth_required: false,
            sessions: BTreeMap::new(),
            interactions: BTreeMap::new(),
            calls: BTreeMap::new(),
            listing: None,
            listing_generation: 0,
            last_complete: None,
            next_call: 0,
            next_request: 0,
            // Stato assunto finché l'agente non dà motivo di dire altro.
            last_health: Some(Health {
                state: HealthState::Healthy,
                detail: None,
            }),
            stop: false,
            exit_notice: None,
        })
    }

    // --- Verso l'agente -----------------------------------------------------

    fn send_child_request(
        &mut self,
        method: &str,
        params: &impl Serialize,
    ) -> Result<u64, io::Error> {
        self.next_call += 1;
        let id = self.next_call;
        self.write_child(&acp::request(id, method, params))?;
        Ok(id)
    }

    fn notify_child(&mut self, method: &str, params: &impl Serialize) -> io::Result<()> {
        self.write_child(&acp::notification(method, params))
    }

    fn respond_child(&mut self, id: &AgentRequestId, result: &impl Serialize) -> io::Result<()> {
        self.write_child(&acp::response(id, result))
    }

    fn respond_child_error(
        &mut self,
        id: &AgentRequestId,
        code: i64,
        message: &str,
    ) -> io::Result<()> {
        self.write_child(&acp::error_response(id, code, message))
    }

    fn write_child(&mut self, value: &Value) -> io::Result<()> {
        let not_running = || io::Error::new(io::ErrorKind::NotConnected, "agent is not running");
        let Some(child) = self.child.as_mut() else {
            return Err(not_running());
        };
        let mut line = serde_json::to_vec(value).map_err(io::Error::other)?;
        line.push(b'\n');
        child
            .stdin
            .write_all(&line)
            .and_then(|_| child.stdin.flush())
    }

    // --- Stato del runtime --------------------------------------------------

    fn agent_capabilities(&self) -> Option<&AgentCapabilities> {
        match &self.agent {
            Agent::Ready { capabilities } => Some(capabilities),
            _ => None,
        }
    }

    /// Vero se l'agente annuncia un modo per collegare una sessione.
    fn agent_linkable(&self) -> bool {
        self.agent_capabilities().is_none_or(|capabilities| {
            capabilities.supports_resume() || capabilities.supports_load()
        })
    }

    fn runtime_state(&self) -> RuntimeState {
        if self.child.is_none() {
            RuntimeState::Unavailable
        } else if self.auth_required || self.protocol_fault.is_some() {
            RuntimeState::Degraded
        } else {
            RuntimeState::Available
        }
    }

    fn runtime_capabilities(&self) -> Result<Vec<CapabilityId>, Exit> {
        match self.agent_capabilities() {
            // Senza una risposta di `initialize` non si sa cosa l'agente
            // supporti: restano le capacità dell'adapter.
            None => capability_list(ADAPTER_CAPABILITIES),
            Some(capabilities) if capabilities.supports_list() => {
                capability_list(ADAPTER_CAPABILITIES)
            }
            // La capacità `discoverSessions` è dichiarata assente.
            Some(_) => capability_list(&ADAPTER_CAPABILITIES[1..]),
        }
    }

    fn runtime_version(&self) -> String {
        self.agent_version.clone()
    }

    fn runtime_instance(&self) -> Result<RuntimeInstance, Exit> {
        Ok(RuntimeInstance {
            runtime_id: RuntimeInstanceId::new(self.cfg.profile.runtime_id())
                .map_err(|_| Exit::internal("runtime id"))?,
            product_id: ProductId::new(self.cfg.profile.product)
                .map_err(|_| Exit::internal("product id"))?,
            technical_surface_id: TechnicalSurfaceId::new(SURFACE)
                .map_err(|_| Exit::internal("surface id"))?,
            runtime_version: self.runtime_version(),
            state: self.runtime_state(),
            declared_capabilities: self.runtime_capabilities()?,
        })
    }

    /// Capacità di una sessione: quelle dichiarate e quelle assenti con il
    /// motivo. Una sessione che l'adapter non sa collegare all'agente non
    /// promette alcuna operazione.
    fn session_capabilities(
        &self,
        session: &SessionEntry,
    ) -> Result<(Vec<CapabilityId>, Vec<UnavailableCapability>), Exit> {
        let mut unavailable = unavailable_capabilities(
            UNAVAILABLE_CAPABILITIES,
            UnavailableCapabilityReason::NotImplemented,
        )?;
        // L'agente non può collegare sessioni, oppure ha rifiutato questa.
        let (reason, linkable) = match session.link {
            Link::Unsupported => (
                UnavailableCapabilityReason::RuntimeVersionUnsupported,
                false,
            ),
            Link::Refused => (UnavailableCapabilityReason::SessionNotPrepared, false),
            Link::None if !self.agent_linkable() => (
                UnavailableCapabilityReason::RuntimeVersionUnsupported,
                false,
            ),
            Link::None | Link::Pending | Link::Linked => {
                (UnavailableCapabilityReason::NotImplemented, true)
            }
        };
        if !linkable {
            unavailable.extend(unavailable_capabilities(OPERATION_CAPABILITIES, reason)?);
        }
        let declared = if linkable {
            capability_list(SESSION_CAPABILITIES)?
        } else {
            capability_list(OBSERVED_CAPABILITIES)?
        };
        Ok((declared, unavailable))
    }

    fn health_detail(&self) -> Option<String> {
        if let Agent::Unavailable { reason } = &self.agent {
            return Some((*reason).to_string());
        }
        if self.auth_required {
            return Some(AUTH_REQUIRED_DETAIL.to_string());
        }
        if let Some(fault) = self.protocol_fault {
            return Some(fault.detail().to_string());
        }
        if self
            .agent_capabilities()
            .is_some_and(|capabilities| !capabilities.supports_list())
        {
            return Some(NO_LIST_DETAIL.to_string());
        }
        None
    }

    /// Porta all'hub lo stato di salute del runtime quando cambia. È l'unico
    /// canale per un motivo esplicito a livello di runtime: il contratto
    /// annota soltanto le capacità assenti di una sessione.
    fn report_health(&mut self) -> Result<(), Exit> {
        let health = Health {
            state: match self.runtime_state() {
                RuntimeState::Available => HealthState::Healthy,
                RuntimeState::Degraded => HealthState::Degraded,
                RuntimeState::Unavailable => HealthState::Unavailable,
            },
            detail: self.health_detail(),
        };
        if self.last_health.as_ref() == Some(&health) {
            return Ok(());
        }
        self.last_health = Some(health.clone());
        self.peer.send(AdapterMessage::Health(health))
    }

    fn note_protocol_fault(&mut self, fault: Malformed) -> Result<(), Exit> {
        // Finché un difetto non è stato riportato da una discovery, gli
        // altri non lo sostituiscono: una segnalazione per volta.
        if self.child.is_none() || self.protocol_fault.is_some() {
            return Ok(());
        }
        self.protocol_fault = Some(fault);
        self.report_health()
    }

    fn note_auth_required(&mut self) -> Result<(), Exit> {
        if !self.auth_required {
            self.auth_required = true;
            self.report_health()?;
        }
        Ok(())
    }

    // --- Sessioni e richieste -----------------------------------------------

    fn lookup_totum(&self, session_id: &SessionId) -> Option<String> {
        self.sessions
            .iter()
            .find(|(_, session)| &session.totum_id == session_id)
            .map(|(key, _)| key.clone())
    }

    fn session_attached(&self, key: &str) -> bool {
        self.sessions
            .get(key)
            .is_some_and(|session| session.attached)
    }

    fn send_event(&mut self, session: &SessionEntry, state: SessionState) -> Result<(), Exit> {
        if !session.attached {
            return Ok(());
        }
        self.peer.send(AdapterMessage::SessionEvent(SessionEvent {
            session_id: session.totum_id.clone(),
            revision: session.revision,
            event: SessionEventKind::Updated {
                state,
                mode: Some(session.mode()),
            },
        }))
    }

    fn set_state(&mut self, key: &str, new_state: SessionState) -> Result<(), Exit> {
        let Some(session) = self.sessions.get_mut(key) else {
            return Ok(());
        };
        if session.state == new_state {
            return Ok(());
        }
        session.state = new_state;
        session.revision += 1;
        let snapshot = session.clone();
        self.send_event(&snapshot, new_state)?;
        if new_state == SessionState::Input {
            self.maybe_create_input(key)?;
        }
        Ok(())
    }

    fn new_interaction(
        &mut self,
        session: &SessionEntry,
        kind: InteractionKind,
        action: RaisedAction,
        server_id: Option<AgentRequestId>,
        options: Vec<PermissionOption>,
    ) -> Result<Interaction, Exit> {
        self.next_request += 1;
        let request_id = ids::request_ref(self.next_request);
        Ok(Interaction {
            request_id_value: RequestId::new(request_id.clone())
                .map_err(|_| Exit::internal("request id"))?,
            request_id,
            session_key: session.acp_id.clone(),
            session_id: session.totum_id.clone(),
            kind,
            description: action.description,
            digest: action.digest,
            reported_risk: action.reported_risk,
            expires_at_unix_ms: unix_ms_after(self.cfg.decision_timeout),
            deadline: Instant::now() + self.cfg.decision_timeout,
            raised: false,
            server_id,
            options,
            decided: false,
        })
    }

    /// Apre una richiesta di input su una sessione collegata e in attesa di
    /// un prompt, se non c'è già nulla di aperto per lei.
    fn maybe_create_input(&mut self, key: &str) -> Result<(), Exit> {
        let Some(session) = self.sessions.get(key) else {
            return Ok(());
        };
        if !session.attached
            || session.link != Link::Linked
            || session.state != SessionState::Input
            || session.prompt.is_some()
            || self.child.is_none()
            || self.agent_capabilities().is_none()
            || self
                .interactions
                .values()
                .any(|interaction| interaction.session_key == key)
        {
            return Ok(());
        }
        let interaction = self.new_interaction(
            &session.clone(),
            InteractionKind::Input,
            RaisedAction::input(key),
            None,
            Vec::new(),
        )?;
        let request_id = interaction.request_id.clone();
        self.interactions.insert(request_id.clone(), interaction);
        self.raise_interaction(&request_id)
    }

    fn raise_interaction(&mut self, request_id: &str) -> Result<(), Exit> {
        let Some(interaction) = self.interactions.get_mut(request_id) else {
            return Ok(());
        };
        if interaction.raised {
            return Ok(());
        }
        let Some(session) = self.sessions.get(&interaction.session_key).cloned() else {
            return Ok(());
        };
        // L'hub apre richieste soltanto per sessioni che ha collegato.
        if !session.attached {
            return Ok(());
        }
        interaction.raised = true;
        let raised = RequestRaised {
            session_id: interaction.session_id.clone(),
            session_revision: session.revision,
            request_id: interaction.request_id_value.clone(),
            kind: match interaction.kind {
                InteractionKind::Approval => RequestKind::Approval,
                InteractionKind::Input => RequestKind::Input,
            },
            action: StructuredAction {
                description: interaction.description.clone(),
                digest: ActionDigest::new(interaction.digest.clone())
                    .map_err(|_| Exit::internal("action digest"))?,
            },
            explanation: None,
            expires_at_unix_ms: Some(interaction.expires_at_unix_ms),
            reported_risk: interaction.reported_risk,
        };
        self.peer.send(AdapterMessage::RequestRaised(raised))
    }

    /// Toglie una richiesta aperta e, se l'hub la conosceva, le comunica
    /// l'esito osservato dal runtime. Una richiesta mai alzata, o di una
    /// sessione che l'hub ha scollegato, si chiude in silenzio.
    fn close_interaction(
        &mut self,
        request_id: Option<&str>,
        resolution: RequestResolution,
    ) -> Result<(), Exit> {
        let Some(interaction) = request_id.and_then(|id| self.interactions.remove(id)) else {
            return Ok(());
        };
        if interaction.raised && self.session_attached(&interaction.session_key) {
            self.peer
                .send(AdapterMessage::RequestResolved(RequestResolved {
                    session_id: interaction.session_id,
                    request_id: interaction.request_id_value,
                    resolution,
                }))?;
        }
        Ok(())
    }

    // --- Discovery ----------------------------------------------------------

    fn handle_discover(&mut self, discovery_id: DiscoveryId) -> Result<(), Exit> {
        if let Some(listing) = self.listing.as_mut() {
            // Un elenco è già in corso: la discovery attende lo stesso
            // risultato, con un budget suo.
            listing.waiting.push(discovery_id);
            listing.deadline = Instant::now() + DISCOVERY_BUDGET;
            return Ok(());
        }
        if self.child.is_none() {
            return self.answer_discovery(&[discovery_id], None);
        }
        self.listing_generation += 1;
        let waiting = vec![discovery_id];
        self.listing = Some(Listing {
            waiting,
            deadline: Instant::now() + DISCOVERY_BUDGET,
            cursor: None,
            pages: 0,
            seen: BTreeSet::new(),
            cwds: BTreeSet::new(),
            answered: None,
            capped: false,
        });
        match self.agent_capabilities() {
            // L'handshake con l'agente non è finito: la pagina si chiede
            // quando finisce, entro il budget.
            None => Ok(()),
            Some(capabilities) if capabilities.supports_list() => self.request_list_page(),
            // Senza `session/list` la discovery è vuota.
            Some(_) => self.finish_listing(),
        }
    }

    fn request_list_page(&mut self) -> Result<(), Exit> {
        let (generation, cursor) = match self.listing.as_mut() {
            Some(listing) => {
                listing.pages += 1;
                (self.listing_generation, listing.cursor.clone())
            }
            None => return Ok(()),
        };
        let params = ListSessionsParams {
            cwd: Some(self.root.path().to_string_lossy().into_owned()),
            cursor,
        };
        match self.send_child_request(acp::SESSION_LIST, &params) {
            Ok(call) => {
                self.calls.insert(call, CallKind::List { generation });
                Ok(())
            }
            Err(_) => self.handle_child_lost(),
        }
    }

    fn handle_list_response(
        &mut self,
        generation: u64,
        result: Option<&Value>,
        error: Option<&RpcError>,
    ) -> Result<(), Exit> {
        // Una pagina che arriva dopo la scadenza non si somma a una risposta
        // parziale: prima si risponde con l'elenco di riserva, come farebbe il
        // giro delle scadenze.
        self.settle_overdue_listing(Instant::now())?;
        // La risposta tardiva di un elenco già abbandonato non si legge.
        if generation != self.listing_generation || self.listing.is_none() {
            return Ok(());
        }
        if let Some(error) = error
            && error.code == acp::AUTH_REQUIRED
        {
            self.note_auth_required()?;
        }
        let parsed = match (result, error) {
            (Some(value), None) => {
                match serde_json::from_value::<ListSessionsResult>(value.clone()) {
                    Ok(parsed) => Some(parsed),
                    Err(_) => {
                        self.note_protocol_fault(Malformed::InvalidParams)?;
                        None
                    }
                }
            }
            // Un errore dell'agente vale come elenco vuoto.
            _ => None,
        };
        let Some(mut parsed) = parsed else {
            return self.finish_listing();
        };
        for info in std::mem::take(&mut parsed.sessions) {
            self.admit_session(&info)?;
        }
        let cursor = parsed.next_cursor.filter(|cursor| !cursor.is_empty());
        let next = match self.listing.as_mut() {
            Some(listing) => {
                let more = !listing.capped
                    && listing.pages < MAX_LIST_PAGES
                    && Instant::now() < listing.deadline;
                match cursor {
                    Some(cursor) if more => {
                        listing.cursor = Some(cursor);
                        true
                    }
                    _ => false,
                }
            }
            None => false,
        };
        if next {
            self.request_list_page()
        } else {
            self.finish_listing()
        }
    }

    /// Rappresenta una sessione elencata dall'agente se sta sotto la radice
    /// osservata e nei limiti del contratto.
    fn admit_session(&mut self, info: &SessionInfo) -> Result<(), Exit> {
        if info.session_id.is_empty() || info.session_id.len() > MAX_AGENT_SESSION_ID_BYTES {
            return Ok(());
        }
        // Il filtro sulla radice vale sempre, comunque l'agente interpreti
        // il `cwd` della richiesta.
        if !self.root.admits(Path::new(&info.cwd)) {
            return Ok(());
        }
        let Some(listing) = self.listing.as_mut() else {
            return Ok(());
        };
        if listing.seen.len() >= MAX_DISCOVERED_SESSIONS
            || (!listing.cwds.contains(&info.cwd) && listing.cwds.len() >= MAX_DISCOVERED_PROJECTS)
        {
            listing.capped = true;
            return Ok(());
        }
        let totum_id = ids::session_ref(&info.session_id);
        // Due sessioni dell'agente non possono condividere un identificativo
        // di Totum: la seconda non si dichiara.
        if self.sessions.values().any(|session| {
            session.acp_id != info.session_id && session.totum_id.as_str() == totum_id
        }) {
            return Ok(());
        }
        match self.sessions.get_mut(&info.session_id) {
            Some(session) => {
                session.listed = true;
                session.cwd = info.cwd.clone();
            }
            None => {
                self.sessions.insert(
                    info.session_id.clone(),
                    SessionEntry {
                        totum_id: SessionId::new(totum_id)
                            .map_err(|_| Exit::internal("session id"))?,
                        conversation_id: ConversationId::new(ids::conversation_ref(
                            &info.session_id,
                        ))
                        .map_err(|_| Exit::internal("conversation id"))?,
                        execution_id: ExecutionId::new(ids::execution_ref(&info.session_id))
                            .map_err(|_| Exit::internal("execution id"))?,
                        acp_id: info.session_id.clone(),
                        cwd: info.cwd.clone(),
                        listed: true,
                        attached: false,
                        link: Link::None,
                        replaying: false,
                        state: SessionState::Unknown,
                        revision: 0,
                        prompt: None,
                        stops: Vec::new(),
                    },
                );
            }
        }
        let Some(listing) = self.listing.as_mut() else {
            return Ok(());
        };
        listing.cwds.insert(info.cwd.clone());
        listing.seen.insert(info.session_id.clone());
        Ok(())
    }

    fn finish_listing(&mut self) -> Result<(), Exit> {
        let Some(listing) = self.listing.take() else {
            return Ok(());
        };
        for session in self.sessions.values_mut() {
            session.listed = listing.seen.contains(&session.acp_id);
        }
        self.answer_discovery(&listing.waiting, None)?;
        // La discovery era già stata risposta, per esempio con l'elenco
        // precedente: l'hub viene avvisato soltanto se l'elenco è cambiato.
        if listing
            .answered
            .as_ref()
            .is_some_and(|answered| *answered != listing.seen)
        {
            self.send_discovery_hint()?;
        }
        self.last_complete = Some(listing.seen);
        Ok(())
    }

    fn send_discovery_hint(&mut self) -> Result<(), Exit> {
        let session_ids: Vec<SessionId> = self
            .sessions
            .values()
            .filter(|session| session.listed)
            .take(MAX_HINTED_SESSIONS)
            .map(|session| session.totum_id.clone())
            .collect();
        if session_ids.is_empty() {
            return Ok(());
        }
        self.peer
            .send(AdapterMessage::DiscoveryHint(DiscoveryHint { session_ids }))
    }

    /// Risponde alle discovery in attesa. Con `keys` dichiara soltanto quelle
    /// sessioni (l'elenco di riserva); altrimenti le sessioni elencate.
    fn answer_discovery(
        &mut self,
        waiting: &[DiscoveryId],
        keys: Option<&BTreeSet<String>>,
    ) -> Result<(), Exit> {
        if waiting.is_empty() {
            return Ok(());
        }
        let runtime = self.runtime_instance()?;
        let mut projects: BTreeMap<String, ProjectDescriptor> = BTreeMap::new();
        let mut descriptors = Vec::new();
        for session in self.sessions.values() {
            let declared = match keys {
                Some(keys) => keys.contains(&session.acp_id),
                None => session.listed,
            };
            if !declared {
                continue;
            }
            let project_id = project_id_for(&session.cwd)?;
            projects
                .entry(project_id.as_str().to_owned())
                .or_insert_with(|| ProjectDescriptor {
                    project_id: project_id.clone(),
                    label: Some(ids::project_label(Path::new(&session.cwd))),
                });
            let (declared_capabilities, unavailable_capabilities) =
                self.session_capabilities(session)?;
            descriptors.push(SessionDescriptor {
                session_id: session.totum_id.clone(),
                project_id: project_id.clone(),
                runtime_id: runtime.runtime_id.clone(),
                mode: session.mode(),
                state: session.state,
                conversation: ConversationRef {
                    conversation_id: session.conversation_id.clone(),
                },
                execution: ExecutionRef {
                    execution_id: session.execution_id.clone(),
                },
                declared_capabilities,
                unavailable_capabilities,
            });
        }
        let projects: Vec<ProjectDescriptor> = projects.into_values().collect();
        for discovery_id in waiting {
            self.peer
                .send(AdapterMessage::DiscoveryResult(DiscoveryResult {
                    discovery_id: discovery_id.clone(),
                    runtimes: vec![runtime.clone()],
                    projects: projects.clone(),
                    sessions: descriptors.clone(),
                }))?;
        }
        // Un difetto di protocollo è stato riportato come runtime `degraded`:
        // non si ripete finché l'agente non ne combina un altro.
        if self.protocol_fault.take().is_some() {
            self.report_health()?;
        }
        Ok(())
    }

    // --- Collegamento -------------------------------------------------------

    fn handle_attach(&mut self, attach: Attach) -> Result<(), Exit> {
        let Some(key) = self.lookup_totum(&attach.session_id) else {
            return Ok(());
        };
        let Some(session) = self.sessions.get_mut(&key) else {
            return Ok(());
        };
        if session.attached {
            return Ok(());
        }
        session.attached = true;
        session.revision += 1;
        // Un nuovo collegamento è l'occasione per ritentare una sessione che
        // l'agente aveva rifiutato.
        if session.link == Link::Refused {
            session.link = Link::None;
        }
        let snapshot = session.clone();
        self.send_event(&snapshot, snapshot.state)?;
        if self.agent_linkable() {
            self.link_session(&key)?;
        } else if let Some(session) = self.sessions.get_mut(&key) {
            // L'attach è rifiutato: l'agente non ha un modo di collegarla.
            session.link = Link::Unsupported;
        }
        let pending: Vec<String> = self
            .interactions
            .values()
            .filter(|interaction| interaction.session_key == key && !interaction.raised)
            .map(|interaction| interaction.request_id.clone())
            .collect();
        for request_id in pending {
            self.raise_interaction(&request_id)?;
        }
        self.maybe_create_input(&key)
    }

    fn handle_detach(&mut self, detach: Detach) {
        if let Some(key) = self.lookup_totum(&detach.session_id)
            && let Some(session) = self.sessions.get_mut(&key)
        {
            session.attached = false;
        }
    }

    /// Chiede all'agente di collegare la sessione: `session/resume` se lo
    /// annuncia (nessuna replica), altrimenti `session/load`.
    fn link_session(&mut self, key: &str) -> Result<(), Exit> {
        let Some(session) = self.sessions.get(key).cloned() else {
            return Ok(());
        };
        // Nessun metodo si chiama prima di sapere cosa l'agente annuncia.
        let Some(capabilities) = self.agent_capabilities() else {
            return Ok(());
        };
        if session.link != Link::None || self.child.is_none() {
            return Ok(());
        }
        let resume = capabilities.supports_resume();
        let method = if resume {
            acp::SESSION_RESUME
        } else {
            acp::SESSION_LOAD
        };
        if let Some(session) = self.sessions.get_mut(key) {
            session.link = Link::Pending;
            session.replaying = !resume;
        }
        let params = SessionSetupParams::new(&session.acp_id, &session.cwd);
        match self.send_child_request(method, &params) {
            Ok(call) => {
                self.calls.insert(
                    call,
                    CallKind::Setup {
                        key: key.to_owned(),
                    },
                );
                Ok(())
            }
            Err(_) => self.handle_child_lost(),
        }
    }

    fn handle_setup_response(&mut self, key: &str, ok: bool) -> Result<(), Exit> {
        let Some(session) = self.sessions.get_mut(key) else {
            return Ok(());
        };
        session.replaying = false;
        if !ok {
            session.link = Link::Refused;
            return Ok(());
        }
        session.link = Link::Linked;
        // L'agente ha collegato la sessione e nessun turno è in corso: attende
        // un prompt, come dopo `end_turn`.
        self.set_state(key, SessionState::Input)
    }

    // --- Operazioni dell'hub ------------------------------------------------

    fn handle_operation(&mut self, operation: Operation) -> Result<(), Exit> {
        let Some(key) = self.lookup_totum(&operation.session_id) else {
            return self.reject_operation(
                operation.operation_id,
                ErrorCode::TargetUnavailable,
                "session is not represented",
            );
        };
        match operation.operation {
            OperationBody::Stop => self.handle_stop(operation.operation_id, key),
            OperationBody::Approve { request_id, .. } => {
                self.handle_decision(operation.operation_id, key, request_id, true)
            }
            OperationBody::Reject { request_id, .. } => {
                self.handle_decision(operation.operation_id, key, request_id, false)
            }
            OperationBody::Reply { request_id, text } => {
                self.handle_reply(operation.operation_id, key, request_id, text)
            }
        }
    }

    fn reject_operation(
        &mut self,
        operation_id: OperationId,
        code: ErrorCode,
        detail: &str,
    ) -> Result<(), Exit> {
        self.peer
            .send(AdapterMessage::OperationRejected(OperationRejected {
                operation_id,
                error: ProtocolError::new(code, false).with_detail(detail),
            }))
    }

    fn send_result(
        &mut self,
        operation_id: OperationId,
        outcome: OperationOutcome,
    ) -> Result<(), Exit> {
        self.peer
            .send(AdapterMessage::OperationResult(OperationResult {
                operation_id,
                outcome,
            }))
    }

    fn handle_decision(
        &mut self,
        operation_id: OperationId,
        key: String,
        request_id: RequestId,
        approve: bool,
    ) -> Result<(), Exit> {
        let Some(interaction) = self.interactions.get(request_id.as_str()).cloned() else {
            return self.reject_operation(
                operation_id,
                ErrorCode::AlreadyResolved,
                "request is no longer pending",
            );
        };
        if interaction.session_key != key || interaction.kind != InteractionKind::Approval {
            return self.reject_operation(
                operation_id,
                ErrorCode::TargetUnavailable,
                "request is not an approval for this session",
            );
        }
        if interaction.decided {
            return self.reject_operation(
                operation_id,
                ErrorCode::AlreadyResolved,
                "a decision was already delivered",
            );
        }
        // «Approva» vale una volta sola: senza `allow_once` l'operazione si
        // rifiuta, e `allow_always` non è mai un sostituto.
        let outcome = if approve {
            acp::approval(&interaction.options)
        } else {
            Some(acp::rejection(&interaction.options))
        };
        let Some(outcome) = outcome else {
            return self.reject_operation(
                operation_id,
                ErrorCode::UnsupportedCapability,
                "the agent offers no allow_once option: Totum never approves with allow_always",
            );
        };
        if self.child.is_none() {
            return self.reject_operation(
                operation_id,
                ErrorCode::TargetUnavailable,
                "runtime unavailable",
            );
        }
        self.peer
            .send(AdapterMessage::OperationAccepted(OperationAccepted {
                operation_id: operation_id.clone(),
            }))?;
        self.deliver_permission(&interaction, outcome, RequestResolution::Applied)?;
        self.send_result(operation_id, OperationOutcome::Succeeded { summary: None })
    }

    /// Scrive all'agente l'esito di una richiesta di permesso e chiude la
    /// richiesta. Se la scrittura fallisce l'agente è perso: le richieste
    /// aperte le chiude `agent_lost`.
    fn deliver_permission(
        &mut self,
        interaction: &Interaction,
        outcome: PermissionOutcome,
        resolution: RequestResolution,
    ) -> Result<(), Exit> {
        let Some(id) = &interaction.server_id else {
            return Ok(());
        };
        if self
            .respond_child(id, &RequestPermissionResult::new(outcome))
            .is_err()
        {
            return self.handle_child_lost();
        }
        let request_id = interaction.request_id.clone();
        self.close_interaction(Some(&request_id), resolution)?;
        self.settle_after_approval(&interaction.session_key)
    }

    /// Vero se la sessione ha ancora un permesso aperto.
    fn has_open_approval(&self, key: &str) -> bool {
        self.interactions.values().any(|interaction| {
            interaction.session_key == key && interaction.kind == InteractionKind::Approval
        })
    }

    /// Dopo la chiusura di un permesso: se non restano approvazioni aperte, la
    /// sessione torna al lavoro se un turno è in corso, altrimenti non si sa.
    fn settle_after_approval(&mut self, key: &str) -> Result<(), Exit> {
        let Some(session) = self.sessions.get(key) else {
            return Ok(());
        };
        if self.has_open_approval(key) {
            return Ok(());
        }
        let state = if session.prompt.is_some() {
            SessionState::Working
        } else {
            SessionState::Unknown
        };
        self.set_state(key, state)
    }

    fn handle_reply(
        &mut self,
        operation_id: OperationId,
        key: String,
        request_id: RequestId,
        text: String,
    ) -> Result<(), Exit> {
        let Some(interaction) = self.interactions.get(request_id.as_str()).cloned() else {
            return self.reject_operation(
                operation_id,
                ErrorCode::AlreadyResolved,
                "request is no longer pending",
            );
        };
        if interaction.session_key != key || interaction.kind != InteractionKind::Input {
            return self.reject_operation(
                operation_id,
                ErrorCode::TargetUnavailable,
                "request is not an input request for this session",
            );
        }
        if interaction.decided {
            return self.reject_operation(
                operation_id,
                ErrorCode::AlreadyResolved,
                "a reply was already delivered",
            );
        }
        // Testo vuoto o oltre il limite del contratto: operazione rifiutata.
        if let Err(reason) = validate_reply_text(&text) {
            return self.reject_operation(operation_id, ErrorCode::InvalidPayload, reason);
        }
        let Some(session) = self.sessions.get(&key).cloned() else {
            return self.reject_operation(
                operation_id,
                ErrorCode::TargetUnavailable,
                "session is not represented",
            );
        };
        if self.child.is_none() {
            return self.reject_operation(
                operation_id,
                ErrorCode::TargetUnavailable,
                "runtime unavailable",
            );
        }
        if session.link != Link::Linked {
            return self.reject_operation(
                operation_id,
                ErrorCode::TargetUnavailable,
                "session is not connected to the agent",
            );
        }
        if session.prompt.is_some() {
            return self.reject_operation(
                operation_id,
                ErrorCode::TargetUnavailable,
                "a prompt is already running on this session",
            );
        }
        self.peer
            .send(AdapterMessage::OperationAccepted(OperationAccepted {
                operation_id: operation_id.clone(),
            }))?;
        let params = PromptParams::text(&session.acp_id, &text);
        let call = match self.send_child_request(acp::SESSION_PROMPT, &params) {
            Ok(call) => call,
            Err(_) => {
                self.handle_child_lost()?;
                return self.send_result(
                    operation_id,
                    OperationOutcome::OutcomeUnknown {
                        reason: UnknownOutcomeReason::ConnectionLost,
                    },
                );
            }
        };
        let request_id = interaction.request_id.clone();
        if let Some(interaction) = self.interactions.get_mut(&request_id) {
            interaction.decided = true;
            interaction.deadline = Instant::now() + self.cfg.decision_timeout;
        }
        if let Some(session) = self.sessions.get_mut(&key) {
            session.prompt = Some(PendingPrompt {
                call,
                input_request: Some(request_id),
            });
        }
        self.calls.insert(call, CallKind::Prompt { key });
        // ACP non ha una ricevuta d'accettazione di un prompt: l'esito
        // dell'operazione resta incerto e la richiesta si chiude quando il
        // runtime mostra l'effetto.
        self.send_result(
            operation_id,
            OperationOutcome::OutcomeUnknown {
                reason: UnknownOutcomeReason::RuntimeUnobservable,
            },
        )
    }

    fn handle_stop(&mut self, operation_id: OperationId, key: String) -> Result<(), Exit> {
        let Some(session) = self.sessions.get(&key).cloned() else {
            return self.reject_operation(
                operation_id,
                ErrorCode::TargetUnavailable,
                "session is not represented",
            );
        };
        if self.child.is_none() {
            return self.reject_operation(
                operation_id,
                ErrorCode::TargetUnavailable,
                "runtime unavailable",
            );
        }
        if session.link != Link::Linked {
            return self.reject_operation(
                operation_id,
                ErrorCode::TargetUnavailable,
                "session is not connected to the agent",
            );
        }
        self.peer
            .send(AdapterMessage::OperationAccepted(OperationAccepted {
                operation_id: operation_id.clone(),
            }))?;
        // Le approvazioni aperte si chiudono con `cancelled`, così l'agente
        // non resta ad aspettare una decisione dietro un turno già fermato.
        self.cancel_pending_approvals(&key)?;
        let params = acp::CancelParams {
            session_id: session.acp_id.clone(),
        };
        if self.notify_child(acp::SESSION_CANCEL, &params).is_err() {
            self.handle_child_lost()?;
            return self.send_result(
                operation_id,
                OperationOutcome::OutcomeUnknown {
                    reason: UnknownOutcomeReason::ConnectionLost,
                },
            );
        }
        // L'esito si osserva quando `session/prompt` risponde `cancelled`;
        // senza un turno in corso non c'è nulla da osservare.
        let running = match self.sessions.get_mut(&key) {
            Some(session) => {
                let running = session.prompt.is_some();
                if running {
                    session.stops.push(PendingStop {
                        operation_id: operation_id.clone(),
                        deadline: Instant::now() + OPERATION_ACK_TIMEOUT,
                    });
                }
                running
            }
            None => false,
        };
        if running {
            return Ok(());
        }
        self.send_result(
            operation_id,
            OperationOutcome::OutcomeUnknown {
                reason: UnknownOutcomeReason::RuntimeUnobservable,
            },
        )
    }

    /// Risponde `cancelled` a ogni permesso ancora aperto di una sessione e
    /// chiude le richieste corrispondenti.
    fn cancel_pending_approvals(&mut self, key: &str) -> Result<(), Exit> {
        let pending: Vec<Interaction> = self
            .interactions
            .values()
            .filter(|interaction| {
                interaction.session_key == key
                    && interaction.kind == InteractionKind::Approval
                    && !interaction.decided
            })
            .cloned()
            .collect();
        for interaction in pending {
            let Some(id) = interaction.server_id.clone() else {
                continue;
            };
            let cancelled = RequestPermissionResult::new(PermissionOutcome::Cancelled);
            if self.respond_child(&id, &cancelled).is_err() {
                return self.handle_child_lost();
            }
            let request_id = interaction.request_id.clone();
            self.close_interaction(Some(&request_id), RequestResolution::OutcomeUnknown)?;
        }
        self.settle_after_approval(key)
    }

    // --- Messaggi dell'agente -----------------------------------------------

    fn handle_child_event(&mut self, event: ChildEvent) -> Result<(), Exit> {
        match event {
            ChildEvent::Inbound(inbound) => match inbound {
                Inbound::Response { id, result, error } => {
                    self.handle_response(id, result.as_ref(), error.as_ref())
                }
                Inbound::Request { id, method, params } => {
                    self.handle_agent_request(id, &method, params)
                }
                Inbound::Notification { method, params } => {
                    self.handle_agent_notification(&method, params)
                }
            },
            ChildEvent::Malformed(fault) => self.note_protocol_fault(fault),
            ChildEvent::Closed => self.handle_child_lost(),
        }
    }

    fn handle_response(
        &mut self,
        id: AgentRequestId,
        result: Option<&Value>,
        error: Option<&RpcError>,
    ) -> Result<(), Exit> {
        let AgentRequestId::Number(number) = id else {
            return Ok(());
        };
        let Ok(call) = u64::try_from(number) else {
            return Ok(());
        };
        match self.calls.remove(&call) {
            Some(CallKind::Initialize) => self.handle_initialize_response(result, error),
            Some(CallKind::List { generation }) => {
                self.handle_list_response(generation, result, error)
            }
            Some(CallKind::Setup { key }) => self.handle_setup_response(&key, error.is_none()),
            Some(CallKind::Prompt { key }) => {
                self.handle_prompt_response(call, &key, result, error)
            }
            None => Ok(()),
        }
    }

    fn handle_initialize_response(
        &mut self,
        result: Option<&Value>,
        error: Option<&RpcError>,
    ) -> Result<(), Exit> {
        if let Some(error) = error
            && error.code == acp::AUTH_REQUIRED
        {
            self.note_auth_required()?;
        }
        let parsed = result.map(|value| serde_json::from_value::<InitializeResult>(value.clone()));
        match parsed {
            Some(Ok(response)) if response.protocol_version == acp::PROTOCOL_VERSION => {
                self.agent_version = ids::version_label(
                    response
                        .agent_info
                        .as_ref()
                        .map(|info| info.version.as_str()),
                );
                self.agent = Agent::Ready {
                    capabilities: response.agent_capabilities,
                };
                // Porta all'hub ciò che manca all'agente, per esempio
                // `session/list`, con il suo motivo esplicito, prima di
                // rispondere a una discovery che attendeva l'handshake.
                self.report_health()?;
                if self.listing.is_some() {
                    match self.agent_capabilities() {
                        Some(capabilities) if capabilities.supports_list() => {
                            self.request_list_page()?
                        }
                        _ => self.finish_listing()?,
                    }
                }
                Ok(())
            }
            // Una versione di protocollo diversa non si negozia: runtime
            // `unavailable`, figlio chiuso in ordine e uscita ordinata.
            Some(Ok(response)) => {
                self.exit_notice = Some(format!(
                    "the agent answered initialize with protocol version {}, this adapter supports version {}; exiting",
                    response.protocol_version,
                    acp::PROTOCOL_VERSION
                ));
                self.stop = true;
                self.shutdown_child();
                self.agent_lost("the agent speaks an ACP version this adapter does not support")
            }
            Some(Err(_)) => {
                self.shutdown_child();
                self.agent_lost("the agent answered initialize with an unexpected document")
            }
            None => {
                self.shutdown_child();
                self.agent_lost("the agent rejected initialize")
            }
        }
    }

    fn handle_prompt_response(
        &mut self,
        call: u64,
        key: &str,
        result: Option<&Value>,
        error: Option<&RpcError>,
    ) -> Result<(), Exit> {
        let Some(session) = self.sessions.get_mut(key) else {
            return Ok(());
        };
        // La risposta di un prompt che non è più in corso non si legge.
        if session
            .prompt
            .as_ref()
            .is_none_or(|prompt| prompt.call != call)
        {
            return Ok(());
        }
        let input_request = session
            .prompt
            .take()
            .and_then(|prompt| prompt.input_request);
        let stops: Vec<PendingStop> = session.stops.drain(..).collect();
        // Il turno è finito, in qualunque modo: un prompt rifiutato non è
        // stato preso, uno finito sì.
        let resolution = if error.is_some() {
            RequestResolution::OutcomeUnknown
        } else {
            RequestResolution::Applied
        };
        self.close_interaction(input_request.as_deref(), resolution)?;
        if let Some(error) = error
            && error.code == acp::AUTH_REQUIRED
        {
            self.note_auth_required()?;
        }
        let stop_reason = match (error, result) {
            (None, Some(value)) => match serde_json::from_value::<PromptResult>(value.clone()) {
                Ok(parsed) => parsed.stop_reason,
                Err(_) => {
                    self.note_protocol_fault(Malformed::InvalidParams)?;
                    None
                }
            },
            _ => None,
        };
        let failed = error.is_some();
        self.set_state(key, state_after_turn(failed, stop_reason))?;
        for stop in stops {
            self.send_result(stop.operation_id, stop_outcome(failed, stop_reason))?;
        }
        Ok(())
    }

    fn handle_agent_request(
        &mut self,
        id: AgentRequestId,
        method: &str,
        params: Value,
    ) -> Result<(), Exit> {
        // `fs/*`, `terminal/*` e ogni altro metodo: le capacità del client
        // sono dichiarate assenti e la richiesta riceve «method not found».
        if method != acp::SESSION_REQUEST_PERMISSION {
            return match self.respond_child_error(&id, acp::METHOD_NOT_FOUND, "Method not found") {
                Ok(()) => Ok(()),
                Err(_) => self.handle_child_lost(),
            };
        }
        // Una richiesta che non si può leggere si annulla: l'agente non deve
        // restare in attesa.
        let request = serde_json::from_value::<RequestPermissionParams>(params).ok();
        let tool_call = request
            .as_ref()
            .and_then(|request| serde_json::from_value::<ToolCall>(request.tool_call.clone()).ok());
        let readable = tool_call
            .as_ref()
            .and_then(|call| call.tool_call_id.as_deref())
            .is_some_and(|tool_call_id| !tool_call_id.is_empty());
        let Some((request, tool_call)) = request.zip(tool_call).filter(|_| readable) else {
            self.note_protocol_fault(Malformed::InvalidParams)?;
            return self.refuse_permission(&id);
        };
        let Some(session) = self.sessions.get(&request.session_id).cloned() else {
            // Una sessione fuori dalla radice osservata non si decide da qui.
            return self.refuse_permission(&id);
        };
        let interaction = self.new_interaction(
            &session,
            InteractionKind::Approval,
            RaisedAction::permission(&session.acp_id, &tool_call, &request.tool_call),
            Some(id),
            request.options,
        )?;
        let key = session.acp_id.clone();
        let request_id = interaction.request_id.clone();
        self.interactions.insert(request_id.clone(), interaction);
        // Un turno è in corso: una richiesta di input ancora aperta non ha
        // più senso.
        let open_input: Vec<String> = self
            .interactions
            .values()
            .filter(|interaction| {
                interaction.session_key == key
                    && interaction.kind == InteractionKind::Input
                    && !interaction.decided
            })
            .map(|interaction| interaction.request_id.clone())
            .collect();
        for input in open_input {
            self.close_interaction(Some(&input), RequestResolution::OutcomeUnknown)?;
        }
        self.set_state(&key, SessionState::Approval)?;
        self.raise_interaction(&request_id)
    }

    fn refuse_permission(&mut self, id: &AgentRequestId) -> Result<(), Exit> {
        let cancelled = RequestPermissionResult::new(PermissionOutcome::Cancelled);
        match self.respond_child(id, &cancelled) {
            Ok(()) => Ok(()),
            Err(_) => self.handle_child_lost(),
        }
    }

    fn handle_agent_notification(&mut self, method: &str, params: Value) -> Result<(), Exit> {
        // Le notifiche sconosciute si ignorano.
        if method != acp::SESSION_UPDATE {
            return Ok(());
        }
        let Ok(notification) = serde_json::from_value::<SessionNotification>(params) else {
            return self.note_protocol_fault(Malformed::InvalidParams);
        };
        // La replica della storia di `session/load` non è attività.
        let Some(session) = self.sessions.get_mut(&notification.session_id) else {
            return Ok(());
        };
        if session.replaying || !notification.update.is_activity() {
            return Ok(());
        }
        // È la prova che un prompt è stato preso.
        let evidence = session
            .prompt
            .as_mut()
            .and_then(|prompt| prompt.input_request.take());
        let key = notification.session_id.clone();
        self.close_interaction(evidence.as_deref(), RequestResolution::Applied)?;
        // Con un permesso ancora aperto la sessione resta in approvazione.
        if self.has_open_approval(&key) {
            return Ok(());
        }
        self.set_state(&key, SessionState::Working)
    }

    // --- Perdita dell'agente ------------------------------------------------

    fn handle_child_lost(&mut self) -> Result<(), Exit> {
        if self.child.is_none() {
            return Ok(());
        }
        // Il processo è terminato: si raccoglie per non lasciare un figlio
        // zombie, poi vale la perdita.
        self.shutdown_child();
        self.agent_lost("the agent process has exited")
    }

    fn shutdown_child(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.child.kill();
            let _ = child.child.wait();
        }
    }

    /// Applica la perdita dell'agente: runtime `unavailable`, richieste aperte
    /// chiuse con esito incerto, sessioni in stato `unknown`. L'adapter resta
    /// sulla superficie C finché l'hub non la chiude.
    fn agent_lost(&mut self, reason: &'static str) -> Result<(), Exit> {
        self.child = None;
        self.agent = Agent::Unavailable { reason };
        self.protocol_fault = None;
        self.auth_required = false;
        self.calls.clear();
        if let Some(listing) = self.listing.take() {
            self.answer_discovery(&listing.waiting, None)?;
        }
        let mut lost_stops = Vec::new();
        let snapshots: Vec<SessionEntry> = self
            .sessions
            .values_mut()
            .map(|session| {
                session.prompt = None;
                lost_stops.append(&mut session.stops);
                session.replaying = false;
                session.state = SessionState::Unknown;
                session.revision += 1;
                session.clone()
            })
            .collect();
        let open: Vec<String> = self.interactions.keys().cloned().collect();
        for request_id in open {
            self.close_interaction(Some(&request_id), RequestResolution::OutcomeUnknown)?;
        }
        for stop in lost_stops {
            self.send_result(
                stop.operation_id,
                OperationOutcome::OutcomeUnknown {
                    reason: UnknownOutcomeReason::ConnectionLost,
                },
            )?;
        }
        for snapshot in snapshots {
            self.send_event(&snapshot, SessionState::Unknown)?;
        }
        self.report_health()
    }

    // --- Messaggi dell'hub --------------------------------------------------

    fn handle_hub_message(&mut self, message: AdapterMessage) -> Result<(), Exit> {
        match message {
            AdapterMessage::Discover(request) => self.handle_discover(request.discovery_id),
            AdapterMessage::Attach(attach) => self.handle_attach(attach),
            AdapterMessage::Detach(detach) => {
                self.handle_detach(detach);
                Ok(())
            }
            AdapterMessage::Operation(operation) => self.handle_operation(operation),
            AdapterMessage::Ping(ping) => self
                .peer
                .send(AdapterMessage::Pong(Pong { nonce: ping.nonce })),
            AdapterMessage::Shutdown(Shutdown { .. }) => {
                self.shutdown_child();
                self.stop = true;
                Ok(())
            }
            other => {
                let _ = other;
                Ok(())
            }
        }
    }

    // --- Scadenze -----------------------------------------------------------

    fn tick(&mut self) -> Result<(), Exit> {
        let now = Instant::now();
        if let Agent::Initializing { deadline } = &self.agent
            && now >= *deadline
        {
            self.shutdown_child();
            return self.agent_lost("the agent did not answer initialize in time");
        }
        self.settle_overdue_listing(now)?;
        let mut expired = Vec::new();
        let mut unanswered = Vec::new();
        for interaction in self.interactions.values_mut() {
            if now < interaction.deadline {
                continue;
            }
            if interaction.decided {
                unanswered.push(interaction.request_id.clone());
            } else {
                expired.push(interaction.request_id.clone());
            }
        }
        for request_id in expired {
            self.expire_interaction(&request_id)?;
        }
        for request_id in unanswered {
            self.mark_unanswered(&request_id)?;
        }
        let mut late = Vec::new();
        for session in self.sessions.values_mut() {
            let mut pending = Vec::new();
            for stop in session.stops.drain(..) {
                if now >= stop.deadline {
                    late.push(stop.operation_id);
                } else {
                    pending.push(stop);
                }
            }
            session.stops = pending;
        }
        for operation_id in late {
            self.send_result(
                operation_id,
                OperationOutcome::OutcomeUnknown {
                    reason: UnknownOutcomeReason::NoAcknowledgement,
                },
            )?;
        }
        Ok(())
    }

    /// Una discovery non attende oltre il proprio budget. Se l'elenco non è
    /// pronto, si risponde con l'elenco di riserva — l'ultimo completato, altrimenti
    /// nulla — e l'elenco continua in background; se nemmeno quello arriva entro
    /// il suo tempo, si abbandona.
    fn settle_overdue_listing(&mut self, now: Instant) -> Result<(), Exit> {
        if self
            .listing
            .as_ref()
            .is_none_or(|listing| now < listing.deadline)
        {
            return Ok(());
        }
        let last_complete = self.last_complete.clone();
        let overdue = self.listing.as_mut().map(|listing| {
            let waiting = std::mem::take(&mut listing.waiting);
            if waiting.is_empty() {
                // L'elenco in background non è arrivato in tempo.
                return None;
            }
            let reserve = last_complete
                .clone()
                .unwrap_or_else(|| listing.seen.clone());
            listing.answered = Some(reserve.clone());
            listing.deadline = now + BACKGROUND_LIST_BUDGET;
            Some((waiting, reserve))
        });
        match overdue {
            Some(Some((waiting, reserve))) => self.answer_discovery(&waiting, Some(&reserve)),
            // Abbandonato.
            Some(None) => {
                self.listing = None;
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Una richiesta senza decisione entro la scadenza: verso l'agente si
    /// rifiuta (o si annulla), verso l'hub si chiude con esito incerto.
    fn expire_interaction(&mut self, request_id: &str) -> Result<(), Exit> {
        let Some(interaction) = self.interactions.remove(request_id) else {
            return Ok(());
        };
        let key = interaction.session_key.clone();
        if interaction.kind == InteractionKind::Approval {
            if self.child.is_some()
                && let Some(id) = &interaction.server_id
            {
                // Se la scrittura fallisce l'agente sta terminando: la
                // chiusura arriva con il suo evento.
                let _ = self.respond_child(
                    id,
                    &RequestPermissionResult::new(acp::rejection(&interaction.options)),
                );
            }
            self.close_raised(&interaction, RequestResolution::OutcomeUnknown)?;
            self.settle_after_approval(&key)
        } else {
            // L'input non ha avuto risposta: la sessione è ancora in attesa di
            // un prompt e una richiesta nuova lo può ricevere.
            self.close_raised(&interaction, RequestResolution::OutcomeUnknown)?;
            self.maybe_create_input(&key)
        }
    }

    /// A un prompt già inviato non è seguita né un aggiornamento né una
    /// risposta entro la scadenza: l'esito resta incerto e lo stato pure.
    fn mark_unanswered(&mut self, request_id: &str) -> Result<(), Exit> {
        let Some(interaction) = self.interactions.remove(request_id) else {
            return Ok(());
        };
        let key = interaction.session_key.clone();
        self.close_raised(&interaction, RequestResolution::OutcomeUnknown)?;
        self.set_state(&key, SessionState::Unknown)
    }

    /// Comunica all'hub la chiusura di una richiesta già tolta dalle aperte,
    /// se l'hub la conosceva.
    fn close_raised(
        &mut self,
        interaction: &Interaction,
        resolution: RequestResolution,
    ) -> Result<(), Exit> {
        if interaction.raised && self.session_attached(&interaction.session_key) {
            self.peer
                .send(AdapterMessage::RequestResolved(RequestResolved {
                    session_id: interaction.session_id.clone(),
                    request_id: interaction.request_id_value.clone(),
                    resolution,
                }))?;
        }
        Ok(())
    }

    // --- Ciclo principale ---------------------------------------------------

    fn start_agent(&mut self, tx: Sender<MainEvent>) -> Result<(), Exit> {
        let handle = spawn_child(&self.cfg, &self.root, tx)?;
        self.child = Some(handle);
        self.agent = Agent::Initializing {
            deadline: Instant::now() + AGENT_HANDSHAKE_TIMEOUT,
        };
        let params = InitializeParams {
            protocol_version: acp::PROTOCOL_VERSION,
            client_capabilities: acp::ClientCapabilities::default(),
            client_info: acp::Implementation {
                name: "totum".to_string(),
                title: None,
                version: env!("CARGO_PKG_VERSION").to_string(),
            },
        };
        // Se la scrittura è fallita l'agente è già terminato e l'evento di
        // chiusura sta arrivando: la perdita si applica laggiù.
        if let Ok(call) = self.send_child_request(acp::INITIALIZE, &params) {
            self.calls.insert(call, CallKind::Initialize);
        }
        Ok(())
    }

    fn serve(&mut self, rx: &Receiver<MainEvent>) -> Result<(), Exit> {
        // Ciò che l'agente scrive prima dell'hello dell'hub resta in coda e
        // si legge subito dopo: prima dell'hello all'hub non si scrive nulla.
        let mut backlog = VecDeque::new();
        let deadline = Instant::now() + HUB_HANDSHAKE_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(Exit::fatal("handshake timed out"));
            }
            match rx.recv_timeout(remaining) {
                Ok(MainEvent::Hub(HubEvent::Message(AdapterMessage::HubHello(hub)))) => {
                    if let Err(error) = self.hello.verify_hub_hello(&hub) {
                        return Err(Exit::fatal(format!(
                            "hub handshake rejected: {}",
                            error.code.wire_name()
                        )));
                    }
                    break;
                }
                Ok(MainEvent::Hub(HubEvent::Closed)) => return Ok(()),
                Ok(MainEvent::Hub(HubEvent::Broken(reason))) => return Err(Exit::fatal(reason)),
                Ok(MainEvent::Hub(HubEvent::Message(_)))
                | Ok(MainEvent::Hub(HubEvent::InvalidOperation(_))) => {
                    return Err(Exit::fatal("unexpected handshake message"));
                }
                Ok(MainEvent::Child(event)) => backlog.push_back(event),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
        while let Some(event) = backlog.pop_front() {
            self.handle_child_event(event)?;
        }

        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(MainEvent::Hub(HubEvent::Closed)) => return Ok(()),
                Ok(MainEvent::Hub(HubEvent::Broken(reason))) => {
                    return Err(Exit::fatal(reason));
                }
                Ok(MainEvent::Hub(HubEvent::Message(message))) => {
                    self.handle_hub_message(message)?;
                }
                Ok(MainEvent::Hub(HubEvent::InvalidOperation(operation_id))) => {
                    self.reject_operation(
                        operation_id,
                        ErrorCode::InvalidPayload,
                        "the operation does not respect the contract",
                    )?;
                }
                Ok(MainEvent::Child(event)) => self.handle_child_event(event)?,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
            self.tick()?;
            if self.stop {
                return Ok(());
            }
        }
    }
}

/// Stato di una sessione alla fine di un turno, dal motivo con cui l'agente
/// lo ha chiuso. Un turno fallito è `error`; `end_turn` lascia la sessione in
/// attesa di un nuovo prompt, `cancelled` in pausa e i limiti raggiunti la
/// concludono; un motivo che questa revisione non conosce, o mancante, lascia
/// lo stato `unknown` (AD-027).
fn state_after_turn(failed: bool, stop_reason: Option<StopReason>) -> SessionState {
    match (failed, stop_reason) {
        (true, _) => SessionState::Error,
        (false, Some(StopReason::EndTurn)) => SessionState::Input,
        (false, Some(StopReason::Cancelled)) => SessionState::Paused,
        (
            false,
            Some(StopReason::MaxTokens | StopReason::MaxTurnRequests | StopReason::Refusal),
        ) => SessionState::Completed,
        (false, Some(StopReason::Unknown) | None) => SessionState::Unknown,
    }
}

/// Esito di un `stop`, osservato alla fine del turno: riuscito se il turno è
/// stato annullato, fallito se è finito in un altro modo, incerto se non si
/// sa come è finito.
fn stop_outcome(failed: bool, stop_reason: Option<StopReason>) -> OperationOutcome {
    let failed_turn = |detail: &str| OperationOutcome::Failed {
        error: ProtocolError::new(ErrorCode::AdapterFailure, false).with_detail(detail),
    };
    match (failed, stop_reason) {
        (false, Some(StopReason::Cancelled)) => OperationOutcome::Succeeded { summary: None },
        (true, _) => failed_turn("the agent failed the turn that stop had to cancel"),
        (
            false,
            Some(
                StopReason::EndTurn
                | StopReason::MaxTokens
                | StopReason::MaxTurnRequests
                | StopReason::Refusal,
            ),
        ) => failed_turn("the turn ended before the cancellation could be observed"),
        (false, _) => OperationOutcome::OutcomeUnknown {
            reason: UnknownOutcomeReason::RuntimeUnobservable,
        },
    }
}

/// Testo di una risposta: non vuoto e dentro il limite del contratto. Il
/// contratto lo verifica già in decodifica; qui è ricontrollato perché un
/// testo di soli spazi passa la decodifica e non è una risposta.
fn validate_reply_text(text: &str) -> Result<(), &'static str> {
    if text.trim().is_empty() {
        return Err("reply text must not be empty");
    }
    if text.chars().count() > MAX_REPLY_TEXT_CHARS {
        return Err("reply text is longer than the contract limit");
    }
    Ok(())
}

fn capability_list(values: &[&str]) -> Result<Vec<CapabilityId>, Exit> {
    values
        .iter()
        .map(|name| CapabilityId::new(*name).map_err(|_| Exit::internal("capability id")))
        .collect()
}

fn unavailable_capabilities(
    names: &[&str],
    reason: UnavailableCapabilityReason,
) -> Result<Vec<UnavailableCapability>, Exit> {
    names
        .iter()
        .map(|name| {
            Ok(UnavailableCapability {
                capability: CapabilityId::new(*name)
                    .map_err(|_| Exit::internal("capability id"))?,
                reason,
            })
        })
        .collect()
}

fn project_id_for(cwd: &str) -> Result<ProjectId, Exit> {
    ProjectId::new(format!("acp.p.{}", ids::fnv16(cwd))).map_err(|_| Exit::internal("project id"))
}

fn unix_ms_after(duration: Duration) -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64 + duration.as_millis() as u64)
        .unwrap_or(0)
}

fn note(message: &str) {
    let _ = writeln!(io::stderr(), "totum-adapter-acp: {message}");
}

pub fn run() -> Result<(), Exit> {
    let cfg = Config::parse(std::env::args().skip(1))?;
    let root = ObserveRoot::new(&cfg.observe_root).map_err(Exit::usage)?;
    let (tx, rx): (Sender<MainEvent>, Receiver<MainEvent>) = mpsc::channel();
    spawn_hub_reader(tx.clone());
    let mut adapter = Adapter::new(cfg, root)?;
    adapter
        .peer
        .send(AdapterMessage::AdapterHello(adapter.hello.clone()))?;
    adapter.start_agent(tx)?;
    let outcome = adapter.serve(&rx);
    adapter.shutdown_child();
    if let Some(notice) = &adapter.exit_notice {
        note(notice);
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn adapter() -> Adapter {
        Adapter::new(
            Config {
                profile: crate::args::Profile::GEMINI,
                agent: "/usr/bin/gemini".into(),
                agent_args: Vec::new(),
                observe_root: "/tmp/work".into(),
                home: None,
                path: None,
                decision_timeout: Duration::from_secs(5),
            },
            ObserveRoot::new(Path::new("/tmp/work")).expect("radice"),
        )
        .expect("adapter")
    }

    fn ready(capabilities: Value) -> Agent {
        Agent::Ready {
            capabilities: serde_json::from_value(capabilities).expect("capacità"),
        }
    }

    /// Porta l'adapter a un agente pronto, con una versione dichiarata.
    fn becomes_ready(adapter: &mut Adapter, capabilities: Value, version: &str) {
        adapter.child = None;
        adapter.agent = ready(capabilities);
        adapter.agent_version = version.to_string();
    }

    fn session(link: Link) -> SessionEntry {
        SessionEntry {
            totum_id: SessionId::new("acp:s").expect("id"),
            conversation_id: ConversationId::new("acp.c.s").expect("id"),
            execution_id: ExecutionId::new("acp.e.1.s").expect("id"),
            acp_id: "s".into(),
            cwd: "/tmp/work".into(),
            listed: true,
            attached: false,
            link,
            replaying: false,
            state: SessionState::Unknown,
            revision: 0,
            prompt: None,
            stops: Vec::new(),
        }
    }

    #[test]
    fn reply_text_follows_the_contract_and_more() {
        assert!(validate_reply_text("ciao").is_ok());
        // Il limite del contratto, in caratteri.
        let limit = "a".repeat(MAX_REPLY_TEXT_CHARS);
        assert!(validate_reply_text(&limit).is_ok());
        assert_eq!(
            validate_reply_text(&format!("{limit}a")),
            Err("reply text is longer than the contract limit")
        );
        // Vuoto, o di soli spazi: la decodifica lo accetta, l'adapter no.
        assert_eq!(validate_reply_text(""), Err("reply text must not be empty"));
        assert_eq!(
            validate_reply_text(" \n\t "),
            Err("reply text must not be empty")
        );
        // Contano i caratteri, non i byte.
        assert!(validate_reply_text(&"é".repeat(MAX_REPLY_TEXT_CHARS)).is_ok());
    }

    #[test]
    fn an_invalid_operation_is_still_recognizable() {
        let document = serde_json::to_vec(&json!({
            "surface": "adapter",
            "version": {"major": 1, "minor": 0},
            "id": "hub-1",
            "type": "operation",
            "operationId": "op-7",
            "sessionId": "acp:s",
            "operation": {"kind": "reply", "requestId": "acp.r.1.1", "text": "   "}
        }))
        .expect("json");
        assert_eq!(
            invalid_operation(&document).map(|id| id.to_string()),
            Some("op-7".to_string())
        );
        // Un altro tipo di messaggio, un identificativo fuori formato o un
        // documento che non è JSON non danno nulla da rifiutare.
        assert!(invalid_operation(br#"{"type":"ping","operationId":"op-7"}"#).is_none());
        assert!(invalid_operation(br#"{"type":"operation","operationId":"non valido"}"#).is_none());
        assert!(invalid_operation(b"not json").is_none());
        assert!(invalid_operation(b"").is_none());
    }

    #[test]
    fn runtime_capabilities_follow_the_agent() {
        let mut adapter = adapter();
        let names = |adapter: &Adapter| {
            adapter
                .runtime_capabilities()
                .expect("capability")
                .iter()
                .map(|capability| capability.as_str().to_string())
                .collect::<Vec<_>>()
        };
        // Prima della risposta dell'agente valgono le capacità dell'adapter e
        // il runtime non è disponibile.
        assert_eq!(names(&adapter), ADAPTER_CAPABILITIES);
        assert_eq!(adapter.runtime_state(), RuntimeState::Unavailable);
        assert_eq!(adapter.runtime_version(), "unknown");

        becomes_ready(
            &mut adapter,
            json!({"loadSession": true, "sessionCapabilities": {"list": {}, "resume": {}}}),
            "1.0",
        );
        assert_eq!(names(&adapter), ADAPTER_CAPABILITIES);
        assert!(adapter.agent_linkable());
        assert_eq!(adapter.runtime_version(), "1.0");

        // Senza `session/list`, `discoverSessions` è dichiarata assente; senza
        // `resume` il collegamento passa da `load`.
        becomes_ready(
            &mut adapter,
            json!({"loadSession": true, "sessionCapabilities": {"close": {}}}),
            "1.0",
        );
        assert_eq!(names(&adapter), ADAPTER_CAPABILITIES[1..]);
        assert!(adapter.agent_linkable());

        becomes_ready(&mut adapter, json!({"loadSession": false}), "1.0");
        assert!(!adapter.agent_linkable());
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn session_capabilities_declare_what_the_link_allows() {
        let mut adapter = adapter();
        adapter.agent = ready(json!({"loadSession": true}));
        type Declared = (Vec<String>, Vec<(String, UnavailableCapabilityReason)>);
        let describe = |adapter: &Adapter, link: Link| -> Declared {
            let (declared, unavailable) = adapter
                .session_capabilities(&session(link))
                .expect("capability");
            (
                declared
                    .iter()
                    .map(|capability| capability.as_str().to_owned())
                    .collect(),
                unavailable
                    .iter()
                    .map(|entry| (entry.capability.as_str().to_owned(), entry.reason))
                    .collect(),
            )
        };
        let reason_of = |unavailable: &[(String, UnavailableCapabilityReason)],
                         capability: &str| {
            unavailable
                .iter()
                .find(|(name, _)| name == capability)
                .map(|(_, reason)| *reason)
        };

        // Collegabile: tutte le capacità di sessione e le sette assenti fisse.
        for link in [Link::None, Link::Pending, Link::Linked] {
            let (declared, unavailable) = describe(&adapter, link);
            assert_eq!(declared, strings(SESSION_CAPABILITIES), "{link:?}");
            assert_eq!(
                unavailable.len(),
                UNAVAILABLE_CAPABILITIES.len(),
                "{link:?}"
            );
            assert!(
                unavailable
                    .iter()
                    .all(|(_, reason)| *reason == UnavailableCapabilityReason::NotImplemented),
                "{link:?}"
            );
            assert_eq!(
                session(link).mode(),
                if link == Link::Linked {
                    SessionMode::Prepared
                } else {
                    SessionMode::Observed
                }
            );
        }

        // L'agente ha rifiutato questa sessione: nessuna operazione è promessa.
        let (declared, unavailable) = describe(&adapter, Link::Refused);
        assert_eq!(declared, strings(OBSERVED_CAPABILITIES));
        assert_eq!(
            unavailable.len(),
            UNAVAILABLE_CAPABILITIES.len() + OPERATION_CAPABILITIES.len()
        );
        for capability in OPERATION_CAPABILITIES {
            assert_eq!(
                reason_of(&unavailable, capability),
                Some(UnavailableCapabilityReason::SessionNotPrepared),
                "{capability}"
            );
        }

        // L'agente non annuncia alcun modo di collegare le sessioni.
        let (declared, unavailable) = describe(&adapter, Link::Unsupported);
        assert_eq!(declared, strings(OBSERVED_CAPABILITIES));
        assert_eq!(
            reason_of(&unavailable, "stop"),
            Some(UnavailableCapabilityReason::RuntimeVersionUnsupported)
        );
        // Lo stesso, prima ancora del collegamento, se l'agente non può.
        adapter.agent = ready(json!({}));
        let (declared, unavailable) = describe(&adapter, Link::None);
        assert_eq!(declared, strings(OBSERVED_CAPABILITIES));
        assert_eq!(
            reason_of(&unavailable, "reply"),
            Some(UnavailableCapabilityReason::RuntimeVersionUnsupported)
        );
        // Un capability dichiarata non è mai anche assente nella stessa lista.
        for (declared, unavailable) in [
            describe(&adapter, Link::None),
            describe(&adapter, Link::Linked),
        ] {
            assert!(
                unavailable
                    .iter()
                    .all(|(capability, _)| !declared.contains(capability))
            );
        }
    }

    #[test]
    fn states_follow_the_end_of_the_turn() {
        use StopReason::{Cancelled, EndTurn, MaxTokens, MaxTurnRequests, Refusal, Unknown};
        // `end_turn` → `input`; `cancelled` → `paused`; i limiti → `completed`.
        assert_eq!(state_after_turn(false, Some(EndTurn)), SessionState::Input);
        assert_eq!(
            state_after_turn(false, Some(Cancelled)),
            SessionState::Paused
        );
        for reason in [MaxTokens, MaxTurnRequests, Refusal] {
            assert_eq!(
                state_after_turn(false, Some(reason)),
                SessionState::Completed
            );
        }
        // Un errore JSON-RPC → `error`, qualunque sia il motivo dichiarato.
        for reason in [None, Some(EndTurn), Some(Cancelled), Some(Refusal)] {
            assert_eq!(state_after_turn(true, reason), SessionState::Error);
        }
        // Un motivo ignoto non sceglie uno degli altri stati.
        assert_eq!(
            state_after_turn(false, Some(Unknown)),
            SessionState::Unknown
        );
        assert_eq!(state_after_turn(false, None), SessionState::Unknown);
    }

    #[test]
    fn stop_succeeds_only_on_an_observed_cancellation() {
        use StopReason::{Cancelled, EndTurn, MaxTokens, MaxTurnRequests, Refusal, Unknown};
        assert_eq!(
            stop_outcome(false, Some(Cancelled)),
            OperationOutcome::Succeeded { summary: None }
        );
        for reason in [EndTurn, MaxTokens, MaxTurnRequests, Refusal] {
            assert!(matches!(
                stop_outcome(false, Some(reason)),
                OperationOutcome::Failed { .. }
            ));
        }
        for (failed, reason) in [(true, None), (true, Some(EndTurn))] {
            assert!(matches!(
                stop_outcome(failed, reason),
                OperationOutcome::Failed { .. }
            ));
        }
        for (failed, reason) in [(false, None), (false, Some(Unknown))] {
            assert_eq!(
                stop_outcome(failed, reason),
                OperationOutcome::OutcomeUnknown {
                    reason: UnknownOutcomeReason::RuntimeUnobservable
                }
            );
        }
    }

    #[test]
    fn a_missing_child_has_nothing_to_lose() {
        let mut adapter = adapter();
        assert!(adapter.handle_child_lost().is_ok());
        assert!(adapter.exit_notice.is_none());
        assert_eq!(adapter.runtime_state(), RuntimeState::Unavailable);
        assert_eq!(
            adapter.health_detail().as_deref(),
            Some("the agent has not been started")
        );
        assert_eq!(adapter.runtime_version(), "unknown");
    }
}
