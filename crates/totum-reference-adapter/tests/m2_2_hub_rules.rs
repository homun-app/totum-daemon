//! Prove supplementari di M2.2, aggiunte dall'implementatore a completamento
//! delle dodici di accettazione di `m2_2_hub.rs`: l'ordine di consegna
//! dell'host per le richieste del runtime, il sondaggio a attesa zero, i
//! rifiuti di `submit` che precedono ogni consegna, la lettura dello stream,
//! la vista di una sessione scoperta e mai cambiata e la revisione nuova che
//! `requestUpdate` porta dopo una consegna fallita. La terza tornata aggiunge
//! il comando registrato che appartiene al suo controller e la registrazione
//! rifiutata per intero quando nomina una sessione ignota.
//!
//! La radice di stato è una sottochiave che la piattaforma crea con 0700, così
//! la prova non dipende dall'umask del processo.

#[path = "support/harness.rs"]
mod harness;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use totum_contract::error::ErrorCode;
use totum_contract::ids::{
    CommandId, OperationId, ProductId, RequestId, SessionId, TechnicalSurfaceId,
};
use totum_contract::surface_b::{
    ActionDigest, CommandBody, CommandLookupOutcome, CommandReceipt, CommandState, CommandSubmit,
    RequestState, RiskClass,
};
use totum_contract::surface_c::{OperationBody, OperationOutcome};
use totum_contract::{Body, decode};
use totum_daemon::adapter_host::{
    AdapterEvent, AdapterHost, HostConfig, HostError, HostState, OperationResolution,
    RESPONSE_TIMEOUT,
};
use totum_daemon::authz::AuthzError;
use totum_daemon::command_dispatch::DispatchError;
use totum_daemon::controller_registry::ControllerGrants;
use totum_daemon::hub::{Hub, HubAdapter, HubError, HubOptions};
use totum_daemon::journal::Journal;
use totum_daemon::platform;
use totum_daemon::streaming::{Destination, Resume};

const ADAPTER: &str = "reference";
const CONTROLLER: &str = "controller-1";
const DIGEST: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const OTHER_DIGEST: &str = "0000000000000000000000000000000000000000000000000000000000000000";

