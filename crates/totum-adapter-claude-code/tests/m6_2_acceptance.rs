//! Prove di accettazione di M6.2
//! (`docs/plans/mvp-m6-2-claude-code-background-pty.md`): risposta a una
//! sessione Claude Code in background tramite `claude --resume` sotto PTY.
//! Scritte **prima** dell'implementazione; non modificarle durante
//! l'implementazione: se una sembra sbagliata, va segnalato nel rapporto e lo
//! decide la revisione.
//!
//! Le prove del modulo PTY (b08) sono unitarie in `src/pty.rs`, perché il
//! modulo è interno al crate.
#![cfg(any(target_os = "macos", target_os = "linux"))]

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::json;
use support::*;
use totum_contract::error::ErrorCode;
use totum_contract::ids::{OperationId, RequestId, SessionId};
use totum_contract::message::AdapterMessage;
use totum_contract::surface_b::RequestKind;
use totum_contract::surface_c::{
    DiscoveryResult, Operation, OperationBody, OperationOutcome, RequestRaised, RequestResolution,
    UnavailableCapabilityReason, UnknownOutcomeReason,
};

const S1: &str = "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01";
const T0: u64 = 1_796_398_588_002;
/// Descrizione fissa della richiesta di input (specifica, «Apertura» di M6.1).
const DESCRIPTION: &str = "Claude Code attende un input";
/// Impronta di riferimento delle specifiche M6.1 e M6.2: SHA-256 di
/// `"input\n"` seguito da `S1`.
const INPUT_DIGEST: &str = "4c15ffabd3a257f1f1fbcfd84eb5a4e0e9ba6042cc7aec7e8cd991aa8dd0326f";

const LAUNCHER: &str = env!("CARGO_BIN_EXE_totum-claude");

fn pid() -> u32 {
    std::process::id()
}

fn session() -> SessionId {
    totum_session(S1, pid(), T0)
}

fn activity(fixture: &Fixture) -> serde_json::Value {
    hook_payload("UserPromptSubmit", S1, &fixture.root)
}

fn stop(fixture: &Fixture) -> serde_json::Value {
    hook_payload("Stop", S1, &fixture.root)
}

/// Un'uscita di `claude agents --json` con la sola sessione data.
fn background_entry(fixture: &Fixture, name: &str) -> serde_json::Value {
    json!([agent_with(
        S1,
        pid(),
        T0,
        &fixture.root,
        "background",
        name,
        Some("idle")
    )])
}

struct BgFixture {
    fixture: Fixture,
}

impl BgFixture {
    /// Una sessione background di Totum scoperta, senza ancora nessun segnale.
    fn new(tag: &str) -> Self {
        let fixture = Fixture::new(tag);
        fixture
            .claude
            .set_agents(&background_entry(&fixture, "totum-m62"));
        Self { fixture }
    }

