//! Prove di accettazione di M5 (`docs/plans/mvp-m5-claude-code-decisions.md`).
//! Non modificarle durante l'implementazione: se una sembra sbagliata, va
//! segnalato nel rapporto e lo decide la revisione.
#![cfg(any(target_os = "macos", target_os = "linux"))]

mod support;

use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use support::*;
use totum_contract::error::ErrorCode;
use totum_contract::frame::{read_frame, write_frame};
use totum_contract::ids::{OperationId, RequestId, SessionId};
use totum_contract::message::AdapterMessage;
use totum_contract::surface_b::RequestKind;
use totum_contract::surface_c::{
    Operation, OperationBody, OperationOutcome, RequestRaised, RequestResolution, SessionEventKind,
    SessionState, UnavailableCapabilityReason, UnknownOutcomeReason,
};

const S1: &str = "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01";
const T0: u64 = 1_796_398_588_002;
const COMMAND: &str = "printf totum-m5 > effect.txt";
const DESCRIPTION: &str = "Bash: printf totum-m5 > effect.txt";
/// Impronta di riferimento della specifica, sezione «Impronta».
const DIGEST: &str = "fef624c22d0aff5a51a7d5e4fa2771016cc2149e8ab40c452409d9ad45f3c1b5";
/// Stessa forma con il comando `printf other > effect.txt`.
const DIGEST_OTHER: &str = "2fc09152bb5048805e228e8c5aa97a47853aa4d12ce0533f9dc464f477c2a9b5";
/// Scadenza della decisione delle prove che non la esercitano.
const LONG_TIMEOUT_MS: u64 = 60_000;

