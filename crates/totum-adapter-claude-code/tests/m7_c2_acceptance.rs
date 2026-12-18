//! Prove di accettazione di M7-C2
//! (`docs/plans/mvp-m7-c2-adapter-observed-outcome.md`, AD-036 del repository
//! pubblico): l'adapter non dichiara più `succeeded` sulla sola conferma
//! della consegna; dichiara `outcomeUnknown` con motivo `runtimeUnobservable` e
//! corregge in `applied` quando osserva l'effetto.
#![cfg(any(target_os = "macos", target_os = "linux"))]

mod support;

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::*;
use totum_contract::ids::{OperationId, RequestId, SessionId};
use totum_contract::message::AdapterMessage;
use totum_contract::surface_c::{
    DiscoveryResult, Operation, OperationBody, OperationOutcome, RequestRaised, RequestResolution,
    UnknownOutcomeReason,
};

const S1: &str = "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01";
const T0: u64 = 1_796_398_588_002;
const COMMAND: &str = "printf totum-m5 > effect.txt";
const OTHER: &str = "printf other > effect.txt";

fn pid() -> u32 {
    std::process::id()
}

fn args(fixture: &Fixture) -> Vec<std::ffi::OsString> {
    let mut args = fixture.args();
    args.push("--decision-timeout-ms".into());
    args.push("60000".into());
    args
}

