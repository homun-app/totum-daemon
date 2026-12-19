//! Prove dell'hub in libreria per M5.1 (`totum_daemon::hub`), aggiunte
//! dall'implementatore accanto alle prove di accettazione di `m5_1_hint.rs`,
//! che riguardano il daemon residente: qui l'hub non ha supervisore, così si
//! vede che l'avviso segna l'adapter e nulla altro, che `pump` non rifà mai la
//! discovery da sé e che la discovery di un adapter segnato rende verificabile
//! la richiesta che l'adapter scrive subito dopo il suo risultato.
//! Specifica: `docs/m5-1-discovery-hint.md`.
//!
//! La radice di stato è una sottochiave che la piattaforma crea con 0700, così
//! la prova non dipende dall'umask del processo.

#[path = "support/harness.rs"]
mod harness;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use totum_contract::ids::{CapabilityId, ProductId, SessionId, TechnicalSurfaceId};
use totum_contract::surface_b::{
    CommandBody, CommandState, CommandSubmit, RequestState, RiskClass,
};
use totum_contract::surface_c::{SessionState, UnavailableCapability, UnavailableCapabilityReason};
use totum_contract::{Body, decode};
use totum_daemon::adapter_host::{HostConfig, HostState};
use totum_daemon::controller_registry::ControllerGrants;
use totum_daemon::event_normalizer::{self, Decoded};
use totum_daemon::hub::{Hub, HubAdapter, HubOptions};
use totum_daemon::journal::{Journal, Position};
use totum_daemon::platform;
use totum_daemon::registry::{RegistryEvent, SessionRecord};
use totum_daemon::streaming::Destination;

const ADAPTER: &str = "reference";
const INSTANCE: &str = "ref.adapter";
const CONTROLLER: &str = "controller-1";
const LATE: &str = "sess.late";
const LATE_REQUEST: &str = "req.late.one";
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
            .join("target/m5-1-hub-tests");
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

fn open_journal(scratch: &Scratch) -> Journal {
    harness::open_journal(&scratch.0.join("state"))
}

fn open_hub(journal: Journal, mode: &str) -> Hub {
    let mut host = HostConfig::new(
        PathBuf::from(env!("CARGO_BIN_EXE_totum-reference-adapter")),
        ProductId::new("reference").expect("prodotto sintetico"),
        TechnicalSurfaceId::new("synthetic").expect("superficie sintetica"),
    )
    .expect("configurazione dell'host");
    host.arguments.push(mode.into());
    host.quarantine = false;
    Hub::open(
        journal,
        vec![HubAdapter {
            name: ADAPTER.to_owned(),
            host,
        }],
        HubOptions::default(),
    )
    .expect("hub aperto")
}

/// Hub con l'adapter avviato nella modalità indicata: le sessioni collegate
/// devono essere quante la modalità dichiara.
fn started_hub(scratch: &Scratch, mode: &str, attached: usize) -> Hub {
    let mut hub = open_hub(open_journal(scratch), mode);
    // Il processo dell'adapter nasce qui, dentro la libreria: come ogni
    // avvio di un figlio, la chiamata passa dalla guardia dell'harness.
    assert_eq!(
        harness::spawning(|| hub.start_adapter(ADAPTER)).expect("adapter avviato"),
        attached,
        "{mode}"
    );
    hub
}

/// Hub con l'adapter di riferimento nelle modalità `late-prepared`, che
/// dichiarano la sola `sess.late`.
fn started_late_hub(scratch: &Scratch, mode: &str) -> Hub {
    started_hub(scratch, mode, 1)
}

fn record(hub: &Hub, provider: &str) -> SessionRecord {
    hub.session_for_provider(INSTANCE, provider)
        .unwrap_or_else(|| panic!("session {provider} must be in the catalog"))
        .clone()
}

fn totum(hub: &Hub, provider: &str) -> SessionId {
    record(hub, provider)
        .id
        .as_str()
        .parse()
        .expect("identificatore Totum valido")
}

fn grant(hub: &mut Hub, session: &SessionId) {
    hub.register_controller(
        CONTROLLER,
        ControllerGrants::with_destinations(
            RiskClass::High,
            [Destination::session(session.clone())],
        ),
    )
    .expect("controller registrato");
}

fn names(capabilities: &[CapabilityId]) -> Vec<String> {
    capabilities
        .iter()
        .map(|capability| capability.as_str().to_owned())
        .collect()
}