// --- attrezzatura -----------------------------------------------------------

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/m2-2-rules-tests");
        std::fs::create_dir_all(&base).expect("directory di prova");
        let path = base.join(format!(
            "{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).expect("directory di prova");
        Self(path)
    }

    /// La radice di stato manca: la piattaforma la crea con la modalità
    /// richiesta, qualunque sia l'umask.
    fn state(&self) -> PathBuf {
        self.0.join("state")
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

fn open_journal(root: &Path) -> Journal {
    harness::open_journal(root)
}

fn config(mode: &str) -> HostConfig {
    let mut config = HostConfig::new(
        PathBuf::from(env!("CARGO_BIN_EXE_totum-reference-adapter")),
        ProductId::new("reference").expect("prodotto sintetico"),
        TechnicalSurfaceId::new("synthetic").expect("superficie sintetica"),
    )
    .expect("configurazione dell'host");
    if mode != "normal" {
        config.arguments.push(mode.into());
    }
    config
}

fn session(value: &str) -> SessionId {
    value.parse().expect("identificatore di sessione")
}

fn started_host(mode: &str) -> AdapterHost {
    let mut host = AdapterHost::new(config(mode));
    // Il processo dell'adapter nasce qui, dentro la libreria: come ogni
    // avvio di un figlio, la chiamata passa dalla guardia dell'harness.
    harness::spawning(|| host.start()).expect("avvio dell'adapter di riferimento");
    host.discover("disc.one".parse().expect("discovery"))
        .expect("discovery");
    host
}

fn adapter(mode: &str) -> HubAdapter {
    HubAdapter {
        name: ADAPTER.to_owned(),
        host: config(mode),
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
    assert_eq!(
        harness::spawning(|| hub.start_adapter(ADAPTER)).expect("adapter avviato"),
        3
    );
    hub
}

fn totum(hub: &Hub, provider: &str) -> SessionId {
    hub.session_for_provider("ref.adapter", provider)
        .unwrap_or_else(|| panic!("session {provider} must be in the catalog"))
        .id
        .as_str()
        .parse()
        .expect("identificatore Totum valido")
}

/// Registra il controller con il grant sulle sessioni indicate e restituisce
/// i loro identificatori Totum, nello stesso ordine.
fn grant(hub: &mut Hub, providers: &[&str]) -> Vec<SessionId> {
    let sessions: Vec<SessionId> = providers.iter().map(|p| totum(hub, p)).collect();
    hub.register_controller(
        CONTROLLER,
        ControllerGrants::with_destinations(
            RiskClass::High,
            sessions.iter().cloned().map(Destination::session),
        ),
    )
    .expect("controller registrato");
    sessions
}

fn approve(
    command: &str,
    session: &SessionId,
    request: &str,
    revision: u64,
    digest: &str,
    confirmed: bool,
    expires: Option<u64>,
) -> CommandSubmit {
    CommandSubmit {
        command_id: command.parse::<CommandId>().expect("comando"),
        session_id: session.clone(),
        expires_at_unix_ms: expires,
        command: CommandBody::Approve {
            request_id: request.parse::<RequestId>().expect("richiesta"),
            request_revision: revision,
            action_digest: digest.parse::<ActionDigest>().expect("impronta"),
            confirmed,
        },
    }
}

fn reply(
    command: &str,
    session: &SessionId,
    request: &str,
    text: &str,
    expires: Option<u64>,
) -> CommandSubmit {
    CommandSubmit {
        command_id: command.parse::<CommandId>().expect("comando"),
        session_id: session.clone(),
        expires_at_unix_ms: expires,
        command: CommandBody::Reply {
            request_id: request.parse::<RequestId>().expect("richiesta"),
            request_revision: 1,
            action_digest: DIGEST.parse::<ActionDigest>().expect("impronta"),
            confirmed: true,
            text: text.to_owned(),
        },
    }
}

fn not_found(hub: &Hub, command: &str) -> bool {
    matches!(
        hub.lookup(&command.parse::<CommandId>().expect("comando"))
            .result,
        CommandLookupOutcome::NotFound
    )
}

fn refusal(receipt: &CommandReceipt) -> (&ErrorCode, bool) {
    assert_eq!(receipt.state, CommandState::Rejected, "{receipt:?}");
    assert!(receipt.outcome.is_none(), "{receipt:?}");
    let error = receipt
        .error
        .as_ref()
        .unwrap_or_else(|| panic!("motivo del rifiuto: {receipt:?}"));
    (&error.code, error.retryable)
}

fn request_state(hub: &Hub, session: &SessionId, request: &str) -> Option<RequestState> {
    hub.request(session, &request.parse::<RequestId>().expect("richiesta"))
        .map(|record| record.state())
}

// --- host -------------------------------------------------------------------

#[test]
fn requests_raised_while_an_operation_is_pending_are_delivered_in_order() {
    let mut host = started_host("requests");
    host.attach(&session("sess.one")).expect("attach");
    host.attach(&session("sess.two")).expect("attach");

    // L'operazione passa per la stessa coda in arrivo: gli eventi e le
    // richieste che l'adapter ha già scritto non vanno perduti.
    let resolution = host
        .operation(
            &session("sess.two"),
            "op.one".parse::<OperationId>().expect("operazione"),
            OperationBody::Reply {
                request_id: "req.synthetic".parse().expect("richiesta"),
                text: "yes".to_owned(),
            },
        )
        .expect("operazione");
    assert_eq!(resolution, OperationResolution::Accepted);
    assert!(matches!(
        host.operation_result(&"op.one".parse().expect("operazione"))
            .expect("esito"),
        OperationOutcome::Succeeded { .. }
    ));

    let mut received = Vec::new();
    while let Ok(event) = host.next_adapter_event(Duration::from_secs(1)) {
        received.push(event);
    }
    assert_eq!(
        received.len(),
        4,
        "two events and two requests: {received:?}"
    );
    assert!(matches!(
        &received[0],
        AdapterEvent::Session(event) if event.session_id == session("sess.one") && event.revision == 1
    ));
    assert!(matches!(
        &received[1],
        AdapterEvent::RequestRaised(raised) if raised.request_id.as_str() == "req.approval.one"
    ));
    assert!(matches!(
        &received[2],
        AdapterEvent::Session(event) if event.session_id == session("sess.two")
    ));
    assert!(matches!(
        &received[3],
        AdapterEvent::RequestRaised(raised) if raised.request_id.as_str() == "req.input.two"
    ));
    assert!(matches!(
        host.next_adapter_event(Duration::from_millis(100)),
        Err(HostError::Timeout { .. })
    ));
    host.stop().expect("arresto");
}

#[test]
fn next_event_still_treats_a_runtime_request_as_an_unexpected_message() {
    let mut host = started_host("requests");
    host.attach(&session("sess.one")).expect("attach");
    let event = host
        .next_event(Duration::from_secs(1))
        .expect("evento di sessione");
    assert_eq!(event.revision, 1);
    assert!(matches!(
        host.next_event(Duration::from_secs(1)),
        Err(HostError::UnexpectedMessage {
            expected: "sessionEvent",
            ..
        })
    ));
    assert_eq!(host.state(), HostState::Quarantined);
}

#[test]
fn a_zero_timeout_read_probes_the_queue_without_waiting() {
    let mut host = started_host("requests");
    host.attach(&session("sess.one")).expect("attach");
    // Il pong arriva dopo l'evento e la richiesta del collegamento.
    host.ping(7).expect("pong");

    let began = Instant::now();
    let first = host
        .next_adapter_event(Duration::ZERO)
        .expect("evento già in coda");
    assert!(matches!(first, AdapterEvent::Session(_)));
    let second = host
        .next_adapter_event(Duration::ZERO)
        .expect("richiesta già in coda");
    assert!(matches!(second, AdapterEvent::RequestRaised(_)));
    assert!(matches!(
        host.next_adapter_event(Duration::ZERO),
        Err(HostError::Timeout { limit, .. }) if limit == Duration::ZERO
    ));
    // Una lettura bloccante aspetterebbe il limite di risposta dell'host.
    assert!(
        began.elapsed() < RESPONSE_TIMEOUT,
        "a zero timeout must not wait for the response limit"
    );
    host.stop().expect("arresto");
}

// --- hub --------------------------------------------------------------------

fn document_type(event: &totum_daemon::streaming::StreamEvent) -> String {
    let value: Value = serde_json::from_str(&event.payload).expect("payload JSON");
    value["type"].as_str().expect("type").to_owned()
}

/// Documenti della superficie B pubblicati, nello snapshot del controller.
fn snapshot_documents(hub: &mut Hub) -> Vec<Value> {
    hub.snapshot(CONTROLLER)
        .expect("snapshot")
        .events
        .iter()
        .map(|event| serde_json::from_str(&event.payload).expect("payload JSON"))
        .collect()
}

/// Ultimo `requestUpdate` di una richiesta visto dal controller nello snapshot.
fn seen_update(hub: &mut Hub, session: &SessionId, request: &str) -> Value {
    snapshot_documents(hub)
        .into_iter()
        .rev()
        .find(|document| {
            document["type"] == json!("requestUpdate")
                && document["request"]["sessionId"] == json!(session.as_str())
                && document["request"]["requestId"] == json!(request)
        })
        .unwrap_or_else(|| panic!("request {request} must be visible to the controller"))
}

#[test]
fn submit_refuses_before_any_delivery_and_records_nothing() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.state(), "requests");
    let one = totum(&hub, "sess.one");
    let three = totum(&hub, "sess.three");

    // 1. Controller sconosciuto.
    let command = approve(
        "cmd.nobody",
        &one,
        "req.approval.one",
        1,
        DIGEST,
        true,
        None,
    );
    assert!(matches!(
        hub.submit("nobody", command),
        Err(HubError::UnknownController)
    ));

    // 2. Il grant sulla sessione precede ogni altra informazione: anche una
    //    richiesta inesistente risponde con il solo rifiuto del grant.
    hub.register_controller(
        "limited",
        ControllerGrants::with_destinations(RiskClass::High, [Destination::session(three)]),
    )
    .expect("controller registrato");
    assert!(matches!(
        hub.submit(
            "limited",
            approve(
                "cmd.forged",
                &one,
                "req.not.even.there",
                1,
                DIGEST,
                true,
                None
            ),
        ),
        Err(HubError::Denied(AuthzError::SessionNotGranted))
    ));

    let sessions = grant(&mut hub, &["sess.one", "sess.two"]);
    let one = &sessions[0];

    // `stop` non ha una richiesta su cui decidere.
    let stop = CommandSubmit {
        command_id: "cmd.stop".parse().expect("comando"),
        session_id: one.clone(),
        expires_at_unix_ms: None,
        command: CommandBody::Stop,
    };
    assert_eq!(
        refusal(&hub.submit(CONTROLLER, stop).expect("ricevuta")),
        (&ErrorCode::UnsupportedCapability, false)
    );

    // Richiesta assente.
    assert_eq!(
        refusal(
            &hub.submit(
                CONTROLLER,
                approve("cmd.absent", one, "req.not.there", 1, DIGEST, true, None),
            )
            .expect("ricevuta")
        ),
        (&ErrorCode::TargetUnavailable, true)
    );
    // Revisione diversa, impronta diversa.
    for command in ["cmd.stale", "cmd.other.digest"] {
        let (revision, digest) = if command == "cmd.stale" {
            (2, DIGEST)
        } else {
            (1, OTHER_DIGEST)
        };
        assert_eq!(
            refusal(
                &hub.submit(
                    CONTROLLER,
                    approve(
                        command,
                        one,
                        "req.approval.one",
                        revision,
                        digest,
                        true,
                        None
                    ),
                )
                .expect("ricevuta")
            ),
            (&ErrorCode::StaleRevision, false),
            "{command}"
        );
    }
    // Tipo di decisione che non corrisponde alla richiesta.
    assert_eq!(
        refusal(
            &hub.submit(
                CONTROLLER,
                reply("cmd.wrong.kind", one, "req.approval.one", "yes", None),
            )
            .expect("ricevuta")
        ),
        (&ErrorCode::InvalidPayload, false)
    );

    // Nessuno di questi rifiuti è registrato e la richiesta resta decidibile.
    for command in [
        "cmd.stop",
        "cmd.absent",
        "cmd.stale",
        "cmd.other.digest",
        "cmd.wrong.kind",
    ] {
        assert!(not_found(&hub, command), "{command} must not be recorded");
    }
    assert_eq!(
        request_state(&hub, one, "req.approval.one"),
        Some(RequestState::Pending)
    );
    let receipt = hub
        .submit(
            CONTROLLER,
            approve("cmd.valid", one, "req.approval.one", 1, DIGEST, true, None),
        )
        .expect("submit");
    assert_eq!(receipt.state, CommandState::Succeeded);
    assert_eq!(
        request_state(&hub, one, "req.approval.one"),
        Some(RequestState::Applied)
    );

    // Stesso identificativo con un payload diverso: conflitto di idempotenza,
    // prima di ogni altra verifica.
    assert!(matches!(
        hub.submit(
            CONTROLLER,
            approve("cmd.valid", one, "req.approval.one", 1, DIGEST, false, None),
        ),
        Err(HubError::Dispatch(DispatchError::IdempotencyConflict))
    ));
}

#[test]
fn a_command_that_arrives_expired_is_recorded_and_leaves_the_request_decidable() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.state(), "requests");
    let two = grant(&mut hub, &["sess.two"])[0].clone();

    let receipt = hub
        .submit(
            CONTROLLER,
            reply("cmd.late", &two, "req.input.two", "too late", Some(1)),
        )
        .expect("ricevuta");
    assert_eq!(receipt.state, CommandState::Expired);
    assert_eq!(
        receipt.error.as_ref().map(|error| error.code),
        Some(ErrorCode::RequestExpired)
    );
    match hub.lookup(&"cmd.late".parse().expect("comando")).result {
        CommandLookupOutcome::Found { receipt: found } => assert_eq!(found, receipt),
        CommandLookupOutcome::NotFound => panic!("an expired command is recorded"),
    }
    assert_eq!(
        request_state(&hub, &two, "req.input.two"),
        Some(RequestState::Pending),
        "an expired command never decides the request"
    );

    let receipt = hub
        .submit(
            CONTROLLER,
            reply("cmd.on.time", &two, "req.input.two", "yes", None),
        )
        .expect("submit");
    assert_eq!(receipt.state, CommandState::Succeeded);
    assert_eq!(
        request_state(&hub, &two, "req.input.two"),
        Some(RequestState::Applied)
    );
}