fn approvals_available(result: &DiscoveryResult, session: &SessionId) -> bool {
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

fn permission_payload(cwd: &Path, command: &str) -> Value {
    let mut payload = hook_payload("PermissionRequest", S1, cwd);
    payload["permission_mode"] = json!("default");
    payload["tool_name"] = json!("Bash");
    payload["tool_input"] = json!({ "command": command, "description": "Write effect" });
    payload
}

/// L'effetto osservabile: un evento post-strumento con l'impronta dell'azione.
fn post_tool(fixture: &Fixture, event: &str, command: &str) {
    let mut payload = hook_payload(event, S1, &fixture.root);
    payload["tool_name"] = json!("Bash");
    payload["tool_input"] = json!({ "command": command, "description": "Write effect" });
    signal(&payload, &fixture.socket);
}

fn spawn_hook(payload: &[u8], socket: &Path) -> Child {
    let mut command = Command::new(HOOK);
    command
        .env_clear()
        .env(HOOK_SOCKET_ENV, socket)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().expect("spawn hook");
    let mut stdin = child.stdin.take().expect("hook stdin");
    let payload = payload.to_vec();
    thread::spawn(move || {
        let _ = stdin.write_all(&payload);
    });
    child
}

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

fn expect_no_resolved(hub: &mut Hub) {
    if let Some((request, resolution)) = next_resolved(hub, QUIET) {
        panic!("unexpected requestResolved: {request} {resolution:?}");
    }
}

/// Una sola esecuzione attribuibile all'hook, scoperta, collegata e preparata.
fn attached(tag: &str) -> (Fixture, Hub, SessionId) {
    let fixture = Fixture::new(tag);
    fixture
        .claude
        .set_agents(&json!([agent(S1, pid(), T0, &fixture.root, Some("busy"))]));
    let mut hub = Hub::start(&args(&fixture));
    let session = totum_session(S1, pid(), T0);
    hub.discover()
        .sessions
        .iter()
        .find(|s| s.session_id == session)
        .expect("session discovered");
    hub.attach(&session);
    signal(
        &hook_payload("SessionStart", S1, &fixture.root),
        &fixture.socket,
    );
    let deadline = Instant::now() + WAIT;
    while !approvals_available(&hub.discover(), &session) {
        assert!(Instant::now() < deadline, "session never prepared");
        thread::sleep(Duration::from_millis(50));
    }
    while hub.next_event(QUIET).is_some() {}
    (fixture, hub, session)
}

/// `approve`: `operationResult` `outcomeUnknown` con motivo
/// `runtimeUnobservable` (C2).
fn approve(hub: &mut Hub, session: &SessionId, raised: &RequestRaised, tag: &str) {
    let operation = OperationId::new(format!("op-{tag}")).expect("operation id");
    hub.send(AdapterMessage::Operation(Operation {
        operation_id: operation.clone(),
        session_id: session.clone(),
        expires_at_unix_ms: None,
        operation: OperationBody::Approve {
            request_id: raised.request_id.clone(),
            request_revision: 1,
        },
    }));
    let outcome = hub
        .recv_matching(WAIT, |m| match m {
            AdapterMessage::OperationResult(r) if r.operation_id == operation => {
                Some(r.outcome.clone())
            }
            AdapterMessage::OperationRejected(r) if r.operation_id == operation => {
                panic!("operation rejected: {r:?}")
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

fn reject(hub: &mut Hub, session: &SessionId, raised: &RequestRaised, tag: &str) {
    let operation = OperationId::new(format!("op-{tag}")).expect("operation id");
    hub.send(AdapterMessage::Operation(Operation {
        operation_id: operation.clone(),
        session_id: session.clone(),
        expires_at_unix_ms: None,
        operation: OperationBody::Reject {
            request_id: raised.request_id.clone(),
            request_revision: 1,
            reason: None,
        },
    }));
    let outcome = hub
        .recv_matching(WAIT, |m| match m {
            AdapterMessage::OperationResult(r) if r.operation_id == operation => {
                Some(r.outcome.clone())
            }
            AdapterMessage::OperationRejected(r) if r.operation_id == operation => {
                panic!("operation rejected: {r:?}")
            }
            _ => None,
        })
        .expect("operationResult");
    assert_eq!(
        outcome,
        OperationOutcome::OutcomeUnknown {
            reason: UnknownOutcomeReason::RuntimeUnobservable,
        }
    );
}

#[test]
fn m7_c2_a01_an_approved_request_is_applied_when_the_tool_runs() {
    let (fixture, mut hub, session) = attached("m7c2a01");
    let child = spawn_hook(
        permission_payload(&fixture.root, COMMAND)
            .to_string()
            .as_bytes(),
        &fixture.socket,
    );
    let raised = next_raised(&mut hub);
    approve(&mut hub, &session, &raised, "c2a01");
    let output = finish(child, WAIT);
    assert_eq!(
        output.status.code(),
        Some(0),
        "the hook received its decision"
    );
    let decision: Value = serde_json::from_slice(&output.stdout).expect("json decision");
    assert_eq!(
        decision["hookSpecificOutput"]["decision"]["behavior"],
        json!("allow")
    );
    // Nessuna correzione prima dell'effetto.
    expect_no_resolved(&mut hub);
    // Lo strumento viene eseguito: `PostToolUse` con la stessa impronta.
    post_tool(&fixture, "PostToolUse", COMMAND);
    assert_eq!(
        next_resolved(&mut hub, WAIT),
        Some((raised.request_id.clone(), RequestResolution::Applied))
    );
    // Una sola correzione.
    expect_no_resolved(&mut hub);
    hub.shutdown();
}

#[test]
fn m7_c2_a02_a_denied_request_is_never_corrected() {
    let (fixture, mut hub, session) = attached("m7c2a02");
    let child = spawn_hook(
        permission_payload(&fixture.root, COMMAND)
            .to_string()
            .as_bytes(),
        &fixture.socket,
    );
    let raised = next_raised(&mut hub);
    reject(&mut hub, &session, &raised, "c2a02");
    let output = finish(child, WAIT);
    assert_eq!(output.status.code(), Some(0));
    // Un effetto con la stessa impronta, anche se simulato, non corregge un
    // rifiuto: la richiesta non è mai stata in attesa.
    post_tool(&fixture, "PostToolUse", COMMAND);
    expect_no_resolved(&mut hub);
    hub.shutdown();
}

#[test]
fn m7_c2_a03_an_effect_with_another_digest_proves_nothing() {
    let (fixture, mut hub, session) = attached("m7c2a03");
    let child = spawn_hook(
        permission_payload(&fixture.root, COMMAND)
            .to_string()
            .as_bytes(),
        &fixture.socket,
    );
    let raised = next_raised(&mut hub);
    approve(&mut hub, &session, &raised, "c2a03");
    let _ = finish(child, WAIT);
    // Un altro comando: impronta diversa, nessuna correzione.
    post_tool(&fixture, "PostToolUse", OTHER);
    expect_no_resolved(&mut hub);
    // Quello approvato, invece, chiude.
    post_tool(&fixture, "PostToolUse", COMMAND);
    assert_eq!(
        next_resolved(&mut hub, WAIT),
        Some((raised.request_id.clone(), RequestResolution::Applied))
    );
    hub.shutdown();
}

#[test]
fn m7_c2_a04_a_failed_tool_still_proves_the_execution() {
    let (fixture, mut hub, session) = attached("m7c2a04");
    let child = spawn_hook(
        permission_payload(&fixture.root, COMMAND)
            .to_string()
            .as_bytes(),
        &fixture.socket,
    );
    let raised = next_raised(&mut hub);
    approve(&mut hub, &session, &raised, "c2a04");
    let _ = finish(child, WAIT);
    // Lo strumento è partito e ha fallito: è eseguito lo stesso.
    post_tool(&fixture, "PostToolUseFailure", COMMAND);
    assert_eq!(
        next_resolved(&mut hub, WAIT),
        Some((raised.request_id.clone(), RequestResolution::Applied))
    );
    hub.shutdown();
}

#[test]
fn m7_c2_a05_one_effect_closes_only_the_oldest_matching_request() {
    let (fixture, mut hub, session) = attached("m7c2a05");
    let first = spawn_hook(
        permission_payload(&fixture.root, COMMAND)
            .to_string()
            .as_bytes(),
        &fixture.socket,
    );
    let raised_first = next_raised(&mut hub);
    let second = spawn_hook(
        permission_payload(&fixture.root, COMMAND)
            .to_string()
            .as_bytes(),
        &fixture.socket,
    );
    let raised_second = next_raised(&mut hub);
    assert_ne!(raised_first.request_id, raised_second.request_id);
    assert_eq!(
        raised_first.action.digest, raised_second.action.digest,
        "stessa azione, stessa impronta"
    );
    approve(&mut hub, &session, &raised_first, "c2a05a");
    let _ = finish(first, WAIT);
    approve(&mut hub, &session, &raised_second, "c2a05b");
    let _ = finish(second, WAIT);
    // Un solo effetto chiude la richiesta più vecchia.
    post_tool(&fixture, "PostToolUse", COMMAND);
    assert_eq!(
        next_resolved(&mut hub, WAIT),
        Some((raised_first.request_id.clone(), RequestResolution::Applied))
    );
    expect_no_resolved(&mut hub);
    // Il secondo effetto chiude la seconda.
    post_tool(&fixture, "PostToolUse", COMMAND);
    assert_eq!(
        next_resolved(&mut hub, WAIT),
        Some((raised_second.request_id.clone(), RequestResolution::Applied))
    );
    hub.shutdown();
}

#[test]
fn m7_c2_a06_a_detach_abandons_the_awaiting_effect() {
    let (fixture, mut hub, session) = attached("m7c2a06");
    let child = spawn_hook(
        permission_payload(&fixture.root, COMMAND)
            .to_string()
            .as_bytes(),
        &fixture.socket,
    );
    let raised = next_raised(&mut hub);
    approve(&mut hub, &session, &raised, "c2a06");
    let _ = finish(child, WAIT);
    // L'hub toglie la sessione dai collegati: l'attesa si abbandona in
    // silenzio e un effetto successivo non corregge nulla.
    hub.detach(&session);
    post_tool(&fixture, "PostToolUse", COMMAND);
    expect_no_resolved(&mut hub);
    hub.shutdown();
}
