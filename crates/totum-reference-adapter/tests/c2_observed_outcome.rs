//! Prove di accettazione di C2: un esito che l'hub non ha potuto stabilire
//! diventa `applied` quando il runtime mostra l'effetto. Specifica:
//! `docs/c2-observed-outcome.md`.
//!
//! Le prove usano soltanto l'API pubblica dell'hub e leggono gli eventi degli
//! stream come documenti JSON della superficie B. L'implementatore non modifica
//! questo file; una prova che sembra sbagliata si segnala nella PR.

#[path = "support/harness.rs"]
mod harness;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use totum_contract::ids::{CommandId, ProductId, RequestId, SessionId, TechnicalSurfaceId};
use totum_contract::surface_b::{
    CommandBody, CommandLookupOutcome, CommandState, CommandSubmit, RequestState, RiskClass,
};
use totum_contract::surface_c::{OperationOutcome, UnknownOutcomeReason};
use totum_contract::{Body, decode};
use totum_daemon::adapter_host::{HostConfig, HostState};
use totum_daemon::controller_registry::ControllerGrants;
use totum_daemon::hub::{Hub, HubAdapter, HubOptions};
use totum_daemon::journal::Journal;
use totum_daemon::platform;
use totum_daemon::streaming::{Destination, StreamEvent};

const ADAPTER: &str = "reference";
const INSTANCE: &str = "ref.adapter";
const CONTROLLER: &str = "controller-1";
const REQUEST: &str = "req.approval.one";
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
            .join("target/c2-observed-outcome-tests");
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
        eprintln!("prova saltata: esecuzione elevata");
    }
    elevated
}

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
    host.arguments.push(mode.into());
    HubAdapter {
        name: ADAPTER.to_owned(),
        host,
    }
}

/// Hub con l'adapter avviato e le tre sessioni collegate.
fn started_hub(root: &Path, mode: &str) -> Hub {
    let mut hub = Hub::open(
        open_journal(root),
        vec![adapter(mode)],
        HubOptions::default(),
    )
    .expect("hub aperto");
    // Il processo dell'adapter nasce qui, dentro la libreria: come ogni
    // avvio di un figlio, la chiamata passa dalla guardia dell'harness.
    let attached = harness::spawning(|| hub.start_adapter(ADAPTER)).expect("adapter avviato");
    assert_eq!(attached, 3, "the three discovered sessions are attached");
    assert_eq!(hub.adapter_state(ADAPTER), Some(HostState::Ready));
    hub
}

/// Identificatore Totum della sessione del runtime: l'unico che il controller
/// vede.
fn totum(hub: &Hub, provider: &str) -> SessionId {
    hub.session_for_provider(INSTANCE, provider)
        .unwrap_or_else(|| panic!("session {provider} must be in the catalog"))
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

/// Ultimo `requestUpdate` della richiesta visto dal controller nello snapshot.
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

fn approve(command: &str, session: &SessionId, update: &Value) -> CommandSubmit {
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
            confirmed: true,
        },
    }
}

// --- prove ------------------------------------------------------------------

#[test]
fn c2_p01_an_uncertain_outcome_becomes_applied_when_the_effect_shows_up() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.0, "late-effect");
    grant_sessions(&mut hub, &["sess.one"]);

    let session = totum(&hub, "sess.one");
    pump_until(&mut hub, "the approval request", |hub| {
        request_state(hub, &session, REQUEST).is_some()
    });
    let request = seen_request(&mut hub, &session, REQUEST);
    assert_eq!(request["state"], json!("pending"), "{request}");

    // Il runtime accetta la decisione ma non lascia osservare l'effetto: la
    // ricevuta non dichiara successo.
    let receipt = hub
        .submit(CONTROLLER, approve("cmd.c2.one", &session, &request))
        .expect("decisione consegnata");
    assert_eq!(receipt.state, CommandState::OutcomeUnknown, "{receipt:?}");
    assert_eq!(
        receipt.outcome,
        Some(OperationOutcome::OutcomeUnknown {
            reason: UnknownOutcomeReason::RuntimeUnobservable
        }),
        "{receipt:?}"
    );

    // L'effetto arriva dopo: la richiesta passa ad `applied` e lo stream lo
    // pubblica, senza che il comando torni indietro.
    pump_until(&mut hub, "the applied request", |hub| {
        request_state(hub, &session, REQUEST) == Some(RequestState::Applied)
    });
    assert_eq!(
        published_states(&snapshot_documents(&mut hub), &session, REQUEST),
        ["pending", "decided", "outcomeUnknown", "applied"]
    );

    // Una seconda risoluzione non riapre nulla: la richiesta resta applicata e
    // il comando conserva l'esito con cui è stato risposto.
    let command = "cmd.c2.one".parse::<CommandId>().expect("comando");
    let CommandLookupOutcome::Found { receipt } = hub.lookup(&command).result else {
        panic!("the command stays recorded");
    };
    assert_eq!(receipt.state, CommandState::OutcomeUnknown, "{receipt:?}");
    assert_eq!(
        receipt.outcome,
        Some(OperationOutcome::OutcomeUnknown {
            reason: UnknownOutcomeReason::RuntimeUnobservable
        }),
        "{receipt:?}"
    );
    assert_eq!(
        request_state(&hub, &session, REQUEST),
        Some(RequestState::Applied)
    );
}
