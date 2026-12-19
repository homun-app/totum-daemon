//! Prove di accettazione di M3.1 sull'hub in libreria: grant gerarchici
//! (`hub` ⊇ progetto ⊇ sessione) per la visibilità negli stream e per
//! l'autorizzazione delle decisioni (AD-031).
//! Specifica: `docs/m3-controller.md`, sezione M3.1.
//!
//! Nell'adapter di riferimento `sess.one` appartiene a `proj.one`, `sess.two`
//! e `sess.three` a `proj.two`. L'implementatore non modifica questo file; una
//! prova che sembra sbagliata si segnala nella PR.

#[path = "support/harness.rs"]
mod harness;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use totum_contract::ids::{
    CommandId, ProductId, ProjectId, RequestId, SessionId, TechnicalSurfaceId,
};
use totum_contract::surface_b::{
    CommandBody, CommandState, CommandSubmit, RequestState, RiskClass,
};
use totum_contract::{Body, decode};
use totum_daemon::adapter_host::HostConfig;
use totum_daemon::authz::AuthzError;
use totum_daemon::controller_registry::ControllerGrants;
use totum_daemon::hub::{Hub, HubAdapter, HubError, HubOptions};
use totum_daemon::journal::Journal;
use totum_daemon::platform;
use totum_daemon::streaming::{Destination, StreamEvent};

const ADAPTER: &str = "reference";
const INSTANCE: &str = "ref.adapter";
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
            .join("target/m3-1-grants-tests");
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

fn open_journal(scratch: &Path) -> Journal {
    harness::open_journal(&scratch.join("state"))
}

fn open_hub(journal: Journal, mode: &str) -> Hub {
    let mut host = HostConfig::new(
        PathBuf::from(env!("CARGO_BIN_EXE_totum-reference-adapter")),
        ProductId::new("reference").expect("prodotto sintetico"),
        TechnicalSurfaceId::new("synthetic").expect("superficie sintetica"),
    )
    .expect("configurazione dell'host");
    if mode != "normal" {
        host.arguments.push(mode.into());
    }
    let adapter = HubAdapter {
        name: ADAPTER.to_owned(),
        host,
    };
    Hub::open(journal, vec![adapter], HubOptions::default()).expect("hub aperto")
}

fn start(hub: &mut Hub) {
    // Il processo dell'adapter nasce qui, dentro la libreria: come ogni
    // avvio di un figlio, la chiamata passa dalla guardia dell'harness.
    let attached = harness::spawning(|| hub.start_adapter(ADAPTER)).expect("adapter avviato");
    assert_eq!(attached, 3, "the three discovered sessions are attached");
}

fn project(id: &str) -> Destination {
    Destination::project(ProjectId::new(id).expect("progetto"))
}

fn register(hub: &mut Hub, controller: &str, destinations: Vec<Destination>) {
    hub.register_controller(
        controller,
        ControllerGrants::with_destinations(RiskClass::High, destinations),
    )
    .expect("controller registrato");
}

