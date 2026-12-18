//! Prove di accettazione di M4 (`docs/plans/mvp-m4-claude-code-observe.md`).
//! Non modificarle durante l'implementazione: se una sembra sbagliata, va
//! segnalato nel rapporto e lo decide la revisione.
#![cfg(any(target_os = "macos", target_os = "linux"))]

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixListener;
use std::time::Duration;

use serde_json::{Value, json};
use support::*;
use totum_adapter_claude_code::live_test::cleanup_session;
use totum_contract::ids::{OperationId, SessionId};
use totum_contract::message::AdapterMessage;
use totum_contract::surface_c::{
    CompletionReason, Operation, OperationBody, Ping, RuntimeState, SessionEventKind, SessionMode,
    SessionState, UnavailableCapabilityReason,
};

const S1: &str = "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01";
const S2: &str = "5d2e8f14-3a6b-4c7d-8e9f-0a1b2c3d4e02";
const S3: &str = "9a8b7c6d-5e4f-4a3b-2c1d-0e9f8a7b6c03";
const T0: u64 = 1_796_398_588_002;

fn pid() -> u32 {
    std::process::id()
}

fn ids(result: &totum_contract::surface_c::DiscoveryResult) -> BTreeSet<String> {
    result
        .sessions
        .iter()
        .map(|s| s.session_id.as_str().to_owned())
        .collect()
}

fn state_of(
    result: &totum_contract::surface_c::DiscoveryResult,
    session: &SessionId,
) -> SessionState {
    result
        .sessions
        .iter()
        .find(|s| &s.session_id == session)
        .unwrap_or_else(|| panic!("session {session} missing from discovery"))
        .state
}

fn updated(event: &totum_contract::surface_c::SessionEvent) -> SessionState {
    match &event.event {
        SessionEventKind::Updated { state, .. } => *state,
        other => panic!("expected updated, got {other:?}"),
    }
}

/// Fixture con una sola esecuzione attribuibile all'hook (PID del processo di
/// prova), già scoperta e collegata.
fn attached_single(tag: &str) -> (Fixture, Hub, SessionId) {
    let fixture = Fixture::new(tag);
    fixture
        .claude
        .set_agents(&json!([agent(S1, pid(), T0, &fixture.root, Some("busy"))]));
    let mut hub = fixture.start();
    let session = totum_session(S1, pid(), T0);
    let result = hub.discover();
    assert!(ids(&result).contains(session.as_str()));
    hub.attach(&session);
    (fixture, hub, session)
}

#[test]
fn m4_a01_hello() {
    let fixture = Fixture::new("a01");
    let hub = fixture.start();
    assert_eq!(hub.hello.product_id.as_str(), "claude-code");
    assert_eq!(hub.hello.technical_surface_id.as_str(), "cli");
    let declared: Vec<&str> = hub
        .hello
        .declared_capabilities
        .iter()
        .map(|c| c.as_str())
        .collect();
    // Da M6.1 l'adapter dichiara anche le capability dell'input (canale).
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
    assert!(
        wait_path(&fixture.socket, true, WAIT),
        "hook socket open after hello"
    );
}

#[test]
fn m4_a02_arguments() {
    let fixture = Fixture::new("a02");
    let full = fixture.args();
    let mut cases: Vec<Vec<std::ffi::OsString>> = Vec::new();
    // Ogni argomento obbligatorio mancante.
    for skip in [0usize, 2, 4] {
        let mut args = full.clone();
        args.drain(skip..skip + 2);
        cases.push(args);
    }
    // Percorsi relativi.
    for index in [1usize, 3, 5] {
        let mut args = full.clone();
        args[index] = "relative/path".into();
        cases.push(args);
    }
    // Argomento sconosciuto.
    let mut args = full.clone();
    args.push("--bogus".into());
    cases.push(args);
    for args in cases {
        let output = Hub::spawn(&args)
            .wait_with_output()
            .expect("adapter output");
        assert_eq!(output.status.code(), Some(2), "args {args:?}");
        assert!(
            output.stdout.is_empty(),
            "no frame before rejecting {args:?}"
        );
    }
}

