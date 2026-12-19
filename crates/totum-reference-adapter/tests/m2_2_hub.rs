//! Prove di accettazione di M2.2: il nucleo dell'hub (`totum_daemon::hub`)
//! sopra l'adapter di riferimento. Specifica: `docs/m2-hub.md`, sezione M2.2.
//!
//! Le prove usano soltanto l'API pubblica dell'hub e leggono gli eventi degli
//! stream come documenti JSON della superficie B. L'implementatore non
//! modifica questo file; una prova che sembra sbagliata si segnala nella PR.

#[path = "support/harness.rs"]
mod harness;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use totum_contract::error::ErrorCode;
use totum_contract::ids::{CommandId, ProductId, RequestId, SessionId, TechnicalSurfaceId};
use totum_contract::surface_b::{
    CommandBody, CommandLookupOutcome, CommandState, CommandSubmit, RequestState, RiskClass,
};
use totum_contract::{Body, decode};
use totum_daemon::adapter_host::{AdapterHost, HostConfig, HostError, HostState};
use totum_daemon::authz::{AuthzError, SuspensionReason};
use totum_daemon::controller_registry::ControllerGrants;
use totum_daemon::hub::{Hub, HubAdapter, HubError, HubOptions};
use totum_daemon::journal::Journal;
use totum_daemon::platform;
use totum_daemon::streaming::{Destination, Resume, ResyncReason, StreamEvent};

const ADAPTER: &str = "reference";
const INSTANCE: &str = "ref.adapter";
const CONTROLLER: &str = "controller-1";
const PATIENCE: Duration = Duration::from_secs(10);
const SLICE: Duration = Duration::from_millis(100);

// --- attrezzatura -----------------------------------------------------------

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/m2-2-hub-tests");
        std::fs::create_dir_all(&base).expect("directory di prova");
        let path = base.join(format!(
            "{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).expect("radice di prova");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn skip_if_elevated() -> bool {
    let elevated = platform::is_elevated().expect("rilevamento dell'elevazione");
    if elevated {
        eprintln!("prova saltata: esecuzione elevata, la radice di stato verrebbe rifiutata");
    }
    elevated
}

/// La radice di stato è una sottocartella che la piattaforma crea con i
/// permessi che esige, indipendentemente dall'umask del processo di prova.
fn open_journal(scratch: &Path) -> Journal {
    harness::open_journal(&scratch.join("state"))
}

fn adapter(mode: &str) -> HubAdapter {
    let mut host = HostConfig::new(
        PathBuf::from(env!("CARGO_BIN_EXE_totum-reference-adapter")),
        ProductId::new("reference").expect("prodotto sintetico"),
        TechnicalSurfaceId::new("synthetic").expect("superficie sintetica"),
    )
    .expect("configurazione dell'host");
    if mode != "normal" {
        host.arguments.push(mode.into());
    }
    HubAdapter {
        name: ADAPTER.to_owned(),
        host,
    }
}

fn open_hub(journal: Journal, mode: &str) -> Hub {
    Hub::open(journal, vec![adapter(mode)], HubOptions::default()).expect("hub aperto")
}

/// Hub con l'adapter avviato e le tre sessioni collegate.
fn started_hub(root: &Path, mode: &str) -> Hub {
    let mut hub = open_hub(open_journal(root), mode);
    // Il processo dell'adapter nasce qui, dentro la libreria: come ogni
    // avvio di un figlio, la chiamata passa dalla guardia dell'harness.
    let attached = harness::spawning(|| hub.start_adapter(ADAPTER)).expect("adapter avviato");
    assert_eq!(attached, 3, "the three discovered sessions are attached");
    hub
}

/// Identificatore Totum della sessione del runtime: l'unico che il controller
/// vede.
fn totum(hub: &Hub, provider: &str) -> SessionId {
    let record = hub
        .session_for_provider(INSTANCE, provider)
        .unwrap_or_else(|| panic!("session {provider} must be in the catalog"));
    record
        .id
        .as_str()
        .parse()
        .expect("identificatore Totum valido")
}

fn grant_sessions(hub: &mut Hub, providers: &[&str]) {
    let destinations: Vec<Destination> = providers
        .iter()
        .map(|provider| Destination::session(totum(hub, provider)))
        .collect();
    hub.register_controller(
        CONTROLLER,
        ControllerGrants::with_destinations(RiskClass::High, destinations),
    )
    .expect("controller registrato");
}

fn pump_until(hub: &mut Hub, what: &str, mut done: impl FnMut(&Hub) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done(hub) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        hub.pump(SLICE).expect("pump dell'hub");
    }
}