#[test]
fn a_stream_delivers_what_follows_the_snapshot_and_the_document_id_is_the_event_id() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.state(), "requests");
    let one = grant(&mut hub, &["sess.one"])[0].clone();
    let snapshot = hub.snapshot(CONTROLLER).expect("snapshot");
    assert!(
        snapshot
            .events
            .iter()
            .any(|event| document_type(event) == "sessionUpdate"),
        "the views published by the start are in the snapshot"
    );
    for event in &snapshot.events {
        let value: Value = serde_json::from_str(&event.payload).expect("payload JSON");
        assert_eq!(value["id"], json!(event.event_id.as_str()));
        assert_eq!(value["surface"], json!("controller"));
        assert!(matches!(
            decode(event.payload.as_bytes()).expect("documento B").body,
            Body::Controller(_)
        ));
    }

    let receipt = hub
        .submit(
            CONTROLLER,
            approve(
                "cmd.polled",
                &one,
                "req.approval.one",
                1,
                DIGEST,
                true,
                None,
            ),
        )
        .expect("submit");
    assert_eq!(receipt.state, CommandState::Succeeded);

    let poll = hub.poll(snapshot.stream, 16).expect("poll");
    let kinds: Vec<String> = poll
        .deliveries
        .iter()
        .map(|delivery| document_type(&delivery.event))
        .collect();
    assert_eq!(kinds, ["requestUpdate", "requestUpdate"]);
    let updates: Vec<Value> = poll
        .deliveries
        .iter()
        .map(|delivery| serde_json::from_str(&delivery.event.payload).expect("payload JSON"))
        .collect();
    assert_eq!(
        updates
            .iter()
            .map(|document| (document["state"].clone(), document["revision"].clone()))
            .collect::<Vec<_>>(),
        [(json!("decided"), json!(1)), (json!("applied"), json!(1))],
        "every published requestUpdate carries the current request revision"
    );
    assert!(poll.up_to_date);
    let stream_seq: Vec<u64> = poll
        .deliveries
        .iter()
        .map(|delivery| delivery.stream_seq)
        .collect();
    assert_eq!(
        stream_seq,
        [1, 2],
        "streamSeq grows by one on the connection"
    );
    match hub
        .resume(
            CONTROLLER,
            poll.cursor.as_ref().expect("cursore consegnato"),
        )
        .expect("ripresa")
    {
        Resume::Resumed {
            deliveries,
            up_to_date,
            ..
        } => {
            assert!(
                deliveries.is_empty() && up_to_date,
                "nothing follows the last delivery"
            );
        }
        other => panic!("the cursor must resume: {other:?}"),
    }
}