#[test]
fn m4_a03_agents_invocation() {
    let fixture = Fixture::new("a03");
    let mut hub = fixture.start();
    hub.discover();
    let expected = format!("agents --json --cwd {}", fixture.root.display());
    let log = fixture.claude.argv_log();
    assert!(
        log.lines().any(|line| line == expected),
        "expected `{expected}` in {log:?}"
    );
    assert!(
        log.lines()
            .all(|line| line == expected || line == "--version"),
        "unexpected invocation in {log:?}"
    );
}

#[test]
fn m4_a04_root_filter() {
    let fixture = Fixture::new("a04");
    let inside = fixture.root.join("sub");
    fs::create_dir_all(&inside).unwrap();
    let evil = fixture.tmp.subdir("root-evil");
    let outside = fixture.tmp.subdir("elsewhere");
    fixture.claude.set_agents(&json!([
        agent(S1, 101, T0, &fixture.root, Some("busy")),
        agent(S2, 102, T0, &inside, Some("busy")),
        agent(S3, 103, T0, &evil, Some("busy")),
        agent(
            "1c2d3e4f-5a6b-4c7d-8e9f-a0b1c2d3e4f5",
            104,
            T0,
            &outside,
            Some("busy")
        ),
        agent(
            "2c2d3e4f-5a6b-4c7d-8e9f-a0b1c2d3e4f6",
            105,
            T0,
            std::path::Path::new("/"),
            None
        ),
    ]));
    let mut hub = fixture.start();
    let result = hub.discover();
    let expected: BTreeSet<String> = [totum_session(S1, 101, T0), totum_session(S2, 102, T0)]
        .iter()
        .map(|s| s.as_str().to_owned())
        .collect();
    assert_eq!(ids(&result), expected);
    // Solo i progetti delle sessioni ammesse.
    assert_eq!(result.projects.len(), 2);
}

#[test]
fn m4_a05_identity() {
    let fixture = Fixture::new("a05");
    fixture.claude.set_agents(&json!([
        agent(S1, 201, T0, &fixture.root, Some("busy")),
        agent(S1, 202, T0 + 5, &fixture.root, Some("busy")),
        // Voci da scartare: sessionId non UUID canonico, campi mancanti.
        agent("NOT-A-UUID", 203, T0, &fixture.root, Some("busy")),
        json!({ "pid": 204, "cwd": fixture.root.display().to_string(), "kind": "interactive" }),
    ]));
    let mut hub = fixture.start();
    let result = hub.discover();
    assert_eq!(result.sessions.len(), 2);
    let a = totum_session(S1, 201, T0);
    let b = totum_session(S1, 202, T0 + 5);
    for (session, pid, started) in [(&a, 201, T0), (&b, 202, T0 + 5)] {
        let descriptor = result
            .sessions
            .iter()
            .find(|s| &s.session_id == session)
            .expect("session present");
        assert_eq!(descriptor.conversation.conversation_id.as_str(), S1);
        assert_eq!(
            descriptor.execution.execution_id.as_str(),
            format!("{pid}:{started}")
        );
        assert_eq!(descriptor.runtime_id.as_str(), "claude-code.local");
        assert!(descriptor.project_id.as_str().starts_with("cc.p."));
        assert_eq!(descriptor.project_id.as_str().len(), "cc.p.".len() + 16);
    }
    assert_eq!(result.runtimes.len(), 1);
    let runtime = &result.runtimes[0];
    assert_eq!(runtime.runtime_id.as_str(), "claude-code.local");
    assert_eq!(runtime.product_id.as_str(), "claude-code");
    assert_eq!(runtime.technical_surface_id.as_str(), "cli");
    assert_eq!(runtime.runtime_version, "2.1.332");
    assert_eq!(runtime.state, RuntimeState::Available);
    assert_eq!(result.projects.len(), 1);
    assert_eq!(
        result.projects[0].label.as_deref(),
        fixture.root.file_name().and_then(|n| n.to_str())
    );
}