fn request_id(value: &str) -> RequestId {
    value.parse().expect("identificatore di richiesta")
}

fn request_state(hub: &Hub, session: &SessionId, request: &str) -> Option<RequestState> {
    hub.request(session, &request_id(request))
        .map(|record| record.state())
}

fn wait_for_request(hub: &mut Hub, provider: &str, request: &str) -> SessionId {
    let session = totum(hub, provider);
    pump_until(hub, request, |hub| {
        request_state(hub, &session, request).is_some()
    });
    session
}

/// Documento della superficie B contenuto nell'evento; verifica che il
/// contratto lo decodifichi come messaggio del controller.
fn document(event: &StreamEvent) -> Value {
    let message = decode(event.payload.as_bytes())
        .unwrap_or_else(|error| panic!("payload must decode: {error}\n{}", event.payload));
    assert!(
        matches!(message.body, Body::Controller(_)),
        "payload must be a controller message: {message:?}"
    );
    let value: Value = serde_json::from_str(&event.payload).expect("payload JSON");
    assert_eq!(value["surface"], json!("controller"));
    match value["type"].as_str() {
        Some("requestUpdate") => assert!(
            value["revision"]
                .as_u64()
                .is_some_and(|revision| revision >= 1),
            "a requestUpdate carries the current request revision: {value}"
        ),
        Some("sessionUpdate") => assert!(
            value["session"]["revision"].as_u64().is_some(),
            "a sessionUpdate carries the catalog revision: {value}"
        ),
        other => panic!("unexpected stream message type {other:?}: {value}"),
    }
    value
}

fn documents(events: &[StreamEvent]) -> Vec<Value> {
    events.iter().map(document).collect()
}

fn of_type<'a>(documents: &'a [Value], message_type: &str) -> Vec<&'a Value> {
    documents
        .iter()
        .filter(|document| document["type"] == json!(message_type))
        .collect()
}

/// Stati di una richiesta nell'ordine in cui gli stream li hanno pubblicati.
fn published_states(documents: &[Value], session: &SessionId, request: &str) -> Vec<String> {
    of_type(documents, "requestUpdate")
        .into_iter()
        .filter(|document| {
            document["request"]["sessionId"] == json!(session.as_str())
                && document["request"]["requestId"] == json!(request)
        })
        .map(|document| document["state"].as_str().expect("state").to_owned())
        .collect()
}

fn snapshot_documents(hub: &mut Hub) -> Vec<Value> {
    documents(&hub.snapshot(CONTROLLER).expect("snapshot").events)
}

fn approve(command: &str, session: &SessionId, update: &Value, confirmed: bool) -> CommandSubmit {
    CommandSubmit {
        command_id: command.parse::<CommandId>().expect("comando"),
        session_id: session.clone(),
        expires_at_unix_ms: None,
        command: CommandBody::Approve {
            request_id: request_id(update["request"]["requestId"].as_str().expect("requestId")),
            request_revision: update["revision"].as_u64().expect("request revision"),
            action_digest: update["request"]["action"]["digest"]
                .as_str()
                .expect("digest")
                .parse()
                .expect("digest valido"),
            confirmed,
        },
    }
}