#[test]
fn an_hub_without_adapters_is_idle_and_duplicate_names_are_refused() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = Hub::open(
        open_journal(&scratch.state()),
        Vec::new(),
        HubOptions::default(),
    )
    .expect("hub senza adapter");
    assert_eq!(hub.pump(Duration::ZERO).expect("pump"), 0);
    assert!(hub.sessions().next().is_none());
    assert!(hub.requests().next().is_none());
    assert_eq!(hub.adapter_state(ADAPTER), None);
    assert!(matches!(
        harness::spawning(|| hub.start_adapter(ADAPTER)),
        Err(HubError::UnknownAdapter)
    ));
    let journal = hub.close().expect("hub chiuso");
    assert!(matches!(
        Hub::open(
            journal,
            vec![adapter("normal"), adapter("normal")],
            HubOptions::default()
        ),
        Err(HubError::DuplicateAdapter { .. })
    ));
}

#[test]
fn starting_a_running_adapter_is_refused_without_a_second_process() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.state(), "normal");
    assert!(matches!(
        harness::spawning(|| hub.start_adapter(ADAPTER)),
        Err(HubError::Lifecycle(
            totum_daemon::lifecycle::LifecycleError::Host(HostError::AlreadyRunning)
        ))
    ));
    assert_eq!(hub.adapter_state(ADAPTER), Some(HostState::Ready));
    hub.close().expect("hub chiuso");
}