#[test]
fn m4_a06_capabilities() {
    let fixture = Fixture::new("a06");
    fixture
        .claude
        .set_agents(&json!([agent(S1, 301, T0, &fixture.root, Some("busy"))]));
    let mut hub = fixture.start();
    let result = hub.discover();
    let session = &result.sessions[0];
    assert_eq!(session.mode, SessionMode::Observed);
    let declared: Vec<&str> = session
        .declared_capabilities
        .iter()
        .map(|c| c.as_str())
        .collect();
    assert_eq!(declared, ["discoverSessions", "readStatus"]);
    // Da M5: senza alcun segnale dal plugin la sessione non è preparata per
    // le approvazioni.
    let unavailable: BTreeMap<&str, UnavailableCapabilityReason> = session
        .unavailable_capabilities
        .iter()
        .map(|u| (u.capability.as_str(), u.reason))
        .collect();
    let expected = BTreeMap::from([
        (
            "receiveApproval",
            UnavailableCapabilityReason::SessionNotPrepared,
        ),
        (
            "decideApproval",
            UnavailableCapabilityReason::SessionNotPrepared,
        ),
        // Da M6.1; non preparata, la preparazione viene prima dell'anteprima.
        (
            "receiveInput",
            UnavailableCapabilityReason::SessionNotPrepared,
        ),
        ("reply", UnavailableCapabilityReason::SessionNotPrepared),
    ]);
    assert_eq!(unavailable, expected);
}

#[test]
fn m4_a07_discovery_status() {
    let fixture = Fixture::new("a07");
    let mut waiting = agent(S2, 402, T0, &fixture.root, Some("waiting"));
    waiting["waitingFor"] = json!("permission prompt");
    let mut waiting_other = agent(S3, 403, T0, &fixture.root, Some("waiting"));
    waiting_other["waitingFor"] = json!("something else");
    fixture.claude.set_agents(&json!([
        agent(S1, 401, T0, &fixture.root, Some("busy")),
        waiting,
        waiting_other,
        agent(S1, 404, T0, &fixture.root, Some("idle")),
        agent(S1, 405, T0, &fixture.root, None),
        agent(S1, 406, T0, &fixture.root, Some("hibernating")),
    ]));
    let mut hub = fixture.start();
    let result = hub.discover();
    let cases = [
        (totum_session(S1, 401, T0), SessionState::Working),
        (totum_session(S2, 402, T0), SessionState::Approval),
        (totum_session(S3, 403, T0), SessionState::Input),
        (totum_session(S1, 404, T0), SessionState::Input),
        (totum_session(S1, 405, T0), SessionState::Unknown),
        (totum_session(S1, 406, T0), SessionState::Unknown),
    ];
    for (session, expected) in cases {
        assert_eq!(state_of(&result, &session), expected, "{session}");
    }
}

#[test]
fn m4_a08_transitions() {
    let (fixture, mut hub, session) = attached_single("a08");
    let root = fixture.root.clone();
    let mut seen = Vec::new();
    for (event, expected) in [
        ("UserPromptSubmit", SessionState::Working),
        ("PermissionRequest", SessionState::Approval),
        ("PostToolUse", SessionState::Working),
        ("Stop", SessionState::Completed),
    ] {
        if event == "PermissionRequest" {
            // Da M5 l'hook di `PermissionRequest` è sincrono: la cornice con
            // l'azione si invia direttamente e la connessione si chiude subito
            // (l'adapter chiude localmente la richiesta).
            send_raw_signal(
                &fixture.socket,
                &json!({
                    "v": 1,
                    "event": "PermissionRequest",
                    "sessionId": S1,
                    "pid": pid(),
                    "cwd": root.display().to_string(),
                    "action": {
                        "description": "Bash: true",
                        "digest": "fef624c22d0aff5a51a7d5e4fa2771016cc2149e8ab40c452409d9ad45f3c1b5"
                    }
                }),
            );
        } else {
            signal(&hook_payload(event, S1, &root), &fixture.socket);
        }
        let got = hub
            .next_event(WAIT)
            .unwrap_or_else(|| panic!("no event after {event}"));
        assert_eq!(got.session_id, session);
        assert_eq!(updated(&got), expected, "after {event}");
        seen.push(got.revision);
    }
    assert_eq!(seen, [1, 2, 3, 4]);
    // La discovery successiva riporta lo stato dell'ultimo segnale, non lo
    // `status` della CLI (qui ancora `busy`).
    let result = hub.discover();
    assert_eq!(state_of(&result, &session), SessionState::Completed);
}