fn reply(command: &str, session: &SessionId, update: &Value) -> CommandSubmit {
    CommandSubmit {
        command_id: command.parse::<CommandId>().expect("comando"),
        session_id: session.clone(),
        expires_at_unix_ms: None,
        command: CommandBody::Reply {
            request_id: request_id(update["request"]["requestId"].as_str().expect("requestId")),
            request_revision: update["revision"].as_u64().expect("request revision"),
            action_digest: update["request"]["action"]["digest"]
                .as_str()
                .expect("digest")
                .parse()
                .expect("digest valido"),
            confirmed: true,
            text: "yes".to_owned(),
        },
    }
}

/// Ultimo `requestUpdate` della richiesta visto dal controller nello snapshot:
/// il descrittore in `request`, lo stato e la revisione corrente della
/// richiesta, che il controller usa nel comando.
fn seen_request(hub: &mut Hub, session: &SessionId, request: &str) -> Value {
    let documents = snapshot_documents(hub);
    of_type(&documents, "requestUpdate")
        .into_iter()
        .rev()
        .find(|document| {
            document["request"]["sessionId"] == json!(session.as_str())
                && document["request"]["requestId"] == json!(request)
        })
        .unwrap_or_else(|| panic!("request {request} must be visible to the controller"))
        .clone()
}

// --- prove ------------------------------------------------------------------

#[test]
fn m2_2_h01_start_attaches_the_sessions_and_publishes_their_view() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.0, "normal");
    assert_eq!(hub.adapter_state(ADAPTER), Some(HostState::Ready));
    grant_sessions(&mut hub, &["sess.one", "sess.two", "sess.three"]);

    let one = totum(&hub, "sess.one");
    assert!(
        one.as_str().starts_with("totum.session."),
        "controllers see Totum ids, not provider ids: {one}"
    );
    let documents = snapshot_documents(&mut hub);
    let updates = of_type(&documents, "sessionUpdate");
    let seen: BTreeSet<String> = updates
        .iter()
        .map(|document| {
            document["session"]["sessionId"]
                .as_str()
                .expect("sessionId")
                .to_owned()
        })
        .collect();
    let expected: BTreeSet<String> = ["sess.one", "sess.two", "sess.three"]
        .iter()
        .map(|provider| totum(&hub, provider).as_str().to_owned())
        .collect();
    assert_eq!(seen, expected, "one view per catalog session");

    let record = hub
        .session_for_provider(INSTANCE, "sess.one")
        .expect("sess.one")
        .clone();
    let latest = updates
        .iter()
        .rev()
        .find(|document| document["session"]["sessionId"] == json!(one.as_str()))
        .expect("view of sess.one");
    assert_eq!(latest["session"]["productId"], json!("reference"));
    assert_eq!(latest["session"]["revision"], json!(record.revision));
    assert_eq!(
        latest["session"]["state"],
        serde_json::to_value(record.state).expect("state")
    );
    assert_eq!(
        latest["session"]["capabilities"],
        serde_json::to_value(&record.capabilities).expect("capabilities")
    );
    for document in &documents {
        assert!(
            !document.to_string().contains("\"sess.one\""),
            "provider session ids must not reach the controller: {document}"
        );
    }
}

#[test]
fn m2_2_h02_an_approval_request_is_admitted_with_the_hub_classification() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.0, "requests");
    let session = wait_for_request(&mut hub, "sess.one", "req.approval.one");
    assert_eq!(
        request_state(&hub, &session, "req.approval.one"),
        Some(RequestState::Pending)
    );
    grant_sessions(&mut hub, &["sess.one"]);

    let update = seen_request(&mut hub, &session, "req.approval.one");
    assert_eq!(update["state"], json!("pending"));
    assert_eq!(
        update["revision"],
        json!(1),
        "a new request starts at revision 1 and the controller sees it"
    );
    let request = &update["request"];
    assert_eq!(request["sessionId"], json!(session.as_str()));
    assert_eq!(request["kind"], json!("approval"));
    assert_eq!(request["reportedRisk"], json!("low"));
    assert_eq!(
        request["risk"],
        json!("high"),
        "the conservative policy classifies an unknown action as high"
    );
    assert_eq!(request["riskBasis"], json!("policy"));
}