fn pid() -> u32 {
    std::process::id()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn args_with_timeout(fixture: &Fixture, timeout_ms: u64) -> Vec<std::ffi::OsString> {
    let mut args = fixture.args();
    args.push("--decision-timeout-ms".into());
    args.push(timeout_ms.to_string().into());
    args
}

/// Una sola esecuzione attribuibile all'hook (PID del processo di prova),
/// scoperta e collegata.
fn attached(tag: &str, timeout_ms: u64) -> (Fixture, Hub, SessionId) {
    let fixture = Fixture::new(tag);
    fixture
        .claude
        .set_agents(&json!([agent(S1, pid(), T0, &fixture.root, Some("busy"))]));
    let mut hub = Hub::start(&args_with_timeout(&fixture, timeout_ms));
    let session = totum_session(S1, pid(), T0);
    let result = hub.discover();
    assert!(
        result.sessions.iter().any(|s| s.session_id == session),
        "session discovered"
    );
    hub.attach(&session);
    prepare(&fixture, &mut hub, &session);
    (fixture, hub, session)
}

/// Un segnale del plugin, poi una discovery che riporti all'hub le capability
/// delle approvazioni come disponibili (specifica, «Apertura della
/// richiesta»), poi via gli eventi prodotti dal segnale.
fn prepare(fixture: &Fixture, hub: &mut Hub, session: &SessionId) {
    signal(
        &hook_payload("SessionStart", S1, &fixture.root),
        &fixture.socket,
    );
    let deadline = Instant::now() + WAIT;
    while !approvals_available(&hub.discover(), session) {
        assert!(Instant::now() < deadline, "session never prepared");
        thread::sleep(Duration::from_millis(50));
    }
    while hub.next_event(QUIET).is_some() {}
}

fn approvals_available(
    result: &totum_contract::surface_c::DiscoveryResult,
    session: &SessionId,
) -> bool {
    result
        .sessions
        .iter()
        .find(|s| &s.session_id == session)
        .is_some_and(|entry| {
            let declared: BTreeSet<&str> = entry
                .declared_capabilities
                .iter()
                .map(|c| c.as_str())
                .collect();
            declared.contains("receiveApproval") && declared.contains("decideApproval")
        })
}

/// Payload `PermissionRequest` come lo scrive Claude Code.
fn permission_payload(cwd: &Path, command: &str) -> Value {
    let mut payload = hook_payload("PermissionRequest", S1, cwd);
    payload["permission_mode"] = json!("default");
    payload["tool_name"] = json!("Bash");
    payload["tool_input"] = json!({ "command": command, "description": "Write effect" });
    payload
}

/// Avvia l'hook reale senza attenderne la fine; stdin viene scritto e chiuso.
fn spawn_hook(payload: &[u8], socket: Option<&Path>) -> Child {
    let mut command = Command::new(HOOK);
    command
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(socket) = socket {
        command.env(HOOK_SOCKET_ENV, socket);
    }
    let mut child = command.spawn().expect("spawn hook");
    let mut stdin = child.stdin.take().expect("hook stdin");
    let payload = payload.to_vec();
    thread::spawn(move || {
        let _ = stdin.write_all(&payload);
    });
    child
}

/// Attende la fine dell'hook entro `timeout`; altrimenti lo termina e fallisce.
fn finish(mut child: Child, timeout: Duration) -> Output {
    let deadline = Instant::now() + timeout;
    loop {
        if child.try_wait().expect("try_wait hook").is_some() {
            return child.wait_with_output().expect("hook output");
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("hook still running after {timeout:?}");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn assert_running(child: &mut Child) {
    assert!(
        child.try_wait().expect("try_wait hook").is_none(),
        "hook must still be waiting for a decision"
    );
}

fn decision_of(output: &Output) -> Value {
    assert_eq!(output.status.code(), Some(0), "hook exits 0");
    assert!(output.stderr.is_empty(), "hook must not write stderr");
    let text = String::from_utf8(output.stdout.clone()).expect("utf-8 stdout");
    assert_eq!(
        text.trim_end_matches('\n').lines().count(),
        1,
        "one line: {text:?}"
    );
    serde_json::from_str(text.trim_end()).expect("json decision")
}

fn allow_json() -> Value {
    json!({
        "hookSpecificOutput": {
            "hookEventName": "PermissionRequest",
            "decision": { "behavior": "allow" }
        }
    })
}

fn deny_json(message: &str) -> Value {
    json!({
        "hookSpecificOutput": {
            "hookEventName": "PermissionRequest",
            "decision": { "behavior": "deny", "message": message, "interrupt": false }
        }
    })
}

fn next_raised(hub: &mut Hub) -> RequestRaised {
    hub.recv_matching(WAIT, |m| match m {
        AdapterMessage::RequestRaised(r) => Some(r.clone()),
        _ => None,
    })
    .expect("requestRaised within the deadline")
}

fn next_resolved(hub: &mut Hub, timeout: Duration) -> Option<(RequestId, RequestResolution)> {
    hub.recv_matching(timeout, |m| match m {
        AdapterMessage::RequestResolved(r) => Some((r.request_id.clone(), r.resolution)),
        _ => None,
    })
}

fn approval_revision(hub: &mut Hub) -> u64 {
    let event = hub.next_event(WAIT).expect("sessionEvent approval");
    match &event.event {
        SessionEventKind::Updated { state, .. } => {
            assert_eq!(*state, SessionState::Approval);
        }
        other => panic!("expected updated, got {other:?}"),
    }
    event.revision
}

fn send_decision(hub: &mut Hub, id: &str, session: &SessionId, body: OperationBody) -> OperationId {
    let operation_id = OperationId::new(id).unwrap();
    hub.send(AdapterMessage::Operation(Operation {
        operation_id: operation_id.clone(),
        session_id: session.clone(),
        expires_at_unix_ms: None,
        operation: body,
    }));
    operation_id
}

fn approve(request: &RequestId) -> OperationBody {
    OperationBody::Approve {
        request_id: request.clone(),
        request_revision: 1,
    }
}

fn reject(request: &RequestId, reason: Option<&str>) -> OperationBody {
    OperationBody::Reject {
        request_id: request.clone(),
        request_revision: 1,
        reason: reason.map(str::to_owned),
    }
}

/// Attende `operationAccepted` e poi `operationResult` per l'operazione.
///
/// Da C2 la conferma della consegna non osserva l'effetto: l'esito è
/// `outcomeUnknown` con motivo `runtimeUnobservable`, e la richiesta resta in
/// attesa del `PostToolUse` che la correggerà in `applied`.
fn expect_unobservable(hub: &mut Hub, operation: &OperationId) {
    let accepted = hub.recv_matching(WAIT, |m| match m {
        AdapterMessage::OperationAccepted(a) if &a.operation_id == operation => Some(()),
        AdapterMessage::OperationRejected(r) if &r.operation_id == operation => {
            panic!("operation rejected: {r:?}")
        }
        _ => None,
    });
    assert!(accepted.is_some(), "operationAccepted");
    let outcome = hub
        .recv_matching(WAIT, |m| match m {
            AdapterMessage::OperationResult(r) if &r.operation_id == operation => {
                Some(r.outcome.clone())
            }
            _ => None,
        })
        .expect("operationResult");
    assert_eq!(
        outcome,
        OperationOutcome::OutcomeUnknown {
            reason: UnknownOutcomeReason::RuntimeUnobservable,
        },
        "la conferma dell'hook non dimostra l'esecuzione (C2)"
    );
}

fn expect_rejected(hub: &mut Hub, operation: &OperationId, code: ErrorCode) {
    let error = hub
        .recv_matching(WAIT, |m| match m {
            AdapterMessage::OperationRejected(r) if &r.operation_id == operation => {
                Some(r.error.clone())
            }
            AdapterMessage::OperationAccepted(a) if &a.operation_id == operation => {
                panic!("operation must not be accepted")
            }
            _ => None,
        })
        .expect("operationRejected");
    assert_eq!(error.code, code);
    assert!(!error.retryable, "{code:?} is not retryable");
}

fn expect_no_resolved(hub: &mut Hub) {
    if let Some(found) = next_resolved(hub, QUIET) {
        panic!("unexpected requestResolved: {found:?}");
    }
}

/// Accetta una connessione dal socket finto entro `WAIT`.
fn accept(listener: &UnixListener) -> UnixStream {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).unwrap();
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                return stream;
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "no connection from the hook");
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("accept failed: {error}"),
        }
    }
}

