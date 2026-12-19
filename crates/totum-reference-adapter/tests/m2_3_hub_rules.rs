//! Prove supplementari di M2.3 sull'hub in libreria, aggiunte
//! dall'implementatore nella seconda tornata a completamento delle nove di
//! `m2_3_hub.rs`: la perdita arriva al catalogo anche quando è una consegna a
//! lasciare l'adapter non pronto, `Hub::mark_lost` è idempotente e una
//! discovery si journala dal ciclo di vita soltanto se cambia il catalogo.
//!
//! Usano soltanto l'API pubblica di hub, ciclo di vita, catalogo e journal.
//! Specifica: `docs/m2-hub.md`, sezione M2.3.
//!
//! La radice di stato è una sottochiave che la piattaforma crea con 0700, così
//! la prova non dipende dall'umask del processo.

#[path = "support/harness.rs"]
mod harness;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use totum_contract::ids::{ProductId, RequestId, SessionId, TechnicalSurfaceId};
use totum_contract::surface_b::{CommandBody, CommandSubmit, RiskClass};
use totum_contract::surface_c::SessionState;
use totum_contract::{Body, decode};
use totum_daemon::adapter_host::{AdapterHost, HostConfig, HostError, HostState};
use totum_daemon::command_dispatch::DispatchError;
use totum_daemon::controller_registry::ControllerGrants;
use totum_daemon::event_normalizer::{self, Decoded};
use totum_daemon::hub::{Hub, HubAdapter, HubError, HubOptions};
use totum_daemon::journal::{Journal, Position};
use totum_daemon::lifecycle::AdapterLifecycle;
use totum_daemon::platform;
use totum_daemon::registry::{Registry, RegistryEvent, SessionRecord};
use totum_daemon::streaming::Destination;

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
            .join("target/m2-3-hub-rules-tests");
        std::fs::create_dir_all(&base).expect("directory di prova");
        let path = base.join(format!(
            "{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).expect("directory di prova");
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
        eprintln!("prova saltata: esecuzione elevata, la radice di stato verrebbe rifiutata");
    }
    elevated
}

fn open_journal(scratch: &Scratch) -> Journal {
    harness::open_journal(&scratch.0.join("state"))
}

/// Configurazione dell'host come quella del daemon residente quando
/// `quarantine` è falso: la politica di riavvio non appartiene all'host.
fn host_config(arguments: &[&str], quarantine: bool) -> HostConfig {
    let mut host = HostConfig::new(
        PathBuf::from(env!("CARGO_BIN_EXE_totum-reference-adapter")),
        ProductId::new("reference").expect("prodotto sintetico"),
        TechnicalSurfaceId::new("synthetic").expect("superficie sintetica"),
    )
    .expect("configurazione dell'host");
    host.arguments
        .extend(arguments.iter().map(|argument| (*argument).into()));
    host.quarantine = quarantine;
    host
}

fn open_hub(journal: Journal, arguments: &[&str], quarantine: bool) -> Hub {
    let adapter = HubAdapter {
        name: ADAPTER.to_owned(),
        host: host_config(arguments, quarantine),
    };
    Hub::open(journal, vec![adapter], HubOptions::default()).expect("hub aperto")
}

/// Hub con l'adapter avviato nella modalità indicata e le tre sessioni
/// collegate.
fn started_hub(scratch: &Scratch, arguments: &[&str], quarantine: bool) -> Hub {
    let mut hub = open_hub(open_journal(scratch), arguments, quarantine);
    // Il processo dell'adapter nasce qui, dentro la libreria: come ogni
    // avvio di un figlio, la chiamata passa dalla guardia dell'harness.
    let attached = harness::spawning(|| hub.start_adapter(ADAPTER)).expect("adapter avviato");
    assert_eq!(attached, 3, "the three discovered sessions are attached");
    hub
}

fn exit_once(scratch: &Scratch) -> [String; 2] {
    [
        "exit-once".to_owned(),
        scratch
            .marker()
            .to_str()
            .expect("percorso UTF-8")
            .to_owned(),
    ]
}

fn record(hub: &Hub, provider: &str) -> SessionRecord {
    hub.session_for_provider(INSTANCE, provider)
        .unwrap_or_else(|| panic!("session {provider} must be in the catalog"))
        .clone()
}

/// Le tre sessioni dell'istanza, in ordine di identificativo Totum.
fn records(hub: &Hub) -> Vec<SessionRecord> {
    let mut records: Vec<SessionRecord> = PROVIDERS
        .iter()
        .map(|provider| record(hub, provider))
        .collect();
    records.sort_by(|left, right| left.id.cmp(&right.id));
    records
}