/// Le voci con cui una sessione non ancora preparata dichiara di non poter
/// ricevere né decidere approvazioni.
fn unprepared() -> Vec<UnavailableCapability> {
    ["receiveApproval", "decideApproval"]
        .iter()
        .map(|name| UnavailableCapability {
            capability: name.parse().expect("capability sintetica"),
            reason: UnavailableCapabilityReason::SessionNotPrepared,
        })
        .collect()
}

fn request_state(hub: &Hub, session: &SessionId, request: &str) -> Option<RequestState> {
    hub.request(session, &request.parse().expect("richiesta"))
        .map(|record| record.state())
}

fn late_request_state(hub: &Hub) -> Option<RequestState> {
    request_state(hub, &totum(hub, LATE), LATE_REQUEST)
}

fn pump_until(hub: &mut Hub, what: &str, mut done: impl FnMut(&Hub) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done(hub) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        hub.pump(SLICE)
            .unwrap_or_else(|error| panic!("pump must stay Ok while {what}: {error:?}"));
    }
}

/// Documenti della superficie B nello snapshot del controller.
fn snapshot_documents(hub: &mut Hub) -> Vec<Value> {
    hub.snapshot(CONTROLLER)
        .expect("snapshot")
        .events
        .iter()
        .map(|event| {
            let message = decode(event.payload.as_bytes())
                .unwrap_or_else(|error| panic!("payload must decode: {error}"));
            assert!(matches!(message.body, Body::Controller(_)));
            serde_json::from_str(&event.payload).expect("payload JSON")
        })
        .collect()
}

/// Ultima vista pubblicata della sessione.
fn last_view<'a>(documents: &'a [Value], session: &SessionId) -> &'a Value {
    documents
        .iter()
        .rev()
        .find(|document| {
            document["type"] == json!("sessionUpdate")
                && document["session"]["sessionId"] == json!(session.as_str())
        })
        .unwrap_or_else(|| panic!("no sessionUpdate for {session}"))
}

/// Ultimo `requestUpdate` della richiesta visto dal controller nello snapshot:
/// descrittore, stato e revisione corrente, che il comando rimanda.
fn seen_request(hub: &mut Hub, session: &SessionId, request: &str) -> Value {
    snapshot_documents(hub)
        .into_iter()
        .filter(|document| document["type"] == json!("requestUpdate"))
        .rev()
        .find(|document| {
            document["request"]["sessionId"] == json!(session.as_str())
                && document["request"]["requestId"] == json!(request)
        })
        .unwrap_or_else(|| panic!("request {request} must be visible to the controller"))
}

fn approve(command: &str, session: &SessionId, update: &Value) -> CommandSubmit {
    CommandSubmit {
        command_id: command.parse().expect("comando"),
        session_id: session.clone(),
        expires_at_unix_ms: None,
        command: CommandBody::Approve {
            request_id: update["request"]["requestId"]
                .as_str()
                .expect("requestId")
                .parse()
                .expect("richiesta"),
            request_revision: update["revision"].as_u64().expect("revisione"),
            action_digest: update["request"]["action"]["digest"]
                .as_str()
                .expect("impronta")
                .parse()
                .expect("impronta valida"),
            confirmed: true,
        },
    }
}

/// Eventi del dominio `registry` conservati nel journal, in ordine di
/// sequenza: si legge una pagina alla volta come fa il replay.
fn registry_events(journal: &Journal) -> Vec<RegistryEvent> {
    let stats = journal.statistics().expect("statistiche del journal");
    let mut events = Vec::new();
    let mut seq = stats.floor;
    while seq < stats.high_water {
        let page = journal
            .read_from(Position::new(stats.epoch, seq), 16)
            .expect("pagina del journal");
        assert!(
            !page.events.is_empty(),
            "una pagina sotto l'high-water non è vuota"
        );
        for event in &page.events {
            if let Decoded::Event(event) =
                event_normalizer::decode(&event.payload).expect("documento del journal")
            {
                events.push(event);
            }
            seq = event.sequence;
        }
    }
    events
}

fn discoveries(events: &[RegistryEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, RegistryEvent::Discovery { .. }))
        .count()
}

fn session_events(events: &[RegistryEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, RegistryEvent::Session { .. }))
        .count()
}

// --- prove ------------------------------------------------------------------

