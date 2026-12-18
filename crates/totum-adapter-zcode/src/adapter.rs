use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use totum_contract::MAX_MESSAGE_BYTES;
use totum_contract::envelope::{ApiSurface, Envelope};
use totum_contract::error::{ErrorCode, ProtocolError};
use totum_contract::frame::{FrameError, HEADER_BYTES, write_frame};
use totum_contract::ids::{
    AdapterInstanceId, CapabilityId, ConversationId, DiscoveryId, ExecutionId, MessageId,
    OperationId, ProductId, ProjectId, RequestId, RuntimeInstanceId, SessionId, TechnicalSurfaceId,
};
use totum_contract::message::{AdapterMessage, Body, Message};
use totum_contract::surface_b::{ActionDigest, RequestKind, RiskClass, StructuredAction};
use totum_contract::surface_c::{
    AdapterHello, Attach, ConversationRef, Detach, Discover, DiscoveryHint, DiscoveryResult,
    ExecutionRef, Operation, OperationAccepted, OperationBody, OperationOutcome, OperationRejected,
    OperationResult, Pong, ProjectDescriptor, RequestRaised, RequestResolution, RequestResolved,
    RuntimeInstance, RuntimeState, SessionDescriptor, SessionEvent, SessionEventKind, SessionMode,
    SessionState, Shutdown, UnavailableCapability, UnavailableCapabilityReason,
    UnknownOutcomeReason,
};
use totum_contract::version::{ADAPTER_SUPPORTED_RANGE, ADAPTER_SURFACE_VERSION};

use crate::args::Config;
use crate::line::read_bounded_line;
use crate::root::ObserveRoot;
use crate::{action, ids};

const PRODUCT: &str = "zcode";
const SURFACE: &str = "app-server";
const RUNTIME_ID: &str = "zcode.app-server";
const RUNTIME_VERSION: &str = "0.18.4";
const ADAPTER_CAPABILITIES: &[&str] = &[
    "discoverSessions",
    "readStatus",
    "receiveApproval",
    "decideApproval",
    "receiveInput",
    "reply",
    "stop",
];
const SESSION_CAPABILITIES: &[&str] = &[
    "readStatus",
    "receiveApproval",
    "decideApproval",
    "receiveInput",
    "reply",
    "stop",
];
const UNAVAILABLE_CAPABILITIES: &[&str] = &[
    "readTimeline",
    "readFiles",
    "readDiff",
    "startTask",
    "pause",
    "resume",
    "retry",
];
const POLL_INTERVAL: Duration = Duration::from_secs(2);
const OPERATION_ACK_TIMEOUT: Duration = Duration::from_millis(1_500);
const CHILD_LINE_LIMIT: usize = 8 * 1024 * 1024;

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
        let id = MessageId::new(format!("zc-{}-{}", std::process::id(), self.next))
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
    Closed,
    Broken(String),
}

enum ChildEvent {
    Line(Value),
    Closed,
}

#[derive(Clone, Debug)]
struct SessionEntry {
    zcode_id: String,
    totum_id: SessionId,
    conversation_id: ConversationId,
    execution_id: ExecutionId,
    workspace_path: String,
    listed: bool,
    attached: bool,
    resumed: bool,
    resume_in_flight: bool,
    subscribe_in_flight: bool,
    ready: bool,
    min_seq: u64,
    status: String,
    state: SessionState,
    revision: u64,
    input_counter: u64,
}