#[test]
fn m2_2_h03_a_confirmed_approval_is_delivered_closed_and_not_repeated() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.0, "requests");
    let session = wait_for_request(&mut hub, "sess.one", "req.approval.one");
    grant_sessions(&mut hub, &["sess.one"]);
    let request = seen_request(&mut hub, &session, "req.approval.one");

    let submit = approve("cmd.approve.1", &session, &request, true);
    let receipt = hub.submit(CONTROLLER, submit.clone()).expect("submit");
    assert_eq!(receipt.state, CommandState::Succeeded, "{receipt:?}");
    assert_eq!(
        request_state(&hub, &session, "req.approval.one"),
        Some(RequestState::Applied)
    );
    let documents = snapshot_documents(&mut hub);
    assert_eq!(
        published_states(&documents, &session, "req.approval.one"),
        ["pending", "decided", "applied"],
        "every transition is published once, in order"
    );

    let again = hub.submit(CONTROLLER, submit).expect("idempotent submit");
    assert_eq!(again, receipt, "the same command returns the same receipt");
    let after = snapshot_documents(&mut hub);
    assert_eq!(after.len(), documents.len(), "nothing new is published");
    match hub
        .lookup(&"cmd.approve.1".parse().expect("comando"))
        .result
    {
        CommandLookupOutcome::Found { receipt: found } => assert_eq!(found, receipt),
        CommandLookupOutcome::NotFound => panic!("the command must be recorded"),
    }
}

#[test]
fn m2_2_h04_a_high_risk_decision_without_confirmation_is_denied() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.0, "requests");
    let session = wait_for_request(&mut hub, "sess.one", "req.approval.one");
    grant_sessions(&mut hub, &["sess.one"]);
    let request = seen_request(&mut hub, &session, "req.approval.one");

    let error = hub
        .submit(
            CONTROLLER,
            approve("cmd.unconfirmed", &session, &request, false),
        )
        .expect_err("a high-risk decision needs confirmation");
    assert!(
        matches!(error, HubError::Denied(AuthzError::ConfirmationRequired)),
        "{error:?}"
    );
    assert_eq!(
        request_state(&hub, &session, "req.approval.one"),
        Some(RequestState::Pending),
        "a denied decision leaves the request decidable"
    );
    assert_eq!(
        hub.lookup(&"cmd.unconfirmed".parse().expect("comando"))
            .result,
        CommandLookupOutcome::NotFound,
        "a denied command is not recorded"
    );
}

#[test]
fn m2_2_h05_a_reply_answers_the_input_request() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.0, "requests");
    let session = wait_for_request(&mut hub, "sess.two", "req.input.two");
    grant_sessions(&mut hub, &["sess.two"]);
    let request = seen_request(&mut hub, &session, "req.input.two");
    assert_eq!(request["request"]["kind"], json!("input"));

    let receipt = hub
        .submit(CONTROLLER, reply("cmd.reply.1", &session, &request))
        .expect("submit");
    assert_eq!(receipt.state, CommandState::Succeeded, "{receipt:?}");
    assert_eq!(
        request_state(&hub, &session, "req.input.two"),
        Some(RequestState::Applied)
    );
}