#[test]
fn m4_a08b_notifications() {
    let (fixture, mut hub, _session) = attached_single("a08b");
    let mut payload = hook_payload("Notification", S1, &fixture.root);
    payload["notification_type"] = json!("idle_prompt");
    signal(&payload, &fixture.socket);
    assert_eq!(
        updated(&hub.next_event(WAIT).expect("event")),
        SessionState::Input
    );
    payload["notification_type"] = json!("permission_prompt");
    signal(&payload, &fixture.socket);
    assert_eq!(
        updated(&hub.next_event(WAIT).expect("event")),
        SessionState::Approval
    );
    // Tipo sconosciuto e SessionStart: nessun cambio.
    payload["notification_type"] = json!("auth_success");
    signal(&payload, &fixture.socket);
    signal(
        &hook_payload("SessionStart", S1, &fixture.root),
        &fixture.socket,
    );
    hub.expect_no_event(QUIET);
}

#[test]
fn m4_a09_no_duplicate_events() {
    let (fixture, mut hub, _session) = attached_single("a09");
    signal(
        &hook_payload("PreToolUse", S1, &fixture.root),
        &fixture.socket,
    );
    signal(
        &hook_payload("PostToolUse", S1, &fixture.root),
        &fixture.socket,
    );
    let first = hub.next_event(WAIT).expect("first event");
    assert_eq!(updated(&first), SessionState::Working);
    hub.expect_no_event(QUIET);
}

#[test]
fn m4_a10_session_end() {
    let (fixture, mut hub, session) = attached_single("a10");
    let mut end = hook_payload("SessionEnd", S1, &fixture.root);
    end["reason"] = json!("other");
    signal(&end, &fixture.socket);
    let event = hub.next_event(WAIT).expect("ended event");
    assert_eq!(event.session_id, session);
    assert_eq!(
        event.event,
        SessionEventKind::Ended {
            completion: CompletionReason::Unknown
        }
    );
    signal(
        &hook_payload("PreToolUse", S1, &fixture.root),
        &fixture.socket,
    );
    hub.expect_no_event(QUIET);
}

#[test]
fn m4_a10b_session_end_clean_exit() {
    let (fixture, mut hub, _session) = attached_single("a10b");
    let mut end = hook_payload("SessionEnd", S1, &fixture.root);
    end["reason"] = json!("prompt_input_exit");
    signal(&end, &fixture.socket);
    let event = hub.next_event(WAIT).expect("ended event");
    assert_eq!(
        event.event,
        SessionEventKind::Ended {
            completion: CompletionReason::Completed
        }
    );
}

#[test]
fn m4_a11_foreign_cwd_signal() {
    let (fixture, mut hub, _session) = attached_single("a11");
    let elsewhere = fixture.tmp.subdir("root-evil");
    signal(&hook_payload("PreToolUse", S1, &elsewhere), &fixture.socket);
    send_raw_signal(
        &fixture.socket,
        &json!({ "v": 1, "event": "PreToolUse", "sessionId": S1, "pid": pid(), "cwd": "/" }),
    );
    hub.expect_no_event(QUIET);
}