impl SessionEntry {
    fn mode(&self) -> SessionMode {
        if self.ready {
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
    Synthetic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingDecision {
    Allow,
    Deny,
    Reply,
    Send,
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
    deadline: Instant,
    raised: bool,
    server_id: Option<Value>,
    allow_response: Option<Value>,
    deny_response: Option<Value>,
    pending_decision: Option<PendingDecision>,
    outcome_unknown_sent: bool,
    ack_deadline: Option<Instant>,
    operation_id: Option<OperationId>,
}

#[derive(Clone, Debug)]
enum CallKind {
    Discover(DiscoveryId),
    Poll,
    Resume(String),
    Subscribe(String),
    Stop(OperationId),
    Send { request_id: String },
}

struct Adapter {
    cfg: Config,
    root: ObserveRoot,
    peer: Peer,
    child: Option<ChildHandle>,
    sessions: BTreeMap<String, SessionEntry>,
    interactions: BTreeMap<String, Interaction>,
    calls: BTreeMap<u64, CallKind>,
    next_child_id: u64,
    next_poll: Instant,
    last_hint: Instant,
    stop: bool,
}

struct ChildHandle {
    child: Child,
    stdin: ChildStdin,
}

impl Adapter {
    fn send_child_request(&mut self, method: &str, params: Value) -> Result<u64, Exit> {
        self.next_child_id += 1;
        let id = self.next_child_id;
        let document = json!({"id": id, "method": method, "params": params});
        self.write_child(&document)?;
        Ok(id)
    }

    fn write_child(&mut self, value: &Value) -> Result<(), Exit> {
        let Some(child) = self.child.as_mut() else {
            return Err(Exit::fatal("zcode child is not running"));
        };
        let line = serde_json::to_vec(value).map_err(|_| Exit::internal("child json"))?;
        child
            .stdin
            .write_all(&line)
            .and_then(|_| child.stdin.write_all(b"\n"))
            .and_then(|_| child.stdin.flush())
            .map_err(|_| Exit::fatal("writing to zcode child failed"))
    }

    fn respond_child(&mut self, id: &Value, result: Value) -> Result<(), Exit> {
        self.write_child(&json!({"id": id, "result": result}))
    }

    fn respond_child_error(&mut self, id: &Value, code: i64, message: &str) -> Result<(), Exit> {
        self.write_child(&json!({
            "id": id,
            "error": {"code": code, "message": message}
        }))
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

    fn set_state(
        &mut self,
        key: &str,
        new_state: SessionState,
        allow_synthetic: bool,
    ) -> Result<(), Exit> {
        let Some(session) = self.sessions.get_mut(key) else {
            return Ok(());
        };
        if session.state == new_state {
            if allow_synthetic {
                self.maybe_create_synthetic(key)?;
            }
            return Ok(());
        }
        session.state = new_state;
        session.revision += 1;
        let snapshot = session.clone();
        if matches!(
            snapshot.state,
            SessionState::Working | SessionState::Approval
        ) {
            self.cancel_synthetic(key)?;
        }
        self.send_event(&snapshot, new_state)?;
        if allow_synthetic && matches!(new_state, SessionState::Input | SessionState::Completed) {
            self.maybe_create_synthetic(key)?;
        }
        Ok(())
    }

    fn status_state(&self, status: &str, key: &str) -> SessionState {
        let pending_approval = self
            .interactions
            .values()
            .any(|i| i.session_key == key && i.kind == InteractionKind::Approval);
        match status {
            "running" => SessionState::Working,
            "waiting" => {
                if pending_approval {
                    SessionState::Approval
                } else {
                    SessionState::Input
                }
            }
            "idle" => {
                if pending_approval {
                    SessionState::Approval
                } else {
                    SessionState::Input
                }
            }
            "completed" => SessionState::Completed,
            "paused" => SessionState::Paused,
            "error" => SessionState::Error,
            _ => SessionState::Unknown,
        }
    }

    fn apply_status(&mut self, key: &str, status: &str) -> Result<(), Exit> {
        let Some(session) = self.sessions.get_mut(key) else {
            return Ok(());
        };
        if session.status == status {
            return Ok(());
        }
        session.status = status.to_string();
        let new_state = self.status_state(status, key);
        self.set_state(key, new_state, true)
    }

    fn maybe_create_synthetic(&mut self, key: &str) -> Result<(), Exit> {
        let Some(session) = self.sessions.get(key).cloned() else {
            return Ok(());
        };
        if !session.attached || !session.ready || !matches!(session.state, SessionState::Input) {
            return Ok(());
        }
        if self.interactions.values().any(|i| i.session_key == key) {
            return Ok(());
        }
        let Some(entry) = self.sessions.get_mut(key) else {
            return Ok(());
        };
        entry.input_counter += 1;
        let raw_id = format!("input:{}:{}", entry.zcode_id, entry.input_counter);
        let request_id = ids::request_id(&raw_id);
        let value = RequestId::new(request_id.clone()).map_err(|_| Exit::internal("request id"))?;
        let deadline = Instant::now() + self.cfg.decision_timeout;
        let interaction = Interaction {
            request_id: request_id.clone(),
            request_id_value: value,
            session_key: key.to_string(),
            session_id: entry.totum_id.clone(),
            kind: InteractionKind::Synthetic,
            description: ids::short_description("Scrivi un messaggio a questa sessione", 256),
            digest: action::action_digest(&["zcode", "input", &entry.zcode_id]),
            reported_risk: None,
            expires_at_unix_ms: unix_ms_after(self.cfg.decision_timeout),
            deadline,
            raised: false,
            server_id: None,
            allow_response: None,
            deny_response: None,
            pending_decision: None,
            outcome_unknown_sent: false,
            ack_deadline: None,
            operation_id: None,
        };
        self.interactions.insert(request_id.clone(), interaction);
        self.raise_interaction(&request_id)?;
        Ok(())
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
                InteractionKind::Input | InteractionKind::Synthetic => RequestKind::Input,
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

    fn cancel_synthetic(&mut self, key: &str) -> Result<(), Exit> {
        let ids: Vec<String> = self
            .interactions
            .values()
            .filter(|i| {
                i.session_key == key
                    && i.kind == InteractionKind::Synthetic
                    && i.pending_decision.is_none()
            })
            .map(|i| i.request_id.clone())
            .collect();
        for request_id in ids {
            self.finish_interaction(&request_id, Some(RequestResolution::OutcomeUnknown))?;
        }
        Ok(())
    }

    fn finish_interaction(
        &mut self,
        request_id: &str,
        resolution: Option<RequestResolution>,
    ) -> Result<(), Exit> {
        let Some(interaction) = self.interactions.remove(request_id) else {
            return Ok(());
        };
        if interaction.raised
            && let Some(resolution) = resolution
        {
            self.peer
                .send(AdapterMessage::RequestResolved(RequestResolved {
                    session_id: interaction.session_id.clone(),
                    request_id: interaction.request_id_value.clone(),
                    resolution,
                }))?;
        }
        Ok(())
    }

    fn lookup_totum(&self, session_id: &SessionId) -> Option<String> {
        self.sessions
            .iter()
            .find(|(_, session)| &session.totum_id == session_id)
            .map(|(key, _)| key.clone())
    }

    fn handle_discover(&mut self, request: Discover) -> Result<(), Exit> {
        if self.child.is_none() {
            return self.send_empty_discovery(request.discovery_id);
        }
        match self.send_child_request("session/list", json!({})) {
            Ok(call) => {
                self.calls
                    .insert(call, CallKind::Discover(request.discovery_id));
                Ok(())
            }
            Err(_) => {
                self.handle_child_lost()?;
                self.send_empty_discovery(request.discovery_id)
            }
        }
    }

    fn send_empty_discovery(&mut self, discovery_id: DiscoveryId) -> Result<(), Exit> {
        let runtime = RuntimeInstance {
            runtime_id: RuntimeInstanceId::new(RUNTIME_ID)
                .map_err(|_| Exit::internal("runtime id"))?,
            product_id: ProductId::new(PRODUCT).map_err(|_| Exit::internal("product id"))?,
            technical_surface_id: TechnicalSurfaceId::new(SURFACE)
                .map_err(|_| Exit::internal("surface id"))?,
            runtime_version: RUNTIME_VERSION.to_string(),
            state: if self.child.is_some() {
                RuntimeState::Available
            } else {
                RuntimeState::Unavailable
            },
            declared_capabilities: capability_list(ADAPTER_CAPABILITIES)?,
        };
        self.peer
            .send(AdapterMessage::DiscoveryResult(DiscoveryResult {
                discovery_id,
                runtimes: vec![runtime],
                projects: Vec::new(),
                sessions: Vec::new(),
            }))
    }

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
        let snapshot = session.clone();
        self.send_event(&snapshot, snapshot.state)?;
        let pending: Vec<String> = self
            .interactions
            .values()
            .filter(|i| i.session_key == key && !i.raised)
            .map(|i| i.request_id.clone())
            .collect();
        for request_id in pending {
            self.raise_interaction(&request_id)?;
        }
        if !self.interactions.values().any(|i| i.session_key == key) {
            self.maybe_create_synthetic(&key)?;
        }
        Ok(())
    }

    fn handle_detach(&mut self, detach: Detach) -> Result<(), Exit> {
        if let Some(key) = self.lookup_totum(&detach.session_id)
            && let Some(session) = self.sessions.get_mut(&key)
        {
            session.attached = false;
        }
        Ok(())
    }

    fn handle_operation(&mut self, operation: Operation) -> Result<(), Exit> {
        let Some(key) = self.lookup_totum(&operation.session_id) else {
            return self.reject_operation(
                operation.operation_id,
                ErrorCode::TargetUnavailable,
                "session is not represented",
            );
        };
        let Some(session) = self.sessions.get(&key).cloned() else {
            return self.reject_operation(
                operation.operation_id,
                ErrorCode::TargetUnavailable,
                "session is not represented",
            );
        };
        match operation.operation {
            OperationBody::Stop => self.handle_stop(operation.operation_id, key, session),
            OperationBody::Approve {
                request_id,
                request_revision: _,
            } => self.handle_decision(operation.operation_id, &key, request_id.as_str(), true),
            OperationBody::Reject {
                request_id,
                request_revision: _,
                reason,
            } => self.handle_decision_with_reason(
                operation.operation_id,
                &key,
                request_id.as_str(),
                false,
                reason.as_deref(),
            ),
            OperationBody::Reply { request_id, text } => {
                self.handle_reply(operation.operation_id, &key, request_id.as_str(), &text)
            }
        }
    }

    fn handle_stop(
        &mut self,
        operation_id: OperationId,
        key: String,
        session: SessionEntry,
    ) -> Result<(), Exit> {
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
        match self.send_child_request("session/stop", json!({"sessionId": session.zcode_id})) {
            Ok(call) => {
                self.calls.insert(call, CallKind::Stop(operation_id));
                let _ = key;
                Ok(())
            }
            Err(_) => {
                self.handle_child_lost()?;
                self.send_result(
                    operation_id,
                    OperationOutcome::OutcomeUnknown {
                        reason: UnknownOutcomeReason::ConnectionLost,
                    },
                )
            }
        }
    }

    fn handle_decision(
        &mut self,
        operation_id: OperationId,
        key: &str,
        request_id: &str,
        approve: bool,
    ) -> Result<(), Exit> {
        self.handle_decision_with_reason(operation_id, key, request_id, approve, None)
    }

    fn handle_decision_with_reason(
        &mut self,
        operation_id: OperationId,
        key: &str,
        request_id: &str,
        approve: bool,
        _reason: Option<&str>,
    ) -> Result<(), Exit> {
        let Some(interaction) = self.interactions.get(request_id).cloned() else {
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
                "request does not belong to this session",
            );
        }
        if interaction.pending_decision.is_some() {
            return self.reject_operation(
                operation_id,
                ErrorCode::AlreadyResolved,
                "a decision was already delivered",
            );
        }
        if interaction.server_id.is_none() {
            return self.reject_operation(
                operation_id,
                ErrorCode::TargetUnavailable,
                "runtime request has no server id",
            );
        }
        self.peer
            .send(AdapterMessage::OperationAccepted(OperationAccepted {
                operation_id: operation_id.clone(),
            }))?;
        let response = if approve {
            interaction
                .allow_response
                .clone()
                .unwrap_or_else(|| json!({"decision": "allow", "reason": "Approved once"}))
        } else {
            interaction
                .deny_response
                .clone()
                .unwrap_or_else(|| json!({"decision": "deny", "reason": "Denied"}))
        };
        let server_id = interaction.server_id.clone().unwrap_or(Value::Null);
        if self.respond_child(&server_id, response).is_err() {
            self.handle_child_lost()?;
            return self.send_result(
                operation_id,
                OperationOutcome::OutcomeUnknown {
                    reason: UnknownOutcomeReason::ConnectionLost,
                },
            );
        }
        if let Some(entry) = self.interactions.get_mut(request_id) {
            entry.pending_decision = Some(if approve {
                PendingDecision::Allow
            } else {
                PendingDecision::Deny
            });
            entry.outcome_unknown_sent = true;
        }
        self.send_result(
            operation_id,
            OperationOutcome::OutcomeUnknown {
                reason: UnknownOutcomeReason::RuntimeUnobservable,
            },
        )
    }

    fn handle_reply(
        &mut self,
        operation_id: OperationId,
        key: &str,
        request_id: &str,
        text: &str,
    ) -> Result<(), Exit> {
        let Some(interaction) = self.interactions.get(request_id).cloned() else {
            return self.reject_operation(
                operation_id,
                ErrorCode::AlreadyResolved,
                "request is no longer pending",
            );
        };
        if interaction.session_key != key || interaction.kind == InteractionKind::Approval {
            return self.reject_operation(
                operation_id,
                ErrorCode::TargetUnavailable,
                "request is not an input request for this session",
            );
        }
        if interaction.pending_decision.is_some() {
            return self.reject_operation(
                operation_id,
                ErrorCode::AlreadyResolved,
                "a reply was already delivered",
            );
        }
        let Some(session) = self.sessions.get(key).cloned() else {
            return self.reject_operation(
                operation_id,
                ErrorCode::TargetUnavailable,
                "session is not represented",
            );
        };
        self.peer
            .send(AdapterMessage::OperationAccepted(OperationAccepted {
                operation_id: operation_id.clone(),
            }))?;
        match interaction.kind {
            InteractionKind::Input => {
                let Some(server_id) = interaction.server_id.clone() else {
                    return self.send_result(
                        operation_id,
                        OperationOutcome::Failed {
                            error: ProtocolError::new(ErrorCode::AdapterFailure, false)
                                .with_detail("runtime request has no server id"),
                        },
                    );
                };
                let answer = json!({
                    "action": "accept",
                    "content": {"answer": text}
                });
                if self.respond_child(&server_id, answer).is_err() {
                    self.handle_child_lost()?;
                    return self.send_result(
                        operation_id,
                        OperationOutcome::OutcomeUnknown {
                            reason: UnknownOutcomeReason::ConnectionLost,
                        },
                    );
                }
                if let Some(entry) = self.interactions.get_mut(request_id) {
                    entry.pending_decision = Some(PendingDecision::Reply);
                    entry.outcome_unknown_sent = true;
                }
                self.send_result(
                    operation_id,
                    OperationOutcome::OutcomeUnknown {
                        reason: UnknownOutcomeReason::RuntimeUnobservable,
                    },
                )
            }
            InteractionKind::Synthetic => {
                if self.child.is_none() {
                    return self.send_result(
                        operation_id,
                        OperationOutcome::OutcomeUnknown {
                            reason: UnknownOutcomeReason::ConnectionLost,
                        },
                    );
                }
                let call = match self.send_child_request(
                    "session/send",
                    json!({"sessionId": session.zcode_id, "content": text}),
                ) {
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
                self.calls.insert(
                    call,
                    CallKind::Send {
                        request_id: request_id.to_string(),
                    },
                );
                if let Some(entry) = self.interactions.get_mut(request_id) {
                    entry.pending_decision = Some(PendingDecision::Send);
                    entry.ack_deadline = Some(Instant::now() + OPERATION_ACK_TIMEOUT);
                    entry.operation_id = Some(operation_id);
                }
                Ok(())
            }
            InteractionKind::Approval => self.reject_operation(
                operation_id,
                ErrorCode::TargetUnavailable,
                "request is an approval, not an input",
            ),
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

    fn handle_hub_message(&mut self, message: AdapterMessage) -> Result<(), Exit> {
        match message {
            AdapterMessage::Discover(request) => self.handle_discover(request),
            AdapterMessage::Attach(attach) => self.handle_attach(attach),
            AdapterMessage::Detach(detach) => self.handle_detach(detach),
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

    fn handle_child_line(&mut self, value: Value) -> Result<(), Exit> {
        let Some(object) = value.as_object() else {
            return Ok(());
        };
        let method = object.get("method").and_then(Value::as_str);
        let id = object.get("id").cloned();
        if let Some(method) = method {
            if let Some(id) = id {
                return self.handle_server_request(
                    method,
                    id,
                    object.get("params").unwrap_or(&Value::Null),
                );
            }
            return self.handle_notification(method, object.get("params").unwrap_or(&Value::Null));
        }
        if let Some(id) = id {
            let id_number = id.as_u64();
            return self.handle_child_response(id_number, object);
        }
        Ok(())
    }

    fn handle_child_response(
        &mut self,
        id_number: Option<u64>,
        object: &serde_json::Map<String, Value>,
    ) -> Result<(), Exit> {
        let Some(call_id) = id_number else {
            return Ok(());
        };
        let Some(kind) = self.calls.remove(&call_id) else {
            return Ok(());
        };
        let result = object.get("result");
        let error = object.get("error");
        match kind {
            CallKind::Discover(discovery_id) => {
                if let Some(result) = result {
                    self.complete_discovery(discovery_id, result)?;
                } else {
                    let _ = error;
                    self.send_empty_discovery(discovery_id)?;
                }
            }
            CallKind::Poll => {
                if let Some(result) = result {
                    self.handle_poll(result)?;
                }
            }
            CallKind::Resume(key) => {
                if let Some(session) = self.sessions.get_mut(&key) {
                    session.resume_in_flight = false;
                }
                if result.is_some() {
                    if let Some(session) = self.sessions.get_mut(&key) {
                        session.resumed = true;
                    }
                    self.subscribe_session(&key)?;
                }
            }
            CallKind::Subscribe(key) => {
                if let Some(session) = self.sessions.get_mut(&key) {
                    session.subscribe_in_flight = false;
                }
                if let Some(result) = result {
                    let event_seq = result.get("eventSeq").and_then(Value::as_u64).unwrap_or(0);
                    if let Some(session) = self.sessions.get_mut(&key) {
                        session.min_seq = session.min_seq.max(event_seq);
                    }
                    self.mark_ready(&key)?;
                }
            }
            CallKind::Stop(operation_id) => {
                let outcome = if result.is_some() {
                    OperationOutcome::Succeeded { summary: None }
                } else {
                    OperationOutcome::Failed {
                        error: ProtocolError::new(ErrorCode::AdapterFailure, false)
                            .with_detail("zcode rejected stop"),
                    }
                };
                self.send_result(operation_id, outcome)?;
            }
            CallKind::Send { request_id } => {
                self.complete_send(&request_id, result.is_some())?;
            }
        }
        Ok(())
    }

    fn complete_send(&mut self, request_id: &str, accepted: bool) -> Result<(), Exit> {
        let Some(interaction) = self.interactions.get_mut(request_id) else {
            return Ok(());
        };
        interaction.ack_deadline = None;
        let operation_id = interaction.operation_id.take();
        let outcome_unknown = interaction.outcome_unknown_sent;
        let session_id = interaction.session_id.clone();
        let request_id_value = interaction.request_id_value.clone();
        let session_key = interaction.session_key.clone();
        if accepted {
            self.interactions.remove(request_id);
            if outcome_unknown {
                self.peer
                    .send(AdapterMessage::RequestResolved(RequestResolved {
                        session_id,
                        request_id: request_id_value,
                        resolution: RequestResolution::Applied,
                    }))?;
            } else if let Some(operation_id) = operation_id {
                self.send_result(operation_id, OperationOutcome::Succeeded { summary: None })?;
            }
            self.set_state(&session_key, SessionState::Working, false)?;
        } else {
            if let Some(entry) = self.interactions.get_mut(request_id) {
                entry.pending_decision = None;
                entry.outcome_unknown_sent = false;
            }
            if outcome_unknown {
                self.interactions.remove(request_id);
                self.peer
                    .send(AdapterMessage::RequestResolved(RequestResolved {
                        session_id,
                        request_id: request_id_value,
                        resolution: RequestResolution::OutcomeUnknown,
                    }))?;
            } else if let Some(operation_id) = operation_id {
                self.send_result(
                    operation_id,
                    OperationOutcome::Failed {
                        error: ProtocolError::new(ErrorCode::AdapterFailure, false)
                            .with_detail("zcode rejected the prompt"),
                    },
                )?;
            }
        }
        Ok(())
    }

    fn complete_discovery(
        &mut self,
        discovery_id: DiscoveryId,
        result: &Value,
    ) -> Result<(), Exit> {
        let runtime = RuntimeInstance {
            runtime_id: RuntimeInstanceId::new(RUNTIME_ID)
                .map_err(|_| Exit::internal("runtime id"))?,
            product_id: ProductId::new(PRODUCT).map_err(|_| Exit::internal("product id"))?,
            technical_surface_id: TechnicalSurfaceId::new(SURFACE)
                .map_err(|_| Exit::internal("surface id"))?,
            runtime_version: RUNTIME_VERSION.to_string(),
            state: RuntimeState::Available,
            declared_capabilities: capability_list(ADAPTER_CAPABILITIES)?,
        };
        let sessions_value = result
            .get("sessions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut seen = BTreeSet::new();
        let mut projects: BTreeMap<String, ProjectDescriptor> = BTreeMap::new();
        let mut descriptors = Vec::new();
        let mut resume_keys = Vec::new();

        for item in sessions_value {
            let Some((zcode_id, workspace_path, status, kind)) = parse_session_summary(&item)
            else {
                continue;
            };
            if !matches!(kind.as_str(), "interactive" | "fork") {
                continue;
            }
            let path = Path::new(&workspace_path);
            if !self.root.admits(path) {
                continue;
            }
            let project_id = project_id_for(&workspace_path)?;
            let project_label = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "workspace".to_string());
            projects
                .entry(project_id.as_str().to_string())
                .or_insert(ProjectDescriptor {
                    project_id: project_id.clone(),
                    label: Some(ids::short_description(&project_label, 120)),
                });
            seen.insert(zcode_id.clone());
            let computed_state = self.status_state(&status, &zcode_id);
            if let Some(session) = self.sessions.get_mut(&zcode_id) {
                session.listed = true;
                session.workspace_path = workspace_path.clone();
                session.status = status.clone();
                session.state = computed_state;
            } else {
                let session_id = SessionId::new(format!("zc:{zcode_id}"))
                    .map_err(|_| Exit::internal("session id"))?;
                let conversation_id = ConversationId::new(zcode_id.clone())
                    .map_err(|_| Exit::internal("conversation id"))?;
                let execution_id = ExecutionId::new(format!(
                    "zcode:{}:{}",
                    std::process::id(),
                    ids::sanitize_id(&zcode_id)
                ))
                .map_err(|_| Exit::internal("execution id"))?;
                let state = computed_state;
                self.sessions.insert(
                    zcode_id.clone(),
                    SessionEntry {
                        zcode_id: zcode_id.clone(),
                        totum_id: session_id,
                        conversation_id,
                        execution_id,
                        workspace_path: workspace_path.clone(),
                        listed: true,
                        attached: false,
                        resumed: false,
                        resume_in_flight: false,
                        subscribe_in_flight: false,
                        ready: false,
                        min_seq: 0,
                        status,
                        state,
                        revision: 0,
                        input_counter: 0,
                    },
                );
                resume_keys.push(zcode_id.clone());
            }
            let session = self
                .sessions
                .get(&zcode_id)
                .expect("just inserted or updated");
            descriptors.push(SessionDescriptor {
                session_id: session.totum_id.clone(),
                project_id: project_id.clone(),
                runtime_id: RuntimeInstanceId::new(RUNTIME_ID)
                    .map_err(|_| Exit::internal("runtime id"))?,
                mode: session.mode(),
                state: session.state,
                conversation: ConversationRef {
                    conversation_id: session.conversation_id.clone(),
                },
                execution: ExecutionRef {
                    execution_id: session.execution_id.clone(),
                },
                declared_capabilities: capability_list(SESSION_CAPABILITIES)?,
                unavailable_capabilities: unavailable_capabilities()?,
            });
        }
        for (key, session) in self.sessions.iter_mut() {
            if !seen.contains(key) {
                session.listed = false;
            }
        }
        for key in resume_keys {
            self.resume_session(&key)?;
        }
        let pending_keys: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, session)| session.listed && !session.resumed && !session.resume_in_flight)
            .map(|(key, _)| key.clone())
            .collect();
        for key in pending_keys {
            self.resume_session(&key)?;
        }
        let retry_keys: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, session)| {
                session.listed && session.resumed && !session.ready && !session.subscribe_in_flight
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in retry_keys {
            self.subscribe_session(&key)?;
        }
        self.peer
            .send(AdapterMessage::DiscoveryResult(DiscoveryResult {
                discovery_id,
                runtimes: vec![runtime],
                projects: projects.into_values().collect(),
                sessions: descriptors,
            }))
    }

    fn resume_session(&mut self, key: &str) -> Result<(), Exit> {
        let Some(session) = self.sessions.get(key).cloned() else {
            return Ok(());
        };
        if session.resumed || session.resume_in_flight || self.child.is_none() {
            return Ok(());
        }
        if let Some(entry) = self.sessions.get_mut(key) {
            entry.resume_in_flight = true;
        }
        match self.send_child_request("session/resume", json!({"sessionId": session.zcode_id})) {
            Ok(call) => {
                self.calls.insert(call, CallKind::Resume(key.to_string()));
            }
            Err(_) => {
                self.handle_child_lost()?;
            }
        }
        Ok(())
    }

    fn subscribe_session(&mut self, key: &str) -> Result<(), Exit> {
        let Some(session) = self.sessions.get(key).cloned() else {
            return Ok(());
        };
        if !session.resumed || session.ready || session.subscribe_in_flight || self.child.is_none()
        {
            return Ok(());
        }
        if let Some(entry) = self.sessions.get_mut(key) {
            entry.subscribe_in_flight = true;
        }
        match self.send_child_request(
            "session/subscribe",
            json!({
                "sessionId": session.zcode_id,
                "deliveryKind": "desktop-continuous",
                "includeSnapshot": false
            }),
        ) {
            Ok(call) => {
                self.calls
                    .insert(call, CallKind::Subscribe(key.to_string()));
            }
            Err(_) => {
                self.handle_child_lost()?;
            }
        }
        Ok(())
    }

    fn mark_ready(&mut self, key: &str) -> Result<(), Exit> {
        let snapshot = if let Some(session) = self.sessions.get_mut(key) {
            session.subscribe_in_flight = false;
            if session.ready {
                return Ok(());
            }
            session.ready = true;
            if session.attached {
                session.revision += 1;
                Some(session.clone())
            } else {
                None
            }
        } else {
            None
        };
        if let Some(snapshot) = snapshot {
            self.send_event(&snapshot, snapshot.state)?;
        }
        self.maybe_create_synthetic(key)?;
        Ok(())
    }

    fn handle_poll(&mut self, result: &Value) -> Result<(), Exit> {
        let sessions_value = result
            .get("sessions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut fresh = Vec::new();
        for item in sessions_value {
            let Some((zcode_id, workspace_path, _status, kind)) = parse_session_summary(&item)
            else {
                continue;
            };
            if !matches!(kind.as_str(), "interactive" | "fork") {
                continue;
            }
            if !self.root.admits(Path::new(&workspace_path)) {
                continue;
            }
            if !self.sessions.contains_key(&zcode_id)
                && let Ok(session_id) = SessionId::new(format!("zc:{zcode_id}"))
            {
                fresh.push(session_id);
            }
        }
        let mut seen_ids = BTreeSet::new();
        fresh.retain(|id| seen_ids.insert(id.clone()));
        if !fresh.is_empty() && self.last_hint.elapsed() >= POLL_INTERVAL {
            self.last_hint = Instant::now();
            self.peer
                .send(AdapterMessage::DiscoveryHint(DiscoveryHint {
                    session_ids: fresh,
                }))?;
        }
        Ok(())
    }

    fn handle_server_request(
        &mut self,
        method: &str,
        id: Value,
        params: &Value,
    ) -> Result<(), Exit> {
        match method {
            "session/requestRuntimePreferences" => {
                self.respond_child(&id, json!({"nativeSearchEnhancementsEnabled": false}))
            }
            "session/readReplyLanguage" => self.respond_child(&id, json!({"language": "en"})),
            "interaction/requestOfficialMcpAuthHeaders" => self.respond_child(
                &id,
                json!({"ok": false, "reason": "official_auth_unavailable"}),
            ),
            "interaction/requestPermission" => self.handle_permission_request(id, params),
            "interaction/requestUserInput" => self.handle_input_request(id, params),
            _ => self.respond_child_error(&id, -32601, "Method not found"),
        }
    }

    fn handle_permission_request(&mut self, id: Value, params: &Value) -> Result<(), Exit> {
        let Some(raw_request_id) = params.get("requestId").and_then(Value::as_str) else {
            let deny = json!({"decision": "deny", "reason": "Malformed permission request"});
            return self.respond_child(&id, deny);
        };
        let Some(zcode_sid) = params.get("sessionId").and_then(Value::as_str) else {
            let deny = json!({"decision": "deny", "reason": "Unknown session"});
            return self.respond_child(&id, deny);
        };
        let Some(session) = self.sessions.get(zcode_sid).cloned() else {
            let deny = json!({"decision": "deny", "reason": "Session outside the observed root"});
            return self.respond_child(&id, deny);
        };
        let tool_name = params
            .get("toolName")
            .and_then(Value::as_str)
            .unwrap_or("tool");
        let input = params.get("input").unwrap_or(&Value::Null);
        let description = action::describe_tool(tool_name, input);
        let mut input_text = serde_json::to_string(input).unwrap_or_default();
        if input_text.len() > 4096 {
            // Taglio su un confine di carattere: un taglio dentro un carattere
            // multibyte farebbe cadere l'adapter.
            let mut end = 4096;
            while !input_text.is_char_boundary(end) {
                end -= 1;
            }
            input_text.truncate(end);
        }
        let digest = action::action_digest(&[
            "zcode",
            "permission",
            &session.zcode_id,
            raw_request_id,
            tool_name,
            &input_text,
        ]);
        let (allow_response, deny_response) = permission_responses(params.get("options"));
        let request_id = ids::request_id(raw_request_id);
        let value = RequestId::new(request_id.clone()).map_err(|_| Exit::internal("request id"))?;
        let deadline = Instant::now() + self.cfg.decision_timeout;
        let interaction = Interaction {
            request_id: request_id.clone(),
            request_id_value: value,
            session_key: session.zcode_id.clone(),
            session_id: session.totum_id.clone(),
            kind: InteractionKind::Approval,
            description,
            digest,
            reported_risk: None,
            expires_at_unix_ms: unix_ms_after(self.cfg.decision_timeout),
            deadline,
            raised: false,
            server_id: Some(id),
            allow_response: Some(allow_response),
            deny_response: Some(deny_response),
            pending_decision: None,
            outcome_unknown_sent: false,
            ack_deadline: None,
            operation_id: None,
        };
        self.interactions.insert(request_id.clone(), interaction);
        self.cancel_synthetic_for_session(&session.zcode_id)?;
        self.set_state(&session.zcode_id, SessionState::Approval, false)?;
        self.raise_interaction(&request_id)
    }

    fn cancel_synthetic_for_session(&mut self, key: &str) -> Result<(), Exit> {
        let ids: Vec<String> = self
            .interactions
            .values()
            .filter(|i| {
                i.session_key == key
                    && i.kind == InteractionKind::Synthetic
                    && i.pending_decision.is_none()
            })
            .map(|i| i.request_id.clone())
            .collect();
        for request_id in ids {
            self.finish_interaction(&request_id, Some(RequestResolution::OutcomeUnknown))?;
        }
        Ok(())
    }

    fn handle_input_request(&mut self, id: Value, params: &Value) -> Result<(), Exit> {
        let Some(raw_request_id) = params.get("requestId").and_then(Value::as_str) else {
            let cancel = json!({"action": "cancel"});
            return self.respond_child(&id, cancel);
        };
        let Some(zcode_sid) = params.get("sessionId").and_then(Value::as_str) else {
            let cancel = json!({"action": "cancel"});
            return self.respond_child(&id, cancel);
        };
        let Some(session) = self.sessions.get(zcode_sid).cloned() else {
            let cancel =
                json!({"action": "decline", "reason": "Session outside the observed root"});
            return self.respond_child(&id, cancel);
        };
        let prompt = params
            .get("prompt")
            .and_then(Value::as_str)
            .or_else(|| params.get("input").and_then(Value::as_str))
            .unwrap_or("Runtime input requested");
        let description = ids::short_description(prompt, 256);
        let digest =
            action::action_digest(&["zcode", "input-request", &session.zcode_id, raw_request_id]);
        let request_id = ids::request_id(raw_request_id);
        let value = RequestId::new(request_id.clone()).map_err(|_| Exit::internal("request id"))?;
        let deadline = Instant::now() + self.cfg.decision_timeout;
        let interaction = Interaction {
            request_id: request_id.clone(),
            request_id_value: value,
            session_key: session.zcode_id.clone(),
            session_id: session.totum_id.clone(),
            kind: InteractionKind::Input,
            description,
            digest,
            reported_risk: None,
            expires_at_unix_ms: unix_ms_after(self.cfg.decision_timeout),
            deadline,
            raised: false,
            server_id: Some(id),
            allow_response: None,
            deny_response: None,
            pending_decision: None,
            outcome_unknown_sent: false,
            ack_deadline: None,
            operation_id: None,
        };
        self.interactions.insert(request_id.clone(), interaction);
        self.cancel_synthetic_for_session(&session.zcode_id)?;
        self.set_state(&session.zcode_id, SessionState::Input, false)?;
        self.raise_interaction(&request_id)
    }

    fn handle_notification(&mut self, method: &str, params: &Value) -> Result<(), Exit> {
        match method {
            "session/event" => self.handle_session_event(params),
            "state.updated" => self.handle_state_updated(params),
            _ => Ok(()),
        }
    }

    fn handle_session_event(&mut self, params: &Value) -> Result<(), Exit> {
        let Some(zcode_sid) = params.get("sessionId").and_then(Value::as_str) else {
            return Ok(());
        };
        let Some(session) = self.sessions.get(zcode_sid).cloned() else {
            return Ok(());
        };
        if !session.listed && !session.attached {
            return Ok(());
        }
        let event_type = params.get("type").and_then(Value::as_str).unwrap_or("");
        let seq = params.get("seq").and_then(Value::as_u64).unwrap_or(0);
        if seq > 0 && seq <= session.min_seq {
            return Ok(());
        }
        let payload = params.get("payload").unwrap_or(&Value::Null);
        match event_type {
            "turn.started" => {
                self.set_state(zcode_sid, SessionState::Working, false)?;
            }
            "turn.completed" => {
                self.set_state(zcode_sid, SessionState::Input, true)?;
            }
            "turn.failed" => {
                self.set_state(zcode_sid, SessionState::Error, false)?;
            }
            "permission.resolved" => {
                let raw_id = payload
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let request_id = ids::request_id(raw_id);
                if let Some(interaction) = self.interactions.get(&request_id).cloned()
                    && interaction.kind == InteractionKind::Approval
                {
                    let session_id = interaction.session_id.clone();
                    let value = interaction.request_id_value.clone();
                    let raised = interaction.raised;
                    self.interactions.remove(&request_id);
                    if raised {
                        self.peer
                            .send(AdapterMessage::RequestResolved(RequestResolved {
                                session_id,
                                request_id: value,
                                resolution: RequestResolution::Applied,
                            }))?;
                    }
                    let status = self
                        .sessions
                        .get(zcode_sid)
                        .map(|s| s.status.clone())
                        .unwrap_or_default();
                    let state = self.status_state(&status, zcode_sid);
                    self.set_state(zcode_sid, state, false)?;
                }
            }
            "userInput.resolved" => {
                let raw_id = payload
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let request_id = ids::request_id(raw_id);
                if let Some(interaction) = self.interactions.get(&request_id).cloned()
                    && interaction.kind == InteractionKind::Input
                {
                    let session_id = interaction.session_id.clone();
                    let value = interaction.request_id_value.clone();
                    let raised = interaction.raised;
                    self.interactions.remove(&request_id);
                    if raised {
                        self.peer
                            .send(AdapterMessage::RequestResolved(RequestResolved {
                                session_id,
                                request_id: value,
                                resolution: RequestResolution::Applied,
                            }))?;
                    }
                    self.set_state(zcode_sid, SessionState::Working, false)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_state_updated(&mut self, params: &Value) -> Result<(), Exit> {
        let scope = params.get("scope").and_then(Value::as_str).unwrap_or("");
        if scope != "session" {
            return Ok(());
        }
        let Some(zcode_sid) = params.get("sessionId").and_then(Value::as_str) else {
            return Ok(());
        };
        let patch = params.get("patch").unwrap_or(&Value::Null);
        if let Some(status) = patch.get("status").and_then(Value::as_str) {
            self.apply_status(zcode_sid, status)?;
        }
        Ok(())
    }

    fn start_poll(&mut self) -> Result<(), Exit> {
        if self.child.is_none() {
            return Ok(());
        }
        if let Ok(call) = self.send_child_request("session/list", json!({})) {
            self.calls.insert(call, CallKind::Poll);
        }
        Ok(())
    }

    fn tick(&mut self) -> Result<(), Exit> {
        let now = Instant::now();
        let mut expired = Vec::new();
        let mut late_sends = Vec::new();
        for interaction in self.interactions.values_mut() {
            if interaction.pending_decision == Some(PendingDecision::Send)
                && !interaction.outcome_unknown_sent
                && interaction
                    .ack_deadline
                    .is_some_and(|deadline| now >= deadline)
            {
                interaction.outcome_unknown_sent = true;
                interaction.ack_deadline = None;
                if let Some(operation_id) = interaction.operation_id.take() {
                    late_sends.push(operation_id);
                }
            }
            if interaction.pending_decision.is_none()
                && interaction.ack_deadline.is_none()
                && now >= interaction.deadline
            {
                expired.push(interaction.request_id.clone());
            }
        }
        for operation_id in late_sends {
            self.send_result(
                operation_id,
                OperationOutcome::OutcomeUnknown {
                    reason: UnknownOutcomeReason::NoAcknowledgement,
                },
            )?;
        }
        for request_id in expired {
            self.expire_interaction(&request_id)?;
        }
        if now >= self.next_poll && self.child.is_some() {
            self.next_poll = now + POLL_INTERVAL;
            self.start_poll()?;
        }
        Ok(())
    }

    fn expire_interaction(&mut self, request_id: &str) -> Result<(), Exit> {
        let Some(interaction) = self.interactions.remove(request_id) else {
            return Ok(());
        };
        if let Some(server_id) = interaction.server_id
            && self.child.is_some()
        {
            let fallback = match interaction.kind {
                InteractionKind::Approval => {
                    json!({"decision": "deny", "reason": "Request expired"})
                }
                InteractionKind::Input => json!({"action": "decline", "reason": "Request expired"}),
                InteractionKind::Synthetic => json!({}),
            };
            if interaction.kind != InteractionKind::Synthetic {
                let _ = self.respond_child(&server_id, fallback);
            }
        }
        if interaction.raised {
            self.peer
                .send(AdapterMessage::RequestResolved(RequestResolved {
                    session_id: interaction.session_id,
                    request_id: interaction.request_id_value,
                    resolution: RequestResolution::OutcomeUnknown,
                }))?;
        }
        Ok(())
    }

    fn handle_child_lost(&mut self) -> Result<(), Exit> {
        if self.child.is_none() {
            return Ok(());
        }
        self.child = None;
        let calls = std::mem::take(&mut self.calls);
        for (_, kind) in calls {
            match kind {
                CallKind::Discover(discovery_id) => {
                    self.send_empty_discovery(discovery_id)?;
                }
                CallKind::Stop(operation_id) => {
                    self.send_result(
                        operation_id,
                        OperationOutcome::OutcomeUnknown {
                            reason: UnknownOutcomeReason::ConnectionLost,
                        },
                    )?;
                }
                CallKind::Send { request_id } => {
                    let data = self.interactions.get(&request_id).map(|entry| {
                        (
                            entry.session_id.clone(),
                            entry.request_id_value.clone(),
                            entry.outcome_unknown_sent,
                            entry.operation_id.clone(),
                        )
                    });
                    if let Some((session_id, request_id_value, outcome_unknown, operation_id)) =
                        data
                    {
                        self.interactions.remove(&request_id);
                        if outcome_unknown {
                            self.peer
                                .send(AdapterMessage::RequestResolved(RequestResolved {
                                    session_id,
                                    request_id: request_id_value,
                                    resolution: RequestResolution::OutcomeUnknown,
                                }))?;
                        } else if let Some(operation_id) = operation_id {
                            self.send_result(
                                operation_id,
                                OperationOutcome::OutcomeUnknown {
                                    reason: UnknownOutcomeReason::ConnectionLost,
                                },
                            )?;
                        }
                    }
                }
                CallKind::Poll | CallKind::Resume(_) | CallKind::Subscribe(_) => {}
            }
        }

        let interactions: Vec<Interaction> = self.interactions.values().cloned().collect();
        self.interactions.clear();
        for interaction in interactions {
            if interaction.raised {
                self.peer
                    .send(AdapterMessage::RequestResolved(RequestResolved {
                        session_id: interaction.session_id,
                        request_id: interaction.request_id_value,
                        resolution: RequestResolution::OutcomeUnknown,
                    }))?;
            }
        }
        let keys: Vec<String> = self.sessions.keys().cloned().collect();
        for key in keys {
            let snapshot = if let Some(session) = self.sessions.get_mut(&key) {
                session.resumed = false;
                session.resume_in_flight = false;
                session.subscribe_in_flight = false;
                session.ready = false;
                session.status = "unknown".to_string();
                session.state = SessionState::Unknown;
                session.revision += 1;
                Some(session.clone())
            } else {
                None
            };
            if let Some(snapshot) = snapshot {
                self.send_event(&snapshot, snapshot.state)?;
            }
        }
        Ok(())
    }

    fn shutdown_child(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.child.kill();
            let _ = child.child.wait();
        }
    }
}

fn capability_list(values: &[&str]) -> Result<Vec<CapabilityId>, Exit> {
    values
        .iter()
        .map(|name| CapabilityId::new(*name).map_err(|_| Exit::internal("capability id")))
        .collect()
}

fn unavailable_capabilities() -> Result<Vec<UnavailableCapability>, Exit> {
    UNAVAILABLE_CAPABILITIES
        .iter()
        .map(|name| {
            Ok(UnavailableCapability {
                capability: CapabilityId::new(*name)
                    .map_err(|_| Exit::internal("capability id"))?,
                reason: UnavailableCapabilityReason::NotImplemented,
            })
        })
        .collect()
}

fn project_id_for(workspace_path: &str) -> Result<ProjectId, Exit> {
    ProjectId::new(format!("zc.p.{}", ids::fnv16(workspace_path)))
        .map_err(|_| Exit::internal("project id"))
}

fn parse_session_summary(item: &Value) -> Option<(String, String, String, String)> {
    let zcode_id = item.get("sessionId")?.as_str()?.to_string();
    if zcode_id.is_empty() || zcode_id.len() > 128 {
        return None;
    }
    if !zcode_id
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'))
    {
        return None;
    }
    let workspace = item.get("workspace")?;
    let workspace_path = workspace.get("workspacePath")?.as_str()?.to_string();
    let status = item
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let kind = item
        .get("sessionKind")
        .and_then(Value::as_str)
        .unwrap_or("interactive")
        .to_string();
    Some((zcode_id, workspace_path, status, kind))
}

/// Le risposte di ZCode per approvare e rifiutare. «approve» di Totum vale
/// una volta sola: si usa soltanto l'opzione `allow_once`, mai `allow_always`
/// né un'altra `allow*` che allarghi il permesso oltre la richiesta.
fn permission_responses(options: Option<&Value>) -> (Value, Value) {
    let mut allow = None;
    let mut deny = None;
    if let Some(options) = options.and_then(Value::as_array) {
        for option in options {
            let kind = option.get("kind").and_then(Value::as_str).unwrap_or("");
            match kind {
                "allow_once" if allow.is_none() => {
                    allow = Some(option.get("response").cloned().unwrap_or_else(
                        || json!({"decision": "allow", "reason": "Approved once"}),
                    ));
                }
                "deny" if deny.is_none() => {
                    deny = Some(
                        option
                            .get("response")
                            .cloned()
                            .unwrap_or_else(|| json!({"decision": "deny", "reason": "Denied"})),
                    );
                }
                _ => {}
            }
        }
    }
    (
        allow.unwrap_or_else(|| json!({"decision": "allow", "reason": "Approved once"})),
        deny.unwrap_or_else(|| json!({"decision": "deny", "reason": "Denied"})),
    )
}

fn unix_ms_after(duration: Duration) -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64 + duration.as_millis() as u64)
        .unwrap_or(0)
}

fn spawn_child(
    cfg: &Config,
    root: &ObserveRoot,
    tx: Sender<MainEvent>,
) -> Result<ChildHandle, Exit> {
    let mut command = Command::new(&cfg.node);
    command
        .arg(&cfg.zcode)
        .arg("app-server")
        .arg("--stdio")
        .current_dir(root.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command.env_clear();
    for (name, value) in child_environment(cfg) {
        command.env(name, value);
    }

    let mut child = command
        .spawn()
        .map_err(|_| Exit::fatal("could not start zcode app-server"))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| Exit::fatal("child stdin"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Exit::fatal("child stdout"))?;
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            match read_bounded_line(&mut reader, CHILD_LINE_LIMIT) {
                Ok(Some(line)) => {
                    if line.is_empty() {
                        continue;
                    }
                    if let Ok(value) = serde_json::from_slice::<Value>(&line)
                        && tx.send(MainEvent::Child(ChildEvent::Line(value))).is_err()
                    {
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

/// L'ambiente pulito del processo figlio: soltanto ciò che serve a ZCode,
/// mai l'ambiente ereditato dall'host.
///
/// Con `--node-is-electron` (AD-054) `node` è l'eseguibile Electron di ZCode:
/// `ELECTRON_RUN_AS_NODE=1` gli fa fare da runtime Node, quello dell'app
/// (verificato: Node 24), così non serve un Node di sistema che le
/// applicazioni grafiche non vedono.
fn child_environment(cfg: &Config) -> Vec<(&'static str, std::ffi::OsString)> {
    let mut environment: Vec<(&'static str, std::ffi::OsString)> = Vec::new();
    let mut paths: Vec<std::path::PathBuf> = Vec::new();
    if let Some(parent) = cfg.node.parent() {
        paths.push(parent.to_path_buf());
    }
    for candidate in [
        "/usr/local/bin",
        "/opt/homebrew/bin",
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
    ] {
        let path = std::path::PathBuf::from(candidate);
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    if let Ok(path) = std::env::join_paths(paths) {
        environment.push(("PATH", path));
    }
    if let Some(home) = &cfg.home {
        environment.push(("HOME", home.clone().into()));
    }
    if let Some(data_base) = cfg.data_base.as_ref().or(cfg.home.as_ref()) {
        environment.push(("ZCODE_DATA_BASE_DIR", data_base.clone().into()));
    }
    if let Some(credentials) = &cfg.credentials {
        environment.push(("ZCODE_CREDENTIALS_FILE", credentials.clone().into()));
    }
    if let Some(builtin) = &cfg.builtin_provider {
        environment.push(("ZCODE_BUILTIN_PROVIDER_CONFIG_FILE", builtin.clone().into()));
    }
    if let Some(personal) = &cfg.personal_provider {
        environment.push((
            "ZCODE_PERSONAL_PROVIDER_CONFIG_FILE",
            personal.clone().into(),
        ));
    }
    environment.push(("NO_COLOR", "1".into()));
    if cfg.node_is_electron {
        environment.push(("ELECTRON_RUN_AS_NODE", "1".into()));
    }
    environment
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
                    Err(_) => {
                        let _ = tx.send(MainEvent::Hub(HubEvent::Broken(
                            "invalid contract document".into(),
                        )));
                        break;
                    }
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

pub fn run() -> Result<(), Exit> {
    let cfg = Config::parse(std::env::args().skip(1))?;
    let root = ObserveRoot::new(&cfg.observe_root).map_err(Exit::usage)?;
    let (tx, rx): (Sender<MainEvent>, Receiver<MainEvent>) = mpsc::channel();
    spawn_hub_reader(tx.clone());
    let handle = spawn_child(&cfg, &root, tx.clone())?;
    let mut adapter = Adapter {
        cfg: cfg.clone(),
        root,
        peer: Peer::new(),
        child: Some(handle),
        sessions: BTreeMap::new(),
        interactions: BTreeMap::new(),
        calls: BTreeMap::new(),
        next_child_id: 0,
        next_poll: Instant::now() + POLL_INTERVAL,
        last_hint: Instant::now() - POLL_INTERVAL,
        stop: false,
    };

    let hello = AdapterHello {
        adapter_instance_id: AdapterInstanceId::new(format!("zcode-{}", std::process::id()))
            .map_err(|_| Exit::internal("adapter instance id"))?,
        product_id: ProductId::new(PRODUCT).map_err(|_| Exit::internal("product id"))?,
        technical_surface_id: TechnicalSurfaceId::new(SURFACE)
            .map_err(|_| Exit::internal("surface id"))?,
        adapter_version: env!("CARGO_PKG_VERSION").to_string(),
        supported_protocol: ADAPTER_SUPPORTED_RANGE,
        declared_capabilities: capability_list(ADAPTER_CAPABILITIES)?,
    };
    adapter
        .peer
        .send(AdapterMessage::AdapterHello(hello.clone()))?;

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            adapter.shutdown_child();
            return Err(Exit::fatal("handshake timed out"));
        }
        match rx.recv_timeout(remaining.min(Duration::from_millis(200))) {
            Ok(MainEvent::Hub(HubEvent::Message(AdapterMessage::HubHello(hub)))) => {
                if let Err(error) = hello.verify_hub_hello(&hub) {
                    adapter.shutdown_child();
                    return Err(Exit::fatal(format!(
                        "hub handshake rejected: {}",
                        error.code.wire_name()
                    )));
                }
                break;
            }
            Ok(MainEvent::Hub(HubEvent::Closed)) => {
                adapter.shutdown_child();
                return Ok(());
            }
            Ok(MainEvent::Hub(HubEvent::Broken(reason))) => {
                adapter.shutdown_child();
                return Err(Exit::fatal(reason));
            }
            Ok(MainEvent::Hub(HubEvent::Message(_))) => {
                adapter.shutdown_child();
                return Err(Exit::fatal("unexpected handshake message"));
            }
            Ok(MainEvent::Child(ChildEvent::Line(value))) => {
                // Keep startup notifications queued behind the handshake by
                // handling them only after the hub hello; the buffered channel
                // still delivers them in order, so drop nothing here and
                // return to waiting. Startup notifications are ignored later.
                let _ = value;
            }
            Ok(MainEvent::Child(ChildEvent::Closed)) => {}
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                adapter.shutdown_child();
                return Ok(());
            }
        }
    }

    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(MainEvent::Hub(HubEvent::Closed)) => {
                adapter.shutdown_child();
                return Ok(());
            }
            Ok(MainEvent::Hub(HubEvent::Broken(reason))) => {
                adapter.shutdown_child();
                return Err(Exit::fatal(reason));
            }
            Ok(MainEvent::Hub(HubEvent::Message(message))) => {
                adapter.handle_hub_message(message)?;
                if adapter.stop {
                    return Ok(());
                }
            }
            Ok(MainEvent::Child(ChildEvent::Line(value))) => {
                adapter.handle_child_line(value)?;
            }
            Ok(MainEvent::Child(ChildEvent::Closed)) => {
                adapter.handle_child_lost()?;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                adapter.shutdown_child();
                return Ok(());
            }
        }
        adapter.tick()?;
    }
}

#[cfg(test)]
mod permission_tests {
    use super::*;

    #[test]
    fn approve_never_becomes_allow_always() {
        let options = json!([
            {"kind": "allow_always", "response": {"decision": "always"}},
            {"kind": "allow_session", "response": {"decision": "session"}},
            {"kind": "deny", "response": {"decision": "no"}},
        ]);
        let (allow, deny) = permission_responses(Some(&options));
        assert_eq!(
            allow,
            json!({"decision": "allow", "reason": "Approved once"})
        );
        assert_eq!(deny, json!({"decision": "no"}));
    }

    #[test]
    fn approve_uses_the_single_use_option() {
        let options = json!([
            {"kind": "allow_always", "response": {"decision": "always"}},
            {"kind": "allow_once", "response": {"decision": "once"}},
        ]);
        let (allow, _) = permission_responses(Some(&options));
        assert_eq!(allow, json!({"decision": "once"}));
    }
}

#[cfg(test)]
mod environment_tests {
    use super::*;

    const NODE: &str = "/Applications/ZCode.app/Contents/MacOS/ZCode";
    const ZCODE: &str = "/Applications/ZCode.app/Contents/Resources/glm/zcode.cjs";

    fn config(extra: &[&str]) -> Config {
        // `Config::parse` non salta il nome del programma.
        let mut args: Vec<String> = [
            "--node",
            NODE,
            "--zcode",
            ZCODE,
            "--observe-root",
            "/Users/example",
        ]
        .iter()
        .map(|argument| (*argument).to_owned())
        .collect();
        args.extend(extra.iter().map(|argument| (*argument).to_owned()));
        Config::parse(args).expect("argomenti validi")
    }

    fn names(environment: &[(&'static str, std::ffi::OsString)]) -> Vec<&'static str> {
        environment.iter().map(|(name, _)| *name).collect()
    }

    #[test]
    fn the_electron_flag_adds_run_as_node_to_the_clean_environment() {
        let plain = child_environment(&config(&[]));
        assert_eq!(names(&plain), ["PATH", "NO_COLOR"]);
        assert!(
            !plain
                .iter()
                .any(|(name, _)| *name == "ELECTRON_RUN_AS_NODE")
        );

        let electron = child_environment(&config(&["--node-is-electron"]));
        assert_eq!(
            names(&electron),
            ["PATH", "NO_COLOR", "ELECTRON_RUN_AS_NODE"]
        );
        assert_eq!(
            electron.last(),
            Some(&("ELECTRON_RUN_AS_NODE", std::ffi::OsString::from("1"))),
            "ELECTRON_RUN_AS_NODE=1, lettere maiuscole e valore uno"
        );
        // Tutto il resto dell'ambiente è identico, Path compreso.
        let rest = |environment: Vec<(&'static str, std::ffi::OsString)>| {
            environment
                .into_iter()
                .filter(|(name, _)| *name != "ELECTRON_RUN_AS_NODE")
                .collect::<Vec<_>>()
        };
        assert_eq!(rest(electron), plain);
    }

    #[test]
    fn the_environment_holds_only_what_zcode_needs() {
        let environment = child_environment(&config(&["--node-is-electron"]));
        // Il Path comincia dalla cartella del runtime e prosegue con quelli di
        // sistema: nessuna cartella dell'ambiente ereditato.
        let path = environment[0]
            .1
            .to_string_lossy()
            .split(':')
            .map(str::to_owned)
            .collect::<Vec<_>>();
        assert_eq!(
            path,
            [
                "/Applications/ZCode.app/Contents/MacOS",
                "/usr/local/bin",
                "/opt/homebrew/bin",
                "/usr/bin",
                "/bin",
                "/usr/sbin",
                "/sbin",
            ]
        );
        assert_eq!(environment[1].1, "1");
        // Le opzioni facoltative aggiungono soltanto le loro variabili.
        let home = child_environment(&config(&[
            "--home",
            "/Users/example/zcode",
            "--credentials",
            "/Users/example/zcode/credentials.json",
        ]));
        assert_eq!(
            names(&home),
            [
                "PATH",
                "HOME",
                "ZCODE_DATA_BASE_DIR",
                "ZCODE_CREDENTIALS_FILE",
                "NO_COLOR",
            ]
        );
        assert_eq!(home[2].1, std::ffi::OsString::from("/Users/example/zcode"));
    }
}
