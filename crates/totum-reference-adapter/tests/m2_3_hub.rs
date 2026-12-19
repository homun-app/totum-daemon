//! Prove di accettazione di M2.3 sull'hub in libreria: revisione Totum
//! distinta dalla revisione dell'adapter, perdita dell'adapter con stato
//! `unknown`, riavvio senza regressioni, sessioni scollegate dopo la
//! riapertura, politica di riavvio e host senza quarantena.
//! Specifica: `docs/m2-hub.md`, sezione M2.3.
//!
//! L'implementatore non modifica questo file; una prova che sembra sbagliata
//! si segnala nella PR.

#[path = "support/harness.rs"]
mod harness;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use totum_contract::ids::{ProductId, SessionId, TechnicalSurfaceId};
use totum_contract::surface_b::RiskClass;
use totum_contract::surface_c::SessionState;
use totum_contract::{Body, decode};
use totum_daemon::adapter_host::{AdapterHost, HostConfig, HostState};
use totum_daemon::controller_registry::ControllerGrants;
use totum_daemon::hub::{Hub, HubAdapter, HubOptions};
use totum_daemon::journal::Journal;
use totum_daemon::platform;
use totum_daemon::registry::SessionRecord;
use totum_daemon::resident::backoff_delay;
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
            .join("target/m2-3-hub-tests");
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
        eprintln!("prova saltata: esecuzione elevata, la radice di stato verrebbe rifiutata");
    }
    elevated
}

/// La radice di stato è una sottocartella che la piattaforma crea con i
/// permessi che esige, indipendentemente dall'umask del processo di prova.
fn open_journal(scratch: &Path) -> Journal {
    harness::open_journal(&scratch.join("state"))
}

fn host_config(arguments: &[&str]) -> HostConfig {
    let mut host = HostConfig::new(
        PathBuf::from(env!("CARGO_BIN_EXE_totum-reference-adapter")),
        ProductId::new("reference").expect("prodotto sintetico"),
        TechnicalSurfaceId::new("synthetic").expect("superficie sintetica"),
    )
    .expect("configurazione dell'host");
    host.arguments
        .extend(arguments.iter().map(|argument| argument.into()));
    host
}

fn open_hub(journal: Journal, arguments: &[&str]) -> Hub {
    let adapter = HubAdapter {
        name: ADAPTER.to_owned(),
        host: host_config(arguments),
    };
    Hub::open(journal, vec![adapter], HubOptions::default()).expect("hub aperto")
}

fn exit_once(scratch: &Scratch) -> Vec<String> {
    vec![
        "exit-once".to_owned(),
        scratch
            .marker()
            .to_str()
            .expect("percorso UTF-8")
            .to_owned(),
    ]
}

fn as_args(arguments: &[String]) -> Vec<&str> {
    arguments.iter().map(String::as_str).collect()
}

fn record(hub: &Hub, provider: &str) -> SessionRecord {
    hub.session_for_provider(INSTANCE, provider)
        .unwrap_or_else(|| panic!("session {provider} must be in the catalog"))
        .clone()
}

fn records(hub: &Hub) -> Vec<SessionRecord> {
    PROVIDERS
        .iter()
        .map(|provider| record(hub, provider))
        .collect()
}

fn totum(hub: &Hub, provider: &str) -> SessionId {
    record(hub, provider)
        .id
        .as_str()
        .parse()
        .expect("identificatore Totum valido")
}

/// `pump` deve restare `Ok` anche quando l'adapter muore: la perdita è un
/// fatto del catalogo, non un errore dell'hub.
fn pump_until(hub: &mut Hub, what: &str, mut done: impl FnMut(&Hub) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done(hub) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        hub.pump(SLICE)
            .unwrap_or_else(|error| panic!("pump must stay Ok while {what}: {error:?}"));
    }
}

fn adapter_stopped(hub: &Hub) -> bool {
    hub.adapter_state(ADAPTER) == Some(HostState::Stopped)
}

