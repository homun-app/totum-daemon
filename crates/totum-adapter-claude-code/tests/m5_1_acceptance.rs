//! Prove di accettazione dell'avviso di discovery nell'adapter Claude Code
//! (`docs/plans/mvp-m5-1-claude-code-hint.md`, AD-034 del daemon).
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
use totum_contract::surface_c::{
    DiscoveryResult, Operation, OperationBody, OperationOutcome, RequestRaised,
    UnknownOutcomeReason,
};

const S1: &str = "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01";
const S2: &str = "5d1e8f3a-2b4c-4d6e-8f0a-3c5e7a9b1d02";
const T0: u64 = 1_796_398_588_002;
const COMMAND: &str = "printf totum-m51 > effect.txt";

fn pid() -> u32 {
    std::process::id()
}

fn args(fixture: &Fixture) -> Vec<std::ffi::OsString> {
    let mut args = fixture.args();
    args.push("--decision-timeout-ms".into());
    args.push("60000".into());
    args
}

/// Hub di prova con una sola esecuzione attribuibile all'hook.
fn started(tag: &str) -> (Fixture, Hub, SessionId) {
    let fixture = Fixture::new(tag);
    fixture
        .claude
        .set_agents(&json!([agent(S1, pid(), T0, &fixture.root, Some("busy"))]));
    let hub = Hub::start(&args(&fixture));
    (fixture, hub, totum_session(S1, pid(), T0))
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

/// Prossimo `discoveryHint` entro `timeout`, come insieme di sessioni.
fn next_hint(hub: &mut Hub, timeout: Duration) -> Option<BTreeSet<SessionId>> {
    hub.recv_matching(timeout, |m| match m {
        AdapterMessage::DiscoveryHint(hint) => Some(hint.session_ids.iter().cloned().collect()),
        _ => None,
    })
}

fn expect_no_hint(hub: &mut Hub) {
    if let Some(ids) = next_hint(hub, QUIET) {
        panic!("unexpected discoveryHint: {ids:?}");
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

#[test]
fn m5_1_h01_the_first_signal_of_an_unprepared_session_sends_a_hint() {
    let (fixture, mut hub, session) = started("m51h01");
    assert!(!approvals_available(&hub.discover(), &session));
    hub.attach(&session);
    signal(
        &hook_payload("SessionStart", S1, &fixture.root),
        &fixture.socket,
    );
    let ids = next_hint(&mut hub, WAIT).expect("discoveryHint after the first signal");
    assert_eq!(ids, BTreeSet::from([session.clone()]));
    assert!(
        approvals_available(&hub.discover(), &session),
        "the discovery after the hint reports the approval capabilities"
    );
}

#[test]
fn m5_1_h02_one_hint_per_transition() {
    let (fixture, mut hub, session) = started("m51h02");
    assert!(!approvals_available(&hub.discover(), &session));
    hub.attach(&session);
    let start = hook_payload("SessionStart", S1, &fixture.root);
    signal(&start, &fixture.socket);
    next_hint(&mut hub, WAIT).expect("first hint");
    // Altri segnali prima della discovery non ripetono l'avviso.
    signal(
        &hook_payload("UserPromptSubmit", S1, &fixture.root),
        &fixture.socket,
    );
    expect_no_hint(&mut hub);
    // Né dopo una discovery che ha già riportato le capability.
    assert!(approvals_available(&hub.discover(), &session));
    signal(&hook_payload("Stop", S1, &fixture.root), &fixture.socket);
    expect_no_hint(&mut hub);
}

#[test]
fn m5_1_h03_the_hint_does_not_require_an_attached_session() {
    let (fixture, mut hub, session) = started("m51h03");
    assert!(!approvals_available(&hub.discover(), &session));
    signal(
        &hook_payload("SessionStart", S1, &fixture.root),
        &fixture.socket,
    );
    let ids = next_hint(&mut hub, WAIT).expect("discoveryHint without attach");
    assert_eq!(ids, BTreeSet::from([session]));
}

#[test]
fn m5_1_h04_no_hint_for_an_execution_the_hub_has_not_been_told_about() {
    // Un segnale prima di qualunque discovery riguarda un'esecuzione che
    // l'adapter non ha ancora riportato: la discovery successiva la riporta
    // già pronta, e nessun avviso serve né prima né dopo.
    let (fixture, mut hub, session) = started("m51h04");
    signal(
        &hook_payload("SessionStart", S1, &fixture.root),
        &fixture.socket,
    );
    expect_no_hint(&mut hub);
    assert!(approvals_available(&hub.discover(), &session));
    expect_no_hint(&mut hub);
}

#[test]
fn m5_1_h05_a_held_request_follows_the_hinted_discovery() {
    let (fixture, mut hub, session) = started("m51h05");
    assert!(!approvals_available(&hub.discover(), &session));
    hub.attach(&session);
    // La richiesta è il primo segnale: l'adapter la trattiene e avvisa.
    let child = spawn_hook(
        permission_payload(&fixture.root).to_string().as_bytes(),
        &fixture.socket,
    );
    let ids = next_hint(&mut hub, WAIT).expect("discoveryHint for the held request");
    assert_eq!(ids, BTreeSet::from([session.clone()]));
    let early = hub.recv_matching(QUIET, |m| match m {
        AdapterMessage::RequestRaised(r) => Some(r.clone()),
        _ => None,
    });
    assert!(early.is_none(), "requestRaised before the hinted discovery");

    assert!(approvals_available(&hub.discover(), &session));
    let raised: RequestRaised = hub
        .recv_matching(WAIT, |m| match m {
            AdapterMessage::RequestRaised(r) => Some(r.clone()),
            _ => None,
        })
        .expect("requestRaised right after the discovery");
    let operation = OperationId::new("op-m51h05").unwrap();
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
    let output = finish(child, WAIT);
    assert_eq!(output.status.code(), Some(0));
    let decision: Value = serde_json::from_slice(&output.stdout).expect("json decision");
    assert_eq!(
        decision["hookSpecificOutput"]["decision"]["behavior"],
        json!("allow")
    );
}

#[test]
fn m5_1_h06_sessions_prepared_together_may_share_a_hint() {
    // Due esecuzioni che diventano pronte prima della discovery: ciascuna
    // compare in un avviso, e nessuna più di una volta.
    let fixture = Fixture::new("m51h06");
    fixture.claude.set_agents(&json!([
        agent(S1, pid(), T0, &fixture.root, Some("busy")),
        agent(S2, pid(), T0 + 1, &fixture.root, Some("busy")),
    ]));
    let mut hub = Hub::start(&args(&fixture));
    let one = totum_session(S1, pid(), T0);
    let two = totum_session(S2, pid(), T0 + 1);
    let result = hub.discover();
    assert!(!approvals_available(&result, &one) && !approvals_available(&result, &two));
    signal(
        &hook_payload("SessionStart", S1, &fixture.root),
        &fixture.socket,
    );
    signal(
        &hook_payload("SessionStart", S2, &fixture.root),
        &fixture.socket,
    );
    let mut seen: Vec<SessionId> = Vec::new();
    while let Some(ids) = next_hint(&mut hub, QUIET.max(WAIT / 2)) {
        seen.extend(ids);
        if seen.len() >= 2 {
            break;
        }
    }
    seen.sort();
    let mut expected = vec![one, two];
    expected.sort();
    assert_eq!(seen, expected, "each session in exactly one hint");
    expect_no_hint(&mut hub);
}