#[test]
fn start_publishes_the_view_of_a_session_the_discovery_created_and_no_event_changed() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    // Al collegamento nessuna sessione produce un evento: restano allo stato
    // e alla revisione zero della discovery.
    let mut hub = started_hub(&scratch.state(), "no-attach-event");
    let sessions = grant(&mut hub, &["sess.one", "sess.two", "sess.three"]);

    let documents = snapshot_documents(&mut hub);
    assert_eq!(
        documents.len(),
        3,
        "one view per catalog session: {documents:?}"
    );
    for (provider, session) in ["sess.one", "sess.two", "sess.three"].iter().zip(&sessions) {
        let record = hub
            .session_for_provider("ref.adapter", provider)
            .unwrap_or_else(|| panic!("{provider} must be in the catalog"));
        assert_eq!(record.revision, 0, "{provider} received no event");
        let view = documents
            .iter()
            .find(|document| document["session"]["sessionId"] == json!(session.as_str()))
            .unwrap_or_else(|| panic!("the view of {provider} must be published: {documents:?}"));
        assert_eq!(view["type"], json!("sessionUpdate"));
        assert_eq!(
            view["session"]["revision"],
            json!(0),
            "a discovered, idle session is visible at revision 0: {view}"
        );
        assert_eq!(
            view["session"]["state"],
            serde_json::to_value(record.state).expect("stato")
        );
        assert_eq!(
            view["session"]["mode"],
            serde_json::to_value(record.mode).expect("modo")
        );
        assert_eq!(
            view["session"]["capabilities"],
            serde_json::to_value(&record.capabilities).expect("capability")
        );
    }
}