#[test]
fn m2_2_h06_a_grant_limits_both_visibility_and_decisions() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.0, "requests");
    let two = wait_for_request(&mut hub, "sess.two", "req.input.two");
    let one = wait_for_request(&mut hub, "sess.one", "req.approval.one");
    grant_sessions(&mut hub, &["sess.one"]);

    let documents = snapshot_documents(&mut hub);
    for document in &documents {
        assert!(
            !document.to_string().contains(two.as_str()),
            "a session outside the grant is invisible: {document}"
        );
    }
    let approval = seen_request(&mut hub, &one, "req.approval.one");
    let mut forged = approval.clone();
    forged["request"]["requestId"] = json!("req.input.two");
    let error = hub
        .submit(CONTROLLER, reply("cmd.forged", &two, &forged))
        .expect_err("the session is not granted");
    assert!(
        matches!(error, HubError::Denied(AuthzError::SessionNotGranted)),
        "{error:?}"
    );
    assert_eq!(
        request_state(&hub, &two, "req.input.two"),
        Some(RequestState::Pending)
    );
}

#[test]
fn m2_2_h07_a_local_decision_wins_over_the_remote_one() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.0, "local-decision");
    let session = totum(&hub, "sess.one");
    pump_until(&mut hub, "the runtime resolution", |hub| {
        request_state(hub, &session, "req.approval.one") == Some(RequestState::Applied)
    });
    grant_sessions(&mut hub, &["sess.one"]);
    let request = seen_request(&mut hub, &session, "req.approval.one");

    let receipt = hub
        .submit(CONTROLLER, approve("cmd.late", &session, &request, true))
        .expect("a late decision is answered with a receipt");
    assert_eq!(receipt.state, CommandState::Rejected, "{receipt:?}");
    assert_eq!(
        receipt.error.as_ref().map(|error| error.code),
        Some(ErrorCode::AlreadyResolved)
    );
    assert_eq!(
        hub.lookup(&"cmd.late".parse().expect("comando")).result,
        CommandLookupOutcome::NotFound,
        "nothing was dispatched, so nothing is recorded"
    );
    let documents = snapshot_documents(&mut hub);
    assert_eq!(
        published_states(&documents, &session, "req.approval.one"),
        ["pending", "applied"]
    );
}

#[test]
fn m2_2_h08_a_request_for_a_foreign_session_suspends_the_adapter() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.0, "stray-request");
    pump_until(&mut hub, "the suspension", |hub| {
        hub.suspension(INSTANCE).is_some()
    });
    let suspension = hub.suspension(INSTANCE).expect("adapter sospeso");
    assert_eq!(suspension.reason(), SuspensionReason::ProvenanceViolation);
    assert_eq!(
        hub.adapter_state(ADAPTER),
        Some(HostState::Ready),
        "a suspension blocks remote decisions; it does not stop the adapter"
    );

    let two = wait_for_request(&mut hub, "sess.two", "req.input.two");
    grant_sessions(&mut hub, &["sess.one", "sess.two"]);
    let documents = snapshot_documents(&mut hub);
    for document in &documents {
        assert!(
            !document.to_string().contains("sess.ghost"),
            "the stray request is never published: {document}"
        );
    }
    let request = seen_request(&mut hub, &two, "req.input.two");
    let error = hub
        .submit(CONTROLLER, reply("cmd.suspended", &two, &request))
        .expect_err("decisions are suspended");
    assert!(
        matches!(error, HubError::Denied(AuthzError::Suspended { .. })),
        "{error:?}"
    );
}

#[test]
fn m2_2_h09_a_cursor_resumes_in_the_same_process() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.0, "requests");
    let session = wait_for_request(&mut hub, "sess.one", "req.approval.one");
    grant_sessions(&mut hub, &["sess.one"]);
    let snapshot = hub.snapshot(CONTROLLER).expect("snapshot");
    let request = documents(&snapshot.events)
        .into_iter()
        .rev()
        .find(|document| document["type"] == json!("requestUpdate"))
        .expect("pending request")
        .clone();

    let receipt = hub
        .submit(CONTROLLER, approve("cmd.resume", &session, &request, true))
        .expect("submit");
    assert_eq!(receipt.state, CommandState::Succeeded);

    match hub.resume(CONTROLLER, &snapshot.cursor).expect("resume") {
        Resume::Resumed { deliveries, .. } => {
            let events: Vec<StreamEvent> = deliveries
                .into_iter()
                .map(|delivery| delivery.event)
                .collect();
            assert_eq!(
                published_states(&documents(&events), &session, "req.approval.one"),
                ["decided", "applied"],
                "only what happened after the cursor"
            );
        }
        other => panic!("the cursor must resume: {other:?}"),
    }
}

