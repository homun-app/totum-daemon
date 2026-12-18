//! Prove di accettazione della richiesta di approvazione trattenuta fino al
//! collegamento (`docs/plans/mvp-m7-c1-permission-held.md`, ADR-030).
//! Non modificarle durante l'implementazione: se una sembra sbagliata, va
//! segnalato nel rapporto e lo decide la revisione.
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
use totum_contract::ids::{OperationId, SessionId};
use totum_contract::message::AdapterMessage;
use totum_contract::surface_b::RequestKind;
use totum_contract::surface_c::{
    DiscoveryResult, Operation, OperationBody, OperationOutcome, RequestRaised,
    UnknownOutcomeReason,
};

const S1: &str = "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01";
const T0: u64 = 1_796_398_588_002;
const COMMAND: &str = "printf totum-m7c1 > effect.txt";

fn pid() -> u32 {
    std::process::id()
}

fn args(fixture: &Fixture) -> Vec<std::ffi::OsString> {
    args_with_held(fixture, None)
}

fn args_with_held(fixture: &Fixture, held_ms: Option<u64>) -> Vec<std::ffi::OsString> {
    let mut args = fixture.args();
    args.push("--decision-timeout-ms".into());
    args.push("60000".into());
    if let Some(held_ms) = held_ms {
        args.push("--held-permission-ms".into());
        args.push(held_ms.to_string().into());
    }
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

fn runtime_id() -> SessionId {
    SessionId::new(S1).expect("identificativo del runtime valido")
}

/// Prossimo `discoveryHint` entro `timeout`, come insieme di sessioni.
fn next_hint(hub: &mut Hub, timeout: Duration) -> Option<BTreeSet<SessionId>> {
    hub.recv_matching(timeout, |m| match m {
        AdapterMessage::DiscoveryHint(hint) => Some(hint.session_ids.iter().cloned().collect()),
        _ => None,
    })
}

/// Prossima `requestRaised` entro `timeout`.
fn next_raised(hub: &mut Hub, timeout: Duration) -> Option<RequestRaised> {
    hub.recv_matching(timeout, |m| match m {
        AdapterMessage::RequestRaised(r) => Some(r.clone()),
        _ => None,
    })
}

fn expect_no_raised(hub: &mut Hub) {
    if let Some(raised) = next_raised(hub, QUIET) {
        panic!("unexpected requestRaised: {raised:?}");
    }
}

fn permission_payload(cwd: &Path) -> Value {
    let mut payload = hook_payload("PermissionRequest", S1, cwd);
    payload["permission_mode"] = json!("default");
    payload["tool_name"] = json!("Bash");
    payload["tool_input"] = json!({ "command": COMMAND, "description": "Write effect" });
    payload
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

/// `approve` della richiesta e suo esito.
fn approve(
    hub: &mut Hub,
    session: &SessionId,
    raised: &RequestRaised,
    tag: &str,
) -> OperationOutcome {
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
    hub.recv_matching(WAIT, |m| match m {
        AdapterMessage::OperationResult(r) if r.operation_id == operation => {
            Some(r.outcome.clone())
        }
        _ => None,
    })
    .expect("operationResult")
}

fn assert_allowed(output: &Output) {
    assert_eq!(output.status.code(), Some(0), "hook exit");
    let decision: Value = serde_json::from_slice(&output.stdout).expect("json decision");
    assert_eq!(
        decision["hookSpecificOutput"]["decision"]["behavior"],
        json!("allow")
    );
}

fn assert_fallback(output: &Output) {
    assert_eq!(output.status.code(), Some(0), "hook exit");
    assert!(
        output.stdout.is_empty(),
        "the hook must not decide: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(output.stderr.is_empty(), "the hook must stay silent");
}

#[test]
fn m7_c1_a01_a_permission_before_the_first_discovery_reaches_the_hub() {
    // Nessuna esecuzione all'avvio: la richiesta arriva prima di qualunque
    // discovery che elenchi l'esecuzione.
    let fixture = Fixture::new("m7c1a01");
    fixture.claude.set_agents(&json!([]));
    let mut hub = Hub::start(&args(&fixture));
    let child = spawn_hook(
        permission_payload(&fixture.root).to_string().as_bytes(),
        &fixture.socket,
    );
    // L'avviso nomina l'identificativo del runtime: la tabella non conosce
    // ancora quello Totum.
    let ids = next_hint(&mut hub, WAIT).expect("discoveryHint for the held permission");
    assert_eq!(ids, BTreeSet::from([runtime_id()]));
    expect_no_raised(&mut hub);
    // La discovery elenca ora l'esecuzione, già preparata dal segnale.
    fixture
        .claude
        .set_agents(&json!([agent(S1, pid(), T0, &fixture.root, Some("busy"))]));
    let session = totum_session(S1, pid(), T0);
    let result = hub.discover();
    assert!(
        approvals_available(&result, &session),
        "la discovery riporta le capability delle approvazioni"
    );
    expect_no_raised(&mut hub);
    // L'hub collega la sessione: la richiesta trattenuta parte.
    hub.attach(&session);
    let raised = next_raised(&mut hub, WAIT).expect("requestRaised after the attach");
    assert_eq!(raised.session_id, session);
    assert_eq!(raised.kind, RequestKind::Approval);
    assert_eq!(raised.session_revision, 1);
    let outcome = approve(&mut hub, &session, &raised, "m7c1a01");
    assert_eq!(
        outcome,
        OperationOutcome::OutcomeUnknown {
            reason: UnknownOutcomeReason::RuntimeUnobservable,
        },
        "la conferma dell'hook non dimostra l'esecuzione (C2)"
    );
    assert_allowed(&finish(child, WAIT));
}

#[test]
fn m7_c1_a02_a_declared_but_unattached_session_is_published_at_the_attach() {
    let fixture = Fixture::new("m7c1a02");
    fixture
        .claude
        .set_agents(&json!([agent(S1, pid(), T0, &fixture.root, Some("busy"))]));
    let mut hub = Hub::start(&args(&fixture));
    let session = totum_session(S1, pid(), T0);
    let result = hub.discover();
    assert!(!approvals_available(&result, &session));
    // La richiesta arriva prima dell'attach.
    let child = spawn_hook(
        permission_payload(&fixture.root).to_string().as_bytes(),
        &fixture.socket,
    );
    // La tabella conosce la sessione: l'avviso nomina il suo identificativo
    // Totum, come in M5.1.
    let ids = next_hint(&mut hub, WAIT).expect("discoveryHint for the held permission");
    assert_eq!(ids, BTreeSet::from([session.clone()]));
    expect_no_raised(&mut hub);
    // L'hub risponde all'avviso con una discovery, come il daemon reale.
    let result = hub.discover();
    assert!(approvals_available(&result, &session));
    hub.attach(&session);
    let raised = next_raised(&mut hub, WAIT).expect("requestRaised after the attach");
    assert_eq!(raised.session_id, session);
    assert_eq!(raised.session_revision, 1);
    let outcome = approve(&mut hub, &session, &raised, "m7c1a02");
    assert_eq!(
        outcome,
        OperationOutcome::OutcomeUnknown {
            reason: UnknownOutcomeReason::RuntimeUnobservable,
        },
        "la conferma dell'hook non dimostra l'esecuzione (C2)"
    );
    assert_allowed(&finish(child, WAIT));
}

#[test]
fn m7_c1_a03_a_held_permission_follows_the_m5_rule_for_capabilities() {
    // La discovery che precede il segnale non riporta le capability delle
    // approvazioni: all'attach la richiesta si trattiene come in M5 e parte
    // subito dopo il risultato che le riporta.
    let fixture = Fixture::new("m7c1a03");
    fixture
        .claude
        .set_agents(&json!([agent(S1, pid(), T0, &fixture.root, Some("busy"))]));
    let mut hub = Hub::start(&args(&fixture));
    let session = totum_session(S1, pid(), T0);
    assert!(!approvals_available(&hub.discover(), &session));
    let child = spawn_hook(
        permission_payload(&fixture.root).to_string().as_bytes(),
        &fixture.socket,
    );
    next_hint(&mut hub, WAIT).expect("discoveryHint for the held permission");
    hub.attach(&session);
    expect_no_raised(&mut hub);
    let result = hub.discover();
    assert!(approvals_available(&result, &session));
    let raised = next_raised(&mut hub, WAIT).expect("requestRaised after the discovery");
    assert_eq!(raised.session_id, session);
    let outcome = approve(&mut hub, &session, &raised, "m7c1a03");
    assert_eq!(
        outcome,
        OperationOutcome::OutcomeUnknown {
            reason: UnknownOutcomeReason::RuntimeUnobservable,
        },
        "la conferma dell'hook non dimostra l'esecuzione (C2)"
    );
    assert_allowed(&finish(child, WAIT));
}

#[test]
fn m7_c1_a04_a_hook_that_gives_up_while_held_publishes_nothing() {
    let fixture = Fixture::new("m7c1a04");
    fixture.claude.set_agents(&json!([]));
    let mut hub = Hub::start(&args(&fixture));
    let mut child = spawn_hook(
        permission_payload(&fixture.root).to_string().as_bytes(),
        &fixture.socket,
    );
    next_hint(&mut hub, WAIT).expect("discoveryHint for the held permission");
    // L'hook rinuncia: il processo termina e la connessione si chiude.
    let _ = child.kill();
    let _ = child.wait();
    fixture
        .claude
        .set_agents(&json!([agent(S1, pid(), T0, &fixture.root, Some("busy"))]));
    let session = totum_session(S1, pid(), T0);
    hub.discover();
    hub.attach(&session);
    // Nessuna richiesta e nessun evento: l'hook non attende più.
    expect_no_raised(&mut hub);
    hub.expect_no_event(QUIET);
}

#[test]
fn m7_c1_a05_a_held_permission_expires_and_the_hook_falls_back() {
    let fixture = Fixture::new("m7c1a05");
    fixture.claude.set_agents(&json!([]));
    let mut hub = Hub::start(&args_with_held(&fixture, Some(1_000)));
    let child = spawn_hook(
        permission_payload(&fixture.root).to_string().as_bytes(),
        &fixture.socket,
    );
    next_hint(&mut hub, WAIT).expect("discoveryHint for the held permission");
    // La trattenuta scade: la connessione si chiude senza decisione e
    // Claude Code ricade sul proprio dialogo.
    assert_fallback(&finish(child, Duration::from_secs(20)));
    expect_no_raised(&mut hub);
    hub.expect_no_event(QUIET);
}

#[test]
fn m7_c1_a06_the_end_of_the_session_drops_a_held_permission() {
    let fixture = Fixture::new("m7c1a06");
    fixture.claude.set_agents(&json!([]));
    let mut hub = Hub::start(&args(&fixture));
    let child = spawn_hook(
        permission_payload(&fixture.root).to_string().as_bytes(),
        &fixture.socket,
    );
    next_hint(&mut hub, WAIT).expect("discoveryHint for the held permission");
    // La sessione finisce mentre la richiesta è trattenuta.
    signal(
        &hook_payload("SessionEnd", S1, &fixture.root),
        &fixture.socket,
    );
    assert_fallback(&finish(child, WAIT));
    // Un collegamento successivo non pubblica nulla.
    fixture
        .claude
        .set_agents(&json!([agent(S1, pid(), T0, &fixture.root, Some("busy"))]));
    let session = totum_session(S1, pid(), T0);
    hub.discover();
    hub.attach(&session);
    expect_no_raised(&mut hub);
}