#[test]
fn a_hint_flags_the_adapter_and_touches_nothing_else() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_late_hub(&scratch, "late-prepared");
    let session = totum(&hub, LATE);
    grant(&mut hub, &session);
    assert_eq!(hub.adapter_state(ADAPTER), Some(HostState::Ready));

    // L'avviso, scritto dall'adapter al collegamento, è letto dall'avvio
    // stesso, che attende il pong dopo i collegamenti.
    assert!(hub.is_hinted(ADAPTER));
    assert_eq!(hub.hinted_adapters().collect::<Vec<_>>(), [ADAPTER]);
    assert!(
        !hub.is_hinted("not-configured"),
        "un nome non configurato non è mai segnato"
    );

    // Il catalogo è quello della discovery e dell'evento, non quello che
    // l'avviso annuncia: le capability arrivano con la discovery successiva.
    let record = record(&hub, LATE);
    assert_eq!(record.state, SessionState::Approval);
    assert_eq!((record.revision, record.source_revision), (1, 1));
    assert_eq!(names(&record.capabilities), ["readStatus"]);
    assert_eq!(record.unavailable_capabilities, unprepared());
    assert_eq!(hub.suspension(INSTANCE), None, "un avviso non sospende");
    assert_eq!(
        late_request_state(&hub),
        None,
        "prima della discovery nuova la richiesta non è ancora arrivata"
    );

    // L'avvio ha pubblicato una sola vista, quella dopo l'evento del
    // collegamento: la lettura finale l'ha pubblicata prima dell'hub.
    let before = snapshot_documents(&mut hub);
    assert_eq!(before.len(), 1, "{before:?}");
    assert_eq!(
        last_view(&before, &session)["session"]["revision"],
        json!(1)
    );

    // `pump` non rifà la discovery da sé, per quante volte venga chiamato, e
    // l'avviso non pubblica nulla.
    for _ in 0..5 {
        assert_eq!(hub.pump(Duration::ZERO).expect("pump"), 0);
    }
    assert!(
        hub.is_hinted(ADAPTER),
        "il segno resta fino a una discovery"
    );
    assert_eq!(late_request_state(&hub), None);
    let after = snapshot_documents(&mut hub);
    assert_eq!(after.len(), before.len(), "un avviso non pubblica nulla");

    // Nel journal restano la discovery e l'evento dell'avvio: l'avviso non
    // lascia record.
    let journal = hub.close().expect("hub chiuso");
    let events = registry_events(&journal);
    assert_eq!(discoveries(&events), 1, "{events:?}");
    assert_eq!(session_events(&events), 1, "{events:?}");
    assert_eq!(events.len(), 2, "{events:?}");
}

#[test]
fn the_discovery_of_a_hinted_adapter_clears_the_flag_and_opens_the_late_request() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_late_hub(&scratch, "late-prepared");
    let session = totum(&hub, LATE);
    grant(&mut hub, &session);
    assert!(hub.is_hinted(ADAPTER));

    // Nessuna sessione nuova da collegare: la discovery rifà lo snapshot.
    assert_eq!(hub.rediscover(ADAPTER).expect("discovery per avviso"), 0);
    assert!(
        !hub.is_hinted(ADAPTER),
        "la discovery è la risposta all'avviso"
    );
    assert_eq!(hub.hinted_adapters().next(), None);
    assert_eq!(hub.adapter_state(ADAPTER), Some(HostState::Ready));

    // La richiesta, scritta dall'adapter subito dopo il risultato, è già
    // stata letta dalla discovery stessa, dopo che il suo risultato ha
    // aggiornato il catalogo: la provenienza è verificata.
    assert_eq!(late_request_state(&hub), Some(RequestState::Pending));
    assert_eq!(
        hub.suspension(INSTANCE),
        None,
        "la provenienza è verificata"
    );
    let record = record(&hub, LATE);
    assert_eq!(
        names(&record.capabilities),
        ["readStatus", "receiveApproval", "decideApproval"]
    );
    assert!(record.unavailable_capabilities.is_empty());
    assert_eq!((record.revision, record.source_revision), (2, 1));
    let documents = snapshot_documents(&mut hub);
    let view = last_view(&documents, &session);
    assert_eq!(view["session"]["revision"], json!(2), "{view}");
    assert_eq!(
        view["session"]["capabilities"],
        json!(["readStatus", "receiveApproval", "decideApproval"]),
        "{view}"
    );
    assert!(
        view["session"].get("unavailableCapabilities").is_none(),
        "{view}"
    );

    // L'avviso era uno solo: dopo la discovery l'adapter non ne scrive altri.
    assert_eq!(hub.pump(SLICE).expect("pump"), 0);
    assert!(!hub.is_hinted(ADAPTER));
    assert_eq!(hub.suspension(INSTANCE), None);

    // La seconda discovery ha cambiato le capability della sessione e si
    // journala; l'evento del collegamento resta il solo.
    let journal = hub.close().expect("hub chiuso");
    let events = registry_events(&journal);
    assert_eq!(discoveries(&events), 2, "{events:?}");
    assert_eq!(session_events(&events), 1, "{events:?}");
}