#[test]
fn a_failed_delivery_publishes_the_new_revision_and_the_retry_carries_it() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.state(), "failed-delivery");
    let one = grant(&mut hub, &["sess.one"])[0].clone();

    let seen = seen_update(&mut hub, &one, "req.approval.one");
    assert_eq!(seen["state"], json!("pending"));
    assert_eq!(seen["revision"], json!(1));

    // Il runtime rifiuta la prima decisione: la consegna fallisce e la
    // richiesta torna decidibile con una revisione nuova, che il controller
    // legge dal `requestUpdate` pubblicato.
    let receipt = hub
        .submit(
            CONTROLLER,
            approve(
                "cmd.refused",
                &one,
                "req.approval.one",
                1,
                DIGEST,
                true,
                None,
            ),
        )
        .expect("ricevuta");
    assert_eq!(receipt.state, CommandState::Rejected, "{receipt:?}");
    assert_eq!(
        receipt.error.as_ref().map(|error| error.code),
        Some(ErrorCode::AdapterFailure)
    );
    assert_eq!(
        request_state(&hub, &one, "req.approval.one"),
        Some(RequestState::DeliveryFailed)
    );
    let seen = seen_update(&mut hub, &one, "req.approval.one");
    assert_eq!(seen["state"], json!("deliveryFailed"));
    assert_eq!(
        seen["revision"],
        json!(2),
        "a failed delivery publishes the new revision: {seen}"
    );

    // La revisione vista prima è vecchia; quella pubblicata è quella che il
    // nuovo tentativo rimanda.
    assert_eq!(
        refusal(
            &hub.submit(
                CONTROLLER,
                approve("cmd.stale", &one, "req.approval.one", 1, DIGEST, true, None),
            )
            .expect("ricevuta")
        ),
        (&ErrorCode::StaleRevision, false)
    );
    let retry = seen["revision"].as_u64().expect("revisione pubblicata");
    let receipt = hub
        .submit(
            CONTROLLER,
            approve(
                "cmd.retry",
                &one,
                "req.approval.one",
                retry,
                DIGEST,
                true,
                None,
            ),
        )
        .expect("submit");
    assert_eq!(receipt.state, CommandState::Succeeded, "{receipt:?}");
    assert_eq!(
        request_state(&hub, &one, "req.approval.one"),
        Some(RequestState::Applied)
    );

    // Ogni transizione è pubblicata una volta, con la revisione corrente.
    let published: Vec<(Value, Value)> = snapshot_documents(&mut hub)
        .into_iter()
        .filter(|document| document["type"] == json!("requestUpdate"))
        .map(|document| (document["state"].clone(), document["revision"].clone()))
        .collect();
    assert_eq!(
        published,
        [
            (json!("pending"), json!(1)),
            (json!("decided"), json!(1)),
            (json!("deliveryFailed"), json!(2)),
            (json!("decided"), json!(2)),
            (json!("applied"), json!(2)),
        ]
    );
}

// --- terza tornata ----------------------------------------------------------