/// Hub con l'adapter `exit-once` avviato, poi perso: restituisce l'hub e i
/// record delle tre sessioni prima della perdita.
fn lost_hub(scratch: &Scratch) -> (Hub, Vec<SessionRecord>) {
    let arguments = exit_once(scratch);
    let mut hub = open_hub(open_journal(&scratch.0), &as_args(&arguments));
    // Il processo dell'adapter nasce qui, dentro la libreria: come ogni
    // avvio di un figlio, la chiamata passa dalla guardia dell'harness.
    let attached = harness::spawning(|| hub.start_adapter(ADAPTER)).expect("adapter avviato");
    assert_eq!(attached, 3, "the three discovered sessions are attached");
    let before = records(&hub);
    pump_until(&mut hub, "the adapter to be lost", adapter_stopped);
    (hub, before)
}

fn assert_unknown_after(before: &[SessionRecord], after: &[SessionRecord], what: &str) {
    for (old, new) in before.iter().zip(after) {
        assert_eq!(new.id, old.id, "{what}: the Totum id does not change");
        assert_eq!(new.state, SessionState::Unknown, "{what}: {}", new.id);
        assert!(!new.is_ended(), "{what}: the session is not ended");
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

// --- prove ------------------------------------------------------------------

#[test]
fn m2_3_r01_backoff_grows_from_one_second_to_a_sixty_second_ceiling() {
    let expected = [0u64, 1, 2, 4, 8, 16, 32, 60, 60];
    for (failures, seconds) in expected.iter().enumerate() {
        let failures = u32::try_from(failures).expect("small");
        assert_eq!(
            backoff_delay(failures),
            Duration::from_secs(*seconds),
            "{failures} consecutive failures"
        );
    }
    assert_eq!(backoff_delay(1_000), Duration::from_secs(60));
    assert_eq!(backoff_delay(u32::MAX), Duration::from_secs(60));
}

#[test]
fn m2_3_r02_a_lost_adapter_leaves_its_sessions_unknown_with_a_new_revision() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let (hub, before) = lost_hub(&scratch);
    for old in &before {
        assert_eq!(
            old.state,
            SessionState::Input,
            "attached state of {}",
            old.id
        );
        assert_eq!(
            old.source_revision, 1,
            "the attach event carries revision 1"
        );
    }
    assert_unknown_after(&before, &records(&hub), "after the loss");
    assert_eq!(hub.adapter_generation(ADAPTER), Some(1));
}

#[test]
fn m2_3_r03_the_controller_sees_the_unknown_views() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let arguments = exit_once(&scratch);
    let mut hub = open_hub(open_journal(&scratch.0), &as_args(&arguments));
    harness::spawning(|| hub.start_adapter(ADAPTER)).expect("adapter avviato");
    let destinations: Vec<Destination> = PROVIDERS
        .iter()
        .map(|provider| Destination::session(totum(&hub, provider)))
        .collect();
    hub.register_controller(
        CONTROLLER,
        ControllerGrants::with_destinations(RiskClass::High, destinations),
    )
    .expect("controller registrato");

    pump_until(&mut hub, "the adapter to be lost", adapter_stopped);
    let documents = snapshot_documents(&mut hub);
    for provider in PROVIDERS {
        let session = totum(&hub, provider);
        let view = last_view(&documents, &session);
        assert_eq!(view["session"]["state"], json!("unknown"), "{view}");
        assert_eq!(
            view["session"]["revision"],
            json!(record(&hub, provider).revision),
            "the published revision is the Totum revision: {view}"
        );
    }
}

#[test]
fn m2_3_r04_a_restarted_adapter_brings_the_same_sessions_back_without_regressions() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let (mut hub, _) = lost_hub(&scratch);
    let unknown = records(&hub);

    // Il marcatore esiste: la seconda generazione si comporta come `normal`
    // e ripresenta le revisioni dell'adapter da 1.
    let attached = harness::spawning(|| hub.start_adapter(ADAPTER))
        .expect("the second generation starts without a regressive revision");
    assert_eq!(attached, 3);
    assert_eq!(hub.adapter_generation(ADAPTER), Some(2));
    assert_eq!(hub.adapter_state(ADAPTER), Some(HostState::Ready));

    let back = records(&hub);
    for (old, new) in unknown.iter().zip(&back) {
        assert_eq!(new.id, old.id, "same Totum id across generations");
        assert_eq!(new.state, SessionState::Input, "{}", new.id);
        assert!(
            new.revision > old.revision,
            "the Totum revision keeps growing: {} then {}",
            old.revision,
            new.revision
        );
        assert_eq!(new.source_revision, 1, "the new generation's revision");
    }
    assert_eq!(hub.sessions().count(), 3, "no duplicate sessions");
}