#[test]
fn without_a_hint_the_late_request_waits_for_a_discovery() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_late_hub(&scratch, "late-prepared-silent");
    assert!(!hub.is_hinted(ADAPTER), "nessun avviso in questa modalità");
    for _ in 0..5 {
        assert_eq!(hub.pump(SLICE).expect("pump"), 0);
    }
    assert_eq!(late_request_state(&hub), None);
    assert_eq!(names(&record(&hub, LATE).capabilities), ["readStatus"]);

    // Una discovery — nel daemon residente quella periodica — dichiara le
    // capability, e la richiesta che la segue si apre.
    assert_eq!(hub.rediscover(ADAPTER).expect("discovery"), 0);
    assert_eq!(late_request_state(&hub), Some(RequestState::Pending));
    assert_eq!(hub.suspension(INSTANCE), None);
}

#[test]
fn a_hint_naming_an_unknown_session_is_informative_and_never_a_violation() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    // `hint-on-operation`: identica a `requests`, ma l'adapter avvisa — per
    // `sess.ghost`, che la discovery non dichiara — prima di rispondere a
    // un'operazione.
    let mut hub = started_hub(&scratch, "hint-on-operation", 3);
    let one = totum(&hub, "sess.one");
    pump_until(&mut hub, "the approval request", |hub| {
        request_state(hub, &one, "req.approval.one").is_some()
    });
    grant(&mut hub, &one);
    let seen = seen_request(&mut hub, &one, "req.approval.one");
    assert!(!hub.is_hinted(ADAPTER));

    // L'avviso arriva mentre l'host attende l'operazione: lo conserva e la
    // consegna procede fino all'esito.
    let receipt = hub
        .submit(CONTROLLER, approve("cmd.hinted", &one, &seen))
        .expect("submit");
    assert_eq!(receipt.state, CommandState::Succeeded, "{receipt:?}");
    assert!(
        !hub.is_hinted(ADAPTER),
        "l'avviso è ancora parcheggiato nell'host"
    );

    // La lettura lo applica: segna l'adapter e basta. L'identificativo non è
    // confrontato con il catalogo e l'adapter non è sospeso.
    assert_eq!(hub.pump(SLICE).expect("pump"), 1);
    assert!(hub.is_hinted(ADAPTER));
    assert_eq!(
        hub.suspension(INSTANCE),
        None,
        "`sess.ghost` non è una violazione di provenienza"
    );
    assert_eq!(hub.adapter_state(ADAPTER), Some(HostState::Ready));
    assert_eq!(
        request_state(&hub, &one, "req.approval.one"),
        Some(RequestState::Applied)
    );

    assert_eq!(hub.rediscover(ADAPTER).expect("discovery per avviso"), 0);
    assert!(!hub.is_hinted(ADAPTER));
    assert_eq!(hub.suspension(INSTANCE), None);
}

#[test]
fn a_hint_written_during_a_discovery_flags_the_adapter_again() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    // `hint-before-pong`: tre avvisi prima di ogni pong. L'hub chiude ogni
    // discovery con un ping, e gli avvisi scritti durante la barriera sono
    // letti dalla lettura finale della discovery stessa.
    let mut hub = started_hub(&scratch, "hint-before-pong", 3);
    assert!(
        hub.is_hinted(ADAPTER),
        "l'avvio stesso legge gli avvisi del suo ping"
    );
    for _ in 0..3 {
        assert_eq!(hub.rediscover(ADAPTER).expect("discovery"), 0);
        assert!(
            hub.is_hinted(ADAPTER),
            "ogni discovery legge gli avvisi scritti durante la sua barriera"
        );
    }

    // Ogni discovery di questa modalità cambia il catalogo e si journala:
    // l'avvio e le tre discovery che l'hanno seguito.
    let journal = hub.close().expect("hub chiuso");
    let events = registry_events(&journal);
    assert_eq!(discoveries(&events), 4, "{events:?}");
    assert_eq!(session_events(&events), 3, "{events:?}");
}