fn read_json_frame(stream: &mut UnixStream) -> Value {
    let bytes = read_frame(stream).expect("frame from the hook");
    serde_json::from_slice(&bytes).expect("json frame")
}

/// Cornice di richiesta inviata dall'hook per un payload grezzo.
fn hook_request_frame(payload: &[u8], tag: &str) -> Value {
    let tmp = TempDir::new(tag);
    let socket = tmp.join("h.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let child = spawn_hook(payload, Some(&socket));
    let mut stream = accept(&listener);
    let frame = read_json_frame(&mut stream);
    drop(stream);
    let output = finish(child, WAIT);
    assert_hook_silent(&output);
    frame
}

fn description_for(tool: &str, input: Value, tag: &str) -> String {
    let tmp = TempDir::new(tag);
    let mut payload = hook_payload("PermissionRequest", S1, &tmp.path);
    payload["tool_name"] = json!(tool);
    payload["tool_input"] = input;
    let frame = hook_request_frame(payload.to_string().as_bytes(), tag);
    frame["action"]["description"]
        .as_str()
        .expect("description")
        .to_owned()
}

#[test]
fn m5_a01_capabilities() {
    let fixture = Fixture::new("m5a01");
    fixture
        .claude
        .set_agents(&json!([agent(S1, pid(), T0, &fixture.root, Some("busy"))]));
    let mut hub = fixture.start();
    let declared: Vec<&str> = hub
        .hello
        .declared_capabilities
        .iter()
        .map(|c| c.as_str())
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
    let session = totum_session(S1, pid(), T0);
    let result = hub.discover();
    let entry = result
        .sessions
        .iter()
        .find(|s| s.session_id == session)
        .expect("session");
    for capability in ["receiveApproval", "decideApproval"] {
        let reason = entry
            .unavailable_capabilities
            .iter()
            .find(|u| u.capability.as_str() == capability)
            .map(|u| u.reason);
        assert_eq!(
            reason,
            Some(UnavailableCapabilityReason::SessionNotPrepared),
            "{capability} before any hook signal"
        );
    }
    // Un segnale dello stesso processo dimostra che il plugin è caricato.
    signal(
        &hook_payload("PreToolUse", S1, &fixture.root),
        &fixture.socket,
    );
    let deadline = Instant::now() + WAIT;
    loop {
        let result = hub.discover();
        let entry = result
            .sessions
            .iter()
            .find(|s| s.session_id == session)
            .expect("session");
        let declared: BTreeSet<&str> = entry
            .declared_capabilities
            .iter()
            .map(|c| c.as_str())
            .collect();
        let missing: BTreeSet<&str> = entry
            .unavailable_capabilities
            .iter()
            .map(|u| u.capability.as_str())
            .collect();
        if declared.contains("receiveApproval") && declared.contains("decideApproval") {
            assert!(!missing.contains("receiveApproval"), "{missing:?}");
            assert!(!missing.contains("decideApproval"), "{missing:?}");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "approval capabilities never became available: {declared:?}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn m5_a02_raised() {
    let (fixture, mut hub, session) = attached("m5a02", LONG_TIMEOUT_MS);
    let before = now_ms();
    let mut child = spawn_hook(
        permission_payload(&fixture.root, COMMAND)
            .to_string()
            .as_bytes(),
        Some(&fixture.socket),
    );
    let revision = approval_revision(&mut hub);
    let raised = next_raised(&mut hub);
    let after = now_ms();
    assert_eq!(raised.session_id, session);
    assert_eq!(raised.kind, RequestKind::Approval);
    assert_eq!(raised.action.description, DESCRIPTION);
    assert_eq!(raised.action.digest.as_str(), DIGEST);
    assert_eq!(raised.session_revision, revision);
    assert!(raised.explanation.is_none());
    assert!(raised.reported_risk.is_none());
    let expires = raised.expires_at_unix_ms.expect("expiresAtUnixMs");
    assert!(
        expires >= before + LONG_TIMEOUT_MS && expires <= after + LONG_TIMEOUT_MS + 1_000,
        "expires {expires} outside [{before}, {after}] + timeout"
    );
    thread::sleep(QUIET);
    assert_running(&mut child);
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn m5_a03_approve() {
    let (fixture, mut hub, session) = attached("m5a03", LONG_TIMEOUT_MS);
    let child = spawn_hook(
        permission_payload(&fixture.root, COMMAND)
            .to_string()
            .as_bytes(),
        Some(&fixture.socket),
    );
    let raised = next_raised(&mut hub);
    let operation = send_decision(&mut hub, "op-a03", &session, approve(&raised.request_id));
    expect_unobservable(&mut hub, &operation);
    let output = finish(child, WAIT);
    assert_eq!(decision_of(&output), allow_json());
    expect_no_resolved(&mut hub);
}

#[test]
fn m5_a04_reject_reason() {
    let (fixture, mut hub, session) = attached("m5a04", LONG_TIMEOUT_MS);
    let child = spawn_hook(
        permission_payload(&fixture.root, COMMAND)
            .to_string()
            .as_bytes(),
        Some(&fixture.socket),
    );
    let raised = next_raised(&mut hub);
    let operation = send_decision(
        &mut hub,
        "op-a04",
        &session,
        reject(&raised.request_id, Some("Not now")),
    );
    expect_unobservable(&mut hub, &operation);
    let output = finish(child, WAIT);
    assert_eq!(decision_of(&output), deny_json("Not now"));
}

#[test]
fn m5_a05_reject_default() {
    let (fixture, mut hub, session) = attached("m5a05", LONG_TIMEOUT_MS);
    let child = spawn_hook(
        permission_payload(&fixture.root, COMMAND)
            .to_string()
            .as_bytes(),
        Some(&fixture.socket),
    );
    let raised = next_raised(&mut hub);
    let operation = send_decision(
        &mut hub,
        "op-a05",
        &session,
        reject(&raised.request_id, None),
    );
    expect_unobservable(&mut hub, &operation);
    let output = finish(child, WAIT);
    assert_eq!(decision_of(&output), deny_json("Denied by Totum"));
}

#[test]
fn m5_a06_hook_gone() {
    let (fixture, mut hub, session) = attached("m5a06", LONG_TIMEOUT_MS);
    let mut child = spawn_hook(
        permission_payload(&fixture.root, COMMAND)
            .to_string()
            .as_bytes(),
        Some(&fixture.socket),
    );
    let raised = next_raised(&mut hub);
    // Claude Code annulla l'hook, per esempio dopo una risposta nel terminale.
    child.kill().unwrap();
    child.wait().unwrap();
    let (request, resolution) = next_resolved(&mut hub, WAIT).expect("requestResolved");
    assert_eq!(request, raised.request_id);
    assert_eq!(resolution, RequestResolution::Applied);
    let operation = send_decision(&mut hub, "op-a06", &session, approve(&raised.request_id));
    expect_rejected(&mut hub, &operation, ErrorCode::AlreadyResolved);
}

#[test]
fn m5_a07_later_signal() {
    let (fixture, mut hub, session) = attached("m5a07", LONG_TIMEOUT_MS);
    let mut child = spawn_hook(
        permission_payload(&fixture.root, COMMAND)
            .to_string()
            .as_bytes(),
        Some(&fixture.socket),
    );
    let raised = next_raised(&mut hub);
    // `PreToolUse` può arrivare con il dialogo ancora aperto: non chiude.
    signal(
        &hook_payload("PreToolUse", S1, &fixture.root),
        &fixture.socket,
    );
    expect_no_resolved(&mut hub);
    assert_running(&mut child);
    // `PostToolUse` dimostra che il dialogo non è più aperto.
    signal(
        &hook_payload("PostToolUse", S1, &fixture.root),
        &fixture.socket,
    );
    let (request, resolution) = next_resolved(&mut hub, WAIT).expect("requestResolved");
    assert_eq!(request, raised.request_id);
    assert_eq!(resolution, RequestResolution::Applied);
    assert_hook_silent(&finish(child, WAIT));
    let operation = send_decision(&mut hub, "op-a07", &session, approve(&raised.request_id));
    expect_rejected(&mut hub, &operation, ErrorCode::AlreadyResolved);
}

#[test]
fn m5_a08_timeout() {
    let (fixture, mut hub, session) = attached("m5a08", 1_500);
    let started = Instant::now();
    let child = spawn_hook(
        permission_payload(&fixture.root, COMMAND)
            .to_string()
            .as_bytes(),
        Some(&fixture.socket),
    );
    let raised = next_raised(&mut hub);
    let (request, resolution) = next_resolved(&mut hub, WAIT).expect("requestResolved");
    assert!(
        started.elapsed() >= Duration::from_millis(1_400),
        "closed before the deadline: {:?}",
        started.elapsed()
    );
    assert_eq!(request, raised.request_id);
    assert_eq!(resolution, RequestResolution::OutcomeUnknown);
    assert_hook_silent(&finish(child, WAIT));
    let operation = send_decision(&mut hub, "op-a08", &session, approve(&raised.request_id));
    expect_rejected(&mut hub, &operation, ErrorCode::RequestExpired);
}

#[test]
fn m5_a09_totum_down() {
    let tmp = TempDir::new("m5a09");
    let payload = permission_payload(&tmp.path, COMMAND);
    let (output, elapsed) = run_hook(payload.to_string().as_bytes(), Some(&tmp.join("none.sock")));
    assert_hook_silent(&output);
    assert!(elapsed < Duration::from_secs(1), "took {elapsed:?}");
    let (output, _) = run_hook(payload.to_string().as_bytes(), None);
    assert_hook_silent(&output);
}

#[test]
fn m5_a10_shutdown() {
    let (fixture, mut hub, _session) = attached("m5a10", LONG_TIMEOUT_MS);
    let child = spawn_hook(
        permission_payload(&fixture.root, COMMAND)
            .to_string()
            .as_bytes(),
        Some(&fixture.socket),
    );
    let _raised = next_raised(&mut hub);
    hub.shutdown();
    assert_hook_silent(&finish(child, WAIT));
    assert!(hub.wait_exit(WAIT).is_some(), "adapter exits");
}

#[test]
fn m5_a11_not_attached() {
    // Sessione scoperta ma non collegata. Da M7-C1 una richiesta di
    // un'esecuzione che può ancora essere collegata si trattiene fino
    // all'`Attach` (prove `m7_c1_a01`–`a03`): qui l'esecuzione è conclusa, non
    // può più esserlo, e la connessione si chiude subito senza decisione.
    let fixture = Fixture::new("m5a11");
    fixture
        .claude
        .set_agents(&json!([agent(S1, pid(), T0, &fixture.root, Some("busy"))]));
    let mut hub = Hub::start(&args_with_timeout(&fixture, LONG_TIMEOUT_MS));
    let _ = hub.discover();
    signal(
        &hook_payload("SessionEnd", S1, &fixture.root),
        &fixture.socket,
    );
    let started = Instant::now();
    let child = spawn_hook(
        permission_payload(&fixture.root, COMMAND)
            .to_string()
            .as_bytes(),
        Some(&fixture.socket),
    );
    assert_hook_silent(&finish(child, WAIT));
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "took {:?}",
        started.elapsed()
    );
    // Sessione collegata ma `cwd` fuori dalla radice osservata.
    let (fixture, mut attached_hub, _session) = attached("m5a11b", LONG_TIMEOUT_MS);
    let outside = fixture.tmp.subdir("outside");
    let started = Instant::now();
    let child = spawn_hook(
        permission_payload(&outside, COMMAND).to_string().as_bytes(),
        Some(&fixture.socket),
    );
    assert_hook_silent(&finish(child, WAIT));
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "took {:?}",
        started.elapsed()
    );
    for hub in [&mut hub, &mut attached_hub] {
        let raised = hub.recv_matching(QUIET, |m| match m {
            AdapterMessage::RequestRaised(r) => Some(r.clone()),
            _ => None,
        });
        assert!(raised.is_none(), "no requestRaised: {raised:?}");
    }
}

#[test]
fn m5_a12_minimization() {
    let tmp = TempDir::new("m5a12");
    let secret = "SECRET-MARKER-5c1d";
    let mut payload = permission_payload(&tmp.path, COMMAND);
    payload["tool_input"]["description"] = json!(secret);
    payload["permission_suggestions"] =
        json!([{ "type": "addRules", "rules": [{ "toolName": "Bash", "ruleContent": secret }] }]);
    payload["transcript_path"] = json!(format!("/x/{secret}.jsonl"));
    let frame = hook_request_frame(payload.to_string().as_bytes(), "m5a12f");
    let text = frame.to_string();
    assert!(!text.contains("SECRET"), "content leaked: {text}");
    let keys: BTreeSet<&str> = frame
        .as_object()
        .unwrap()
        .keys()
        .map(|k| k.as_str())
        .collect();
    let expected: BTreeSet<&str> = ["v", "event", "sessionId", "pid", "cwd", "action"].into();
    assert_eq!(keys, expected);
    let action_keys: BTreeSet<&str> = frame["action"]
        .as_object()
        .expect("action object")
        .keys()
        .map(|k| k.as_str())
        .collect();
    assert_eq!(action_keys, ["description", "digest"].into());
    assert_eq!(frame["v"], json!(1));
    assert_eq!(frame["event"], json!("PermissionRequest"));
    assert_eq!(frame["pid"], json!(pid()));
    assert_eq!(frame["action"]["description"], json!(DESCRIPTION));
    let digest = frame["action"]["digest"].as_str().unwrap();
    assert_eq!(digest.len(), 64);
    assert!(
        digest
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    );
}

#[test]
fn m5_a13_digest_canonical() {
    let tmp = TempDir::new("m5a13");
    let cwd = tmp.path.display().to_string();
    // Chiavi di `tool_input` in ordine inverso rispetto alla forma canonica:
    // il payload si scrive a mano perché `json!` le ordinerebbe.
    let raw = |command: &str| {
        format!(
            "{{\"hook_event_name\":\"PermissionRequest\",\"session_id\":\"{S1}\",\"cwd\":\"{cwd}\",\"transcript_path\":\"/nonexistent\",\"tool_name\":\"Bash\",\"tool_input\":{{\"description\":\"Write effect\",\"command\":\"{command}\"}}}}"
        )
    };
    let first = hook_request_frame(raw(COMMAND).as_bytes(), "m5a13a");
    assert_eq!(first["action"]["digest"], json!(DIGEST));
    let second = hook_request_frame(raw("printf other > effect.txt").as_bytes(), "m5a13b");
    assert_eq!(second["action"]["digest"], json!(DIGEST_OTHER));
}

#[test]
fn m5_a14_description() {
    assert_eq!(
        description_for("Bash", json!({ "command": "echo a\nb\tc\r" }), "m5a14a"),
        "Bash: echo a b c "
    );
    // Troncamento con inizio e fine visibili: 190 caratteri, `…`, 65 caratteri.
    let command = format!("{}{}", "a".repeat(200), "b".repeat(200));
    let long = description_for("Bash", json!({ "command": command }), "m5a14b");
    assert_eq!(long.chars().count(), 256);
    assert_eq!(
        long,
        format!("Bash: {}…{}", "a".repeat(184), "b".repeat(65))
    );
    // Gli spazi consecutivi si riducono a uno: il riempimento non nasconde la
    // coda del comando.
    let padded = format!("echo ok{}; rm -rf ~", " ".repeat(300));
    assert_eq!(
        description_for("Bash", json!({ "command": padded }), "m5a14f"),
        "Bash: echo ok ; rm -rf ~"
    );
    let padded = format!("echo ok{}; rm -rf ~", "\u{00A0}".repeat(300));
    assert_eq!(
        description_for("Bash", json!({ "command": padded }), "m5a14g"),
        "Bash: echo ok ; rm -rf ~"
    );
    assert_eq!(
        description_for(
            "Write",
            json!({ "file_path": "/tmp/a.txt", "content": "zzz" }),
            "m5a14c"
        ),
        "Write: /tmp/a.txt"
    );
    assert_eq!(
        description_for("Glob", json!({ "pattern": "*.rs" }), "m5a14d"),
        "Glob: {\"pattern\":\"*.rs\"}"
    );
    assert_eq!(
        description_for("Bash", json!({ "command": 7 }), "m5a14e"),
        "Bash: {\"command\":7}"
    );
}

#[test]
fn m5_a15_two_requests() {
    let (fixture, mut hub, session) = attached("m5a15", LONG_TIMEOUT_MS);
    let first = spawn_hook(
        permission_payload(&fixture.root, COMMAND)
            .to_string()
            .as_bytes(),
        Some(&fixture.socket),
    );
    let raised_first = next_raised(&mut hub);
    let mut second = spawn_hook(
        permission_payload(&fixture.root, "printf other > effect.txt")
            .to_string()
            .as_bytes(),
        Some(&fixture.socket),
    );
    let raised_second = next_raised(&mut hub);
    assert_ne!(raised_first.request_id, raised_second.request_id);
    assert_eq!(raised_second.action.digest.as_str(), DIGEST_OTHER);
    let operation = send_decision(
        &mut hub,
        "op-a15a",
        &session,
        reject(&raised_first.request_id, Some("first")),
    );
    expect_unobservable(&mut hub, &operation);
    assert_eq!(decision_of(&finish(first, WAIT)), deny_json("first"));
    assert_running(&mut second);
    let operation = send_decision(
        &mut hub,
        "op-a15b",
        &session,
        approve(&raised_second.request_id),
    );
    expect_unobservable(&mut hub, &operation);
    assert_eq!(decision_of(&finish(second, WAIT)), allow_json());
}

#[test]
fn m5_a16_bad_reply_frame() {
    let replies: Vec<Vec<u8>> = vec![
        b"not json".to_vec(),
        json!({ "v": 1, "decision": "maybe" })
            .to_string()
            .into_bytes(),
        json!({ "v": 2, "decision": "allow" })
            .to_string()
            .into_bytes(),
        json!({ "v": 1, "decision": "allow", "extra": true })
            .to_string()
            .into_bytes(),
        json!({ "v": 1 }).to_string().into_bytes(),
    ];
    for (index, reply) in replies.into_iter().enumerate() {
        let tmp = TempDir::new(&format!("m5a16{index}"));
        let socket = tmp.join("h.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let child = spawn_hook(
            permission_payload(&tmp.path, COMMAND)
                .to_string()
                .as_bytes(),
            Some(&socket),
        );
        let mut stream = accept(&listener);
        let _ = read_json_frame(&mut stream);
        write_frame(&mut stream, &reply).unwrap();
        stream.flush().unwrap();
        let output = finish(child, WAIT);
        assert_hook_silent(&output);
        // Nessuna conferma per una risposta non valida.
        let mut rest = Vec::new();
        let _ = stream.read_to_end(&mut rest);
        assert!(rest.is_empty(), "case {index}: unexpected bytes {rest:?}");
    }
}

#[test]
fn m5_a17_timeout_argument() {
    for value in ["999", "300001", "abc", "", "-5"] {
        let fixture = Fixture::new("m5a17");
        let mut args = fixture.args();
        args.push("--decision-timeout-ms".into());
        args.push(value.into());
        let mut child = Hub::spawn(&args);
        let deadline = Instant::now() + WAIT;
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "adapter did not exit for {value:?}"
            );
            thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(status.code(), Some(2), "value {value:?}");
    }
    // Gli estremi dell'intervallo sono ammessi.
    for value in ["1000", "300000"] {
        let fixture = Fixture::new("m5a17ok");
        let mut args = fixture.args();
        args.push("--decision-timeout-ms".into());
        args.push(value.into());
        let mut hub = Hub::start(&args);
        hub.shutdown();
        assert!(hub.wait_exit(WAIT).is_some(), "value {value}");
    }
}

#[test]
fn m5_a18_plugin() {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("plugin");
    let hooks: Value =
        serde_json::from_str(&fs::read_to_string(base.join("hooks/hooks.json")).unwrap()).unwrap();
    let groups = hooks["hooks"]["PermissionRequest"]
        .as_array()
        .expect("PermissionRequest groups");
    assert_eq!(groups.len(), 1);
    let group = groups[0].as_object().unwrap();
    let group_keys: BTreeSet<&str> = group.keys().map(|k| k.as_str()).collect();
    assert_eq!(group_keys, ["hooks"].into(), "no matcher, no if");
    let list = group["hooks"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    let hook = list[0].as_object().unwrap();
    let keys: BTreeSet<&str> = hook.keys().map(|k| k.as_str()).collect();
    assert_eq!(
        keys,
        ["type", "command", "timeout"].into(),
        "synchronous, no onFailure"
    );
    assert_eq!(hook["type"], json!("command"));
    assert_eq!(
        hook["command"],
        json!("\"${CLAUDE_PLUGIN_ROOT}/bin/totum-claude-hook\"")
    );
    assert_eq!(hook["timeout"], json!(330));
    // Gli altri eventi restano asincroni.
    for (event, groups) in hooks["hooks"].as_object().unwrap() {
        if event == "PermissionRequest" {
            continue;
        }
        assert_eq!(
            groups[0]["hooks"][0]["async"],
            json!(true),
            "{event} must stay async"
        );
    }
}

#[test]
fn m5_a19_no_ack() {
    let tmp = TempDir::new("m5a19");
    let socket = tmp.join("h.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let child = spawn_hook(
        permission_payload(&tmp.path, COMMAND)
            .to_string()
            .as_bytes(),
        Some(&socket),
    );
    let mut stream = accept(&listener);
    let _ = read_json_frame(&mut stream);
    write_frame(
        &mut stream,
        json!({ "v": 1, "decision": "allow" })
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    stream.flush().unwrap();
    drop(stream);
    assert_eq!(decision_of(&finish(child, WAIT)), allow_json());
}

#[test]
fn m5_a20_ack_frame() {
    // La conferma arriva dopo la scrittura su stdout e ha la forma esatta.
    let tmp = TempDir::new("m5a20");
    let socket = tmp.join("h.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let child = spawn_hook(
        permission_payload(&tmp.path, COMMAND)
            .to_string()
            .as_bytes(),
        Some(&socket),
    );
    let mut stream = accept(&listener);
    let _ = read_json_frame(&mut stream);
    write_frame(
        &mut stream,
        json!({ "v": 1, "decision": "deny", "message": "no" })
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    stream.flush().unwrap();
    let ack = read_json_frame(&mut stream);
    assert_eq!(ack, json!({ "v": 1, "delivered": true }));
    assert_eq!(decision_of(&finish(child, WAIT)), deny_json("no"));
}

#[test]
fn m5_a21_raised_after_capabilities_reported() {
    // L'hub accetta una richiesta soltanto se l'ultima discovery gli ha già
    // riportato `receiveApproval` per la sessione: fino ad allora l'adapter
    // la trattiene, e la invia subito dopo la discovery che la riporta.
    let fixture = Fixture::new("m5a21");
    fixture
        .claude
        .set_agents(&json!([agent(S1, pid(), T0, &fixture.root, Some("busy"))]));
    let mut hub = Hub::start(&args_with_timeout(&fixture, LONG_TIMEOUT_MS));
    let session = totum_session(S1, pid(), T0);
    assert!(!approvals_available(&hub.discover(), &session));
    hub.attach(&session);
    let mut child = spawn_hook(
        permission_payload(&fixture.root, COMMAND)
            .to_string()
            .as_bytes(),
        Some(&fixture.socket),
    );
    let revision = approval_revision(&mut hub);
    let early = hub.recv_matching(QUIET, |m| match m {
        AdapterMessage::RequestRaised(r) => Some(r.clone()),
        _ => None,
    });
    assert!(
        early.is_none(),
        "requestRaised before the capability was reported"
    );
    assert_running(&mut child);
    assert!(approvals_available(&hub.discover(), &session));
    let raised = next_raised(&mut hub);
    assert_eq!(raised.action.digest.as_str(), DIGEST);
    assert_eq!(raised.session_revision, revision);
    let operation = send_decision(&mut hub, "op-a21", &session, approve(&raised.request_id));
    expect_unobservable(&mut hub, &operation);
    assert_eq!(decision_of(&finish(child, WAIT)), allow_json());
}

#[test]
fn m5_a22_deceptive_characters() {
    // Controlli bidirezionali, caratteri a larghezza zero e separatori di riga
    // possono far apparire un comando diverso da com'è: diventano spazi.
    let command = "echo \u{202E}abc\u{2066}d\u{200B}e\u{2028}f\u{FEFF}g";
    assert_eq!(
        description_for("Bash", json!({ "command": command }), "m5a22"),
        "Bash: echo abc d e f g"
    );
}

#[test]
fn m5_a23_detach_closes_silently() {
    // L'hub toglie la sessione dai collegati prima di inviare `detach`: un
    // `requestResolved` successivo sarebbe di provenienza non verificata.
    let (fixture, mut hub, session) = attached("m5a23", LONG_TIMEOUT_MS);
    let child = spawn_hook(
        permission_payload(&fixture.root, COMMAND)
            .to_string()
            .as_bytes(),
        Some(&fixture.socket),
    );
    let raised = next_raised(&mut hub);
    hub.detach(&session);
    assert_hook_silent(&finish(child, WAIT));
    expect_no_resolved(&mut hub);
    let operation = send_decision(&mut hub, "op-a23", &session, approve(&raised.request_id));
    expect_rejected(&mut hub, &operation, ErrorCode::AlreadyResolved);
}
