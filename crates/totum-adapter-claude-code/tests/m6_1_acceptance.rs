//! Prove di accettazione di M6.1 (`docs/plans/mvp-m6-1-claude-code-channel.md`):
//! risposta a Claude Code tramite il canale. Scritte **prima**
//! dell'implementazione; non modificarle durante l'implementazione: se una
//! sembra sbagliata, va segnalato nel rapporto e lo decide la revisione.
#![cfg(any(target_os = "macos", target_os = "linux"))]

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use support::*;
use totum_contract::error::{ErrorCode, ProtocolError};
use totum_contract::frame::{read_frame, write_frame};
use totum_contract::ids::{OperationId, RequestId, SessionId};
use totum_contract::message::AdapterMessage;
use totum_contract::surface_b::RequestKind;
use totum_contract::surface_c::{
    DiscoveryResult, Operation, OperationBody, OperationOutcome, RequestRaised, RequestResolution,
    SessionEventKind, SessionState, UnavailableCapabilityReason, UnknownOutcomeReason,
};

const S1: &str = "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01";
const T0: u64 = 1_796_398_588_002;
/// Descrizione fissa della richiesta di input (specifica, «Apertura»).
const DESCRIPTION: &str = "Claude Code attende un input";
/// Impronta di riferimento della specifica, sezione «Apertura»: SHA-256 di
/// `"input\n"` seguito da `S1`.
const INPUT_DIGEST: &str = "4c15ffabd3a257f1f1fbcfd84eb5a4e0e9ba6042cc7aec7e8cd991aa8dd0326f";
/// Scadenza della decisione delle prove che non la esercitano: il predefinito
/// dell'adapter, cinque minuti (M5 e M6.1).
const LONG_TIMEOUT_MS: u64 = 300_000;
/// Finestra di conferma breve per le prove che non attendono un effetto.
const SHORT_CONFIRM_MS: u64 = 300;

const CHANNEL_SERVER: &str = env!("CARGO_BIN_EXE_totum-claude-channel");
const LAUNCHER: &str = env!("CARGO_BIN_EXE_totum-claude");

fn pid() -> u32 {
    std::process::id()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("orologio")
        .as_millis() as u64
}

fn session() -> SessionId {
    totum_session(S1, pid(), T0)
}

fn idle(fixture: &Fixture) -> Value {
    let mut payload = hook_payload("Notification", S1, &fixture.root);
    payload["notification_type"] = json!("idle_prompt");
    payload
}

fn activity(fixture: &Fixture) -> Value {
    hook_payload("UserPromptSubmit", S1, &fixture.root)
}

/// Hub e adapter con il socket del canale; il canale non è ancora connesso.
struct ChanFixture {
    fixture: Fixture,
    channel: PathBuf,
}

impl ChanFixture {
    fn new(tag: &str) -> Self {
        let fixture = Fixture::new(tag);
        let dir = fixture.tmp.subdir("c");
        let channel = dir.join("c.sock");
        Self { fixture, channel }
    }

    fn args(&self, extra: &[&str]) -> Vec<OsString> {
        let mut args = self.fixture.args();
        args.push("--channel-socket".into());
        args.push(self.channel.clone().into());
        for value in extra {
            args.push((*value).into());
        }
        args
    }

    fn start(&self, extra: &[&str]) -> Hub {
        Hub::start(&self.args(extra))
    }
}

/// Canale finto lato prova: si connette al socket dell'adapter e parla il
/// protocollo della specifica.
struct FakeChannel {
    stream: UnixStream,
    rx: Receiver<Value>,
}

impl Drop for FakeChannel {
    fn drop(&mut self) {
        // Chiude la connessione vera: il clone del thread di lettura tiene
        // aperta la stessa socket e senza `shutdown` l'adapter non vedrebbe
        // la chiusura.
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

impl FakeChannel {
    fn connect(socket: &Path, session_id: &str) -> Self {
        let mut stream = UnixStream::connect(socket).expect("connect channel");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("read timeout");
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .expect("write timeout");
        write_frame(
            &mut stream,
            json!({ "v": 1, "frame": "hello", "sessionId": session_id, "pid": pid() })
                .to_string()
                .as_bytes(),
        )
        .expect("hello frame");
        stream.flush().expect("flush hello");
        let mut reader = stream.try_clone().expect("clone channel stream");
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            while let Ok(bytes) = read_frame(&mut reader) {
                let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
                    break;
                };
                if tx.send(value).is_err() {
                    break;
                }
            }
        });
        Self { stream, rx }
    }

    /// Prossima cornice dell'adapter entro `timeout`.
    fn next(&mut self, timeout: Duration) -> Option<Value> {
        self.rx.recv_timeout(timeout).ok()
    }

    fn deliver(&mut self, timeout: Duration) -> Value {
        let frame = self
            .next(timeout)
            .expect("deliver frame within the deadline");
        assert_eq!(frame["v"], json!(1));
        assert_eq!(frame["frame"], json!("deliver"));
        frame
    }

    fn outcome(&mut self, request_id: &str, status: &str) {
        write_frame(
            &mut self.stream,
            json!({ "v": 1, "frame": "outcome", "requestId": request_id, "status": status })
                .to_string()
                .as_bytes(),
        )
        .expect("outcome frame");
        self.stream.flush().expect("flush outcome");
    }
}

fn single_agent(fixture: &Fixture) {
    fixture
        .claude
        .set_agents(&json!([agent(S1, pid(), T0, &fixture.root, Some("busy"))]));
}

