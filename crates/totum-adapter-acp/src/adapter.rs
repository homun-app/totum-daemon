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
//!
//! Con `--hook-socket` l'adapter osserva anche le sessioni di Gemini CLI
//! avviate a mano nel terminale (AD-057): i segnali degli hook arrivano dal
//! socket locale come eventi del ciclo principale e fanno le stesse cose dei
//! messaggi dell'agente — dichiarare una sessione, cambiarne lo stato — ma
//! senza alcuna operazione. Una sessione osservata non si collega mai
//! all'agente, anche se compare in `session/list`: il processo vive nel
//! terminale e Totum lo guarda soltanto. Per lo stesso motivo, con il socket
//! degli hook l'osservazione del terminale non dipende dall'agente ACP: se
//! l'agente non parte, non completa l'handshake o termina, l'adapter resta
//! sulla superficie C con il runtime `degraded` — il motivo sta nel messaggio
//! di salute — e dichiara le sole sessioni osservate. Senza il socket degli
//! hook nulla cambia: un agente che non parte è un errore operativo e uno che
//! si perde lascia il runtime `unavailable`.
//!
//! L'avvio di una sessione (N4, AD-059) è l'operazione `sessionStart`:
//! [`Adapter::handle_session_start`] verifica `cwd`, prompt e agente pronto e
//! risponde entro i due secondi dell'host; poi crea la sessione con
//! `session/new`, la rende visibile con un `discoveryHint` e le manda il
//! primo prompt. La sessione nasce già collegata all'agente, in modalità
//! `managed`, col progetto dell'operazione, e vive come le altre — approvazioni,
//! input, `reply` e `stop` — ma all'hub non se ne parla finché non la collega.
//! Il prompt resta in memoria e non arriva mai all'hub né allo standard error.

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
    SessionEventKind, SessionMode, SessionStart, SessionStartOutcome, SessionStartResult,
    SessionState, Shutdown, UnavailableCapability, UnavailableCapabilityReason,
    UnknownOutcomeReason,
};
use totum_contract::version::{ADAPTER_SUPPORTED_RANGE, ADAPTER_SURFACE_VERSION};

use crate::acp::{
    self, AgentCapabilities, Inbound, InitializeParams, InitializeResult, ListSessionsParams,
    ListSessionsResult, Malformed, NewSessionParams, NewSessionResult, PermissionOption,
    PermissionOutcome, PromptParams, PromptResult, RequestId as AgentRequestId,
    RequestPermissionParams, RequestPermissionResult, RpcError, SessionInfo, SessionNotification,
    SessionSetupParams, StopReason, ToolCall,
};
use crate::args::{Config, SURFACE};
use crate::child;
#[cfg(unix)]
use crate::hook::{self, Effect};
#[cfg(unix)]
use crate::hook_socket;
use crate::line::{Line, read_bounded_line};
#[cfg(unix)]
use crate::native;
use crate::root::ObserveRoot;
use crate::{action, ids};

/// La capacità del runtime di avviare una sessione (N4, AD-059).
const START_TASK: &str = "startTask";

/// Capacità dichiarate nell'handshake con l'hub. Sono fisse perché l'hello
/// precede l'handshake con l'agente; la discovery le restringe al runtime e
/// alla sessione in base a ciò che l'agente annuncia. `discoverSessions` è la
/// prima: senza `session/list` il runtime la dichiara assente.
const ADAPTER_CAPABILITIES: &[&str] = &[
    "discoverSessions",
    "readStatus",
    "receiveApproval",
    "decideApproval",
    "receiveInput",
    "reply",
    "stop",
    "startTask",
];

/// Capacità di una sessione che l'adapter sa collegare all'agente. `startTask`
/// non c'è: è una capacità del runtime, non della sessione.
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

/// Capacità del runtime che non dipendono dall'agente ACP: con il socket
/// degli hook e l'agente assente (AD-057) il runtime dichiara le sessioni
/// osservate dal terminale e ne legge lo stato, e nient'altro.
const OBSERVATION_CAPABILITIES: &[&str] = &["discoverSessions", "readStatus"];

/// Le operazioni che mancano a una sessione non collegabile all'agente.
const OPERATION_CAPABILITIES: &[&str] = &[
    "receiveApproval",
    "decideApproval",
    "receiveInput",
    "reply",
    "stop",
];