fn totum(hub: &Hub, provider: &str) -> SessionId {
    record(hub, provider)
        .id
        .as_str()
        .parse()
        .expect("identificatore Totum valido")
}

fn pump_until(hub: &mut Hub, what: &str, mut done: impl FnMut(&Hub) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done(hub) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        hub.pump(SLICE)
            .unwrap_or_else(|error| panic!("pump must stay Ok while {what}: {error:?}"));
    }
}

fn grant(hub: &mut Hub, providers: &[&str]) {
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

fn assert_unknown_after(before: &[SessionRecord], after: &[SessionRecord], what: &str) {
    for (old, new) in before.iter().zip(after) {
        assert_eq!(new.id, old.id, "{what}: the Totum id does not change");
        assert_eq!(new.state, SessionState::Unknown, "{what}: {}", new.id);
        assert_eq!(
            new.revision,
            old.revision + 1,
            "{what}: becoming unknown is one new Totum revision"
        );
        assert_eq!(
            new.source_revision, 0,
            "{what}: the adapter revision restarts with the next generation"
        );
    }
}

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

fn request_id(value: &str) -> RequestId {
    value.parse().expect("identificatore di richiesta")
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

fn losses(events: &[RegistryEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, RegistryEvent::AdapterLost { .. }))
        .count()
}

// --- prove ------------------------------------------------------------------

#[test]
fn a_delivery_that_stops_the_adapter_applies_the_loss_where_the_hub_sees_it() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = started_hub(&scratch, &["stray-event-on-operation"], false);
    grant(&mut hub, &PROVIDERS);
    let session = totum(&hub, "sess.one");
    pump_until(&mut hub, "the approval request", |hub| {
        hub.request(&session, &request_id("req.approval.one"))
            .is_some()
    });
    let update = seen_request(&mut hub, &session, "req.approval.one");
    let before = records(&hub);

    // L'adapter, prima di rispondere all'operazione, invia un evento per una
    // sessione che la discovery non dichiara: l'host lo rifiuta e mette fine
    // alla generazione. La consegna fallisce con l'errore dell'host e, nello
    // stesso punto, l'hub applica la perdita: non aspetta la lettura dopo.
    let error = hub
        .submit(CONTROLLER, approve("cmd.lost", &session, &update))
        .expect_err("la consegna non arriva all'adapter");
    assert!(
        matches!(
            &error,
            HubError::Dispatch(DispatchError::Host(
                HostError::EventForUnattachedSession { session_id }
            )) if session_id == "sess.ghost"
        ),
        "{error:?}"
    );
    assert_eq!(
        hub.adapter_state(ADAPTER),
        Some(HostState::Stopped),
        "l'host ha lasciato lo stato pronto durante la consegna"
    );
    assert_unknown_after(
        &before,
        &records(&hub),
        "dopo la consegna che ha fermato l'adapter",
    );
    let documents = snapshot_documents(&mut hub);
    for provider in PROVIDERS {
        let view = last_view(&documents, &totum(&hub, provider));
        assert_eq!(view["session"]["state"], json!("unknown"), "{view}");
        assert_eq!(
            view["session"]["revision"],
            json!(record(&hub, provider).revision),
            "the published revision is the Totum revision: {view}"
        );
    }

    // La perdita è già nel catalogo: ripeterla non scrive nulla, e il journal
    // conserva la sola discovery dell'avvio e un solo `adapterLost`.
    assert_eq!(hub.mark_lost(ADAPTER).expect("perdita già applicata"), 0);
    let unknown = records(&hub);
    let journal = hub.close().expect("hub chiuso");
    let events = registry_events(&journal);
    assert_eq!(losses(&events), 1, "{events:?}");
    assert_eq!(discoveries(&events), 1, "{events:?}");

    // Il replay ricostruisce le sessioni sconosciute con le loro revisioni.
    let mut hub = open_hub(journal, &[], false);
    assert_eq!(
        records(&hub),
        unknown,
        "the replay rebuilds the unknown sessions with their revisions"
    );
    assert_eq!(
        hub.mark_detached_unknown().expect("sessioni scollegate"),
        0,
        "the replayed loss already made them unknown"
    );
}