fn ids(result: &DiscoveryResult) -> BTreeSet<String> {
    result
        .sessions
        .iter()
        .map(|entry| entry.session_id.as_str().to_owned())
        .collect()
}

fn entry_of(
    result: &DiscoveryResult,
    wanted: &SessionId,
) -> (
    BTreeSet<String>,
    BTreeMap<String, UnavailableCapabilityReason>,
) {
    let entry = result
        .sessions
        .iter()
        .find(|entry| &entry.session_id == wanted)
        .expect("session in discovery");
    let declared = entry
        .declared_capabilities
        .iter()
        .map(|capability| capability.as_str().to_owned())
        .collect();
    let unavailable = entry
        .unavailable_capabilities
        .iter()
        .map(|item| (item.capability.as_str().to_owned(), item.reason))
        .collect();
    (declared, unavailable)
}

/// Attende che una discovery dichiari le quattro capability delle decisioni e
/// dell'input per la sessione.
fn wait_capabilities(hub: &mut Hub, wanted: &SessionId) {
    let deadline = Instant::now() + WAIT;
    loop {
        let result = hub.discover();
        let (declared, _missing) = entry_of(&result, wanted);
        let ready = ["receiveApproval", "decideApproval", "receiveInput", "reply"]
            .iter()
            .all(|capability| declared.contains(*capability));
        if ready {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "capabilities never became available: {declared:?}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

/// Ambiente pronto: sessione scoperta, collegata, preparata e con il canale
/// connesso; la discovery riporta le capability e non resta nulla in coda.
fn ready(tag: &str, extra: &[&str]) -> (ChanFixture, Hub, FakeChannel) {
    let chan_fixture = ChanFixture::new(tag);
    single_agent(&chan_fixture.fixture);
    let mut hub = chan_fixture.start(extra);
    let wanted = session();
    let result = hub.discover();
    assert!(ids(&result).contains(wanted.as_str()));
    hub.attach(&wanted);
    let channel = FakeChannel::connect(&chan_fixture.channel, S1);
    signal(
        &hook_payload("SessionStart", S1, &chan_fixture.fixture.root),
        &chan_fixture.fixture.socket,
    );
    wait_capabilities(&mut hub, &wanted);
    while hub.next_event(QUIET).is_some() {}
    (chan_fixture, hub, channel)
}

/// Apre una richiesta di input con il canale connesso e le capability già
/// riportate all'hub.
fn open_request(hub: &mut Hub, fixture: &Fixture) -> RequestRaised {
    signal(&idle(fixture), &fixture.socket);
    next_raised(hub)
}

fn next_raised(hub: &mut Hub) -> RequestRaised {
    hub.recv_matching(WAIT, |message| match message {
        AdapterMessage::RequestRaised(raised) => Some(raised.clone()),
        _ => None,
    })
    .expect("requestRaised within the deadline")
}

fn next_resolved(hub: &mut Hub, timeout: Duration) -> Option<(RequestId, RequestResolution)> {
    hub.recv_matching(timeout, |message| match message {
        AdapterMessage::RequestResolved(resolved) => {
            Some((resolved.request_id.clone(), resolved.resolution))
        }
        _ => None,
    })
}

fn send_operation(hub: &mut Hub, id: &str, wanted: &SessionId, body: OperationBody) -> OperationId {
    let operation_id = OperationId::new(id).expect("operation id");
    hub.send(AdapterMessage::Operation(Operation {
        operation_id: operation_id.clone(),
        session_id: wanted.clone(),
        expires_at_unix_ms: None,
        operation: body,
    }));
    operation_id
}

fn reply(raised: &RequestRaised, text: &str) -> OperationBody {
    OperationBody::Reply {
        request_id: raised.request_id.clone(),
        text: text.to_owned(),
    }
}

/// Attende `operationAccepted` e poi l'esito dell'operazione.
fn expect_result(hub: &mut Hub, operation: &OperationId) -> OperationOutcome {
    let accepted = hub.recv_matching(WAIT, |message| match message {
        AdapterMessage::OperationAccepted(accepted) if &accepted.operation_id == operation => {
            Some(())
        }
        AdapterMessage::OperationRejected(rejected) if &rejected.operation_id == operation => {
            panic!("operation rejected: {rejected:?}")
        }
        _ => None,
    });
    assert!(accepted.is_some(), "operationAccepted");
    hub.recv_matching(WAIT, |message| match message {
        AdapterMessage::OperationResult(result) if &result.operation_id == operation => {
            Some(result.outcome.clone())
        }
        _ => None,
    })
    .expect("operationResult within the deadline")
}

fn expect_rejected(hub: &mut Hub, operation: &OperationId) -> ProtocolError {
    hub.recv_matching(WAIT, |message| match message {
        AdapterMessage::OperationRejected(rejected) if &rejected.operation_id == operation => {
            Some(rejected.error.clone())
        }
        AdapterMessage::OperationAccepted(accepted) if &accepted.operation_id == operation => {
            panic!("operation must not be accepted")
        }
        _ => None,
    })
    .expect("operationRejected within the deadline")
}

fn expect_succeeded(outcome: &OperationOutcome) {
    assert!(
        matches!(outcome, OperationOutcome::Succeeded { .. }),
        "succeeded, got {outcome:?}"
    );
}

fn expect_unknown(outcome: &OperationOutcome, reason: UnknownOutcomeReason) {
    match outcome {
        OperationOutcome::OutcomeUnknown { reason: actual } => assert_eq!(*actual, reason),
        other => panic!("outcomeUnknown expected, got {other:?}"),
    }
}

fn expect_failed(outcome: &OperationOutcome, code: ErrorCode) {
    match outcome {
        OperationOutcome::Failed { error } => assert_eq!(error.code, code),
        other => panic!("failed expected, got {other:?}"),
    }
}

fn expect_absent(result: &DiscoveryResult, wanted: &SessionId) {
    assert!(
        !ids(result).contains(wanted.as_str()),
        "session must not be listed"
    );
}

#[test]
fn m6_1_a01_hello() {
    let fixture = Fixture::new("m61a01");
    let hub = fixture.start();
    let declared: Vec<&str> = hub
        .hello
        .declared_capabilities
        .iter()
        .map(|capability| capability.as_str())
        .collect();
    assert_eq!(
        declared,
        [
            "discoverSessions",
            "readStatus",
            "receiveApproval",
            "decideApproval",
            "receiveInput",
            "reply"
        ]
    );
}

#[test]
fn m6_1_a02_unavailable() {
    // Preparata con il socket del canale configurato ma senza connessione:
    // l'anteprima non è attiva.
    let chan_fixture = ChanFixture::new("m61a02");
    single_agent(&chan_fixture.fixture);
    let mut hub = chan_fixture.start(&[]);
    let wanted = session();
    let result = hub.discover();
    assert!(ids(&result).contains(wanted.as_str()));
    signal(
        &hook_payload("SessionStart", S1, &chan_fixture.fixture.root),
        &chan_fixture.fixture.socket,
    );
    let deadline = Instant::now() + WAIT;
    loop {
        let result = hub.discover();
        let (declared, missing) = entry_of(&result, &wanted);
        if declared.contains("receiveApproval") {
            assert_eq!(
                missing.get("receiveInput"),
                Some(&UnavailableCapabilityReason::PreviewNotEnabled)
            );
            assert_eq!(
                missing.get("reply"),
                Some(&UnavailableCapabilityReason::PreviewNotEnabled)
            );
            break;
        }
        assert!(Instant::now() < deadline, "session never prepared");
        thread::sleep(Duration::from_millis(50));
    }
    // Con il canale connesso le due capability diventano disponibili.
    let _channel = FakeChannel::connect(&chan_fixture.channel, S1);
    wait_capabilities(&mut hub, &wanted);
    drop(hub);

    // Non preparata, con il canale già connesso: la preparazione viene prima.
    let chan_fixture = ChanFixture::new("m61a02b");
    single_agent(&chan_fixture.fixture);
    let mut hub = chan_fixture.start(&[]);
    let wanted = session();
    let result = hub.discover();
    assert!(ids(&result).contains(wanted.as_str()));
    let _channel = FakeChannel::connect(&chan_fixture.channel, S1);
    let result = hub.discover();
    let (_declared, missing) = entry_of(&result, &wanted);
    assert_eq!(
        missing.get("receiveInput"),
        Some(&UnavailableCapabilityReason::SessionNotPrepared)
    );
    assert_eq!(
        missing.get("reply"),
        Some(&UnavailableCapabilityReason::SessionNotPrepared)
    );
}

#[test]
fn m6_1_a03_raised() {
    // Una discovery iniziale senza preparazione né canale; poi la sessione
    // diventa pronta e riceve il canale, ma nessuna discovery lo riporta
    // ancora: la richiesta di input resta trattenuta fino a quella successiva.
    let chan_fixture = ChanFixture::new("m61a03");
    single_agent(&chan_fixture.fixture);
    let mut hub = chan_fixture.start(&[]);
    let wanted = session();
    let result = hub.discover();
    assert!(ids(&result).contains(wanted.as_str()));
    hub.attach(&wanted);
    let _channel = FakeChannel::connect(&chan_fixture.channel, S1);
    // Il canale esiste per l'adapter solo quando il ciclo ha servito il suo
    // `hello`; il `discoveryHint` che ne segue è l'unica prova osservabile.
    // Senza questa attesa, sotto carico l'`idle_prompt` può essere servito
    // prima del `hello` e la richiesta non si aprirebbe affatto.
    hub.recv_matching(WAIT, |message| match message {
        AdapterMessage::DiscoveryHint(_) => Some(()),
        _ => None,
    })
    .expect("discoveryHint dopo il hello del canale");
    let before = now_ms();
    signal(
        &hook_payload("SessionStart", S1, &chan_fixture.fixture.root),
        &chan_fixture.fixture.socket,
    );
    // La preparazione non cambia lo stato e non produce eventi; la richiesta
    // arriva dopo e la sua revisione è quella del primo evento della sessione.
    signal(&idle(&chan_fixture.fixture), &chan_fixture.fixture.socket);
    let event = hub.next_event(WAIT).expect("sessionEvent input");
    assert!(matches!(
        &event.event,
        SessionEventKind::Updated {
            state: SessionState::Input,
            ..
        }
    ));
    let revision = event.revision;
    // Trattenuta: nessuna requestRaised finché una discovery non riporta
    // `receiveInput`.
    let early = hub.recv_matching(QUIET, |message| match message {
        AdapterMessage::RequestRaised(_) => Some(()),
        _ => None,
    });
    assert!(early.is_none(), "requestRaised before the discovery");
    let result = hub.discover();
    let (declared, _missing) = entry_of(&result, &wanted);
    assert!(declared.contains("receiveInput"), "{declared:?}");
    let raised = next_raised(&mut hub);
    let after = now_ms();
    assert_eq!(raised.session_id, wanted);
    assert_eq!(raised.kind, RequestKind::Input);
    assert_eq!(raised.action.description, DESCRIPTION);
    assert_eq!(raised.action.digest.as_str(), INPUT_DIGEST);
    assert_eq!(raised.session_revision, revision);
    assert!(raised.explanation.is_none());
    assert!(raised.reported_risk.is_none());
    let expires = raised.expires_at_unix_ms.expect("expiresAtUnixMs");
    assert!(
        expires >= before + LONG_TIMEOUT_MS - 5_000 && expires <= after + LONG_TIMEOUT_MS + 1_000,
        "expires {expires} outside [{before}, {after}] + timeout"
    );
}

#[test]
fn m6_1_a04_reply_effect() {
    let (chan_fixture, mut hub, mut channel) = ready("m61a04", &[]);
    let raised = open_request(&mut hub, &chan_fixture.fixture);
    let operation = send_operation(
        &mut hub,
        "op-a04",
        &session(),
        reply(&raised, "ciao Claude"),
    );
    let deliver = channel.deliver(WAIT);
    assert_eq!(deliver["requestId"], json!(raised.request_id.as_str()));
    assert_eq!(deliver["text"], json!("ciao Claude"));
    channel.outcome(raised.request_id.as_str(), "written");
    signal(
        &activity(&chan_fixture.fixture),
        &chan_fixture.fixture.socket,
    );
    expect_succeeded(&expect_result(&mut hub, &operation));
    // Una richiesta decisa non produce `requestResolved`.
    assert!(
        next_resolved(&mut hub, QUIET).is_none(),
        "no requestResolved for a decided request"
    );
}

#[test]
fn m6_1_a05_reply_no_effect() {
    let (chan_fixture, mut hub, mut channel) = ready(
        "m61a05",
        &["--input-confirm-ms", &SHORT_CONFIRM_MS.to_string()],
    );
    let raised = open_request(&mut hub, &chan_fixture.fixture);
    let operation = send_operation(&mut hub, "op-a05", &session(), reply(&raised, "ciao"));
    let deliver = channel.deliver(WAIT);
    assert_eq!(deliver["requestId"], json!(raised.request_id.as_str()));
    channel.outcome(raised.request_id.as_str(), "written");
    let outcome = expect_result(&mut hub, &operation);
    expect_unknown(&outcome, UnknownOutcomeReason::NoAcknowledgement);
    // La richiesta è chiusa: una seconda decisione non è riprovabile.
    let again = send_operation(&mut hub, "op-a05b", &session(), reply(&raised, "di nuovo"));
    assert_eq!(
        expect_rejected(&mut hub, &again).code,
        ErrorCode::AlreadyResolved
    );
}

#[test]
fn m6_1_a06_reply_refused() {
    let (chan_fixture, mut hub, mut channel) = ready("m61a06", &[]);
    let raised = open_request(&mut hub, &chan_fixture.fixture);
    let operation = send_operation(&mut hub, "op-a06", &session(), reply(&raised, "ciao"));
    let _deliver = channel.deliver(WAIT);
    channel.outcome(raised.request_id.as_str(), "refused");
    let outcome = expect_result(&mut hub, &operation);
    expect_failed(&outcome, ErrorCode::TargetUnavailable);
}

#[test]
fn m6_1_a07_channel_lost_midway() {
    // Connessione chiusa dopo la cornice e prima dell'esito.
    let (chan_fixture, mut hub, mut channel) = ready("m61a07", &[]);
    let raised = open_request(&mut hub, &chan_fixture.fixture);
    let operation = send_operation(&mut hub, "op-a07", &session(), reply(&raised, "ciao"));
    let _deliver = channel.deliver(WAIT);
    drop(channel);
    let outcome = expect_result(&mut hub, &operation);
    expect_unknown(&outcome, UnknownOutcomeReason::ConnectionLost);
    drop(chan_fixture);
}

#[test]
fn m6_1_a07b_channel_silent() {
    // Connessione viva ma silenziosa oltre il budget dell'esito.
    let (chan_fixture, mut hub, mut channel) = ready("m61a07b", &[]);
    let raised = open_request(&mut hub, &chan_fixture.fixture);
    let operation = send_operation(&mut hub, "op-a07b", &session(), reply(&raised, "ciao"));
    let _deliver = channel.deliver(WAIT);
    let outcome = expect_result(&mut hub, &operation);
    expect_unknown(&outcome, UnknownOutcomeReason::RuntimeUnobservable);
}

#[test]
fn m6_1_a08_effect_before_outcome() {
    let (chan_fixture, mut hub, mut channel) = ready("m61a08", &[]);
    let raised = open_request(&mut hub, &chan_fixture.fixture);
    let operation = send_operation(&mut hub, "op-a08", &session(), reply(&raised, "ciao"));
    let _deliver = channel.deliver(WAIT);
    // L'effetto arriva prima dell'esito `written`, ma dopo la cornice.
    signal(
        &activity(&chan_fixture.fixture),
        &chan_fixture.fixture.socket,
    );
    thread::sleep(Duration::from_millis(100));
    channel.outcome(raised.request_id.as_str(), "written");
    expect_succeeded(&expect_result(&mut hub, &operation));
}

#[test]
fn m6_1_a09_wrong_kind() {
    let (chan_fixture, mut hub, _channel) = ready("m61a09", &[]);
    let raised = open_request(&mut hub, &chan_fixture.fixture);
    let approve = send_operation(
        &mut hub,
        "op-a09",
        &session(),
        OperationBody::Approve {
            request_id: raised.request_id.clone(),
            request_revision: raised.session_revision,
        },
    );
    assert_eq!(
        expect_rejected(&mut hub, &approve).code,
        ErrorCode::InvalidPayload
    );
    let reject = send_operation(
        &mut hub,
        "op-a09b",
        &session(),
        OperationBody::Reject {
            request_id: raised.request_id.clone(),
            request_revision: raised.session_revision,
            reason: Some("no".to_owned()),
        },
    );
    assert_eq!(
        expect_rejected(&mut hub, &reject).code,
        ErrorCode::InvalidPayload
    );
    let stop = send_operation(&mut hub, "op-a09c", &session(), OperationBody::Stop);
    assert_eq!(
        expect_rejected(&mut hub, &stop).code,
        ErrorCode::UnsupportedCapability
    );
    // `reply` per un'approvazione: tipo sbagliato. L'hook resta in attesa
    // della decisione finché la prova non lo termina.
    let mut payload = hook_payload("PermissionRequest", S1, &chan_fixture.fixture.root);
    payload["permission_mode"] = json!("default");
    payload["tool_name"] = json!("Bash");
    payload["tool_input"] = json!({ "command": "true", "description": "prova" });
    let mut hook = spawn_hook(&payload, &chan_fixture.fixture.socket);
    let approval = next_raised(&mut hub);
    assert_eq!(approval.kind, RequestKind::Approval);
    let reply_op = send_operation(&mut hub, "op-a09d", &session(), reply(&approval, "ciao"));
    assert_eq!(
        expect_rejected(&mut hub, &reply_op).code,
        ErrorCode::InvalidPayload
    );
    let _ = hook.kill();
    let _ = hook.wait();
}

/// Avvia l'hook reale senza attendere la fine: per le richieste di
/// approvazione, dove l'hook resta connesso in attesa della decisione.
fn spawn_hook(payload: &Value, socket: &Path) -> Child {
    let mut child = Command::new(HOOK)
        .env_clear()
        .env(HOOK_SOCKET_ENV, socket)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn hook");
    let mut stdin = child.stdin.take().expect("hook stdin");
    let payload = payload.to_string();
    thread::spawn(move || {
        let _ = stdin.write_all(payload.as_bytes());
    });
    child
}

#[test]
fn m6_1_a10_wrong_session() {
    // Sessione dell'operazione diversa da quella della richiesta.
    let (chan_fixture, mut hub, _channel) = ready("m61a10", &[]);
    let raised = open_request(&mut hub, &chan_fixture.fixture);
    let other = SessionId::new("cc:00000000-0000-4000-8000-000000000000:1:1").expect("session");
    let operation = send_operation(&mut hub, "op-a10", &other, reply(&raised, "ciao"));
    assert_eq!(
        expect_rejected(&mut hub, &operation).code,
        ErrorCode::InvalidPayload
    );
}

#[test]
fn m6_1_a13_expiry() {
    // La scadenza chiude una richiesta aperta senza coinvolgere l'hook, che
    // non è mai stato avviato: `requestResolved` `outcomeUnknown` e poi
    // `requestExpired` per una decisione tarda.
    let (chan_fixture, mut hub, _channel) = ready("m61a13", &["--decision-timeout-ms", "1000"]);
    let raised = open_request(&mut hub, &chan_fixture.fixture);
    let (closed, resolution) = next_resolved(&mut hub, WAIT).expect("requestResolved");
    assert_eq!(closed, raised.request_id);
    assert_eq!(resolution, RequestResolution::OutcomeUnknown);
    let operation = send_operation(&mut hub, "op-a13", &session(), reply(&raised, "ciao"));
    assert_eq!(
        expect_rejected(&mut hub, &operation).code,
        ErrorCode::RequestExpired
    );
}

#[test]
fn m6_1_a11_duplicate_request() {
    let (chan_fixture, mut hub, _channel) = ready("m61a11", &[]);
    let _raised = open_request(&mut hub, &chan_fixture.fixture);
    signal(&idle(&chan_fixture.fixture), &chan_fixture.fixture.socket);
    let second = hub.recv_matching(QUIET, |message| match message {
        AdapterMessage::RequestRaised(_) => Some(()),
        _ => None,
    });
    assert!(second.is_none(), "one request per execution");
}

#[test]
fn m6_1_a12_typed_in_terminal() {
    let (chan_fixture, mut hub, _channel) = ready("m61a12", &[]);
    let raised = open_request(&mut hub, &chan_fixture.fixture);
    signal(
        &activity(&chan_fixture.fixture),
        &chan_fixture.fixture.socket,
    );
    let (closed, resolution) = next_resolved(&mut hub, WAIT).expect("requestResolved");
    assert_eq!(closed, raised.request_id);
    assert_eq!(resolution, RequestResolution::Applied);
    let operation = send_operation(&mut hub, "op-a12", &session(), reply(&raised, "ciao"));
    assert_eq!(
        expect_rejected(&mut hub, &operation).code,
        ErrorCode::AlreadyResolved
    );
}

#[test]
fn m6_1_a14_channel_close_order() {
    let (chan_fixture, mut hub, channel) = ready("m61a14", &[]);
    let raised = open_request(&mut hub, &chan_fixture.fixture);
    // La chiusura del canale chiude la richiesta **senza attendere** una
    // discovery; solo dopo, la discovery toglie le capability.
    drop(channel);
    let (closed, resolution) = next_resolved(&mut hub, WAIT).expect("requestResolved");
    assert_eq!(closed, raised.request_id);
    assert_eq!(resolution, RequestResolution::Applied);
    let result = hub.discover();
    let (declared, missing) = entry_of(&result, &session());
    assert!(!declared.contains("receiveInput"), "{declared:?}");
    assert_eq!(
        missing.get("receiveInput"),
        Some(&UnavailableCapabilityReason::PreviewNotEnabled)
    );
    assert!(next_resolved(&mut hub, QUIET).is_none());
}

#[test]
fn m6_1_a15_session_end_order() {
    let (chan_fixture, mut hub, _channel) = ready("m61a15", &[]);
    let raised = open_request(&mut hub, &chan_fixture.fixture);
    signal(
        &hook_payload("SessionEnd", S1, &chan_fixture.fixture.root),
        &chan_fixture.fixture.socket,
    );
    let (closed, resolution) = next_resolved(&mut hub, WAIT).expect("requestResolved");
    assert_eq!(closed, raised.request_id);
    assert_eq!(resolution, RequestResolution::Applied);
    let result = hub.discover();
    // `SessionEnd` conclude l'esecuzione: la discovery non la elenca più
    // (M4), quindi non può più riportare `receiveInput` né `reply`.
    expect_absent(&result, &session());
    assert!(next_resolved(&mut hub, QUIET).is_none());
}

#[test]
fn m6_1_a16_detach_silent() {
    let (chan_fixture, mut hub, _channel) = ready("m61a16", &[]);
    let raised = open_request(&mut hub, &chan_fixture.fixture);
    hub.detach(&session());
    assert!(
        next_resolved(&mut hub, QUIET).is_none(),
        "detach closes without requestResolved"
    );
    let operation = send_operation(&mut hub, "op-a16", &session(), reply(&raised, "ciao"));
    assert_eq!(
        expect_rejected(&mut hub, &operation).code,
        ErrorCode::AlreadyResolved
    );
}

#[test]
fn m6_1_a17_duplicate_channel() {
    let (chan_fixture, mut hub, mut channel) = ready("m61a17", &[]);
    let mut second = UnixStream::connect(&chan_fixture.channel).expect("second connect");
    second
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("read timeout");
    write_frame(
        &mut second,
        json!({ "v": 1, "frame": "hello", "sessionId": S1, "pid": pid() })
            .to_string()
            .as_bytes(),
    )
    .expect("second hello");
    // La seconda connessione è chiusa dall'adapter.
    assert!(
        read_frame(&mut second).is_err(),
        "duplicate channel must be closed"
    );
    // La prima resta viva e riceve le consegne.
    let raised = open_request(&mut hub, &chan_fixture.fixture);
    let operation = send_operation(&mut hub, "op-a17", &session(), reply(&raised, "ciao"));
    let deliver = channel.deliver(WAIT);
    assert_eq!(deliver["requestId"], json!(raised.request_id.as_str()));
    channel.outcome(raised.request_id.as_str(), "refused");
    let outcome = expect_result(&mut hub, &operation);
    expect_failed(&outcome, ErrorCode::TargetUnavailable);
}

#[test]
fn m6_1_a18_channel_frames() {
    let chan_fixture = ChanFixture::new("m61a18");
    single_agent(&chan_fixture.fixture);
    let _hub = chan_fixture.start(&[]);
    assert!(
        wait_path(&chan_fixture.channel, true, WAIT),
        "channel socket bound"
    );
    let mode = fs::metadata(&chan_fixture.channel)
        .expect("socket metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "channel socket mode");

    // Hello malformato: connessione chiusa senza effetti.
    let mut bad = UnixStream::connect(&chan_fixture.channel).expect("connect");
    bad.set_read_timeout(Some(Duration::from_secs(2)))
        .expect("timeout");
    write_frame(&mut bad, b"{\"v\":1}").expect("bad hello");
    assert!(read_frame(&mut bad).is_err(), "malformed hello closes");

    // Cornice oltre il tetto: la lunghezza dichiarata lo chiude prima di
    // leggere il corpo.
    let mut huge = UnixStream::connect(&chan_fixture.channel).expect("connect");
    huge.set_read_timeout(Some(Duration::from_secs(2)))
        .expect("timeout");
    huge.write_all(&(100_000u32).to_be_bytes())
        .expect("length header");
    assert!(read_frame(&mut huge).is_err(), "oversized frame closes");
}

#[test]
fn m6_1_a19_forbidden_elicit() {
    let (chan_fixture, mut hub, _channel) = ready("m61a19", &[]);
    let mut payload = hook_payload("Notification", S1, &chan_fixture.fixture.root);
    payload["notification_type"] = json!("elicitation_dialog");
    signal(&payload, &chan_fixture.fixture.socket);
    let raised = hub.recv_matching(QUIET, |message| match message {
        AdapterMessage::RequestRaised(_) => Some(()),
        _ => None,
    });
    assert!(
        raised.is_none(),
        "elicitation_dialog must not open an input request"
    );
}

#[test]
fn m6_1_a20_launcher() {
    let tmp = TempDir::new("m61a20");
    let bin = tmp.subdir("bin");
    let fake = bin.join("claude");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{dir}/argv.log'\n\
         prev=''\nfor a in \"$@\"; do\n\
           if [ \"$prev\" = '--mcp-config' ]; then cp \"$a\" '{dir}/mcp.json'; printf '%s' \"$a\" > '{dir}/mcp.path'; fi\n\
           prev=\"$a\"\ndone\nexit 7\n",
        dir = tmp.path.display()
    );
    fs::write(&fake, script).expect("fake claude");
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).expect("chmod");
    let channel = tmp.join("c.sock");
    let plugin = tmp.subdir("plugin");
    let status = Command::new(LAUNCHER)
        .args([
            "--claude",
            fake.to_str().expect("path"),
            "--channel-socket",
            channel.to_str().expect("path"),
            "--plugin-dir",
            plugin.to_str().expect("path"),
            "--",
            "--permission-mode",
            "default",
        ])
        .env_clear()
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .status()
        .expect("launcher");
    assert_eq!(status.code(), Some(7), "child exit code propagated");
    let argv = fs::read_to_string(tmp.join("argv.log")).expect("argv log");
    assert!(
        argv.contains("--dangerously-load-development-channels server:totum"),
        "{argv}"
    );
    assert!(argv.contains("--plugin-dir"), "{argv}");
    assert!(argv.contains("--permission-mode default"), "{argv}");
    let session_id = argv
        .split_whitespace()
        .skip_while(|token| *token != "--session-id")
        .nth(1)
        .expect("session id in argv");
    assert_uuid_v4(session_id);
    let config: Value =
        serde_json::from_slice(&fs::read(tmp.join("mcp.json")).expect("mcp config")).expect("json");
    let server = &config["mcpServers"]["totum"];
    let command = PathBuf::from(server["command"].as_str().expect("command"));
    assert_eq!(
        command.canonicalize().expect("canonical command"),
        Path::new(CHANNEL_SERVER)
            .canonicalize()
            .expect("canonical channel server")
    );
    let args: Vec<&str> = server["args"]
        .as_array()
        .expect("args")
        .iter()
        .map(|arg| arg.as_str().expect("string arg"))
        .collect();
    assert_eq!(args[0], "--socket");
    assert_eq!(args[1], channel.to_str().expect("path"));
    assert_eq!(args[2], "--session-id");
    assert_eq!(args[3], session_id);
    // La configurazione temporanea è rimossa all'uscita.
    let path = fs::read_to_string(tmp.join("mcp.path")).expect("mcp path");
    assert!(!Path::new(&path).exists(), "temporary config removed");
}

fn assert_uuid_v4(value: &str) {
    assert_eq!(value.len(), 36, "{value}");
    for (index, byte) in value.bytes().enumerate() {
        match index {
            8 | 13 | 18 | 23 => assert_eq!(byte, b'-', "{value}"),
            _ => assert!(
                byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase(),
                "{value}"
            ),
        }
    }
    assert_eq!(&value[14..15], "4", "{value}");
}

/// Server di canale reale con un adapter finto dall'altro lato.
struct ChannelServer {
    child: Child,
    lines: Receiver<String>,
}

impl ChannelServer {
    fn spawn(socket: &Path) -> Self {
        let mut child = Command::new(CHANNEL_SERVER)
            .args([
                "--socket",
                socket.to_str().expect("path"),
                "--session-id",
                S1,
            ])
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn channel server");
        let stdout = child.stdout.take().expect("stdout");
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self { child, lines }
    }

    fn request(&mut self, value: Value) {
        let stdin = self.child.stdin.as_mut().expect("stdin");
        writeln!(stdin, "{value}").expect("write request");
        stdin.flush().expect("flush request");
    }

    fn next_line(&mut self, timeout: Duration) -> Value {
        let line = self.lines.recv_timeout(timeout).expect("protocol line");
        serde_json::from_str(&line).expect("json line")
    }
}

#[test]
fn m6_1_a21_channel_server_protocol() {
    let tmp = TempDir::new("m61a21");
    let dir = tmp.subdir("s");
    let socket = dir.join("c.sock");
    let listener = UnixListener::bind(&socket).expect("listener");
    listener.set_nonblocking(true).expect("nonblocking");
    let mut server = ChannelServer::spawn(&socket);
    let (mut adapter, _) = accept_stream(&listener, WAIT).expect("adapter side");
    let hello: Value =
        serde_json::from_slice(&read_frame(&mut adapter).expect("hello")).expect("json hello");
    assert_eq!(hello["v"], json!(1));
    assert_eq!(hello["frame"], json!("hello"));
    assert_eq!(hello["sessionId"], json!(S1));
    assert_eq!(hello["pid"], json!(pid()));

    server.request(json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "protocolVersion": "2026-07-28", "capabilities": {},
                    "clientInfo": { "name": "prova", "version": "0" } }
    }));
    let init = server.next_line(WAIT);
    assert_eq!(init["id"], json!(1));
    assert_ne!(
        init["result"]["protocolVersion"],
        json!("2026-07-28"),
        "the preview revision is never negotiated"
    );
    assert!(
        init["result"]["capabilities"]["experimental"]["claude/channel"].is_object(),
        "{init}"
    );
    server.request(json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }));
    let pong = server.next_line(WAIT);
    assert_eq!(pong["id"], json!(2));
    assert_eq!(pong["result"], json!({}));
    server.request(json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }));
    let missing = server.next_line(WAIT);
    assert_eq!(missing["id"], json!(3));
    assert_eq!(missing["error"]["code"], json!(-32601));

    // Una consegna produce la notifica, con meta di soli identificatori.
    write_frame(
        &mut adapter,
        json!({ "v": 1, "frame": "deliver", "requestId": "cc-i-1", "text": "ciao" })
            .to_string()
            .as_bytes(),
    )
    .expect("deliver");
    let notification = server.next_line(WAIT);
    assert_eq!(
        notification["method"],
        json!("notifications/claude/channel")
    );
    assert_eq!(notification["params"]["content"], json!("ciao"));
    for key in notification["params"]["meta"]
        .as_object()
        .expect("meta object")
        .keys()
    {
        assert!(
            !key.is_empty()
                && key
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'),
            "identifier-only meta key: {key}"
        );
    }
    let outcome: Value =
        serde_json::from_slice(&read_frame(&mut adapter).expect("outcome")).expect("json");
    assert_eq!(outcome["frame"], json!("outcome"));
    assert_eq!(outcome["requestId"], json!("cc-i-1"));
    assert_eq!(outcome["status"], json!("written"));

    // Una cornice malformata chiude solo la connessione: MCP resta vivo.
    write_frame(&mut adapter, b"not json").expect("malformed frame");
    assert!(
        read_frame(&mut adapter).is_err(),
        "malformed frame closes the channel connection"
    );
    server.request(json!({ "jsonrpc": "2.0", "id": 4, "method": "ping" }));
    let pong = server.next_line(WAIT);
    assert_eq!(pong["id"], json!(4));

    drop(server.child.stdin.take());
    let status = server.child.wait().expect("channel server exit");
    assert_eq!(status.code(), Some(0));
}