fn totum(hub: &Hub, provider: &str) -> SessionId {
    hub.session_for_provider(INSTANCE, provider)
        .unwrap_or_else(|| panic!("session {provider} must be in the catalog"))
        .id
        .as_str()
        .parse()
        .expect("identificatore Totum valido")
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

fn wait_for_request(hub: &mut Hub, provider: &str, request: &str) -> SessionId {
    let session = totum(hub, provider);
    pump_until(hub, request, |hub| {
        hub.request(&session, &request_id(request)).is_some()
    });
    session
}

fn document(event: &StreamEvent) -> Value {
    let message = decode(event.payload.as_bytes())
        .unwrap_or_else(|error| panic!("payload must decode: {error}"));
    assert!(matches!(message.body, Body::Controller(_)));
    serde_json::from_str(&event.payload).expect("payload JSON")
}

fn snapshot(hub: &mut Hub, controller: &str) -> Vec<Value> {
    hub.snapshot(controller)
        .expect("snapshot")
        .events
        .iter()
        .map(document)
        .collect()
}

/// Sessioni Totum di cui i documenti contengono una vista o una richiesta.
fn sessions_in(documents: &[Value]) -> BTreeSet<String> {
    documents
        .iter()
        .map(|document| match document["type"].as_str() {
            Some("sessionUpdate") => document["session"]["sessionId"].clone(),
            Some("requestUpdate") => document["request"]["sessionId"].clone(),
            other => panic!("unexpected stream message {other:?}"),
        })
        .map(|id| id.as_str().expect("session id").to_owned())
        .collect()
}

fn ids(hub: &Hub, providers: &[&str]) -> BTreeSet<String> {
    providers
        .iter()
        .map(|provider| totum(hub, provider).as_str().to_owned())
        .collect()
}

fn latest_request(documents: &[Value], session: &SessionId, request: &str) -> Value {
    documents
        .iter()
        .rev()
        .find(|document| {
            document["type"] == json!("requestUpdate")
                && document["request"]["sessionId"] == json!(session.as_str())
                && document["request"]["requestId"] == json!(request)
        })
        .unwrap_or_else(|| panic!("request {request} must be visible"))
        .clone()
}

fn decision(command: &str, session: &SessionId, update: &Value) -> CommandSubmit {
    let request = request_id(update["request"]["requestId"].as_str().expect("requestId"));
    let request_revision = update["revision"].as_u64().expect("request revision");
    let action_digest = update["request"]["action"]["digest"]
        .as_str()
        .expect("digest")
        .parse()
        .expect("digest valido");
    let command_body = match update["request"]["kind"].as_str() {
        Some("approval") => CommandBody::Approve {
            request_id: request,
            request_revision,
            action_digest,
            confirmed: true,
        },
        Some("input") => CommandBody::Reply {
            request_id: request,
            request_revision,
            action_digest,
            confirmed: true,
            text: "yes".to_owned(),
        },
        other => panic!("unexpected request kind {other:?}"),
    };
    CommandSubmit {
        command_id: command.parse::<CommandId>().expect("comando"),
        session_id: session.clone(),
        expires_at_unix_ms: None,
        command: command_body,
    }
}

// --- prove ------------------------------------------------------------------

#[test]
fn m3_1_g01_a_hub_grant_registered_before_discovery_sees_every_session() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = open_hub(open_journal(&scratch.0), "normal");
    register(&mut hub, "c-hub", vec![Destination::hub()]);
    assert!(
        snapshot(&mut hub, "c-hub").is_empty(),
        "nothing published yet"
    );

    start(&mut hub);
    let documents = snapshot(&mut hub, "c-hub");
    assert_eq!(
        sessions_in(&documents),
        ids(&hub, &["sess.one", "sess.two", "sess.three"]),
        "a hub grant covers sessions born after the registration"
    );
}

#[test]
fn m3_1_g02_a_project_grant_sees_only_its_project() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = open_hub(open_journal(&scratch.0), "normal");
    register(&mut hub, "c-two", vec![project("proj.two")]);
    register(&mut hub, "c-other", vec![project("proj.none")]);
    start(&mut hub);

    assert_eq!(
        sessions_in(&snapshot(&mut hub, "c-two")),
        ids(&hub, &["sess.two", "sess.three"])
    );
    assert!(
        snapshot(&mut hub, "c-other").is_empty(),
        "a project without sessions shows nothing"
    );
}

#[test]
fn m3_1_g03_a_session_grant_still_sees_exactly_its_session() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = open_hub(open_journal(&scratch.0), "normal");
    start(&mut hub);
    let one = totum(&hub, "sess.one");
    register(&mut hub, "c-one", vec![Destination::session(one.clone())]);
    assert_eq!(
        sessions_in(&snapshot(&mut hub, "c-one")),
        BTreeSet::from([one.as_str().to_owned()])
    );

    // Grant annidati: lo stesso evento compare una volta sola, e l'unione è
    // quella di `hub`, cioè gli eventi di tutte e tre le sessioni.
    register(
        &mut hub,
        "c-nested",
        vec![
            Destination::hub(),
            project("proj.one"),
            Destination::session(one.clone()),
        ],
    );
    register(&mut hub, "c-hub", vec![Destination::hub()]);
    let nested = hub.snapshot("c-nested").expect("snapshot").events;
    let mut seen = BTreeSet::new();
    for event in &nested {
        assert!(
            seen.insert(event.event_id.clone()),
            "event {:?} delivered twice",
            event.event_id
        );
    }
    let everything = hub.snapshot("c-hub").expect("snapshot").events;
    assert_eq!(nested, everything, "nested grants see what `hub` sees");
}