#[test]
fn a_loss_already_in_the_catalog_is_not_journaled_again() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let arguments = exit_once(&scratch);
    let as_args = [arguments[0].as_str(), arguments[1].as_str()];
    let mut hub = started_hub(&scratch, &as_args, false);
    let before = records(&hub);
    pump_until(&mut hub, "the adapter to be lost", |hub| {
        hub.adapter_state(ADAPTER) == Some(HostState::Stopped)
    });
    assert_unknown_after(&before, &records(&hub), "after the loss");

    // La perdita è già applicata: `mark_lost` non cambia nulla e non scrive.
    assert_eq!(hub.mark_lost(ADAPTER).expect("perdita già applicata"), 0);
    assert_unknown_after(&before, &records(&hub), "after the repeated loss");
    let unknown = records(&hub);
    let journal = hub.close().expect("hub chiuso");
    let events = registry_events(&journal);
    assert_eq!(losses(&events), 1, "{events:?}");
    assert_eq!(discoveries(&events), 1, "{events:?}");

    // Un adapter mai avviato in questo hub non ha un'istanza da perdere.
    let mut hub = open_hub(journal, &[], false);
    assert_eq!(records(&hub), unknown, "the replay rebuilds the catalog");
    assert_eq!(hub.mark_lost(ADAPTER).expect("nessuna istanza"), 0);
    assert_eq!(records(&hub), unknown);

    // Un adapter pronto non si perde, e un nome non configurato è un errore
    // del chiamante.
    let attached = harness::spawning(|| hub.start_adapter(ADAPTER)).expect("seconda generazione");
    assert_eq!(attached, 3);
    let ready = records(&hub);
    assert_eq!(hub.mark_lost(ADAPTER).expect("adapter pronto"), 0);
    assert_eq!(hub.adapter_state(ADAPTER), Some(HostState::Ready));
    assert_eq!(
        records(&hub),
        ready,
        "un adapter pronto non perde le sue sessioni"
    );
    assert!(matches!(
        hub.mark_lost("no-such-adapter"),
        Err(HubError::UnknownAdapter)
    ));

    // La seconda discovery ha cambiato il catalogo — da `unknown` allo stato
    // dichiarato — e si journala; la perdita resta una sola.
    let journal = hub.close().expect("hub chiuso");
    let events = registry_events(&journal);
    assert_eq!(losses(&events), 1, "{events:?}");
    assert_eq!(discoveries(&events), 2, "{events:?}");
}

#[test]
fn the_lifecycle_journals_a_discovery_only_when_the_catalog_changes() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut registry = Registry::new();
    let mut journal = open_journal(&scratch);
    let mut lifecycle = AdapterLifecycle::new(AdapterHost::new(host_config(&[], false)));
    harness::spawning(|| lifecycle.start()).expect("avvio dell'adapter");

    // La prima discovery crea il catalogo e si journala.
    let first = lifecycle
        .discover(&mut registry, &mut journal)
        .expect("prima discovery");
    assert_eq!((first.runtimes, first.projects, first.sessions), (2, 2, 3));
    assert!(first.is_journaled(), "{first:?}");
    let first_sequence = first.journal_sequence.expect("posizione del record");

    // La seconda è identica: il catalogo non cambia e nulla si scrive, ma
    // l'esito riporta comunque ciò che l'adapter ha dichiarato.
    let second = lifecycle
        .discover(&mut registry, &mut journal)
        .expect("seconda discovery");
    assert_eq!(
        (second.runtimes, second.projects, second.sessions),
        (2, 2, 3),
        "i conteggi sono quelli dello snapshot anche quando nulla si journala"
    );
    assert!(!second.is_journaled(), "{second:?}");
    assert_eq!(second.journal_sequence, None);
    assert_eq!(
        journal.statistics().expect("statistiche").high_water,
        first_sequence,
        "una discovery identica non scrive nel journal"
    );

    // Dopo una perdita le sessioni sono `unknown`: la stessa discovery
    // ridichiara il loro stato, il catalogo cambia e la discovery si journala.
    let lost = registry.adapter_lost(INSTANCE).expect("sessioni cambiate");
    let lost_at = event_normalizer::append(&mut journal, &lost).expect("perdita nel journal");
    let third = lifecycle
        .discover(&mut registry, &mut journal)
        .expect("terza discovery");
    assert!(third.is_journaled(), "{third:?}");
    assert!(
        third
            .journal_sequence
            .is_some_and(|sequence| sequence > lost_at),
        "{third:?}"
    );
    let live: Vec<SessionRecord> = registry.sessions().cloned().collect();
    lifecycle.stop().expect("arresto cooperativo");
    drop(journal);

    // Gli eventi journalati, e soltanto quelli, ricostruiscono il catalogo.
    let journal = open_journal(&scratch);
    let mut rebuilt = Registry::new();
    event_normalizer::replay(&journal, &mut rebuilt).expect("replay del journal");
    assert_eq!(
        rebuilt.sessions().cloned().collect::<Vec<_>>(),
        live,
        "il replay ricostruisce il catalogo live senza la discovery identica"
    );
}