#[test]
fn m2_3_r05_detached_sessions_become_unknown_once_after_reopening() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = open_hub(open_journal(&scratch.0), &[]);
    harness::spawning(|| hub.start_adapter(ADAPTER)).expect("adapter avviato");
    let before = records(&hub);
    let journal = hub.close().expect("hub chiuso");

    let mut hub = open_hub(journal, &[]);
    assert_eq!(
        records(&hub),
        before,
        "reopening alone does not change the catalog"
    );
    let changed = hub.mark_detached_unknown().expect("sessioni scollegate");
    assert_eq!(changed, 3);
    assert_unknown_after(&before, &records(&hub), "after mark_detached_unknown");

    let again = hub.mark_detached_unknown().expect("seconda chiamata");
    assert_eq!(again, 0, "already unknown sessions do not change again");
    assert_unknown_after(&before, &records(&hub), "after the second call");
}

#[test]
fn m2_3_r06_an_adapter_started_after_reopening_restores_the_sessions() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let mut hub = open_hub(open_journal(&scratch.0), &[]);
    harness::spawning(|| hub.start_adapter(ADAPTER)).expect("adapter avviato");
    let journal = hub.close().expect("hub chiuso");

    let mut hub = open_hub(journal, &[]);
    hub.mark_detached_unknown().expect("sessioni scollegate");
    let unknown = records(&hub);
    let attached = harness::spawning(|| hub.start_adapter(ADAPTER))
        .expect("the adapter starts again without a regressive revision");
    assert_eq!(attached, 3);
    for (old, new) in unknown.iter().zip(records(&hub)) {
        assert_eq!(new.id, old.id);
        assert_eq!(new.state, SessionState::Input);
        assert!(new.revision > old.revision);
    }
    assert_eq!(
        hub.mark_detached_unknown().expect("adapter collegato"),
        0,
        "sessions of a ready adapter are not detached"
    );
}

#[test]
fn m2_3_r07_the_loss_is_journaled_and_replayed() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let (hub, _) = lost_hub(&scratch);
    let unknown = records(&hub);
    let journal = hub.close().expect("hub chiuso");

    let mut hub = open_hub(journal, &[]);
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
fn m2_3_r08_a_host_without_quarantine_keeps_retrying() {
    let missing = std::env::temp_dir().join("totum-m2-3-missing-adapter/does-not-exist");
    let mut config = host_config(&[]);
    config.executable = missing.clone();
    config.quarantine = false;
    let mut host = AdapterHost::new(config);
    for attempt in 1..=7u64 {
        assert!(
            harness::spawning(|| host.start()).is_err(),
            "attempt {attempt} must fail"
        );
        assert_eq!(host.state(), HostState::Stopped, "attempt {attempt}");
        assert_eq!(host.generation(), attempt);
    }

    let mut config = host_config(&[]);
    config.executable = missing;
    assert!(config.quarantine, "HostConfig::new keeps the D6 quarantine");
    let mut host = AdapterHost::new(config);
    for _ in 0..5 {
        let _ = harness::spawning(|| host.start());
    }
    assert_eq!(host.state(), HostState::Quarantined);
}

/// Righe scritte nel journal da un hub con l'adapter avviato e `rounds`
/// discovery successive, misurate alla chiusura.
fn high_water_after_rediscoveries(rounds: usize) -> u64 {
    let scratch = Scratch::new();
    let mut hub = open_hub(open_journal(&scratch.0), &[]);
    harness::spawning(|| hub.start_adapter(ADAPTER)).expect("adapter avviato");
    let before = records(&hub);
    for round in 0..rounds {
        let attached = hub.rediscover(ADAPTER).expect("discovery periodica");
        assert_eq!(
            attached, 0,
            "round {round}: every session is already attached"
        );
    }
    assert_eq!(
        records(&hub),
        before,
        "an unchanged discovery changes nothing"
    );
    let journal = hub.close().expect("hub chiuso");
    journal
        .statistics()
        .expect("statistiche del journal")
        .high_water
}

#[test]
fn m2_3_r09_an_unchanged_periodic_discovery_writes_nothing_to_the_journal() {
    if skip_if_elevated() {
        return;
    }
    assert_eq!(
        high_water_after_rediscoveries(3),
        high_water_after_rediscoveries(0),
        "three identical discoveries must not grow the journal"
    );
}