#[test]
fn m3_1_g04_a_hub_grant_decides_requests_in_every_project() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = open_hub(open_journal(&scratch.0), "requests");
    register(&mut hub, "c-hub", vec![Destination::hub()]);
    start(&mut hub);
    let one = wait_for_request(&mut hub, "sess.one", "req.approval.one");
    let two = wait_for_request(&mut hub, "sess.two", "req.input.two");

    let documents = snapshot(&mut hub, "c-hub");
    for (command, session, request) in [
        ("cmd.hub.1", &one, "req.approval.one"),
        ("cmd.hub.2", &two, "req.input.two"),
    ] {
        let update = latest_request(&documents, session, request);
        let receipt = hub
            .submit("c-hub", decision(command, session, &update))
            .expect("submit");
        assert_eq!(receipt.state, CommandState::Succeeded, "{receipt:?}");
        assert_eq!(
            hub.request(session, &request_id(request))
                .map(|record| record.state()),
            Some(RequestState::Applied)
        );
    }
}

#[test]
fn m3_1_g05_a_decision_outside_the_project_is_not_granted() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = open_hub(open_journal(&scratch.0), "requests");
    register(&mut hub, "c-hub", vec![Destination::hub()]);
    register(&mut hub, "c-one", vec![project("proj.one")]);
    start(&mut hub);
    let one = wait_for_request(&mut hub, "sess.one", "req.approval.one");
    let two = wait_for_request(&mut hub, "sess.two", "req.input.two");

    let visible = snapshot(&mut hub, "c-one");
    assert!(
        !sessions_in(&visible).contains(two.as_str()),
        "proj.two is not visible to a proj.one grant"
    );

    // Il controller di `proj.one` copia la richiesta che non vede da chi la
    // vede: il rifiuto arriva prima di ogni altra informazione.
    let foreign = latest_request(&snapshot(&mut hub, "c-hub"), &two, "req.input.two");
    let error = hub
        .submit("c-one", decision("cmd.foreign", &two, &foreign))
        .expect_err("a session outside the granted project");
    assert!(
        matches!(error, HubError::Denied(AuthzError::SessionNotGranted)),
        "{error:?}"
    );
    let stale = {
        let mut stale = foreign.clone();
        stale["revision"] = json!(999);
        stale
    };
    let error = hub
        .submit("c-one", decision("cmd.foreign.stale", &two, &stale))
        .expect_err("the grant check precedes the revision check");
    assert!(
        matches!(error, HubError::Denied(AuthzError::SessionNotGranted)),
        "{error:?}"
    );
    assert_eq!(
        hub.request(&two, &request_id("req.input.two"))
            .map(|record| record.state()),
        Some(RequestState::Pending)
    );

    // Nel proprio progetto la decisione passa.
    let own = latest_request(&visible, &one, "req.approval.one");
    let receipt = hub
        .submit("c-one", decision("cmd.own", &one, &own))
        .expect("submit");
    assert_eq!(receipt.state, CommandState::Succeeded, "{receipt:?}");
}

#[test]
fn m3_1_g06_live_deliveries_follow_the_hierarchy() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = open_hub(open_journal(&scratch.0), "normal");
    register(&mut hub, "c-hub", vec![Destination::hub()]);
    register(&mut hub, "c-one", vec![project("proj.one")]);
    let hub_stream = hub.snapshot("c-hub").expect("snapshot").stream;
    let one_stream = hub.snapshot("c-one").expect("snapshot").stream;
    start(&mut hub);

    let delivered = |hub: &mut Hub, stream| -> Vec<Value> {
        hub.poll(stream, 64)
            .expect("poll")
            .deliveries
            .iter()
            .map(|delivery| document(&delivery.event))
            .collect()
    };
    assert_eq!(
        sessions_in(&delivered(&mut hub, hub_stream)),
        ids(&hub, &["sess.one", "sess.two", "sess.three"])
    );
    assert_eq!(
        sessions_in(&delivered(&mut hub, one_stream)),
        ids(&hub, &["sess.one"])
    );
}

#[test]
fn m3_1_g07_the_project_is_journaled_with_the_event() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = open_hub(open_journal(&scratch.0), "normal");
    start(&mut hub);
    let expected = ids(&hub, &["sess.two", "sess.three"]);
    let journal = hub.close().expect("hub chiuso");

    // Dopo la riapertura nessun adapter è avviato: la visibilità viene
    // soltanto dagli eventi journalati e dal loro progetto.
    let mut hub = open_hub(journal, "normal");
    register(&mut hub, "c-two", vec![project("proj.two")]);
    assert_eq!(sessions_in(&snapshot(&mut hub, "c-two")), expected);
    for event in hub.snapshot("c-two").expect("snapshot").events {
        assert_eq!(
            event.project.as_ref().map(ProjectId::as_str),
            Some("proj.two"),
            "{event:?}"
        );
    }
}