#[test]
fn m2_2_h10_reopen_rebuilds_the_state_and_invalidates_cursors() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.0, "requests");
    let one = wait_for_request(&mut hub, "sess.one", "req.approval.one");
    wait_for_request(&mut hub, "sess.two", "req.input.two");
    grant_sessions(&mut hub, &["sess.one", "sess.two"]);
    let request = seen_request(&mut hub, &one, "req.approval.one");
    let receipt = hub
        .submit(CONTROLLER, approve("cmd.before", &one, &request, true))
        .expect("submit");

    let sessions: Vec<_> = hub.sessions().cloned().collect();
    let requests: Vec<_> = hub
        .requests()
        .map(|(key, record)| (key.clone(), record.clone()))
        .collect();
    let snapshot = hub.snapshot(CONTROLLER).expect("snapshot");
    let event_ids: Vec<String> = snapshot
        .events
        .iter()
        .map(|event| event.event_id.as_str().to_owned())
        .collect();
    let distinct: BTreeSet<&String> = event_ids.iter().collect();
    assert_eq!(distinct.len(), event_ids.len(), "event ids are unique");

    let journal = hub.close().expect("hub chiuso");
    let mut hub = open_hub(journal, "requests");
    assert_eq!(hub.sessions().cloned().collect::<Vec<_>>(), sessions);
    assert_eq!(
        hub.requests()
            .map(|(key, record)| (key.clone(), record.clone()))
            .collect::<Vec<_>>(),
        requests
    );
    match hub.lookup(&"cmd.before".parse().expect("comando")).result {
        CommandLookupOutcome::Found { receipt: found } => assert_eq!(found, receipt),
        CommandLookupOutcome::NotFound => panic!("the command survives the reopen"),
    }
    assert_eq!(hub.adapter_state(ADAPTER), Some(HostState::Stopped));

    grant_sessions(&mut hub, &["sess.one", "sess.two"]);
    assert_eq!(
        hub.resume(CONTROLLER, &snapshot.cursor).expect("resume"),
        Resume::ResyncRequired {
            reason: ResyncReason::InvalidCursor
        },
        "cursors live only in the process that issued them (AD-029)"
    );
    let reopened: Vec<String> = hub
        .snapshot(CONTROLLER)
        .expect("snapshot")
        .events
        .iter()
        .map(|event| event.event_id.as_str().to_owned())
        .collect();
    assert_eq!(reopened, event_ids, "opening publishes nothing new");
}

#[test]
fn m2_2_h11_after_reopen_a_pending_request_waits_for_the_adapter() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.0, "requests");
    let two = wait_for_request(&mut hub, "sess.two", "req.input.two");
    let journal = hub.close().expect("hub chiuso");

    let mut hub = open_hub(journal, "requests");
    grant_sessions(&mut hub, &["sess.two"]);
    let request = seen_request(&mut hub, &two, "req.input.two");
    let receipt = hub
        .submit(CONTROLLER, reply("cmd.too.early", &two, &request))
        .expect("an early decision is answered with a receipt");
    assert_eq!(receipt.state, CommandState::Rejected, "{receipt:?}");
    let error = receipt.error.expect("rejection reason");
    assert_eq!(error.code, ErrorCode::TargetUnavailable);
    assert!(
        error.retryable,
        "the controller may retry once the adapter is back"
    );
    assert_eq!(
        request_state(&hub, &two, "req.input.two"),
        Some(RequestState::Pending)
    );

    assert_eq!(
        harness::spawning(|| hub.start_adapter(ADAPTER)).expect("adapter riavviato"),
        3
    );
    assert_eq!(
        totum(&hub, "sess.two"),
        two,
        "the Totum id survives the restart"
    );
    let deadline = Instant::now() + PATIENCE;
    let receipt = loop {
        hub.pump(SLICE).expect("pump dell'hub");
        let receipt = hub
            .submit(CONTROLLER, reply("cmd.after.restart", &two, &request))
            .expect("submit");
        if receipt.state != CommandState::Rejected || Instant::now() >= deadline {
            break receipt;
        }
    };
    assert_eq!(receipt.state, CommandState::Succeeded, "{receipt:?}");
    assert_eq!(
        request_state(&hub, &two, "req.input.two"),
        Some(RequestState::Applied)
    );
}