#[test]
fn m6_1_a21b_channel_server_without_adapter() {
    let tmp = TempDir::new("m61a21b");
    let missing = tmp.join("absent.sock");
    let mut child = Command::new(CHANNEL_SERVER)
        .args([
            "--socket",
            missing.to_str().expect("path"),
            "--session-id",
            S1,
        ])
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn channel server");
    let mut stdin = child.stdin.take().expect("stdin");
    writeln!(
        stdin,
        "{}",
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "protocolVersion": "2025-06-18", "capabilities": {},
                            "clientInfo": { "name": "prova", "version": "0" } } })
    )
    .expect("initialize");
    drop(stdin);
    let output = child.wait_with_output().expect("exit");
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8(output.stdout).expect("utf-8");
    let first: Value = serde_json::from_str(text.lines().next().expect("line")).expect("json");
    assert_eq!(first["id"], json!(1));
    assert_eq!(first["result"]["protocolVersion"], json!("2025-06-18"));
}

fn accept_stream(
    listener: &UnixListener,
    timeout: Duration,
) -> Option<(UnixStream, std::os::unix::net::SocketAddr)> {
    let deadline = Instant::now() + timeout;
    loop {
        match listener.accept() {
            Ok((stream, address)) => {
                stream.set_nonblocking(false).expect("blocking");
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .expect("read timeout");
                return Some((stream, address));
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return None;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("accept failed: {error}"),
        }
    }
}

#[test]
fn m6_1_a22_reply_text_max() {
    let (chan_fixture, mut hub, mut channel) = ready("m61a22", &[]);
    let raised = open_request(&mut hub, &chan_fixture.fixture);
    // 4096 caratteri da 4 byte: 16 KiB di testo nella cornice.
    let text = "\u{1D11E}".repeat(4096);
    let operation = send_operation(&mut hub, "op-a22", &session(), reply(&raised, &text));
    let deliver = channel.deliver(WAIT);
    assert_eq!(deliver["text"], json!(text));
    channel.outcome(raised.request_id.as_str(), "refused");
    let outcome = expect_result(&mut hub, &operation);
    expect_failed(&outcome, ErrorCode::TargetUnavailable);
}

#[test]
fn m6_1_a23_no_channel_argument() {
    let fixture = Fixture::new("m61a23");
    single_agent(&fixture);
    let mut hub = Hub::start(&fixture.args());
    let wanted = session();
    let result = hub.discover();
    assert!(ids(&result).contains(wanted.as_str()));
    hub.attach(&wanted);
    signal(
        &hook_payload("SessionStart", S1, &fixture.root),
        &fixture.socket,
    );
    let deadline = Instant::now() + WAIT;
    loop {
        let result = hub.discover();
        let (declared, missing) = entry_of(&result, &wanted);
        if declared.contains("receiveApproval") {
            assert_eq!(
                missing.get("receiveInput"),
                Some(&UnavailableCapabilityReason::PreviewNotEnabled)
            );
            break;
        }
        assert!(Instant::now() < deadline, "session never prepared");
        thread::sleep(Duration::from_millis(50));
    }
    signal(&idle(&fixture), &fixture.socket);
    let raised = hub.recv_matching(QUIET, |message| match message {
        AdapterMessage::RequestRaised(_) => Some(()),
        _ => None,
    });
    assert!(raised.is_none(), "no input request without a channel");
}

#[test]
fn m6_1_a24_arguments() {
    let fixture = Fixture::new("m61a24");
    // Percorso relativo del canale.
    let mut args = fixture.args();
    args.push("--channel-socket".into());
    args.push("relative/c.sock".into());
    let mut child = Hub::spawn(&args);
    assert_eq!(
        child.wait().expect("exit").code(),
        Some(2),
        "relative channel socket"
    );
    // Finestra di conferma fuori intervallo.
    let mut args = fixture.args();
    args.push("--channel-socket".into());
    args.push(fixture.tmp.join("c.sock").into());
    args.push("--input-confirm-ms".into());
    args.push("50".into());
    let mut child = Hub::spawn(&args);
    assert_eq!(
        child.wait().expect("exit").code(),
        Some(2),
        "input confirmation window out of range"
    );
}

/// Legge e scarta un EOF atteso entro il timeout.
#[allow(dead_code)]
fn expect_closed(stream: &mut UnixStream, timeout: Duration) {
    stream
        .set_read_timeout(Some(timeout))
        .expect("read timeout");
    let mut byte = [0u8; 1];
    assert_eq!(stream.read(&mut byte).unwrap_or(0), 0, "expected EOF");
}