#[test]
fn m4_a12_pid_attribution() {
    let fixture = Fixture::new("a12");
    fixture.claude.set_agents(&json!([
        agent(S1, 501, T0, &fixture.root, Some("busy")),
        agent(S1, 502, T0 + 9, &fixture.root, Some("busy")),
    ]));
    let mut hub = fixture.start();
    hub.discover();
    let a = totum_session(S1, 501, T0);
    let b = totum_session(S1, 502, T0 + 9);
    hub.attach(&a);
    hub.attach(&b);
    let root = fixture.root.display().to_string();
    send_raw_signal(
        &fixture.socket,
        &json!({ "v": 1, "event": "Stop", "sessionId": S1, "pid": 502, "cwd": root }),
    );
    let event = hub.next_event(WAIT).expect("event for pid 502");
    assert_eq!(event.session_id, b);
    assert_eq!(updated(&event), SessionState::Completed);
    hub.expect_no_event(QUIET);
    // Un PID che nessuna esecuzione dichiara non cambia nulla.
    send_raw_signal(
        &fixture.socket,
        &json!({ "v": 1, "event": "Stop", "sessionId": S1, "pid": 999_999, "cwd": root }),
    );
    hub.expect_no_event(QUIET);
    let result = hub.discover();
    assert_eq!(state_of(&result, &a), SessionState::Working);
    assert_eq!(state_of(&result, &b), SessionState::Completed);
}

#[test]
fn m4_a12b_signal_before_discovery() {
    let fixture = Fixture::new("a12b");
    let mut hub = fixture.start();
    // Il segnale arriva prima che la discovery veda l'esecuzione.
    signal(&hook_payload("Stop", S1, &fixture.root), &fixture.socket);
    std::thread::sleep(QUIET);
    fixture
        .claude
        .set_agents(&json!([agent(S1, pid(), T0, &fixture.root, Some("busy"))]));
    let result = hub.discover();
    assert_eq!(
        state_of(&result, &totum_session(S1, pid(), T0)),
        SessionState::Completed
    );
}

#[test]
fn m4_a13_discovery_failure() {
    let fixture = Fixture::new("a13");
    fixture
        .claude
        .set_agents(&json!([agent(S1, 601, T0, &fixture.root, Some("busy"))]));
    let mut hub = fixture.start();
    let session = totum_session(S1, 601, T0);
    let first = hub.discover();
    assert_eq!(state_of(&first, &session), SessionState::Working);
    fixture.claude.set_failing(true);
    let second = hub.discover();
    assert_eq!(second.runtimes.len(), 1);
    assert_eq!(second.runtimes[0].state, RuntimeState::Degraded);
    assert_eq!(state_of(&second, &session), SessionState::Unknown);
    // JSON non valido: stesso esito.
    fixture.claude.set_failing(false);
    fs::write(fixture.claude.dir.join("agents.json"), "{not json").unwrap();
    let third = hub.discover();
    assert_eq!(third.runtimes[0].state, RuntimeState::Degraded);
    assert_eq!(state_of(&third, &session), SessionState::Unknown);
}

#[test]
fn m4_a14_operation_rejected() {
    let (_fixture, mut hub, session) = attached_single("a14");
    let operation_id = OperationId::new("op-1").unwrap();
    hub.send(AdapterMessage::Operation(Operation {
        operation_id: operation_id.clone(),
        session_id: session,
        expires_at_unix_ms: None,
        operation: OperationBody::Stop,
    }));
    let rejected = hub
        .recv_matching(WAIT, |m| match m {
            AdapterMessage::OperationRejected(r) => Some(r.clone()),
            AdapterMessage::OperationAccepted(_) | AdapterMessage::OperationResult(_) => {
                panic!("M4 must not accept operations: {m:?}")
            }
            _ => None,
        })
        .expect("operationRejected");
    assert_eq!(rejected.operation_id, operation_id);
}

#[test]
fn m4_a15_ping_shutdown() {
    let fixture = Fixture::new("a15");
    let mut hub = fixture.start();
    hub.send(AdapterMessage::Ping(Ping { nonce: 42 }));
    let nonce = hub
        .recv_matching(WAIT, |m| match m {
            AdapterMessage::Pong(p) => Some(p.nonce),
            _ => None,
        })
        .expect("pong");
    assert_eq!(nonce, 42);
    assert!(wait_path(&fixture.socket, true, WAIT));
    hub.shutdown();
    let status = hub
        .wait_exit(Duration::from_secs(2))
        .expect("exit within 2 s");
    assert_eq!(status.code(), Some(0));
    assert!(!fixture.socket.exists(), "socket removed on shutdown");
}