#[test]
fn m2_2_h12_an_unknown_controller_or_adapter_is_an_error() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = open_hub(open_journal(&scratch.0), "normal");
    assert!(
        hub.sessions().next().is_none(),
        "an empty journal has no sessions"
    );
    assert!(matches!(
        harness::spawning(|| hub.start_adapter("missing")),
        Err(HubError::UnknownAdapter)
    ));
    assert!(matches!(
        hub.snapshot("nobody"),
        Err(HubError::UnknownController)
    ));
    hub.register_controller(CONTROLLER, ControllerGrants::none())
        .expect("controller registrato");
    assert!(matches!(
        hub.register_controller(CONTROLLER, ControllerGrants::none()),
        Err(HubError::DuplicateController)
    ));
    assert!(
        hub.snapshot(CONTROLLER)
            .expect("snapshot")
            .events
            .is_empty(),
        "nothing is visible without grants"
    );
}

#[test]
fn m2_2_h13_the_host_waits_for_the_whole_timeout() {
    // Regressione segnalata dalla revisione: un timeout più lungo della fetta
    // interna di lettura deve essere atteso per intero, sia dalla lettura di
    // D6 sia da quella che consegna anche le richieste del runtime.
    let mut host = AdapterHost::new(adapter("normal").host);
    harness::spawning(|| host.start()).expect("adapter avviato");
    let wait = Duration::from_millis(400);

    let started = Instant::now();
    let error = host.next_event(wait).expect_err("nothing is attached");
    assert!(
        started.elapsed() >= wait - Duration::from_millis(20),
        "next_event returned after {:?}",
        started.elapsed()
    );
    assert!(matches!(error, HostError::Timeout { .. }), "{error:?}");

    let started = Instant::now();
    let error = host
        .next_adapter_event(wait)
        .expect_err("nothing is attached");
    assert!(
        started.elapsed() >= wait - Duration::from_millis(20),
        "next_adapter_event returned after {:?}",
        started.elapsed()
    );
    assert!(matches!(error, HostError::Timeout { .. }), "{error:?}");
    assert_eq!(host.state(), HostState::Ready, "a timeout is not a fault");
    host.stop().expect("adapter fermato");
}

#[test]
fn m2_2_h14_a_grant_cannot_name_a_session_that_does_not_exist_yet() {
    // Gli id Totum sono sequenziali: un grant su un id futuro coprirebbe una
    // sessione che nessuno ha ancora visto (rilievo della revisione).
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = open_hub(open_journal(&scratch.0), "normal");
    let future: SessionId = "totum.session.99".parse().expect("identificatore");
    let error = hub
        .register_controller(
            CONTROLLER,
            ControllerGrants::with_destinations(RiskClass::High, [Destination::session(future)]),
        )
        .expect_err("the session is not in the catalog");
    assert!(matches!(error, HubError::UnknownDestination), "{error:?}");
    assert!(
        matches!(hub.snapshot(CONTROLLER), Err(HubError::UnknownController)),
        "a refused registration leaves nothing behind"
    );
}