#[test]
fn a_registered_command_belongs_to_the_controller_that_submitted_it() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.state(), "requests");
    let one = totum(&hub, "sess.one");
    let destinations = [Destination::session(one.clone())];
    hub.register_controller(
        CONTROLLER,
        ControllerGrants::with_destinations(RiskClass::High, destinations.clone()),
    )
    .expect("primo controller registrato");
    const OTHER: &str = "controller-2";
    hub.register_controller(
        OTHER,
        ControllerGrants::with_destinations(RiskClass::High, destinations),
    )
    .expect("secondo controller registrato, con lo stesso grant");

    let seen = seen_update(&mut hub, &one, "req.approval.one");
    let submit = approve(
        "cmd.shared",
        &one,
        "req.approval.one",
        seen["revision"].as_u64().expect("revisione"),
        seen["request"]["action"]["digest"]
            .as_str()
            .expect("impronta"),
        true,
        None,
    );
    let receipt = hub.submit(CONTROLLER, submit.clone()).expect("submit");
    assert_eq!(receipt.state, CommandState::Succeeded, "{receipt:?}");

    // Stesso identificativo e stesso payload, da un altro controller che ha
    // il grant sulla sessione: mai la ricevuta altrui.
    assert!(matches!(
        hub.submit(OTHER, submit.clone()),
        Err(HubError::Dispatch(DispatchError::IdempotencyConflict))
    ));
    // Con un payload diverso è comunque un conflitto.
    assert!(matches!(
        hub.submit(
            OTHER,
            approve(
                "cmd.shared",
                &one,
                "req.approval.one",
                1,
                OTHER_DIGEST,
                false,
                None
            )
        ),
        Err(HubError::Dispatch(DispatchError::IdempotencyConflict))
    ));
    // Un controller senza grant sulla sessione non apprende nemmeno che quel
    // comando esiste: il grant si verifica prima di ogni altra informazione.
    hub.register_controller("outsider", ControllerGrants::none())
        .expect("controller registrato");
    assert!(matches!(
        hub.submit("outsider", submit.clone()),
        Err(HubError::Denied(AuthzError::SessionNotGranted))
    ));
    // Il titolare ritrova la sua ricevuta e la registrazione resta una sola.
    assert_eq!(
        hub.submit(CONTROLLER, submit.clone())
            .expect("ripetizione ammessa"),
        receipt
    );
    match hub
        .lookup(&"cmd.shared".parse::<CommandId>().expect("comando"))
        .result
    {
        CommandLookupOutcome::Found { receipt: found } => assert_eq!(found, receipt),
        CommandLookupOutcome::NotFound => panic!("il comando deve restare registrato"),
    }

    // Dopo la riapertura il proprietario è quello letto dal journal.
    let journal = hub.close().expect("hub chiuso");
    let mut hub =
        Hub::open(journal, vec![adapter("requests")], HubOptions::default()).expect("hub riaperto");
    hub.register_controller(
        OTHER,
        ControllerGrants::with_destinations(RiskClass::High, [Destination::session(one.clone())]),
    )
    .expect("secondo controller registrato");
    assert!(matches!(
        hub.submit(OTHER, submit.clone()),
        Err(HubError::Dispatch(DispatchError::IdempotencyConflict))
    ));
    hub.register_controller(
        CONTROLLER,
        ControllerGrants::with_destinations(RiskClass::High, [Destination::session(one)]),
    )
    .expect("primo controller registrato");
    assert_eq!(
        hub.submit(CONTROLLER, submit)
            .expect("ripetizione ammessa dopo la riapertura"),
        receipt
    );
}

#[test]
fn a_registration_naming_an_unknown_session_is_refused_as_a_whole() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch.state(), "normal");
    let one = totum(&hub, "sess.one");
    let future: SessionId = "totum.session.99".parse().expect("identificatore");

    // Una destinazione valida accanto a una che il catalogo non ha: la
    // registrazione è rifiutata per intero, prima di qualunque mutazione.
    let error = hub
        .register_controller(
            CONTROLLER,
            ControllerGrants::with_destinations(
                RiskClass::High,
                [
                    Destination::session(one.clone()),
                    Destination::session(future),
                ],
            ),
        )
        .expect_err("la sessione non è nel catalogo");
    assert!(matches!(error, HubError::UnknownDestination), "{error:?}");
    assert!(
        matches!(hub.snapshot(CONTROLLER), Err(HubError::UnknownController)),
        "nessuna destinazione è diventata visibile"
    );
    let stop = CommandSubmit {
        command_id: "cmd.stop".parse().expect("comando"),
        session_id: one.clone(),
        expires_at_unix_ms: None,
        command: CommandBody::Stop,
    };
    assert!(
        matches!(
            hub.submit(CONTROLLER, stop),
            Err(HubError::UnknownController)
        ),
        "nessun grant di autorizzazione è rimasto"
    );

    // Con le sole destinazioni note, e con lo stesso identificativo, la
    // registrazione riesce.
    hub.register_controller(
        CONTROLLER,
        ControllerGrants::with_destinations(
            RiskClass::High,
            [Destination::hub(), Destination::session(one)],
        ),
    )
    .expect("controller registrato");
}