#[test]
fn m4_a15b_stdin_closed() {
    let fixture = Fixture::new("a15b");
    let mut hub = fixture.start();
    assert!(wait_path(&fixture.socket, true, WAIT));
    hub.close_stdin();
    let status = hub
        .wait_exit(Duration::from_secs(2))
        .expect("exit within 2 s");
    assert_eq!(status.code(), Some(0));
    assert!(!fixture.socket.exists(), "socket removed at end of stdin");
}

#[test]
fn m4_a16_socket_directory_permissions() {
    let fixture = Fixture::new("a16");
    let open_dir = fixture.tmp.subdir("open");
    fs::set_permissions(
        &open_dir,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let mut args = fixture.args();
    args[5] = open_dir.join("h.sock").into();
    let output = Hub::spawn(&args)
        .wait_with_output()
        .expect("adapter output");
    assert_eq!(
        output.status.code(),
        Some(2),
        "group/other access to the socket dir"
    );
    // Un file regolare al percorso del socket non viene sostituito.
    let regular = fixture.socket.clone();
    fs::write(&regular, "keep").unwrap();
    let output = Hub::spawn(&fixture.args())
        .wait_with_output()
        .expect("adapter output");
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(fs::read_to_string(&regular).unwrap(), "keep");
}

#[test]
fn m4_h01_no_socket_env() {
    let tmp = TempDir::new("h01");
    let payload = hook_payload("PreToolUse", S1, &tmp.path);
    let (output, _) = run_hook(payload.to_string().as_bytes(), None);
    assert_hook_silent(&output);
}

#[test]
fn m4_h02_missing_socket() {
    let tmp = TempDir::new("h02");
    let payload = hook_payload("PreToolUse", S1, &tmp.path);
    let (output, elapsed) = run_hook(payload.to_string().as_bytes(), Some(&tmp.join("none.sock")));
    assert_hook_silent(&output);
    assert!(elapsed < Duration::from_secs(1), "took {elapsed:?}");
}

#[test]
fn m4_h03_stalled_listener() {
    let tmp = TempDir::new("h03");
    let socket = tmp.join("h.sock");
    // Un ascoltatore che non accetta mai: Totum bloccato.
    let _listener = UnixListener::bind(&socket).unwrap();
    let payload = hook_payload("PreToolUse", S1, &tmp.path);
    for _ in 0..3 {
        let (output, elapsed) = run_hook(payload.to_string().as_bytes(), Some(&socket));
        assert_hook_silent(&output);
        assert!(elapsed < Duration::from_secs(1), "took {elapsed:?}");
    }
}

#[test]
fn m4_h04_minimized_payload() {
    let tmp = TempDir::new("h04");
    let socket = tmp.join("h.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let secret = "SECRET-MARKER-7f3a";
    let mut payload = hook_payload("Notification", S1, &tmp.path);
    payload["notification_type"] = json!("permission_prompt");
    payload["reason"] = json!("other");
    payload["prompt"] = json!(format!("please use {secret}"));
    payload["tool_input"] = json!({ "command": format!("echo {secret}") });
    payload["tool_response"] = json!({ "stdout": secret });
    payload["last_assistant_message"] = json!(secret);
    payload["message"] = json!(secret);
    payload["transcript_path"] = json!(format!("/x/{secret}.jsonl"));
    let (output, _) = run_hook(payload.to_string().as_bytes(), Some(&socket));
    assert_hook_silent(&output);
    let frame = accept_one_frame(&listener, WAIT).expect("one signal frame");
    let text = String::from_utf8(frame).expect("utf-8 frame");
    assert!(!text.contains("SECRET"), "content leaked: {text}");
    let value: Value = serde_json::from_str(&text).expect("json frame");
    let keys: BTreeSet<&str> = value
        .as_object()
        .unwrap()
        .keys()
        .map(|k| k.as_str())
        .collect();
    let allowed: BTreeSet<&str> = [
        "v",
        "event",
        "sessionId",
        "pid",
        "cwd",
        "notificationType",
        "reason",
    ]
    .into();
    assert!(keys.is_subset(&allowed), "unexpected keys {keys:?}");
    assert_eq!(value["v"], json!(1));
    assert_eq!(value["event"], json!("Notification"));
    assert_eq!(value["sessionId"], json!(S1));
    assert_eq!(value["pid"], json!(pid()));
    assert_eq!(value["cwd"], json!(tmp.path.display().to_string()));
    assert_eq!(value["notificationType"], json!("permission_prompt"));
    assert_eq!(value["reason"], json!("other"));
}

#[test]
fn m4_h05_oversized_stdin() {
    let tmp = TempDir::new("h05");
    let socket = tmp.join("h.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let mut payload = hook_payload("PreToolUse", S1, &tmp.path);
    payload["prompt"] = json!("x".repeat(1_536 * 1024));
    let (output, elapsed) = run_hook(payload.to_string().as_bytes(), Some(&socket));
    assert_hook_silent(&output);
    assert!(elapsed < Duration::from_secs(1), "took {elapsed:?}");
    assert!(
        accept_one_frame(&listener, QUIET).is_none(),
        "no frame for oversized stdin"
    );
}

#[test]
fn m4_h06_invalid_payload() {
    let tmp = TempDir::new("h06");
    let socket = tmp.join("h.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let cwd = tmp.path.display().to_string();
    let cases: Vec<Vec<u8>> = vec![
        b"not json".to_vec(),
        b"".to_vec(),
        json!([1, 2]).to_string().into_bytes(),
        json!({ "session_id": S1, "cwd": cwd })
            .to_string()
            .into_bytes(),
        json!({ "hook_event_name": "Stop", "cwd": cwd })
            .to_string()
            .into_bytes(),
        json!({ "hook_event_name": "Stop", "session_id": S1 })
            .to_string()
            .into_bytes(),
        json!({ "hook_event_name": 7, "session_id": S1, "cwd": cwd })
            .to_string()
            .into_bytes(),
    ];
    for payload in cases {
        let (output, _) = run_hook(&payload, Some(&socket));
        assert_hook_silent(&output);
    }
    assert!(
        accept_one_frame(&listener, QUIET).is_none(),
        "no frame for invalid payloads"
    );
}

#[test]
fn m4_p01_plugin_manifest() {
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("plugin");
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(base.join(".claude-plugin/plugin.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["name"], json!("totum"));
    let hooks: Value =
        serde_json::from_str(&fs::read_to_string(base.join("hooks/hooks.json")).unwrap()).unwrap();
    let events = hooks["hooks"].as_object().expect("hooks object");
    let names: BTreeSet<&str> = events.keys().map(|k| k.as_str()).collect();
    let expected: BTreeSet<&str> = [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PermissionRequest",
        "PostToolUse",
        "PostToolUseFailure",
        "Notification",
        "Stop",
        "StopFailure",
        "SessionEnd",
    ]
    .into();
    assert_eq!(names, expected);
    for (event, groups) in events {
        let groups = groups.as_array().expect("groups");
        assert_eq!(groups.len(), 1, "{event}");
        assert!(
            groups[0].get("matcher").is_none(),
            "{event} must not filter"
        );
        let list = groups[0]["hooks"].as_array().expect("hooks list");
        assert_eq!(list.len(), 1, "{event}");
        let hook = &list[0];
        assert_eq!(hook["type"], json!("command"), "{event}");
        // Da M5 `PermissionRequest` è l'unico hook sincrono: lo verifica
        // `m5_a18_plugin`.
        if event != "PermissionRequest" {
            assert_eq!(hook["async"], json!(true), "{event} must be async");
        }
        assert_eq!(
            hook["command"],
            json!("\"${CLAUDE_PLUGIN_ROOT}/bin/totum-claude-hook\""),
            "{event}"
        );
    }
}

fn claude_dir_fixture(tmp: &TempDir) -> std::path::PathBuf {
    let claude = tmp.subdir("dot-claude");
    let project = claude.join("projects/-tmp-test-work");
    let other = claude.join("projects/-Users-someone-real");
    fs::create_dir_all(project.join("memory")).unwrap();
    fs::create_dir_all(&other).unwrap();
    fs::write(project.join(format!("{S1}.jsonl")), "a").unwrap();
    fs::write(project.join(format!("{S2}.jsonl")), "b").unwrap();
    fs::write(other.join(format!("{S3}.jsonl")), "c").unwrap();
    fs::write(other.join("notes.txt"), "keep").unwrap();
    fs::create_dir_all(claude.join(format!("session-env/{S1}"))).unwrap();
    fs::create_dir_all(claude.join(format!("session-env/{S2}"))).unwrap();
    claude
}

fn tree(dir: &std::path::Path) -> BTreeSet<String> {
    fn walk(base: &std::path::Path, dir: &std::path::Path, out: &mut BTreeSet<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            out.insert(path.strip_prefix(base).unwrap().display().to_string());
            if path.is_dir() && !path.is_symlink() {
                walk(base, &path, out);
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(dir, dir, &mut out);
    out
}

#[test]
fn m4_c01_cleanup_scope() {
    let tmp = TempDir::new("c01");
    let claude = claude_dir_fixture(&tmp);
    let before = tree(&claude);
    let report = cleanup_session(&claude, S1).expect("cleanup");
    let after = tree(&claude);
    let removed: BTreeSet<String> = before.difference(&after).cloned().collect();
    let expected: BTreeSet<String> = [
        format!("projects/-tmp-test-work/{S1}.jsonl"),
        format!("session-env/{S1}"),
    ]
    .into();
    // La directory del progetto contiene ancora la sessione S2: resta, con la
    // sua `memory` vuota.
    assert_eq!(removed, expected);
    assert_eq!(report.removed.len(), 2);
    // Ora S2: la directory del progetto si svuota e si rimuove.
    cleanup_session(&claude, S2).expect("cleanup S2");
    let after = tree(&claude);
    assert!(!after.contains("projects/-tmp-test-work"));
    assert!(after.contains(&format!("projects/-Users-someone-real/{S3}.jsonl")));
    assert!(after.contains("projects/-Users-someone-real/notes.txt"));
    // Ripetere la pulizia non è un errore e non rimuove nulla.
    let again = cleanup_session(&claude, S2).expect("idempotent");
    assert!(again.removed.is_empty());
}

#[test]
fn m4_c02_cleanup_rejects_patterns() {
    let tmp = TempDir::new("c02");
    let claude = claude_dir_fixture(&tmp);
    let before = tree(&claude);
    for bad in [
        "*",
        "..",
        "../projects",
        "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c0*",
        "0B7C6A52-6F0E-4C1E-9D2A-1F3E5A7B9C01",
        "0b7c6a52/6f0e-4c1e-9d2a-1f3e5a7b9c01",
        "",
        "not-a-uuid",
    ] {
        let error = cleanup_session(&claude, bad).expect_err(bad);
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{bad}");
    }
    assert_eq!(tree(&claude), before);
}

#[test]
fn m4_c03_cleanup_non_empty() {
    let tmp = TempDir::new("c03");
    let claude = claude_dir_fixture(&tmp);
    let project = claude.join("projects/-tmp-test-work");
    // `memory` non vuota e `session-env/<id>` non vuota restano.
    fs::write(project.join("memory/note.md"), "x").unwrap();
    fs::write(claude.join(format!("session-env/{S1}/env")), "x").unwrap();
    // Un collegamento simbolico con il nome della sessione non si segue né si
    // rimuove, e il suo bersaglio resta.
    let target = tmp.join("target.jsonl");
    fs::write(&target, "t").unwrap();
    let linked = claude.join("projects/-linked");
    fs::create_dir_all(&linked).unwrap();
    symlink(&target, linked.join(format!("{S2}.jsonl"))).unwrap();
    cleanup_session(&claude, S1).expect("cleanup S1");
    cleanup_session(&claude, S2).expect("cleanup S2");
    let after = tree(&claude);
    assert!(after.contains("projects/-tmp-test-work/memory/note.md"));
    assert!(after.contains(&format!("session-env/{S1}/env")));
    assert!(after.contains(&format!("projects/-linked/{S2}.jsonl")));
    assert!(target.exists());
    assert!(!after.contains(&format!("projects/-tmp-test-work/{S1}.jsonl")));
}