/// Capacità che questo adapter non implementa.
const UNAVAILABLE_CAPABILITIES: &[&str] = &[
    "readTimeline",
    "readFiles",
    "readDiff",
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

/// Tempo concesso a `session/new` per rispondere (N4, AD-059). Senza risposta
/// l'avvio è incerto, senza sessione.
const SESSION_NEW_TIMEOUT: Duration = Duration::from_secs(10);

/// Tempo concesso al primo prompt di un avvio per dare un segno del turno
/// (N4, AD-059): il primo `session/update`, una richiesta di permesso o la
/// risposta del prompt.
const START_SIGN_TIMEOUT: Duration = Duration::from_secs(10);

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

/// Intervallo fra un controllo e l'altro sulla vita dei processi delle
/// sessioni osservate dal terminale (AD-057): una chiusura brusca, senza
/// `SessionEnd`, toglie la sessione dalla discovery entro questo tempo.
const LIVENESS_INTERVAL: Duration = Duration::from_secs(2);

/// Sessioni osservate dal terminale rappresentate al massimo: quante una
/// discovery può dichiararne. Oltre, un segnale nuovo non si rappresenta.
#[cfg(unix)]
const MAX_OBSERVED_SESSIONS: usize = MAX_DISCOVERED_SESSIONS;

const AUTH_REQUIRED_DETAIL: &str = "the agent requires authentication: sign in to the agent \
    from a terminal, because the adapter never sends authenticate";
const INITIALIZING_DETAIL: &str = "the agent has not answered initialize yet: it cannot start \
    sessions until it is ready";
const NO_LIST_DETAIL: &str = "the agent does not advertise session/list: discovery stays empty \
    until the agent supports it";
const NO_LIST_WITH_HOOKS_DETAIL: &str = "the agent does not advertise session/list: discovery \
    holds only the sessions observed from the terminal, until the agent supports it";
const AGENT_NOT_STARTED_DETAIL: &str = "the agent could not be started: ACP sessions are \
    unavailable and only the sessions observed from the terminal are declared";
const AGENT_NOT_STARTED_NOTE: &str = "the agent could not be started: ACP sessions are \
    unavailable, the sessions observed from the terminal stay observed";
const INPUT_DESCRIPTION: &str = "Scrivi un messaggio a questa sessione";

// Dettagli, fissi e redatti, dei rifiuti e dei fallimenti di un avvio (N4):
// mai il percorso dell'operazione, mai il suo prompt, mai il testo dell'agente.
const CONTRACT_DETAIL: &str = "the operation does not respect the contract";
const START_EXPIRED_DETAIL: &str = "the operation has expired";
const START_NOT_READY_DETAIL: &str = "the agent is not ready to create sessions";
const START_CWD_DETAIL: &str = "cwd is outside the observed root";
const START_DUPLICATE_DETAIL: &str = "a start with this operationId is already in course";
const START_REFUSED_DETAIL: &str = "the agent refused to create the session";
const START_AUTH_DETAIL: &str = "the agent requires authentication to create a session: sign in \
    to the agent from a terminal, because the adapter never sends authenticate";
const START_UNEXPECTED_DETAIL: &str = "the agent answered session/new with an unexpected document";
const START_PROMPT_REFUSED_DETAIL: &str = "the agent rejected the first prompt";
const START_PROMPT_WRITE_DETAIL: &str = "the first prompt could not be written to the agent";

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
    /// Un segnale degli hook di Gemini CLI: stato minimo di una sessione
    /// del terminale.
    #[cfg(unix)]
    Hook(hook::SignalFrame),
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

/// Riconosce in un documento che il contratto rifiuta un'operazione, o un
/// avvio di sessione (N4), a cui rispondere. Serve ai casi in cui è proprio il
/// corpo a non passare la validazione — per esempio una risposta con il testo
/// vuoto, o un `sessionStart` col prompt oltre il limite — perché l'hub
/// comunque attende un rifiuto o un'accettazione.
fn invalid_operation(document: &[u8]) -> Option<OperationId> {
    let value: Value = serde_json::from_slice(document).ok()?;
    if !matches!(
        value.get("type").and_then(Value::as_str),
        Some("operation") | Some("sessionStart")
    ) {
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

/// Dove sta un avvio di sessione in corso (N4, AD-059).
#[derive(Clone, Debug)]
enum StartPhase {
    /// `session/new` è scritto e non ancora risposta: non esiste alcuna
    /// sessione.
    Creating,
    /// La sessione è nata e il primo prompt è scritto: si attende il primo
    /// segno del turno. `key` è la chiave della sessione.
    Prompting { key: String },
}

#[derive(Clone, Debug)]
struct StartInProgress {
    project_id: ProjectId,
    /// La directory di lavoro dell'operazione: resta in memoria e non torna
    /// mai all'hub.
    cwd: String,
    /// Il primo prompt dell'operazione: resta in memoria finché la sessione
    /// non è nata e non arriva mai all'hub né allo standard error.
    prompt: String,
    phase: StartPhase,
    deadline: Instant,
}

/// Osservazione di una sessione dal terminale, tramite gli hook di Gemini
/// CLI (AD-057). Il processo vive nel terminale: Totum ne legge lo stato e
/// nulla più.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Observed {
    /// PID del processo `gemini` dell'ultimo segnale: la sua vita si
    /// controlla periodicamente, perché una chiusura brusca non manda
    /// `SessionEnd`.
    pid: u32,
}

/// Una sessione di Totum e il suo legame con la sessione dell'agente.
#[derive(Clone, Debug)]
struct SessionEntry {
    acp_id: String,
    totum_id: SessionId,
    conversation_id: ConversationId,
    execution_id: ExecutionId,
    cwd: String,
    /// Elencata dall'ultimo `session/list` completato.
    listed: bool,
    /// Osservata dal terminale con gli hook: `Some` da un segnale accettato
    /// fino a `SessionEnd` o alla morte del processo.
    observed: Option<Observed>,
    attached: bool,
    /// Vero dopo che l'hub l'ha collegata una prima volta.
    ever_attached: bool,
    link: Link,
    /// Vero durante `session/load`: gli aggiornamenti replicati si ignorano.
    replaying: bool,
    /// Il progetto dell'operazione, per una sessione nata da un avvio (N4,
    /// AD-059): è quello dell'elenco locale che il controller ha scelto, al
    /// posto di quello ricavato dal percorso. La sessione vive finché vive
    /// il figlio che l'ha creata e l'adapter non la ricarica dopo un riavvio.
    managed: Option<ProjectId>,
    state: SessionState,
    revision: u64,
    prompt: Option<PendingPrompt>,
    stops: Vec<PendingStop>,
}

impl SessionEntry {
    fn mode(&self) -> SessionMode {
        if self.managed.is_some() {
            SessionMode::Managed
        } else if self.link == Link::Linked && self.observed.is_none() {
            // Una sessione osservata dal terminale non è mai preparata,
            // qualunque collegamento abbia avuto dall'agente.
            SessionMode::Prepared
        } else {
            SessionMode::Observed
        }
    }

    /// Vero per una sessione nata da un avvio che l'hub non ha ancora
    /// collegata (N4): ciò che l'agente chiede resta in sospeso, senza che la
    /// scadenza delle decisioni corra, finché il collegamento non arriva.
    fn awaits_attach(&self) -> bool {
        self.managed.is_some() && !self.ever_attached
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
    /// preso. `None` finché la richiesta è trattenuta: una sessione nata da
    /// un avvio (N4) aspetta il collegamento dell'hub senza che il tempo
    /// delle decisioni corra.
    deadline: Option<Instant>,
    raised: bool,
    /// Identificatore JSON-RPC della richiesta `session/request_permission`.
    server_id: Option<AgentRequestId>,
    options: Vec<PermissionOption>,
    /// Una risposta è già stata scritta per l'agente.
    decided: bool,
}

enum CallKind {
    Initialize,
    List {
        generation: u64,
    },
    Setup {
        key: String,
    },
    /// `session/new` di un avvio (N4), riconosciuto dall'operazione.
    NewSession {
        operation_id: OperationId,
    },
    Prompt {
        key: String,
    },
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
    /// Gli avvii in corso (N4), per operazione.
    starts: BTreeMap<OperationId, StartInProgress>,
    calls: BTreeMap<u64, CallKind>,
    listing: Option<Listing>,
    listing_generation: u64,
    /// Sessioni dichiarate dall'ultimo elenco completato: è la risposta di
    /// riserva quando un elenco nuovo non arriva in tempo.
    last_complete: Option<BTreeSet<String>>,
    /// PID del processo dell'agente avviato da questo adapter, che resta
    /// noto anche dopo la sua perdita: anche `gemini --acp` esegue gli hook
    /// di Gemini CLI, e i segnali con questo PID si ignorano perché quella
    /// sessione è già governata da ACP (AD-057).
    agent_pid: Option<u32>,
    /// Prossimo controllo periodico sulla vita dei processi delle sessioni
    /// osservate dal terminale.
    next_liveness_check: Instant,
    /// Sessioni che l'hub ha collegato mentre questo adapter non le
    /// rappresentava: se tornano, nascono già collegate, perché l'hub non
    /// manda un secondo `attach` per una sessione che ritiene collegata.
    late_attaches: BTreeSet<String>,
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
            starts: BTreeMap::new(),
            calls: BTreeMap::new(),
            listing: None,
            listing_generation: 0,
            last_complete: None,
            agent_pid: None,
            next_liveness_check: Instant::now() + LIVENESS_INTERVAL,
            late_attaches: BTreeSet::new(),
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

    /// Vero con `--hook-socket` quando l'agente ACP manca: non è partito, non
    /// ha completato l'handshake o è terminato. L'osservazione del terminale
    /// non dipende da lui (AD-057): l'adapter resta sulla superficie C, il
    /// runtime è `degraded` e dichiara le sole sessioni osservate.
    fn observing_without_agent(&self) -> bool {
        self.cfg.hook_socket.is_some() && matches!(self.agent, Agent::Unavailable { .. })
    }

    /// Vero se l'agente è pronto a creare sessioni (N4, AD-059): ha risposto
    /// a `initialize` — e `Agent::Ready` vale soltanto finché il figlio vive,
    /// perché alla sua perdita l'adapter lo porta altrove — e non richiede
    /// un'autenticazione.
    fn can_start(&self) -> bool {
        matches!(self.agent, Agent::Ready { .. }) && !self.auth_required
    }

    /// Vero se `session` rientra nell'elenco che una discovery dichiara:
    /// elencata dall'agente — finché l'adapter può dichiarare le sessioni
    /// dell'agente — oppure osservata dal terminale, che non dipende da lui.
    /// Una che non è più nessuna delle due non si dichiara, e il catalogo la
    /// porta a `offline`. Una sessione nata da un avvio (N4) si dichiara
    /// finché vive il figlio che l'ha creata, anche quando l'agente non
    /// annuncia `session/list`; persa quella, passa da `unknown` a `offline`.
    fn is_declared(&self, session: &SessionEntry, listed: bool) -> bool {
        if session.managed.is_some() {
            return self.child.is_some() || session.observed.is_some();
        }
        (listed && !self.observing_without_agent()) || session.observed.is_some()
    }

    fn runtime_state(&self) -> RuntimeState {
        if self.child.is_none() {
            // Con il socket degli hook la perdita dell'agente non toglie il
            // runtime: resta l'osservazione del terminale.
            if self.observing_without_agent() {
                RuntimeState::Degraded
            } else {
                RuntimeState::Unavailable
            }
        } else if self.auth_required || self.protocol_fault.is_some() {
            RuntimeState::Degraded
        } else {
            RuntimeState::Available
        }
    }

    fn runtime_capabilities(&self) -> Result<Vec<CapabilityId>, Exit> {
        // Senza l'agente, con il socket degli hook, restano le capacità che
        // non dipendono da lui: le sessioni osservate si dichiarano e se ne
        // legge lo stato, nessuna operazione.
        if self.observing_without_agent() {
            return capability_list(OBSERVATION_CAPABILITIES);
        }
        let lists = self
            .agent_capabilities()
            .is_none_or(|capabilities| capabilities.supports_list());
        // `startTask` (N4) la dichiara il runtime soltanto con l'agente pronto
        // a creare sessioni; senza `session/list`, `discoverSessions` è
        // dichiarata assente. Per il resto valgono le capacità dell'adapter,
        // anche prima della risposta di `initialize`, quando non si sa ancora
        // cosa l'agente supporti.
        let names: Vec<&str> = ADAPTER_CAPABILITIES
            .iter()
            .copied()
            .filter(|name| {
                (*name != "discoverSessions" || lists) && (*name != START_TASK || self.can_start())
            })
            .collect();
        capability_list(&names)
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
        // Una sessione osservata dal terminale (AD-057): il processo vive
        // nel terminale, non è nata tramite Totum e non riceve alcuna
        // operazione; l'approvazione resta nel terminale e Totum ne mostra
        // soltanto lo stato.
        if session.observed.is_some() {
            unavailable.extend(unavailable_capabilities(
                OPERATION_CAPABILITIES,
                UnavailableCapabilityReason::SessionNotPrepared,
            )?);
            return Ok((capability_list(OBSERVED_CAPABILITIES)?, unavailable));
        }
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
        // `initialize` senza risposta: fra l'altro il runtime non può avviare
        // sessioni (N4), e il motivo lo dice.
        if matches!(self.agent, Agent::Initializing { .. }) {
            return Some(INITIALIZING_DETAIL.to_string());
        }
        if self
            .agent_capabilities()
            .is_some_and(|capabilities| !capabilities.supports_list())
        {
            // Con il socket degli hook la discovery non è vuota lo stesso:
            // dichiara le sessioni osservate dal terminale.
            return Some(
                if self.cfg.hook_socket.is_some() {
                    NO_LIST_WITH_HOOKS_DETAIL
                } else {
                    NO_LIST_DETAIL
                }
                .to_string(),
            );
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
        // La scadenza corre da subito, salvo per una sessione nata da un
        // avvio che aspetta il collegamento dell'hub (N4): la farà correre
        // `raise_interaction` quando l'hub potrà decidere.
        let (expires_at_unix_ms, deadline) = if session.awaits_attach() {
            (0, None)
        } else {
            (
                unix_ms_after(self.cfg.decision_timeout),
                Some(Instant::now() + self.cfg.decision_timeout),
            )
        };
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
            expires_at_unix_ms,
            deadline,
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
            || session.observed.is_some()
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
        // Una richiesta trattenuta fino al collegamento nasce con il suo
        // tempo intero.
        if interaction.deadline.is_none() {
            interaction.expires_at_unix_ms = unix_ms_after(self.cfg.decision_timeout);
            interaction.deadline = Some(Instant::now() + self.cfg.decision_timeout);
        }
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
        // Due sessioni dell'agente non possono condividere un identificativo
        // di Totum: la seconda non si dichiara.
        if self.totum_id_taken(&info.session_id) {
            return Ok(());
        }
        match self.sessions.get_mut(&info.session_id) {
            Some(session) => {
                session.listed = true;
                // Una sessione osservata dal terminale tiene la directory dei
                // suoi segnali — è quella del processo, non l'elenco — e una
                // nata da un avvio (N4) quella dell'operazione.
                if session.observed.is_none() && session.managed.is_none() {
                    session.cwd = info.cwd.clone();
                }
            }
            None => self.insert_session(&info.session_id, info.cwd.clone(), true, None)?,
        }
        let Some(listing) = self.listing.as_mut() else {
            return Ok(());
        };
        listing.cwds.insert(info.cwd.clone());
        listing.seen.insert(info.session_id.clone());
        Ok(())
    }

    /// Rappresenta una sessione nuova, con lo stato `unknown`. Se l'hub l'ha
    /// collegata mentre questo adapter non la rappresentava, nasce già
    /// collegata: l'hub non manda un secondo `attach` per una sessione che
    /// ritiene collegata.
    fn insert_session(
        &mut self,
        acp_id: &str,
        cwd: String,
        listed: bool,
        observed: Option<Observed>,
    ) -> Result<(), Exit> {
        let totum_id = ids::session_ref(acp_id);
        let attached = self.late_attaches.remove(totum_id.as_str());
        self.sessions.insert(
            acp_id.to_owned(),
            SessionEntry {
                totum_id: SessionId::new(totum_id).map_err(|_| Exit::internal("session id"))?,
                conversation_id: ConversationId::new(ids::conversation_ref(acp_id))
                    .map_err(|_| Exit::internal("conversation id"))?,
                execution_id: ExecutionId::new(ids::execution_ref(acp_id))
                    .map_err(|_| Exit::internal("execution id"))?,
                acp_id: acp_id.to_owned(),
                cwd,
                listed,
                observed,
                attached,
                ever_attached: false,
                link: Link::None,
                replaying: false,
                managed: None,
                state: SessionState::Unknown,
                revision: 0,
                prompt: None,
                stops: Vec::new(),
            },
        );
        Ok(())
    }

    /// Le sessioni che una discovery dichiara a partire da un elenco:
    /// quelle dell'elenco più quelle osservate dal terminale, che non
    /// dipendono dall'agente. Senza l'agente e con il socket degli hook
    /// restano le sole osservate ([`Self::is_declared`]).
    fn declared_set(&self, listed: Option<&BTreeSet<String>>) -> BTreeSet<String> {
        self.sessions
            .iter()
            .filter(|(key, session)| {
                let listed = listed.map_or(session.listed, |listed| listed.contains(*key));
                self.is_declared(session, listed)
            })
            .map(|(key, _)| key.clone())
            .collect()
    }

    /// Toglie le sessioni che non sono più nulla: non elencate, non osservate,
    /// mai collegate all'hub e senza collegamento all'agente. Restano come
    /// concluse quelle che l'hub ha collegato — la stessa sorte delle sessioni
    /// che spariscono da `session/list` — perché lo stesso identificativo
    /// può tornare (`resume`, `clear`) e l'hub le ritiene ancora collegate.
    fn prune_undeclared(&mut self) {
        let doomed: Vec<String> = self
            .sessions
            .iter()
            .filter(|(key, session)| {
                !session.listed
                    && session.observed.is_none()
                    && !session.attached
                    && session.link == Link::None
                    && !self
                        .interactions
                        .values()
                        .any(|interaction| &interaction.session_key == *key)
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in doomed {
            self.sessions.remove(&key);
        }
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
        // Il confronto è fra le sessioni dichiarate, elenco e osservazioni
        // insieme: un avviso per un elenco che non cambia nulla non serve.
        if listing
            .answered
            .as_ref()
            .is_some_and(|answered| *answered != self.declared_set(None))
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
            .filter(|session| self.is_declared(session, session.listed))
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
    /// sessioni (l'elenco di riserva) e, come sempre, quelle osservate dal
    /// terminale, che non dipendono dall'agente; altrimenti le sessioni
    /// dichiarate. Senza l'agente e con il socket degli hook l'elenco sono le
    /// sole osservate: una discovery non attende e non chiede nulla all'agente.
    fn answer_discovery(
        &mut self,
        waiting: &[DiscoveryId],
        keys: Option<&BTreeSet<String>>,
    ) -> Result<(), Exit> {
        if waiting.is_empty() {
            return Ok(());
        }
        self.prune_undeclared();
        let runtime = self.runtime_instance()?;
        let mut projects: BTreeMap<String, ProjectDescriptor> = BTreeMap::new();
        let mut descriptors = Vec::new();
        for session in self.sessions.values() {
            let listed = keys.map_or(session.listed, |keys| keys.contains(&session.acp_id));
            // I limiti del contratto valgono anche con le sessioni osservate.
            if !self.is_declared(session, listed) || descriptors.len() >= MAX_DISCOVERED_SESSIONS {
                continue;
            }
            let (project_id, label) = self.project_of(session)?;
            if !projects.contains_key(project_id.as_str())
                && projects.len() >= MAX_DISCOVERED_PROJECTS
            {
                continue;
            }
            projects
                .entry(project_id.as_str().to_owned())
                .or_insert_with(|| ProjectDescriptor {
                    project_id: project_id.clone(),
                    label,
                });
            descriptors.push(self.session_descriptor(session, &runtime)?);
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

    /// Il progetto di una sessione e la sua etichetta in una discovery. Per
    /// una sessione nata da un avvio (N4) è quello dell'operazione, senza
    /// etichetta: quella che il telefono vede viene dall'elenco locale, non
    /// dal catalogo, così la discovery che ridichiara la sessione e il suo
    /// progetto non cambia nulla (N3). Per le altre è quello ricavato dal
    /// percorso, col nome della cartella.
    fn project_of(&self, session: &SessionEntry) -> Result<(ProjectId, Option<String>), Exit> {
        match &session.managed {
            Some(project_id) => Ok((project_id.clone(), None)),
            None => Ok((
                project_id_for(&session.cwd)?,
                Some(ids::project_label(Path::new(&session.cwd))),
            )),
        }
    }

    /// Il descrittore con cui l'adapter dichiara una sessione all'hub, nella
    /// discovery come nell'esito di un avvio (N4).
    fn session_descriptor(
        &self,
        session: &SessionEntry,
        runtime: &RuntimeInstance,
    ) -> Result<SessionDescriptor, Exit> {
        let (project_id, _) = self.project_of(session)?;
        let (declared_capabilities, unavailable_capabilities) =
            self.session_capabilities(session)?;
        Ok(SessionDescriptor {
            session_id: session.totum_id.clone(),
            project_id,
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
        })
    }

    // --- Collegamento -------------------------------------------------------

    fn handle_attach(&mut self, attach: Attach) -> Result<(), Exit> {
        let Some(key) = self.lookup_totum(&attach.session_id) else {
            // L'hub collega soltanto sessioni che una discovery ha dichiarato:
            // se non c'è più, è finita nel frattempo. L'hub la riterrà
            // collegata, quindi se torna nascerà già tale.
            self.late_attaches
                .insert(attach.session_id.as_str().to_owned());
            return Ok(());
        };
        let Some(session) = self.sessions.get_mut(&key) else {
            return Ok(());
        };
        if session.attached {
            return Ok(());
        }
        session.attached = true;
        session.ever_attached = true;
        session.revision += 1;
        // Un nuovo collegamento è l'occasione per ritentare una sessione che
        // l'agente aveva rifiutato.
        if session.link == Link::Refused {
            session.link = Link::None;
        }
        let snapshot = session.clone();
        self.send_event(&snapshot, snapshot.state)?;
        // Una sessione nata da un avvio (N4) è già collegata all'agente —
        // l'ha creata `session/new` — e non si carica né si riprende. Una
        // osservata dal terminale non si collega affatto (AD-057): l'agente
        // non deve caricare una conversazione che un processo dell'utente ha
        // aperta, e Totum non le offre operazioni.
        if snapshot.managed.is_none() && snapshot.observed.is_none() {
            if self.agent_linkable() {
                self.link_session(&key)?;
            } else if let Some(session) = self.sessions.get_mut(&key) {
                // L'attach è rifiutato: l'agente non ha un modo di collegarla.
                session.link = Link::Unsupported;
            }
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
        // Una sessione osservata dal terminale non riceve operazioni: il
        // processo vive nel terminale e Totum ne legge soltanto lo stato.
        if self
            .sessions
            .get(&key)
            .is_some_and(|session| session.observed.is_some())
        {
            return self.reject_operation(
                operation.operation_id,
                ErrorCode::TargetUnavailable,
                "the session lives in a terminal: Totum only reads its status",
            );
        }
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
            interaction.deadline = Some(Instant::now() + self.cfg.decision_timeout);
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

    // --- Avvio di una sessione (N4, AD-059) ---------------------------------

    /// Serve un `sessionStart`. Entro i due secondi dell'hub risponde
    /// `operationRejected` — nulla è stato creato — oppure `operationAccepted`:
    /// ha verificato la scadenza, l'agente pronto, `cwd` sotto la radice
    /// osservata e il prompt nei limiti. Poi chiede la sessione all'agente con
    /// `session/new`; l'esito arriva più tardi, con `sessionStartResult`, e
    /// l'hub non lo attende.
    fn handle_session_start(&mut self, start: SessionStart) -> Result<(), Exit> {
        let SessionStart {
            operation_id,
            project_id,
            cwd,
            prompt,
            expires_at_unix_ms,
        } = start;
        if expires_at_unix_ms.is_some_and(|expires_at| expires_at <= unix_ms_now()) {
            return self.reject_operation(
                operation_id,
                ErrorCode::RequestExpired,
                START_EXPIRED_DETAIL,
            );
        }
        if !self.can_start() {
            return self.reject_operation(
                operation_id,
                ErrorCode::TargetUnavailable,
                START_NOT_READY_DETAIL,
            );
        }
        if !self.root.admits(Path::new(&cwd)) {
            return self.reject_operation(
                operation_id,
                ErrorCode::InvalidPayload,
                START_CWD_DETAIL,
            );
        }
        if let Err(reason) = validate_reply_text(&prompt) {
            return self.reject_operation(operation_id, ErrorCode::InvalidPayload, reason);
        }
        if self.starts.contains_key(&operation_id) {
            return self.reject_operation(
                operation_id,
                ErrorCode::InvalidPayload,
                START_DUPLICATE_DETAIL,
            );
        }
        self.peer
            .send(AdapterMessage::OperationAccepted(OperationAccepted {
                operation_id: operation_id.clone(),
            }))?;
        // Il prompt e il percorso restano qui, in memoria.
        let params = NewSessionParams::new(&cwd);
        self.starts.insert(
            operation_id.clone(),
            StartInProgress {
                project_id,
                cwd,
                prompt,
                phase: StartPhase::Creating,
                deadline: Instant::now() + SESSION_NEW_TIMEOUT,
            },
        );
        match self.send_child_request(acp::SESSION_NEW, &params) {
            Ok(call) => {
                self.calls
                    .insert(call, CallKind::NewSession { operation_id });
                Ok(())
            }
            // L'agente è perso: `agent_lost` chiude l'avvio come incerto, senza
            // sessione.
            Err(_) => self.handle_child_lost(),
        }
    }

    /// La risposta dell'agente a `session/new` (N4, AD-059). Una sessione che
    /// nasce è già collegata all'agente, in modalità `managed`, col progetto
    /// dell'operazione e in stato `unknown`: un avviso la rende visibile e il
    /// primo prompt parte subito. Una risposta d'errore, o un documento che non
    /// nomina una sessione rappresentabile, è un fallimento senza sessione.
    fn handle_new_session_response(
        &mut self,
        operation_id: &OperationId,
        result: Option<&Value>,
        error: Option<&RpcError>,
    ) -> Result<(), Exit> {
        let Some(start) = self.starts.remove(operation_id) else {
            // L'avvio è già concluso, per esempio alla scadenza: una risposta
            // tardiva non crea nulla.
            return Ok(());
        };
        let StartInProgress {
            project_id,
            cwd,
            prompt,
            ..
        } = start;
        let operation_id = operation_id.clone();
        if let Some(error) = error {
            // `auth_required` degrada il runtime, che da qui non avvia più
            // sessioni. Il testo dell'errore dell'agente non si inoltra: il
            // dettaglio è fisso.
            let detail = if error.code == acp::AUTH_REQUIRED {
                self.note_auth_required()?;
                START_AUTH_DETAIL
            } else {
                START_REFUSED_DETAIL
            };
            return self.send_start_result(operation_id, start_failed(detail), None);
        }
        let born = result
            .and_then(|value| serde_json::from_value::<NewSessionResult>(value.clone()).ok())
            .filter(|born| self.representable(&born.session_id));
        let Some(born) = born else {
            self.note_protocol_fault(Malformed::InvalidParams)?;
            return self.send_start_result(
                operation_id,
                start_failed(START_UNEXPECTED_DETAIL),
                None,
            );
        };
        let key = born.session_id;
        self.insert_session(&key, cwd.clone(), false, None)?;
        if let Some(session) = self.sessions.get_mut(&key) {
            session.link = Link::Linked;
            session.managed = Some(project_id.clone());
        }
        // Da qui la sessione esiste per l'hub: una discovery la dichiara.
        self.send_discovery_hint()?;
        self.starts.insert(
            operation_id.clone(),
            StartInProgress {
                project_id,
                cwd,
                prompt: prompt.clone(),
                phase: StartPhase::Prompting { key: key.clone() },
                deadline: Instant::now() + START_SIGN_TIMEOUT,
            },
        );
        let params = PromptParams::text(&key, &prompt);
        match self.send_child_request(acp::SESSION_PROMPT, &params) {
            Ok(call) => {
                if let Some(session) = self.sessions.get_mut(&key) {
                    session.prompt = Some(PendingPrompt {
                        call,
                        input_request: None,
                    });
                }
                self.calls.insert(call, CallKind::Prompt { key });
                Ok(())
            }
            Err(_) => {
                // La scrittura è fallita e l'agente è perso: l'avvio fallisce
                // con la sessione dichiarata in `error`.
                self.starts.remove(&operation_id);
                self.handle_child_lost()?;
                self.set_state(&key, SessionState::Error)?;
                let descriptor = self.born_descriptor(&key)?;
                self.send_start_result(
                    operation_id,
                    start_failed(START_PROMPT_WRITE_DETAIL),
                    Some(descriptor),
                )
            }
        }
    }

    /// Vero se una sessione che l'agente nomina in risposta a `session/new`
    /// può essere rappresentata: l'identificativo è entro i limiti e non è
    /// quello di una sessione che l'adapter conosce già, direttamente o per
    /// l'identificativo di Totum che ne deriverebbe.
    fn representable(&self, acp_id: &str) -> bool {
        !acp_id.is_empty()
            && acp_id.len() <= MAX_AGENT_SESSION_ID_BYTES
            && !self.sessions.contains_key(acp_id)
            && !self.totum_id_taken(acp_id)
    }

    /// L'operazione dell'avvio che attende il primo segno del turno di
    /// `key`, se c'è.
    fn start_in_prompt(&self, key: &str) -> Option<OperationId> {
        self.starts
            .iter()
            .find(|(_, start)| matches!(&start.phase, StartPhase::Prompting { key: found } if found == key))
            .map(|(operation_id, _)| operation_id.clone())
    }

    /// Il primo segno del turno di una sessione nata da un avvio (N4): il
    /// prompt è stato preso e l'esito è `started`, col descrittore della
    /// sessione nello stato corrente.
    fn note_start_sign(&mut self, key: &str) -> Result<(), Exit> {
        let Some(operation_id) = self.start_in_prompt(key) else {
            return Ok(());
        };
        self.starts.remove(&operation_id);
        let descriptor = self.born_descriptor(key)?;
        self.send_start_result(operation_id, SessionStartOutcome::Started, Some(descriptor))
    }

    /// Un avvio che non ha dato esito entro la propria scadenza (N4). Senza
    /// risposta di `session/new` è incerto e senza sessione; senza segni del
    /// primo prompt è incerto con la sessione dichiarata, perché ACP non ha
    /// una ricevuta d'accettazione di un prompt — il turno può anche andare
    /// avanti, e da qui la sessione vive come le altre.
    fn start_expired(&mut self, operation_id: &OperationId) -> Result<(), Exit> {
        let Some(start) = self.starts.remove(operation_id) else {
            return Ok(());
        };
        match start.phase {
            StartPhase::Creating => self.send_start_result(
                operation_id.clone(),
                SessionStartOutcome::OutcomeUnknown {
                    reason: UnknownOutcomeReason::NoAcknowledgement,
                },
                None,
            ),
            StartPhase::Prompting { key } => {
                let descriptor = self.born_descriptor(&key)?;
                self.send_start_result(
                    operation_id.clone(),
                    SessionStartOutcome::OutcomeUnknown {
                        reason: UnknownOutcomeReason::RuntimeUnobservable,
                    },
                    Some(descriptor),
                )
            }
        }
    }

    /// Il descrittore della sessione nata da un avvio `key`, come lo
    /// dichiarerebbe una discovery.
    fn born_descriptor(&self, key: &str) -> Result<SessionDescriptor, Exit> {
        let runtime = self.runtime_instance()?;
        let session = self
            .sessions
            .get(key)
            .ok_or_else(|| Exit::internal("a born session is not represented"))?;
        self.session_descriptor(session, &runtime)
    }

    fn send_start_result(
        &mut self,
        operation_id: OperationId,
        outcome: SessionStartOutcome,
        session: Option<SessionDescriptor>,
    ) -> Result<(), Exit> {
        self.peer
            .send(AdapterMessage::SessionStartResult(SessionStartResult {
                operation_id,
                outcome,
                session: session.map(Box::new),
            }))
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
            Some(CallKind::NewSession { operation_id }) => {
                self.handle_new_session_response(&operation_id, result, error)
            }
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
            // Una versione di protocollo diversa non si negozia: l'agente è
            // perso. Senza il socket degli hook l'adapter non ha più nulla da
            // servire ed esce in ordine; con il socket (AD-057) resta a
            // osservare il terminale, con il runtime `degraded`.
            Some(Ok(response)) => {
                if self.cfg.hook_socket.is_none() {
                    self.exit_notice = Some(format!(
                        "the agent answered initialize with protocol version {}, this adapter supports version {}; exiting",
                        response.protocol_version,
                        acp::PROTOCOL_VERSION
                    ));
                    self.stop = true;
                }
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
        // La risposta del primo prompt chiude l'avvio (N4): `started` se il
        // turno è andato, `failed` se l'agente l'ha respinto.
        if let Some(operation_id) = self.start_in_prompt(key) {
            self.starts.remove(&operation_id);
            let descriptor = self.born_descriptor(key)?;
            let outcome = if failed {
                start_failed(START_PROMPT_REFUSED_DETAIL)
            } else {
                SessionStartOutcome::Started
            };
            self.send_start_result(operation_id, outcome, Some(descriptor))?;
        }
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
        // Una richiesta di permesso dice che il primo prompt di un avvio è
        // stato preso, come un aggiornamento del turno.
        self.note_start_sign(&key)?;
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
        let key = notification.session_id.clone();
        // Il primo `session/update` di una sessione nata da un avvio (N4) dice
        // che il primo prompt è stato preso, anche quando non è attività.
        let starting = self.start_in_prompt(&key).is_some();
        // La replica della storia di `session/load` non è attività.
        let Some(session) = self.sessions.get_mut(&notification.session_id) else {
            return Ok(());
        };
        if session.replaying {
            return Ok(());
        }
        if !notification.update.is_activity() {
            return if starting {
                self.note_start_sign(&key)
            } else {
                Ok(())
            };
        }
        // È la prova che un prompt è stato preso.
        let evidence = session
            .prompt
            .as_mut()
            .and_then(|prompt| prompt.input_request.take());
        self.close_interaction(evidence.as_deref(), RequestResolution::Applied)?;
        // Con un permesso ancora aperto la sessione resta in approvazione.
        if self.has_open_approval(&key) {
            return if starting {
                self.note_start_sign(&key)
            } else {
                Ok(())
            };
        }
        self.set_state(&key, SessionState::Working)?;
        if starting {
            self.note_start_sign(&key)?;
        }
        Ok(())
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
    /// sulla superficie C finché l'hub non la chiude. Con il socket degli hook
    /// (AD-057) il runtime è invece `degraded` e restano dichiarate le sole
    /// sessioni osservate, con lo stato che gli hook gli hanno dato.
    fn agent_lost(&mut self, reason: &'static str) -> Result<(), Exit> {
        self.child = None;
        self.agent = Agent::Unavailable { reason };
        self.protocol_fault = None;
        self.auth_required = false;
        self.calls.clear();
        let answered = if let Some(listing) = self.listing.take() {
            self.answer_discovery(&listing.waiting, None)?;
            true
        } else {
            false
        };
        let mut lost_stops = Vec::new();
        let snapshots: Vec<SessionEntry> = self
            .sessions
            .values_mut()
            .filter_map(|session| {
                // Una sessione osservata dal terminale non dipende dal figlio:
                // il suo stato è quello degli hook e non cambia.
                let observed_only = session.observed.is_some() && session.prompt.is_none();
                session.prompt = None;
                lost_stops.append(&mut session.stops);
                session.replaying = false;
                if observed_only {
                    return None;
                }
                session.state = SessionState::Unknown;
                session.revision += 1;
                Some(session.clone())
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
        // Gli avvii in corso (N4) non avranno mai un esito dall'agente: restano
        // incerti per la perdita, senza inventarne uno, con la sessione solo
        // se l'agente l'aveva creata.
        for (operation_id, start) in std::mem::take(&mut self.starts) {
            let session = match start.phase {
                StartPhase::Creating => None,
                StartPhase::Prompting { key } => Some(self.born_descriptor(&key)?),
            };
            self.send_start_result(
                operation_id,
                SessionStartOutcome::OutcomeUnknown {
                    reason: UnknownOutcomeReason::ConnectionLost,
                },
                session,
            )?;
        }
        // Con il socket degli hook la perdita cambia l'elenco che la discovery
        // dichiara — ne escono le sessioni dell'agente e restano le
        // osservate —: l'hub lo apprende con una discovery, che un avviso
        // sollecita se resta una sessione osservata da nominare. Una
        // discovery appena risposta porta già l'elenco nuovo.
        if self.cfg.hook_socket.is_some() && !answered {
            self.send_discovery_hint()?;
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
            AdapterMessage::SessionStart(start) => self.handle_session_start(start),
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
        let overdue: Vec<OperationId> = self
            .starts
            .iter()
            .filter(|(_, start)| now >= start.deadline)
            .map(|(operation_id, _)| operation_id.clone())
            .collect();
        for operation_id in overdue {
            self.start_expired(&operation_id)?;
        }
        self.settle_overdue_listing(now)?;
        let mut expired = Vec::new();
        let mut unanswered = Vec::new();
        for interaction in self.interactions.values_mut() {
            // Una richiesta trattenuta che aspetta il collegamento non scade.
            let Some(deadline) = interaction.deadline else {
                continue;
            };
            if now < deadline {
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
        self.check_observed(now)
    }

    /// Controllo periodico sulla vita dei processi delle sessioni osservate
    /// dal terminale (AD-057): un processo `gemini` terminato senza
    /// `SessionEnd` — chiusura brusca, interruzione del terminale — toglie la
    /// sessione dalla discovery entro [`LIVENESS_INTERVAL`].
    fn check_observed(&mut self, now: Instant) -> Result<(), Exit> {
        if now < self.next_liveness_check
            || !self
                .sessions
                .values()
                .any(|session| session.observed.is_some())
        {
            return Ok(());
        }
        self.next_liveness_check = now + LIVENESS_INTERVAL;
        #[cfg(unix)]
        {
            let dead: Vec<String> = self
                .sessions
                .iter()
                .filter(|(_, session)| {
                    session
                        .observed
                        .is_some_and(|observed| !native::process_alive(observed.pid))
                })
                .map(|(key, _)| key.clone())
                .collect();
            for key in dead {
                self.end_observation(&key)?;
            }
        }
        Ok(())
    }

    /// Fine dell'osservazione di una sessione del terminale (`SessionEnd` o
    /// processo terminato): non è più osservata e, se l'agente non la elenca,
    /// non è più dichiarata — il catalogo la porta a `offline`. L'hub viene
    /// avvisato, perché l'elenco che dichiara è cambiato.
    #[cfg(unix)]
    fn end_observation(&mut self, key: &str) -> Result<(), Exit> {
        let Some(session) = self.sessions.get_mut(key) else {
            return Ok(());
        };
        if session.observed.take().is_none() {
            return Ok(());
        }
        let listed = session.listed;
        if !listed {
            session.state = SessionState::Unknown;
        }
        if listed {
            // Resta una sessione dell'agente, del cui stato non si sa più
            // nulla finché non la collega.
            self.set_state(key, SessionState::Unknown)?;
        }
        // L'elenco che la discovery dichiara, o le capacità di una sessione
        // che vi resta, sono cambiati: l'hub lo apprende con una discovery.
        self.send_discovery_hint()
    }

    /// Vero se un'altra sessione ha già l'identificativo di Totum che
    /// deriverebbe da `key`: due sessioni dell'agente non possono
    /// condividerlo, quindi la seconda non si dichiara.
    fn totum_id_taken(&self, key: &str) -> bool {
        let totum_id = ids::session_ref(key);
        self.sessions
            .values()
            .any(|session| session.acp_id != key && session.totum_id.as_str() == totum_id)
    }

    /// Un segnale degli hook di Gemini CLI (AD-057): lo stato minimo di una
    /// sessione avviata a mano nel terminale.
    #[cfg(unix)]
    fn handle_hook_signal(&mut self, frame: hook::SignalFrame) -> Result<(), Exit> {
        // Anche il figlio di questo adapter esegue gli hook: la sua sessione
        // è già governata da ACP e una seconda rappresentazione la
        // confonderebbe.
        if self.agent_pid == Some(frame.pid()) {
            return Ok(());
        }
        // Garanzia della radice osservata, come per la discovery: un segnale
        // con `cwd` fuori radice si scarta, anche se la sessione è nota.
        if !self.root.admits(Path::new(frame.cwd())) {
            return Ok(());
        }
        let Some(effect) = hook::effect(&frame) else {
            return Ok(());
        };
        let key = frame.session_id().to_owned();
        if effect == Effect::End {
            return self.end_observation(&key);
        }
        let observed = Observed { pid: frame.pid() };
        // Vero se con questo segnale la sessione entra nell'elenco che la
        // discovery dichiara, oppure ne cambia le capacità: l'hub lo apprende
        // soltanto con una discovery.
        let declared_changed = match self.sessions.get_mut(&key) {
            Some(session) => {
                let fresh = session.observed.is_none();
                session.observed = Some(observed);
                session.cwd = frame.cwd().to_owned();
                fresh
            }
            None => {
                if self.observed_count() >= MAX_OBSERVED_SESSIONS || self.totum_id_taken(&key) {
                    return Ok(());
                }
                self.insert_session(&key, frame.cwd().to_owned(), false, Some(observed))?;
                true
            }
        };
        if let Effect::State(state) = effect {
            self.set_state(&key, state)?;
        } else if effect == Effect::Declare {
            // `SessionStart`: dichiarata, con stato non noto finché non
            // arriva un altro segnale.
            self.declare_observed(&key)?;
        }
        if declared_changed {
            self.send_discovery_hint()?;
        }
        Ok(())
    }

    #[cfg(unix)]
    fn observed_count(&self) -> usize {
        self.sessions
            .values()
            .filter(|session| session.observed.is_some())
            .count()
    }

    /// `SessionStart` su una sessione osservata: stato `unknown`. Una
    /// sessione che l'hub ha già collegato e che torna (`resume`, `clear`)
    /// riceve l'evento anche a stato invariato: il catalogo la dava
    /// `offline` e soltanto un evento lo aggiorna.
    #[cfg(unix)]
    fn declare_observed(&mut self, key: &str) -> Result<(), Exit> {
        let forced = self
            .sessions
            .get(key)
            .is_some_and(|session| session.attached && session.state == SessionState::Unknown);
        if forced {
            self.set_state_forced(key, SessionState::Unknown)
        } else {
            self.set_state(key, SessionState::Unknown)
        }
    }

    /// Come [`Self::set_state`], ma l'evento parte anche a stato invariato.
    #[cfg(unix)]
    fn set_state_forced(&mut self, key: &str, new_state: SessionState) -> Result<(), Exit> {
        let Some(session) = self.sessions.get_mut(key) else {
            return Ok(());
        };
        session.state = new_state;
        session.revision += 1;
        let snapshot = session.clone();
        self.send_event(&snapshot, new_state)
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
            listing.deadline = now + BACKGROUND_LIST_BUDGET;
            Some((waiting, reserve))
        });
        match overdue {
            Some(Some((waiting, reserve))) => {
                // Ciò che la risposta di riserva dichiarerà: l'elenco di
                // riserva e le sessioni osservate dal terminale.
                let declared = self.declared_set(Some(&reserve));
                if let Some(listing) = self.listing.as_mut() {
                    listing.answered = Some(declared);
                }
                self.answer_discovery(&waiting, Some(&reserve))
            }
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
        // Il PID resta noto anche dopo la perdita del figlio: gli hook di
        // quel processo non devono mai diventare una sessione del terminale.
        self.agent_pid = Some(handle.child.id());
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

    /// L'agente non è partito e il socket degli hook è aperto (AD-057): vale
    /// come una perdita dell'agente, ma senza uscire. La salute si dice
    /// all'hub soltanto quando il suo hello è arrivato, in [`Self::serve`]:
    /// `last_health` a `None` dice che l'hub non può assumere nulla.
    fn agent_not_started(&mut self) {
        self.agent = Agent::Unavailable {
            reason: AGENT_NOT_STARTED_DETAIL,
        };
        self.last_health = None;
        note(AGENT_NOT_STARTED_NOTE);
    }

    fn serve(&mut self, rx: &Receiver<MainEvent>) -> Result<(), Exit> {
        // Ciò che l'agente o gli hook scrivono prima dell'hello dell'hub resta
        // in coda e si legge subito dopo: prima dell'hello all'hub non si
        // scrive nulla.
        let mut backlog: VecDeque<MainEvent> = VecDeque::new();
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
                Ok(MainEvent::Child(event)) => backlog.push_back(MainEvent::Child(event)),
                #[cfg(unix)]
                Ok(MainEvent::Hook(frame)) => backlog.push_back(MainEvent::Hook(frame)),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
        // L'hub è collegato. Se l'agente non è partito e il socket degli hook
        // è aperto (AD-057), il runtime è `degraded` da subito: lo si dice
        // ora, perché prima dell'hello dell'hub non si scrive nulla.
        self.report_health()?;
        while let Some(event) = backlog.pop_front() {
            match event {
                MainEvent::Child(event) => self.handle_child_event(event)?,
                #[cfg(unix)]
                MainEvent::Hook(frame) => self.handle_hook_signal(frame)?,
                MainEvent::Hub(_) => return Err(Exit::internal("hub message in the backlog")),
            }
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
                        CONTRACT_DETAIL,
                    )?;
                }
                Ok(MainEvent::Child(event)) => self.handle_child_event(event)?,
                #[cfg(unix)]
                Ok(MainEvent::Hook(frame)) => self.handle_hook_signal(frame)?,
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

/// Fallimento certo di un avvio (N4), con un dettaglio fisso e redatto.
fn start_failed(detail: &'static str) -> SessionStartOutcome {
    SessionStartOutcome::Failed {
        error: ProtocolError::new(ErrorCode::AdapterFailure, false).with_detail(detail),
    }
}

fn unix_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn unix_ms_after(duration: Duration) -> u64 {
    unix_ms_now() + duration.as_millis() as u64
}

fn note(message: &str) {
    let _ = writeln!(io::stderr(), "totum-adapter-acp: {message}");
}

/// Apre, se richiesto, il socket degli hook e avvia il thread che lo serve.
/// Avviene prima dell'hello dell'adapter: quando l'hub lo riceve, i segnali
/// delle sessioni del terminale sono già accettati. La guardia che viene
/// restituita rimuove il socket all'uscita.
#[cfg(unix)]
fn start_hook_listener(
    cfg: &Config,
    tx: &Sender<MainEvent>,
) -> Result<Option<hook_socket::SocketGuard>, Exit> {
    let Some(path) = &cfg.hook_socket else {
        return Ok(None);
    };
    let (guard, listener) = hook_socket::bind(path).map_err(Exit::usage)?;
    let tx = tx.clone();
    thread::Builder::new()
        .name("totum-acp-hooks".to_owned())
        .spawn(move || {
            hook_socket::serve(listener, |frame| tx.send(MainEvent::Hook(frame)).is_ok());
        })
        .map_err(|_| Exit::fatal("could not start the hook socket thread"))?;
    Ok(Some(guard))
}

/// Senza il socket degli hook (sistemi diversi da macOS e Linux)
/// l'argomento che lo chiede è un errore d'uso: non si osserva in silenzio.
#[cfg(not(unix))]
fn start_hook_listener(cfg: &Config, _tx: &Sender<MainEvent>) -> Result<(), Exit> {
    if cfg.hook_socket.is_some() {
        return Err(Exit::usage(
            "--hook-socket is not supported on this platform",
        ));
    }
    Ok(())
}

pub fn run() -> Result<(), Exit> {
    let cfg = Config::parse(std::env::args().skip(1))?;
    let root = ObserveRoot::new(&cfg.observe_root).map_err(Exit::usage)?;
    let (tx, rx): (Sender<MainEvent>, Receiver<MainEvent>) = mpsc::channel();
    // Prima dell'hello: vedi `start_hook_listener`. La guardia vive fino
    // alla fine di `run`, così il file del socket si rimuove all'uscita.
    #[cfg(unix)]
    let _hook_socket = start_hook_listener(&cfg, &tx)?;
    #[cfg(not(unix))]
    start_hook_listener(&cfg, &tx)?;
    spawn_hub_reader(tx.clone());
    let mut adapter = Adapter::new(cfg, root)?;
    adapter
        .peer
        .send(AdapterMessage::AdapterHello(adapter.hello.clone()))?;
    match adapter.start_agent(tx) {
        Ok(()) => {}
        // Con il socket degli hook l'osservazione del terminale non dipende
        // dall'agente (AD-057): l'adapter resta sulla superficie C, con il
        // runtime `degraded`. Senza, un agente che non parte è un errore
        // operativo.
        Err(_) if adapter.cfg.hook_socket.is_some() => adapter.agent_not_started(),
        Err(exit) => return Err(exit),
    }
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
    use std::path::PathBuf;

    fn adapter() -> Adapter {
        Adapter::new(
            Config {
                profile: crate::args::Profile::GEMINI,
                agent: "/usr/bin/gemini".into(),
                agent_args: Vec::new(),
                observe_root: "/tmp/work".into(),
                home: None,
                path: None,
                hook_socket: None,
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
            observed: None,
            attached: false,
            ever_attached: false,
            link,
            replaying: false,
            managed: None,
            state: SessionState::Unknown,
            revision: 0,
            prompt: None,
            stops: Vec::new(),
        }
    }

    /// Una sessione osservata dal terminale, con il PID dato.
    fn observed(pid: u32) -> SessionEntry {
        SessionEntry {
            observed: Some(Observed { pid }),
            ..session(Link::None)
        }
    }

    /// Vero se la sessione `key` rientra nell'elenco che la discovery
    /// dichiara.
    fn declared(adapter: &Adapter, key: &str) -> bool {
        let entry = &adapter.sessions[key];
        adapter.is_declared(entry, entry.listed)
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
        // Un `sessionStart` (N4) che il contratto rifiuta — per esempio col
        // prompt di soli spazi — ha diritto allo stesso rifiuto esplicito.
        let document = serde_json::to_vec(&json!({
            "surface": "adapter",
            "version": {"major": 1, "minor": 0},
            "id": "hub-2",
            "type": "sessionStart",
            "operationId": "totum.op.cmd-7",
            "projectId": "prj.0123456789abcdef",
            "cwd": "/tmp/work",
            "prompt": "   "
        }))
        .expect("json");
        assert_eq!(
            invalid_operation(&document).map(|id| id.to_string()),
            Some("totum.op.cmd-7".to_string())
        );
        // Senza identificativo, o in un messaggio dell'adapter, non c'è
        // nulla da rifiutare.
        assert!(invalid_operation(br#"{"type":"sessionStart"}"#).is_none());
        assert!(
            invalid_operation(br#"{"type":"sessionStartResult","operationId":"totum.op.cmd-7"}"#)
                .is_none()
        );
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
        // Prima della risposta dell'agente valgono le capacità dell'adapter,
        // salvo `startTask` che esige l'agente pronto (N4), e il runtime non
        // è disponibile.
        assert_eq!(names(&adapter), without_start());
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

        // Collegabile: tutte le capacità di sessione e le sei assenti fisse.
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

    /// Un adapter con il socket degli hook (AD-057).
    fn observing_adapter() -> Adapter {
        let mut adapter = adapter();
        adapter.cfg.hook_socket = Some(PathBuf::from("/t/hooks/gemini.sock"));
        adapter
    }

    #[test]
    fn without_the_agent_the_hook_socket_keeps_the_terminal_observed() {
        // Senza il socket degli hook nulla cambia: un agente che non parte o
        // che si perde lascia il runtime `unavailable`, con le capacità
        // dell'adapter.
        let mut plain = adapter();
        plain.agent_not_started();
        assert_eq!(plain.runtime_state(), RuntimeState::Unavailable);
        // Senza l'agente il runtime non sa avviare sessioni (N4).
        assert_eq!(
            names(&plain.runtime_capabilities().expect("capability")),
            without_start()
        );
        assert_eq!(
            plain.health_detail().as_deref(),
            Some(AGENT_NOT_STARTED_DETAIL)
        );
        assert!(plain.last_health.is_none(), "l'hub non può assumere nulla");
        plain.report_health().expect("salute");
        assert_eq!(
            plain.last_health.as_ref().map(|health| health.state),
            Some(HealthState::Unavailable)
        );

        // Con il socket degli hook la stessa perdita lascia il runtime
        // `degraded`, con il motivo nella salute e le sole capacità che non
        // dipendono dall'agente.
        let mut observing = observing_adapter();
        observing.agent_not_started();
        assert_eq!(observing.runtime_state(), RuntimeState::Degraded);
        assert_eq!(
            names(&observing.runtime_capabilities().expect("capability")),
            ["discoverSessions", "readStatus"]
        );
        assert_eq!(
            observing.health_detail().as_deref(),
            Some(AGENT_NOT_STARTED_DETAIL)
        );
        // La salute parte all'hub solo a questo punto: degradata, col motivo.
        observing.report_health().expect("salute");
        assert_eq!(
            observing.last_health,
            Some(Health {
                state: HealthState::Degraded,
                detail: Some(AGENT_NOT_STARTED_DETAIL.to_owned()),
            })
        );

        // Una sessione elencata dall'agente prima della perdita non si
        // dichiara più: le sessioni ACP non sono disponibili. Una osservata
        // dal terminale, anche se elencata, resta dichiarata.
        observing
            .sessions
            .insert("s-listed".into(), session(Link::Linked));
        observing.sessions.insert("s-seen".into(), observed(4242));
        assert!(!declared(&observing, "s-listed"));
        assert!(declared(&observing, "s-seen"));
        let declared_set = observing.declared_set(None);
        assert!(declared_set.contains("s-seen") && !declared_set.contains("s-listed"));
        // Senza il socket degli hook la sessione elencata si dichiara.
        let mut plain = adapter();
        plain
            .sessions
            .insert("s-listed".into(), session(Link::Linked));
        assert!(declared(&plain, "s-listed"));

        // L'handshake non completato entro la scadenza è la stessa perdita.
        let mut late = observing_adapter();
        late.agent = Agent::Initializing {
            deadline: Instant::now() - Duration::from_secs(1),
        };
        late.tick().expect("scadenza");
        assert_eq!(late.runtime_state(), RuntimeState::Degraded);
        assert_eq!(
            late.health_detail().as_deref(),
            Some("the agent did not answer initialize in time")
        );
        let mut late = adapter();
        late.agent = Agent::Initializing {
            deadline: Instant::now() - Duration::from_secs(1),
        };
        late.tick().expect("scadenza");
        assert_eq!(late.runtime_state(), RuntimeState::Unavailable);

        // Una versione di protocollo diversa: senza il socket degli hook
        // l'adapter esce in ordine; con il socket resta a osservare.
        let other_version = json!({"protocolVersion": 2, "agentCapabilities": {}});
        let mut plain = adapter();
        plain
            .handle_initialize_response(Some(&other_version), None)
            .expect("versione");
        assert!(plain.stop && plain.exit_notice.is_some());
        assert_eq!(plain.runtime_state(), RuntimeState::Unavailable);
        let mut observing = observing_adapter();
        observing
            .handle_initialize_response(Some(&other_version), None)
            .expect("versione");
        assert!(!observing.stop && observing.exit_notice.is_none());
        assert_eq!(observing.runtime_state(), RuntimeState::Degraded);
    }

    // --- Sessioni osservate dal terminale (AD-057) ---------------------------

    fn names(capabilities: &[CapabilityId]) -> Vec<&str> {
        capabilities
            .iter()
            .map(|capability| capability.as_str())
            .collect()
    }

    #[test]
    fn an_observed_session_declares_only_read_status() {
        let mut adapter = adapter();
        adapter.agent = ready(json!({"loadSession": true}));
        // Anche con un collegamento all'agente: il processo vive nel terminale.
        for link in [Link::None, Link::Unsupported, Link::Linked] {
            let session = SessionEntry {
                link,
                ..observed(4242)
            };
            let (declared, unavailable) =
                adapter.session_capabilities(&session).expect("capability");
            assert_eq!(names(&declared), ["readStatus"], "{link:?}");
            assert_eq!(session.mode(), SessionMode::Observed, "{link:?}");
            let reasons: Vec<(String, UnavailableCapabilityReason)> = unavailable
                .iter()
                .map(|entry| (entry.capability.as_str().to_owned(), entry.reason))
                .collect();
            for capability in OPERATION_CAPABILITIES {
                assert!(
                    reasons.contains(&(
                        capability.to_string(),
                        UnavailableCapabilityReason::SessionNotPrepared
                    )),
                    "{link:?}: {capability}"
                );
            }
            assert_eq!(
                reasons.len(),
                UNAVAILABLE_CAPABILITIES.len() + OPERATION_CAPABILITIES.len()
            );
            assert!(
                unavailable
                    .iter()
                    .all(|entry| !declared.contains(&entry.capability)),
                "{link:?}"
            );
        }
    }

    #[test]
    fn a_declared_session_is_listed_or_observed() {
        let mut adapter = adapter();
        adapter
            .sessions
            .insert("s-listed".into(), session(Link::None));
        assert!(declared(&adapter, "s-listed"));
        let gone = SessionEntry {
            listed: false,
            ..session(Link::None)
        };
        assert!(!adapter.is_declared(&gone, gone.listed));
        adapter.sessions.insert("s-seen".into(), observed(4242));
        assert!(declared(&adapter, "s-seen"));
        // Osservata e non elencata: dichiarata lo stesso.
        assert!(adapter.is_declared(
            &SessionEntry {
                listed: false,
                ..observed(4242)
            },
            false
        ));

        // L'elenco di una discovery: le sessioni dell'elenco più quelle
        // osservate, che non dipendono dall'agente.
        adapter.sessions.insert(
            "s-gone".into(),
            SessionEntry {
                listed: false,
                ..session(Link::None)
            },
        );
        let empty = BTreeSet::new();
        assert_eq!(
            adapter.declared_set(Some(&empty)),
            ["s-seen"]
                .map(String::from)
                .into_iter()
                .collect::<BTreeSet<_>>()
        );
        let all = adapter.declared_set(None);
        assert!(all.contains("s-listed") && all.contains("s-seen") && !all.contains("s-gone"));
    }

    #[test]
    fn prune_keeps_what_the_hub_still_tracks() {
        let mut adapter = adapter();
        let entry = |key: &str, attached: bool, link: Link, observed: Option<u32>| {
            (
                key.to_owned(),
                SessionEntry {
                    listed: false,
                    attached,
                    link,
                    observed: observed.map(|pid| Observed { pid }),
                    ..session(link)
                },
            )
        };
        for (key, value) in [
            entry("s-attached", true, Link::None, None),
            entry("s-free", false, Link::None, None),
            entry("s-linked", false, Link::Linked, None),
            entry("s-seen", false, Link::None, Some(4242)),
        ] {
            adapter.sessions.insert(key, value);
        }
        adapter.prune_undeclared();
        assert_eq!(
            adapter.sessions.keys().cloned().collect::<Vec<_>>(),
            ["s-attached", "s-linked", "s-seen"]
        );
        // Una richiesta aperta tiene la sua sessione, qualunque cosa ne dica
        // l'elenco: il dispatcher la chiude per identificativo.
        adapter.sessions.insert(
            "s-request".into(),
            entry("s-request", false, Link::None, None).1,
        );
        adapter.interactions.insert(
            "acp.r.1.1".into(),
            Interaction {
                request_id: "acp.r.1.1".into(),
                request_id_value: RequestId::new("acp.r.1.1").expect("id"),
                session_key: "s-request".into(),
                session_id: SessionId::new("acp:s-request").expect("id"),
                kind: InteractionKind::Approval,
                description: String::new(),
                digest: action::action_digest(&["acp", "x", "y"]),
                reported_risk: None,
                expires_at_unix_ms: 0,
                deadline: Some(Instant::now()),
                raised: false,
                server_id: None,
                options: Vec::new(),
                decided: false,
            },
        );
        adapter.prune_undeclared();
        assert!(adapter.sessions.contains_key("s-request"));
    }

    #[test]
    fn an_attach_for_a_session_that_is_not_represented_is_remembered() {
        let mut adapter = adapter();
        let id = SessionId::new("acp:s-late").expect("id");
        adapter
            .handle_attach(Attach { session_id: id })
            .expect("attach");
        assert!(adapter.late_attaches.contains("acp:s-late"));
        adapter
            .insert_session("s-late", "/tmp/work".into(), true, None)
            .expect("sessione");
        let session = &adapter.sessions["s-late"];
        assert!(session.attached, "l'hub la ritiene collegata");
        assert!(adapter.late_attaches.is_empty());
        // Una sessione che l'hub non ha collegato nasce scollegata.
        adapter
            .insert_session("s-new", "/tmp/work".into(), true, None)
            .expect("sessione");
        assert!(!adapter.sessions["s-new"].attached);
    }

    #[test]
    fn losing_the_agent_keeps_the_state_of_the_observed_sessions() {
        let mut adapter = adapter();
        let mut seen = observed(4242);
        seen.state = SessionState::Working;
        seen.revision = 2;
        adapter.sessions.insert("s-seen".into(), seen);
        adapter
            .sessions
            .insert("s-listed".into(), session(Link::None));
        adapter
            .agent_lost("the agent process has exited")
            .expect("perdita");
        assert_eq!(adapter.sessions["s-seen"].state, SessionState::Working);
        assert_eq!(adapter.sessions["s-seen"].revision, 2);
        assert_eq!(adapter.sessions["s-listed"].state, SessionState::Unknown);
        assert_eq!(adapter.sessions["s-listed"].revision, 1);
    }

    #[cfg(unix)]
    fn signal(
        event: &str,
        session_id: &str,
        pid: u32,
        cwd: &str,
        detail: Option<&str>,
    ) -> hook::SignalFrame {
        hook::SignalFrame::new(event, session_id, pid, cwd, detail).expect("cornice")
    }

    #[cfg(unix)]
    #[test]
    fn hook_signals_follow_the_table_and_skip_the_child_and_other_roots() {
        let mut adapter = adapter();
        adapter.agent_pid = Some(777);
        let cwd = "/tmp/work";
        // Il figlio dell'adapter e una sessione fuori radice non si
        // rappresentano, nemmeno con `SessionStart`.
        for (pid, cwd) in [(777, cwd), (4242, "/tmp/other"), (4242, "/tmp/work-evil")] {
            adapter
                .handle_hook_signal(signal(
                    hook::SESSION_START,
                    "g-1",
                    pid,
                    cwd,
                    Some("startup"),
                ))
                .expect("segnale");
        }
        assert!(adapter.sessions.is_empty());
        // `SessionStart`: dichiarata, stato non noto.
        adapter
            .handle_hook_signal(signal(
                hook::SESSION_START,
                "g-1",
                4242,
                cwd,
                Some("resume"),
            ))
            .expect("segnale");
        let entry = &adapter.sessions["g-1"];
        assert!(adapter.is_declared(entry, entry.listed) && !entry.listed);
        assert_eq!(entry.observed, Some(Observed { pid: 4242 }));
        assert_eq!(entry.state, SessionState::Unknown);
        assert_eq!(entry.cwd, cwd);
        // Un evento che questa revisione non usa, o un avviso diverso da
        // `ToolPermission`, non cambia nulla.
        adapter
            .handle_hook_signal(signal("PreCompress", "g-1", 4242, cwd, None))
            .expect("segnale");
        adapter
            .handle_hook_signal(signal(hook::NOTIFICATION, "g-1", 4242, cwd, None))
            .expect("segnale");
        assert_eq!(adapter.sessions["g-1"].state, SessionState::Unknown);
        // Il turno: lavora, chiede un'autorizzazione, torna a lavorare e
        // infine attende l'utente.
        for (event, detail, expected) in [
            (hook::BEFORE_AGENT, None, SessionState::Working),
            (hook::BEFORE_TOOL, None, SessionState::Working),
            (
                hook::NOTIFICATION,
                Some(hook::TOOL_PERMISSION),
                SessionState::Approval,
            ),
            (hook::AFTER_TOOL, None, SessionState::Working),
            (hook::BEFORE_MODEL, None, SessionState::Working),
            (hook::AFTER_AGENT, None, SessionState::Input),
        ] {
            adapter
                .handle_hook_signal(signal(event, "g-1", 4242, cwd, detail))
                .expect("segnale");
            assert_eq!(adapter.sessions["g-1"].state, expected, "{event}");
        }
        // L'ultimo segnale dice di che processo è la sessione.
        adapter
            .handle_hook_signal(signal(hook::BEFORE_AGENT, "g-1", 5_000, cwd, None))
            .expect("segnale");
        assert_eq!(
            adapter.sessions["g-1"].observed,
            Some(Observed { pid: 5_000 })
        );
        // `SessionEnd`: non più dichiarata.
        adapter
            .handle_hook_signal(signal(hook::SESSION_END, "g-1", 5_000, cwd, Some("exit")))
            .expect("segnale");
        let entry = &adapter.sessions["g-1"];
        assert!(!adapter.is_declared(entry, entry.listed));
        assert_eq!(entry.observed, None);
        assert_eq!(entry.state, SessionState::Unknown);
        // Mai collegata all'hub: alla discovery successiva sparisce.
        adapter.prune_undeclared();
        assert!(adapter.sessions.is_empty());
        // Una sessione elencata dall'agente, osservata dal terminale, resta
        // dichiarata dopo `SessionEnd` con stato non noto.
        adapter
            .sessions
            .insert("s-alpha".into(), session(Link::None));
        adapter
            .handle_hook_signal(signal(hook::BEFORE_AGENT, "s-alpha", 4242, cwd, None))
            .expect("segnale");
        assert!(declared(&adapter, "s-alpha"));
        assert_eq!(adapter.sessions["s-alpha"].state, SessionState::Working);
        adapter
            .handle_hook_signal(signal(
                hook::SESSION_END,
                "s-alpha",
                4242,
                cwd,
                Some("exit"),
            ))
            .expect("segnale");
        let entry = &adapter.sessions["s-alpha"];
        assert!(entry.listed && entry.observed.is_none());
        assert_eq!(entry.state, SessionState::Unknown);
    }

    #[cfg(unix)]
    #[test]
    fn an_ended_session_that_returns_stays_attached_to_the_hub() {
        let mut adapter = adapter();
        let cwd = "/tmp/work";
        // L'hub ha collegato la sessione e ne ha applicato tre eventi.
        adapter.sessions.insert("g-1".into(), observed(4242));
        let entry = adapter.sessions.get_mut("g-1").expect("sessione");
        entry.listed = false;
        entry.attached = true;
        entry.state = SessionState::Input;
        entry.revision = 3;
        adapter
            .handle_hook_signal(signal(hook::SESSION_END, "g-1", 4242, cwd, Some("clear")))
            .expect("segnale");
        let session = &adapter.sessions["g-1"];
        assert!(!adapter.is_declared(session, session.listed));
        adapter.prune_undeclared();
        assert!(
            adapter.sessions.contains_key("g-1"),
            "l'hub la ritiene collegata"
        );
        // `SessionStart` sulla stessa sessione (`clear`, `resume`): torna
        // dichiarata con stato non noto e un evento nuovo, anche se lo stato
        // era già `unknown`.
        adapter
            .handle_hook_signal(signal(
                hook::SESSION_START,
                "g-1",
                5_000,
                cwd,
                Some("clear"),
            ))
            .expect("segnale");
        let session = &adapter.sessions["g-1"];
        assert!(adapter.is_declared(session, session.listed) && session.attached);
        assert_eq!(session.state, SessionState::Unknown);
        assert_eq!(session.revision, 4);
        assert_eq!(session.observed, Some(Observed { pid: 5_000 }));
    }

    #[cfg(unix)]
    #[test]
    fn a_process_that_is_gone_ends_the_observation() {
        let mut adapter = adapter();
        // Un processo già terminato e raccolto, e uno vivo: questo. Le
        // sessioni sono osservate e non elencate dall'agente.
        let seen = |pid: u32| SessionEntry {
            listed: false,
            ..observed(pid)
        };
        let mut short = std::process::Command::new("true")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("processo breve");
        let dead = short.id();
        short.wait().expect("attesa");
        adapter.sessions.insert("g-dead".into(), seen(dead));
        adapter
            .sessions
            .insert("g-alive".into(), seen(std::process::id()));
        let before = Instant::now();
        // Fuori intervallo non si controlla.
        adapter.check_observed(before).expect("controllo");
        assert_eq!(
            adapter.sessions["g-dead"].observed,
            Some(Observed { pid: dead })
        );
        adapter
            .check_observed(before + LIVENESS_INTERVAL)
            .expect("controllo");
        assert_eq!(adapter.sessions["g-dead"].observed, None);
        assert!(!declared(&adapter, "g-dead"));
        assert_eq!(
            adapter.sessions["g-alive"].observed,
            Some(Observed {
                pid: std::process::id()
            })
        );
        assert!(declared(&adapter, "g-alive"));
        // Il controllo successivo non è dovuto prima di un intervallo.
        adapter.sessions.insert("g-dead-2".into(), seen(dead));
        adapter
            .check_observed(before + LIVENESS_INTERVAL + Duration::from_millis(500))
            .expect("controllo");
        assert!(adapter.sessions["g-dead-2"].observed.is_some());
    }

    // --- Avvio di una sessione (N4, AD-059) -----------------------------------

    /// Le capacità dell'adapter senza `startTask`, che il runtime dichiara
    /// soltanto con l'agente pronto.
    fn without_start() -> Vec<&'static str> {
        ADAPTER_CAPABILITIES
            .iter()
            .copied()
            .filter(|name| *name != START_TASK)
            .collect()
    }

    /// Una sessione nata da un avvio: già collegata all'agente, in modalità
    /// `managed` e col progetto dell'operazione.
    fn born(key: &str) -> SessionEntry {
        SessionEntry {
            totum_id: SessionId::new(format!("acp:{key}")).expect("id"),
            conversation_id: ConversationId::new(format!("acp.c.{key}")).expect("id"),
            execution_id: ExecutionId::new(format!("acp.e.1.{key}")).expect("id"),
            acp_id: key.to_owned(),
            link: Link::Linked,
            managed: Some(ProjectId::new("prj.0123456789abcdef").expect("id")),
            ..session(Link::Linked)
        }
    }

    fn start_in_course(phase: StartPhase, deadline: Instant) -> StartInProgress {
        StartInProgress {
            project_id: ProjectId::new("prj.0123456789abcdef").expect("id"),
            cwd: "/tmp/work/proj".into(),
            prompt: "spiega".into(),
            phase,
            deadline,
        }
    }

    fn operation(label: &str) -> OperationId {
        OperationId::new(format!("totum.op.cmd-{label}")).expect("id")
    }

    #[test]
    fn start_task_follows_the_readiness_of_the_agent() {
        let mut adapter = adapter();
        // L'hello dichiara `startTask` da sempre, perché precede l'handshake
        // con l'agente; il runtime soltanto con l'agente pronto.
        assert_eq!(
            names(&adapter.hello.declared_capabilities),
            ADAPTER_CAPABILITIES
        );
        assert!(!adapter.can_start());
        // `initialize` senza risposta: le capacità dell'adapter senza
        // `startTask`, e il motivo nella salute.
        adapter.agent = Agent::Initializing {
            deadline: Instant::now() + Duration::from_secs(1),
        };
        assert_eq!(
            names(&adapter.runtime_capabilities().expect("capability")),
            without_start()
        );
        assert!(!adapter.can_start());
        assert_eq!(
            adapter.health_detail().as_deref(),
            Some(INITIALIZING_DETAIL)
        );
        assert!(
            !INITIALIZING_DETAIL.contains("session/list"),
            "un dettaglio non si confonde con l'altro"
        );

        becomes_ready(
            &mut adapter,
            json!({"loadSession": true, "sessionCapabilities": {"list": {}}}),
            "1.0",
        );
        assert_eq!(
            names(&adapter.runtime_capabilities().expect("capability")),
            ADAPTER_CAPABILITIES
        );
        assert!(adapter.can_start());
        assert_eq!(adapter.health_detail(), None);

        // Con l'autenticazione richiesta l'agente non è pronto a creare
        // sessioni, e la salute lo dice.
        adapter.note_auth_required().expect("salute");
        assert!(!adapter.can_start());
        assert_eq!(
            names(&adapter.runtime_capabilities().expect("capability")),
            without_start()
        );
        assert_eq!(
            adapter.health_detail().as_deref(),
            Some(AUTH_REQUIRED_DETAIL)
        );

        // Perso l'agente, nemmeno.
        adapter.auth_required = false;
        adapter.agent = Agent::Unavailable {
            reason: "the agent process has exited",
        };
        assert!(!adapter.can_start());
        assert_eq!(
            names(&adapter.runtime_capabilities().expect("capability")),
            without_start()
        );
    }

    #[test]
    fn a_born_session_is_managed_and_lives_with_its_child() {
        let mut adapter = adapter();
        adapter.sessions.insert("n-1".into(), born("n-1"));
        let entry = &adapter.sessions["n-1"];
        assert_eq!(entry.mode(), SessionMode::Managed);
        assert!(entry.awaits_attach());
        // Il progetto è quello dell'operazione, senza etichetta, e non
        // quello che il percorso darebbe.
        let (project, label) = adapter.project_of(entry).expect("progetto");
        assert_eq!(project.as_str(), "prj.0123456789abcdef");
        assert!(label.is_none());
        let (other, other_label) = adapter.project_of(&session(Link::None)).expect("progetto");
        assert!(other.as_str().starts_with("acp.p.") && other_label.is_some());
        // Senza il figlio che l'ha creata non si dichiara, elencata o no.
        assert!(!adapter.is_declared(entry, true));
        adapter.sessions.insert("s".into(), session(Link::None));
        assert!(adapter.is_declared(&adapter.sessions["s"], true));
        // E non viene tolta: l'hub può ancora ritennerla collegata.
        adapter.prune_undeclared();
        assert!(adapter.sessions.contains_key("n-1"));

        // Il collegamento non la carica né la riprende, anche con un agente
        // che non sa collegare le sessioni: è già collegata.
        adapter.agent = ready(json!({}));
        adapter
            .handle_attach(Attach {
                session_id: SessionId::new("acp:n-1").expect("id"),
            })
            .expect("attach");
        let entry = &adapter.sessions["n-1"];
        assert!(entry.attached && entry.ever_attached && !entry.awaits_attach());
        assert_eq!(entry.link, Link::Linked);
        assert_eq!(entry.revision, 1);
        assert!(adapter.calls.is_empty());
        assert_eq!(entry.mode(), SessionMode::Managed);
    }

    #[test]
    fn a_held_request_waits_for_the_attach_without_running_its_deadline() {
        let mut adapter = adapter();
        adapter.sessions.insert("n-1".into(), born("n-1"));
        let permission = |session: &str| {
            json!({
                "sessionId": session,
                "toolCall": {"toolCallId": "t", "title": "T", "kind": "read", "status": "pending"},
                "options": [
                    {"optionId": "allow", "kind": "allow_once"},
                    {"optionId": "no", "kind": "reject_once"}
                ]
            })
        };
        let request = AgentRequestId::String("req-1".into());
        adapter
            .handle_agent_request(
                request.clone(),
                acp::SESSION_REQUEST_PERMISSION,
                permission("n-1"),
            )
            .expect("permesso");
        let held = adapter
            .interactions
            .values()
            .next()
            .expect("richiesta trattenuta")
            .clone();
        assert!(!held.raised && held.deadline.is_none() && held.expires_at_unix_ms == 0);
        assert_eq!(adapter.sessions["n-1"].state, SessionState::Approval);
        // Il tempo passa: la richiesta non scade e resta trattenuta.
        adapter.tick().expect("scadenze");
        assert!(adapter.interactions.contains_key(&held.request_id));

        // Al collegamento nasce con la scadenza intera.
        adapter
            .handle_attach(Attach {
                session_id: SessionId::new("acp:n-1").expect("id"),
            })
            .expect("attach");
        let raised = &adapter.interactions[&held.request_id];
        assert!(raised.raised);
        assert!(raised.deadline.is_some());
        assert!(raised.expires_at_unix_ms > unix_ms_now());

        // Per una sessione qualunque la scadenza corre da subito, anche se
        // l'hub non l'ha collegata: un agente non aspetta per sempre.
        adapter.sessions.insert("s".into(), session(Link::Linked));
        adapter
            .handle_agent_request(
                AgentRequestId::String("req-2".into()),
                acp::SESSION_REQUEST_PERMISSION,
                permission("s"),
            )
            .expect("permesso");
        let plain = adapter
            .interactions
            .values()
            .find(|interaction| interaction.session_key == "s")
            .expect("richiesta");
        assert!(plain.deadline.is_some() && !plain.raised);
    }

    #[test]
    fn an_overdue_start_is_outcome_unknown_and_a_late_answer_creates_nothing() {
        let mut adapter = adapter();
        let overdue = Instant::now() - Duration::from_secs(1);
        let creating = operation("1");
        adapter.starts.insert(
            creating.clone(),
            start_in_course(StartPhase::Creating, overdue),
        );
        let prompting = operation("2");
        adapter.starts.insert(
            prompting.clone(),
            start_in_course(StartPhase::Prompting { key: "n-1".into() }, overdue),
        );
        let fresh = operation("3");
        adapter.starts.insert(
            fresh.clone(),
            start_in_course(StartPhase::Creating, overdue + Duration::from_secs(2)),
        );
        adapter.sessions.insert("n-1".into(), born("n-1"));
        adapter.tick().expect("scadenze");
        assert_eq!(
            adapter.starts.keys().cloned().collect::<Vec<_>>(),
            vec![fresh.clone()]
        );
        assert_eq!(adapter.sessions["n-1"].state, SessionState::Unknown);

        // La risposta tardiva di `session/new` non crea alcuna sessione.
        adapter
            .handle_new_session_response(&creating, Some(&json!({"sessionId": "n-late"})), None)
            .expect("risposta tardiva");
        assert!(!adapter.sessions.contains_key("n-late"));
        assert!(adapter.starts.contains_key(&fresh));
    }

    #[test]
    fn a_session_new_answer_names_a_representable_session_or_fails() {
        let mut adapter = adapter();
        adapter
            .sessions
            .insert("s-alpha".into(), session(Link::None));
        assert!(adapter.representable("n-1"));
        assert!(adapter.representable(&"x".repeat(MAX_AGENT_SESSION_ID_BYTES)));
        for id in [
            String::new(),
            "x".repeat(MAX_AGENT_SESSION_ID_BYTES + 1),
            "s-alpha".to_owned(),
        ] {
            assert!(!adapter.representable(&id), "{id:?}");
        }
        // Due sessioni dell'agente non condividono l'identificativo di Totum,
        // nemmeno quando la prima è rappresentata con un'altra chiave.
        adapter.sessions.insert(
            "other".into(),
            SessionEntry {
                totum_id: SessionId::new("acp:n-2").expect("id"),
                ..session(Link::None)
            },
        );
        assert!(!adapter.representable("n-2"));
    }

    #[test]
    fn a_session_start_is_refused_before_creating_anything() {
        let mut adapter = adapter();
        let message = |cwd: &str, prompt: &str, expires_at_unix_ms: Option<u64>| SessionStart {
            operation_id: operation("9"),
            project_id: ProjectId::new("prj.0123456789abcdef").expect("id"),
            cwd: cwd.to_owned(),
            prompt: prompt.to_owned(),
            expires_at_unix_ms,
        };
        let refused = |adapter: &mut Adapter, start: SessionStart, code: ErrorCode| {
            adapter.handle_session_start(start).expect("avvio");
            assert!(
                adapter.starts.is_empty() && adapter.calls.is_empty(),
                "nulla è stato creato: {code:?}"
            );
        };
        // Senza un agente pronto l'avvio non parte, già scaduto o no.
        refused(
            &mut adapter,
            message("/tmp/work/proj", "ciao", None),
            ErrorCode::TargetUnavailable,
        );
        refused(
            &mut adapter,
            message("/tmp/work/proj", "ciao", Some(1)),
            ErrorCode::TargetUnavailable,
        );
        becomes_ready(&mut adapter, json!({"loadSession": true}), "1.0");
        // Con l'agente pronto restano fuori la scadenza, `cwd` fuori dalla
        // radice e il prompt di soli spazi.
        refused(
            &mut adapter,
            message("/tmp/work/proj", "ciao", Some(1)),
            ErrorCode::RequestExpired,
        );
        refused(
            &mut adapter,
            message("/tmp/work-evil/proj", "ciao", None),
            ErrorCode::InvalidPayload,
        );
        refused(
            &mut adapter,
            message("/tmp", "ciao", None),
            ErrorCode::InvalidPayload,
        );
        refused(
            &mut adapter,
            message("/tmp/work/proj", " \n\t ", None),
            ErrorCode::InvalidPayload,
        );
        assert!(adapter.sessions.is_empty());
    }

    #[test]
    fn losing_the_agent_closes_the_starts_as_uncertain() {
        let mut adapter = adapter();
        adapter.sessions.insert("n-1".into(), born("n-1"));
        let live = Instant::now() + Duration::from_secs(5);
        adapter
            .starts
            .insert(operation("1"), start_in_course(StartPhase::Creating, live));
        adapter.starts.insert(
            operation("2"),
            start_in_course(StartPhase::Prompting { key: "n-1".into() }, live),
        );
        adapter
            .agent_lost("the agent process has exited")
            .expect("perdita");
        assert!(adapter.starts.is_empty());
        // La sessione nata passa a `unknown` e resta in modalità `managed`.
        assert_eq!(adapter.sessions["n-1"].state, SessionState::Unknown);
        assert_eq!(adapter.sessions["n-1"].mode(), SessionMode::Managed);
        assert_eq!(adapter.sessions["n-1"].revision, 1);
        assert!(!adapter.is_declared(&adapter.sessions["n-1"], true));
    }
}
