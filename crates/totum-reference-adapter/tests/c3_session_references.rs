//! Prove di accettazione di C3: la vista della sessione pubblicata nello stream
//! porta i riferimenti opachi alla conversazione e all'esecuzione del runtime.
//! Specifica: `docs/c3-session-references.md`, decisione AD-038.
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
use totum_contract::ids::{ProductId, SessionId, TechnicalSurfaceId};
use totum_contract::surface_b::RiskClass;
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
const PROVIDERS: [&str; 3] = ["sess.one", "sess.two", "sess.three"];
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
            .join("target/c3-session-reference-tests");
        std::fs::create_dir_all(&base).expect("directory di prova");
        let path = base.join(format!(
            "{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).expect("radice di prova");
        Self(path)
    }

    fn marker(&self) -> PathBuf {
        self.0.join("exit-once.marker")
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

fn hub_with(root: &Path, arguments: &[&str]) -> Hub {
    let mut host = HostConfig::new(
        PathBuf::from(env!("CARGO_BIN_EXE_totum-reference-adapter")),
        ProductId::new("reference").expect("prodotto sintetico"),
        TechnicalSurfaceId::new("synthetic").expect("superficie sintetica"),
    )
    .expect("configurazione dell'host");
    host.arguments
        .extend(arguments.iter().map(|argument| (*argument).into()));
    Hub::open(
        open_journal(root),
        vec![HubAdapter {
            name: ADAPTER.to_owned(),
            host,
        }],
        HubOptions::default(),
    )
    .expect("hub aperto")
}

fn started_hub(root: &Path, arguments: &[&str]) -> Hub {
    let mut hub = hub_with(root, arguments);
    // Il processo dell'adapter nasce qui, dentro la libreria: come ogni
    // avvio di un figlio, la chiamata passa dalla guardia dell'harness.
    let attached = harness::spawning(|| hub.start_adapter(ADAPTER)).expect("adapter avviato");
    assert_eq!(attached, 3, "the three discovered sessions are attached");
    hub
}

fn totum(hub: &Hub, provider: &str) -> SessionId {
    hub.session_for_provider(INSTANCE, provider)
        .unwrap_or_else(|| panic!("session {provider} must be in the catalog"))
        .id
        .as_str()
        .parse()
        .expect("identificatore Totum valido")
}

fn reference(hub: &Hub, provider: &str, field: &str) -> String {
    let record = hub
        .session_for_provider(INSTANCE, provider)
        .unwrap_or_else(|| panic!("session {provider} must be in the catalog"));
    match field {
        "conversation" => record.conversation_id.clone(),
        "execution" => record.execution_id.clone(),
        other => panic!("unknown field {other}"),
    }
}

/// Grants del controller per le tre sessioni; le viste viaggiano per
/// destinazione di sessione.
fn grant_sessions(hub: &mut Hub) {
    let destinations: Vec<Destination> = PROVIDERS
        .iter()
        .map(|provider| Destination::session(totum(hub, provider)))
        .collect();
    hub.register_controller(
        CONTROLLER,
        ControllerGrants::with_destinations(RiskClass::High, destinations),
    )
    .expect("controller registrato");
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
    serde_json::from_str(&event.payload).expect("payload JSON")
}

/// Ultima vista pubblicata di una sessione nello snapshot del controller.
fn latest_view(hub: &mut Hub, session: &SessionId) -> Value {
    let snapshot = hub.snapshot(CONTROLLER).expect("snapshot");
    snapshot
        .events
        .iter()
        .rev()
        .map(document)
        .find(|document| {
            document["type"] == json!("sessionUpdate")
                && document["session"]["sessionId"] == json!(session.as_str())
        })
        .unwrap_or_else(|| panic!("session {session} must be visible to the controller"))
}

fn pump_until(hub: &mut Hub, what: &str, mut done: impl FnMut(&Hub) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done(hub) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        hub.pump(SLICE).expect("pump dell'hub");
    }
}

// --- prove ------------------------------------------------------------------

#[test]
fn c3_p01_every_session_view_carries_the_runtime_references() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.0, &["normal"]);
    grant_sessions(&mut hub);

    for provider in PROVIDERS {
        let session = totum(&hub, provider);
        let view = latest_view(&mut hub, &session);
        let session_view = &view["session"];
        assert_eq!(
            session_view["conversation"],
            json!({ "conversationId": reference(&hub, provider, "conversation") }),
            "{provider}: {view}"
        );
        assert_eq!(
            session_view["execution"],
            json!({ "executionId": reference(&hub, provider, "execution") }),
            "{provider}: {view}"
        );
    }
}

#[test]
fn c3_p02_two_executions_of_one_conversation_share_it_and_differ_in_execution() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.0, &["normal"]);
    grant_sessions(&mut hub);

    let one = totum(&hub, "sess.one");
    let two = totum(&hub, "sess.two");
    let three = totum(&hub, "sess.three");
    let one_view = latest_view(&mut hub, &one);
    let two_view = latest_view(&mut hub, &two);
    let three_view = latest_view(&mut hub, &three);

    // T12 letto dallo stream: stessa conversazione, esecuzioni distinte.
    assert_eq!(
        one_view["session"]["conversation"], two_view["session"]["conversation"],
        "the two executions share the persisted conversation"
    );
    assert_eq!(
        one_view["session"]["conversation"],
        json!({ "conversationId": "conv.shared" })
    );
    assert_ne!(
        one_view["session"]["execution"], two_view["session"]["execution"],
        "two executions are two sessions with distinct live executions"
    );
    assert_eq!(
        one_view["session"]["execution"],
        json!({ "executionId": "exec.one" })
    );
    assert_eq!(
        two_view["session"]["execution"],
        json!({ "executionId": "exec.two" })
    );
    assert_eq!(
        three_view["session"]["conversation"],
        json!({ "conversationId": "conv.other" }),
        "a third execution has its own conversation"
    );
}

#[test]
fn c3_p03_the_references_survive_an_adapter_loss() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let marker = scratch.marker();
    let arguments = [
        "exit-once".to_owned(),
        marker.to_str().expect("percorso UTF-8").to_owned(),
    ];
    let as_args = [arguments[0].as_str(), arguments[1].as_str()];
    let mut hub = started_hub(&scratch.0, &as_args);
    grant_sessions(&mut hub);

    let session = totum(&hub, "sess.two");
    let before = latest_view(&mut hub, &session);
    let conversation = before["session"]["conversation"].clone();
    let execution = before["session"]["execution"].clone();
    assert_eq!(conversation, json!({ "conversationId": "conv.shared" }));

    // L'adapter termina dopo il primo ping: le sessioni non concluse passano a
    // `unknown` e la vista nuova porta gli stessi riferimenti.
    pump_until(&mut hub, "the adapter to be lost", |hub| {
        hub.adapter_state(ADAPTER) == Some(HostState::Stopped)
    });
    let after = latest_view(&mut hub, &session);
    assert_eq!(after["session"]["state"], json!("unknown"), "{after}");
    assert_eq!(after["session"]["conversation"], conversation, "{after}");
    assert_eq!(after["session"]["execution"], execution, "{after}");
}