    fn start(&self, extra: &[&str]) -> Hub {
        let mut args: Vec<OsString> = self.fixture.args();
        for value in extra {
            args.push((*value).into());
        }
        Hub::start(&args)
    }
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

/// Attende che una discovery dichiari `capability` per la sessione e la
/// restituisce insieme alle capability assenti.
fn wait_capability(
    hub: &mut Hub,
    wanted: &SessionId,
    capability: &str,
) -> (
    BTreeSet<String>,
    BTreeMap<String, UnavailableCapabilityReason>,
) {
    let deadline = Instant::now() + WAIT;
    loop {
        let result = hub.discover();
        let (declared, missing) = entry_of(&result, wanted);
        if declared.contains(capability) {
            return (declared, missing);
        }
        assert!(
            Instant::now() < deadline,
            "capability `{capability}` never declared: {declared:?} {missing:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Ambiente pronto: sessione background di Totum scoperta, preparata
/// (`SessionStart`) e collegata; la discovery riporta `receiveInput` e
/// `reply` senza alcun canale.
fn ready_bg(tag: &str, extra: &[&str]) -> (Fixture, Hub, SessionId) {
    let bg = BgFixture::new(tag);
    let mut hub = bg.start(extra);
    let wanted = session();
    let result = hub.discover();
    assert!(ids(&result).contains(wanted.as_str()));
    hub.attach(&wanted);
    signal(
        &hook_payload("SessionStart", S1, &bg.fixture.root),
        &bg.fixture.socket,
    );
    let (declared, _missing) = wait_capability(&mut hub, &wanted, "receiveInput");
    assert!(declared.contains("reply"), "{declared:?}");
    while hub.next_event(QUIET).is_some() {}
    (bg.fixture, hub, wanted)
}

fn next_raised(hub: &mut Hub) -> RequestRaised {
    hub.recv_matching(WAIT, |message| match message {
        AdapterMessage::RequestRaised(raised) => Some(raised.clone()),
        _ => None,
    })
    .expect("requestRaised within the deadline")
}

/// Apre una richiesta di input con il `Stop` di una sessione background.
fn open_stop_request(hub: &mut Hub, fixture: &Fixture) -> RequestRaised {
    signal(&stop(fixture), &fixture.socket);
    next_raised(hub)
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
    expect_result_within(hub, operation, WAIT)
}

/// Come `expect_result`, con una finestra esplicita: un sender silenzioso
/// (b11) chiude l'operazione solo alla scadenza della finestra del resume.
fn expect_result_within(
    hub: &mut Hub,
    operation: &OperationId,
    window: Duration,
) -> OperationOutcome {
    let accepted = hub.recv_matching(window, |message| match message {
        AdapterMessage::OperationAccepted(accepted) if &accepted.operation_id == operation => {
            Some(())
        }
        AdapterMessage::OperationRejected(rejected) if &rejected.operation_id == operation => {
            panic!("operation rejected: {rejected:?}")
        }
        _ => None,
    });
    assert!(accepted.is_some(), "operationAccepted");
    hub.recv_matching(window, |message| match message {
        AdapterMessage::OperationResult(result) if &result.operation_id == operation => {
            Some(result.outcome.clone())
        }
        _ => None,
    })
    .expect("operationResult within the deadline")
}

fn expect_rejected(hub: &mut Hub, operation: &OperationId) -> totum_contract::error::ProtocolError {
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

/// Attende che il finto `claude` abbia registrato un sender `--resume`.
fn wait_resume_log(fixture: &Fixture) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        let log = fixture.claude.resume_log();
        if log.contains("arg=--resume") {
            return log;
        }
        assert!(
            Instant::now() < deadline,
            "no resume sender was started: {log:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn resume_senders(log: &str) -> usize {
    log.lines().filter(|line| *line == "arg=--resume").count()
}

fn field<'a>(log: &'a str, name: &str) -> Option<&'a str> {
    log.lines()
        .find_map(|line| line.strip_prefix(&format!("{name}=")))
}

/// Vero se il processo esiste ancora (o è uno zombie non raccolto).
fn alive(pid: u32) -> bool {
    Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn wait_dead(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    !alive(pid)
}

fn is_uuid_v4(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        match index {
            8 | 13 | 18 | 23 => {
                if *byte != b'-' {
                    return false;
                }
            }
            14 => {
                if *byte != b'4' {
                    return false;
                }
            }
            19 => {
                if !matches!(byte, b'8' | b'9' | b'a' | b'b') {
                    return false;
                }
            }
            _ => {
                if !byte.is_ascii_digit() && !(b'a'..=b'f').contains(byte) {
                    return false;
                }
            }
        }
    }
    true
}

fn launcher(args: &[&str]) -> std::process::Output {
    Command::new(LAUNCHER)
        .args(args)
        .output()
        .expect("run totum-claude")
}

#[test]
fn m6_2_b01_launcher_background() {
    let tmp = TempDir::new("m62b01");
    let bin = tmp.subdir("bin");
    let fake = FakeClaude::new(&bin);
    let plugin = tmp.subdir("plugin");

    let output = launcher(&[
        "--background",
        "--claude",
        fake.exe.to_str().expect("path utf-8"),
        "--plugin-dir",
        plugin.to_str().expect("path utf-8"),
        "--",
        "--model",
        "haiku",
    ]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    // L'uscita del figlio è risalita così com'è.
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("backgrounded"), "{stdout:?}");

    // Argomenti esatti: `--bg`, `--name totum-<uuid v4>`, `--plugin-dir`, i
    // soli argomenti dopo `--`. Nessuna configurazione MCP, nessun
    // `--session-id` (che `--bg` ignora) e nessun flag dei canali.
    let argv = fake.argv_log();
    let line = argv.lines().next().expect("argv recorded");
    let fields: Vec<&str> = line.split(' ').collect();
    assert_eq!(fields[0], "--bg");
    assert_eq!(fields[1], "--name");
    let name = fields[2];
    let uuid = name.strip_prefix("totum-").expect("name prefix totum-");
    assert!(is_uuid_v4(uuid), "name `{name}` is not totum-<uuid v4>");
    assert_eq!(fields[3], "--plugin-dir");
    assert_eq!(fields[4], plugin.to_str().expect("path utf-8"));
    assert_eq!(&fields[5..], ["--model", "haiku"]);
    assert!(!line.contains("--session-id"));
    assert!(!line.contains("--mcp-config"));
    assert!(!line.contains("--dangerously-load-development-channels"));

    // Il codice d'uscita del figlio è risalito.
    fake.set_bg_failing(true);
    let output = launcher(&[
        "--background",
        "--claude",
        fake.exe.to_str().expect("path utf-8"),
        "--",
    ]);
    assert_eq!(output.status.code(), Some(3), "{output:?}");

    // In background il canale non esiste: `--channel-socket` è un errore
    // d'uso, prima di qualunque avvio.
    let output = launcher(&[
        "--background",
        "--claude",
        fake.exe.to_str().expect("path utf-8"),
        "--channel-socket",
        tmp.join("c.sock").to_str().expect("path utf-8"),
        "--",
    ]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
}

#[test]
fn m6_2_b02_eligibility() {
    // Sessione background di Totum, preparata: `receiveInput` e `reply` sono
    // presenti senza canale.
    let fixture = Fixture::new("m62b02a");
    fixture
        .claude
        .set_agents(&background_entry(&fixture, "totum-m62a"));
    let mut hub = fixture.start();
    let wanted = session();
    hub.discover();
    hub.attach(&wanted);
    signal(
        &hook_payload("SessionStart", S1, &fixture.root),
        &fixture.socket,
    );
    let (declared, missing) = wait_capability(&mut hub, &wanted, "receiveInput");
    assert!(declared.contains("reply"), "{declared:?}");
    assert!(declared.contains("receiveApproval"), "{declared:?}");
    assert!(missing.is_empty(), "{missing:?}");
    drop(hub);

    // Nome estraneo (preparata): la sessione non è un background di Totum e
    // resta senza input, come una foreground.
    let fixture = Fixture::new("m62b02b");
    fixture
        .claude
        .set_agents(&background_entry(&fixture, "someone-else"));
    let mut hub = fixture.start();
    let wanted = session();
    hub.discover();
    hub.attach(&wanted);
    signal(
        &hook_payload("SessionStart", S1, &fixture.root),
        &fixture.socket,
    );
    let (_declared, missing) = wait_capability(&mut hub, &wanted, "receiveApproval");
    assert_eq!(
        missing.get("receiveInput"),
        Some(&UnavailableCapabilityReason::PreviewNotEnabled)
    );
    assert_eq!(
        missing.get("reply"),
        Some(&UnavailableCapabilityReason::PreviewNotEnabled)
    );
    drop(hub);

    // Background di Totum non preparata: `sessionNotPrepared`.
    let fixture = Fixture::new("m62b02c");
    fixture
        .claude
        .set_agents(&background_entry(&fixture, "totum-m62c"));
    let mut hub = fixture.start();
    let wanted = session();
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
    drop(hub);

    // Sessione interattiva preparata senza canale: `previewNotEnabled`, come
    // in M6.1.
    let fixture = Fixture::new("m62b02d");
    fixture
        .claude
        .set_agents(&json!([agent(S1, pid(), T0, &fixture.root, Some("idle"))]));
    let mut hub = fixture.start();
    let wanted = session();
    hub.discover();
    hub.attach(&wanted);
    signal(
        &hook_payload("SessionStart", S1, &fixture.root),
        &fixture.socket,
    );
    let (_declared, missing) = wait_capability(&mut hub, &wanted, "receiveApproval");
    assert_eq!(
        missing.get("receiveInput"),
        Some(&UnavailableCapabilityReason::PreviewNotEnabled)
    );
}

#[test]
fn m6_2_b03_raised_on_stop() {
    let (fixture, mut hub, wanted) = ready_bg("m62b03", &[]);
    // Nessuna richiesta senza `Stop`.
    let early = hub.recv_matching(QUIET, |message| match message {
        AdapterMessage::RequestRaised(_) => Some(()),
        _ => None,
    });
    assert!(early.is_none(), "requestRaised before Stop");

    let raised = open_stop_request(&mut hub, &fixture);
    assert_eq!(raised.session_id, wanted);
    assert_eq!(raised.kind, RequestKind::Input);
    assert_eq!(raised.action.description, DESCRIPTION);
    assert_eq!(raised.action.digest.as_str(), INPUT_DIGEST);
    assert!(raised.explanation.is_none());
    assert!(raised.reported_risk.is_none());
    assert!(raised.expires_at_unix_ms.is_some());
    // La richiesta cita la revisione dell'evento `Stop` appena emesso.
    assert!(raised.session_revision >= 1);
    drop(hub);

    // Una sessione foreground preparata non apre nulla su `Stop`.
    let fixture = Fixture::new("m62b03f");
    fixture
        .claude
        .set_agents(&json!([agent(S1, pid(), T0, &fixture.root, Some("idle"))]));
    let mut hub = fixture.start();
    let wanted = session();
    hub.discover();
    hub.attach(&wanted);
    signal(
        &hook_payload("SessionStart", S1, &fixture.root),
        &fixture.socket,
    );
    let _ = wait_capability(&mut hub, &wanted, "receiveApproval");
    while hub.next_event(QUIET).is_some() {}
    signal(&stop(&fixture), &fixture.socket);
    let raised = hub.recv_matching(QUIET, |message| match message {
        AdapterMessage::RequestRaised(_) => Some(()),
        _ => None,
    });
    assert!(
        raised.is_none(),
        "foreground session raised an input request"
    );
}

#[test]
fn m6_2_b10_stop_before_the_discovery_opens_at_attach() {
    // Un `Stop` arrivato prima che la discovery elenchi la sessione non si
    // perde: si ricorda e la richiesta di input si apre al collegamento.
    let bg = BgFixture::new("m62b10");
    let mut hub = bg.start(&[]);
    let wanted = session();
    signal(&stop(&bg.fixture), &bg.fixture.socket);
    let result = hub.discover();
    assert!(ids(&result).contains(wanted.as_str()));
    assert!(entry_of(&result, &wanted).0.contains("receiveInput"));
    hub.attach(&wanted);
    let raised = next_raised(&mut hub);
    assert_eq!(raised.session_id, wanted);
    assert_eq!(raised.kind, RequestKind::Input);
    assert_eq!(raised.action.description, DESCRIPTION);
    // La richiesta cita la revisione dell'evento emesso al collegamento.
    assert!(raised.session_revision >= 1);
}

#[test]
fn m6_2_b04_resume_delivery() {
    let (fixture, mut hub, wanted) = ready_bg("m62b04", &[]);
    let raised = open_stop_request(&mut hub, &fixture);
    let operation = send_operation(&mut hub, "op-b04", &wanted, reply(&raised, "ciao Claude"));

    // Il sender è `claude --resume <sessionId> <testo>`, nella directory
    // della sessione e sotto un PTY.
    let log = wait_resume_log(&fixture);
    assert_eq!(resume_senders(&log), 1, "{log:?}");
    assert_eq!(
        field(&log, "cwd"),
        Some(fixture.root.to_str().expect("path utf-8"))
    );
    assert_eq!(field(&log, "tty"), Some("yes"), "{log:?}");
    let args: Vec<&str> = log
        .lines()
        .filter_map(|line| line.strip_prefix("arg="))
        .collect();
    assert_eq!(args, ["--resume", S1, "--", "ciao Claude"]);
    assert!(!log.contains("--fork-session"));

    // La riga di consegna apre la finestra dell'effetto; un
    // `UserPromptSubmit` la conferma.
    signal(&activity(&fixture), &fixture.socket);
    expect_succeeded(&expect_result(&mut hub, &operation));

    // Il sender è stato chiuso e raccolto: la sessione resta la sua.
    let sender: u32 = field(&log, "pid")
        .expect("sender pid")
        .parse()
        .expect("numeric pid");
    assert!(wait_dead(sender, WAIT), "sender {sender} still alive");
    // Una richiesta decisa non produce `requestResolved`.
    assert!(
        next_resolved(&mut hub, QUIET).is_none(),
        "no requestResolved for a decided request"
    );
}

#[test]
fn m6_2_b05_no_effect() {
    let (fixture, mut hub, wanted) = ready_bg("m62b05", &["--input-confirm-ms", "300"]);
    let raised = open_stop_request(&mut hub, &fixture);
    let operation = send_operation(&mut hub, "op-b05", &wanted, reply(&raised, "ciao"));
    let log = wait_resume_log(&fixture);
    assert_eq!(resume_senders(&log), 1, "{log:?}");
    // Nessun effetto entro la finestra: incerto, e senza un secondo sender.
    let outcome = expect_result(&mut hub, &operation);
    expect_unknown(&outcome, UnknownOutcomeReason::NoAcknowledgement);
    assert_eq!(resume_senders(&fixture.claude.resume_log()), 1);
}

#[test]
fn m6_2_b06_refused() {
    let (fixture, mut hub, wanted) = ready_bg("m62b06", &[]);
    fixture.claude.set_resume_mode(Some("refuse"));
    let raised = open_stop_request(&mut hub, &fixture);
    let operation = send_operation(&mut hub, "op-b06", &wanted, reply(&raised, "ciao"));
    // Il sender esce 1 senza la riga di consegna: rifiuto certo, senza
    // attendere un effetto.
    let outcome = expect_result(&mut hub, &operation);
    expect_failed(&outcome, ErrorCode::TargetUnavailable);
    assert_eq!(resume_senders(&fixture.claude.resume_log()), 1);
    // La richiesta è chiusa: una seconda decisione non è riprovabile.
    let again = send_operation(&mut hub, "op-b06b", &wanted, reply(&raised, "di nuovo"));
    assert_eq!(
        expect_rejected(&mut hub, &again).code,
        ErrorCode::AlreadyResolved
    );
}

#[test]
fn m6_2_b07_first_decision() {
    let (fixture, mut hub, wanted) = ready_bg("m62b07", &[]);
    let raised = open_stop_request(&mut hub, &fixture);
    // Un `UserPromptSubmit` della stessa esecuzione mentre la richiesta è
    // aperta è la prima decisione: chiude la richiesta senza consegnare.
    signal(&activity(&fixture), &fixture.socket);
    let resolved = next_resolved(&mut hub, WAIT).expect("requestResolved");
    assert_eq!(resolved.0, raised.request_id);
    assert_eq!(resolved.1, RequestResolution::Applied);
    // Nessun sender è partito e la `reply` successiva arriva tardi.
    assert!(
        fixture.claude.resume_log().is_empty(),
        "a sender was started: {:?}",
        fixture.claude.resume_log()
    );
    let operation = send_operation(&mut hub, "op-b07", &wanted, reply(&raised, "ciao"));
    assert_eq!(
        expect_rejected(&mut hub, &operation).code,
        ErrorCode::AlreadyResolved
    );
    assert!(fixture.claude.resume_log().is_empty());
}

#[test]
fn m6_2_b11_silent_sender() {
    // Un sender che non stampa la riga di consegna e non esce entro il
    // limite: nessuna prova né in un senso né nell'altro, e l'operazione
    // finisce incerta senza un secondo sender. La finestra è quella del
    // resume (rilievi M1 e M6 della revisione dell'8 dicembre 2026): con i
    // 2 s del canale l'esito arriverebbe mentre il sender sta ancora
    // lavorando.
    let (fixture, mut hub, wanted) = ready_bg("m62b11", &[]);
    fixture.claude.set_resume_mode(Some("silent"));
    let raised = open_stop_request(&mut hub, &fixture);
    let operation = send_operation(&mut hub, "op-b11", &wanted, reply(&raised, "ciao"));
    let log = wait_resume_log(&fixture);
    assert_eq!(resume_senders(&log), 1, "{log:?}");
    // Il sender vive fino al limite dichiarato del PTY (10 s); l'esito
    // incerto arriva alla finestra del resume, senza un secondo tentativo.
    let outcome = expect_result_within(&mut hub, &operation, Duration::from_secs(20));
    expect_unknown(&outcome, UnknownOutcomeReason::RuntimeUnobservable);
    assert_eq!(resume_senders(&fixture.claude.resume_log()), 1);
    // Il sender è stato fermato e raccolto al limite.
    let sender: u32 = field(&log, "pid")
        .expect("sender pid")
        .parse()
        .expect("numeric pid");
    assert!(
        wait_dead(sender, Duration::from_secs(15)),
        "sender {sender} still alive"
    );
    // Una richiesta decisa non produce `requestResolved`.
    assert!(next_resolved(&mut hub, QUIET).is_none());
}

#[test]
fn m6_2_b09_harness() {
    // La suite richiede un PTY: altrove non gira (il crate è solo Unix).
    const { assert!(cfg!(unix)) };
    // Nessuna prova tocca la directory reale di Claude Code dell'utente: il
    // solo programma avviato è il finto `claude` del fixture.
    let claude_home: Option<PathBuf> = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join(".claude"));
    let before: Option<Option<std::time::SystemTime>> =
        claude_home.as_deref().map(|path: &Path| {
            fs::metadata(path)
                .ok()
                .and_then(|meta| meta.modified().ok())
        });

    let (fixture, mut hub, wanted) = ready_bg("m62b09", &[]);
    let raised = open_stop_request(&mut hub, &fixture);
    let operation = send_operation(&mut hub, "op-b09", &wanted, reply(&raised, "ciao"));
    let _log = wait_resume_log(&fixture);
    signal(&activity(&fixture), &fixture.socket);
    expect_succeeded(&expect_result(&mut hub, &operation));

    let after: Option<Option<std::time::SystemTime>> = claude_home.as_deref().map(|path: &Path| {
        fs::metadata(path)
            .ok()
            .and_then(|meta| meta.modified().ok())
    });
    assert_eq!(before, after, "the real claude directory was touched");
    // Ogni invocazione del finto è una discovery, una versione o un resume:
    // nessun altro programma è stato avviato al posto suo.
    for line in fixture.claude.argv_log().lines() {
        assert!(
            line.starts_with("agents")
                || line.starts_with("--version")
                || line.starts_with("--resume"),
            "unexpected claude invocation: {line:?}"
        );
    }
}
