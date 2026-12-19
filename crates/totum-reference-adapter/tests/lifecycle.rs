//! Collegamento D7 fra host D6, catalogo e journal, con il riferimento
//! sintetico: discovery, eventi, riavvio e replay.

#[path = "support/harness.rs"]
mod harness;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use totum_contract::ids::{ProductId, SessionId, TechnicalSurfaceId};
use totum_contract::surface_c::SessionState;
use totum_daemon::adapter_host::{AdapterHost, HostConfig};
use totum_daemon::journal::Journal;
use totum_daemon::lifecycle::AdapterLifecycle;
use totum_daemon::registry::Registry;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/d7-lifecycle-tests");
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

fn executable() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_totum-reference-adapter"))
}

fn host() -> AdapterHost {
    AdapterHost::new(
        HostConfig::new(
            executable(),
            ProductId::new("reference").expect("prodotto sintetico"),
            TechnicalSurfaceId::new("synthetic").expect("superficie sintetica"),
        )
        .expect("configurazione dell'host"),
    )
}

fn open_journal(root: &Path) -> Journal {
    harness::open_journal(root)
}

fn session_id(value: &str) -> SessionId {
    value.parse().expect("identificatore di sessione")
}

#[test]
fn d7_lifecycle_keeps_totum_identifiers_and_replays_the_same_catalog() {
    if totum_daemon::platform::is_elevated().expect("rilevamento dell'elevazione") {
        eprintln!("prova saltata: esecuzione elevata, la radice di stato verrebbe rifiutata");
        return;
    }
    let scratch = Scratch::new();
    let root = scratch.0.join("state");
    let mut registry = Registry::new();
    let mut journal = open_journal(&root);
    let mut lifecycle = AdapterLifecycle::new(host());

    // Il processo dell'adapter nasce qui, dentro la libreria: come ogni
    // avvio di un figlio, la chiamata passa dalla guardia dell'harness.
    harness::spawning(|| lifecycle.start()).expect("avvio dell'adapter");
    let identity = lifecycle.identity().expect("identità fissata").clone();
    assert_eq!(identity.adapter_instance_id, "ref.adapter");
    assert_eq!(identity.product_id, "reference");
    assert_eq!(identity.technical_surface_id, "synthetic");
    assert_eq!(identity.adapter_version, "0.1.0");

    let outcome = lifecycle
        .discover(&mut registry, &mut journal)
        .expect("discovery");
    assert_eq!(
        (outcome.runtimes, outcome.projects, outcome.sessions),
        (2, 2, 3)
    );
    assert_eq!(outcome.journal_sequence, Some(1));

    let identifiers: Vec<String> = registry.sessions().map(|s| s.id.to_string()).collect();
    assert_eq!(identifiers.len(), 3);

    let target = registry
        .session_for_provider("ref.adapter", "sess.one")
        .expect("sessione di riferimento")
        .id
        .clone();
    lifecycle
        .attach(&session_id("sess.one"))
        .expect("attach della sessione");
    assert!(
        lifecycle
            .pump_event(Duration::from_secs(2), &mut registry, &mut journal)
            .expect("evento consegnato")
            .is_some()
    );
    let record = registry.session(&target).expect("sessione nel catalogo");
    assert_eq!(record.state, SessionState::Input);
    assert_eq!(record.revision, 1);

    // Un secondo turno senza eventi non produce transizioni né record.
    assert!(
        lifecycle
            .pump_event(Duration::from_millis(200), &mut registry, &mut journal)
            .expect("nessun evento")
            .is_none()
    );
    assert!(lifecycle.check_health(17).expect("ping riuscito").is_none());

    harness::spawning(|| lifecycle.restart()).expect("riavvio dell'adapter");
    let second = lifecycle
        .discover(&mut registry, &mut journal)
        .expect("discovery dopo il riavvio");
    // La discovery dopo il riavvio ridichiara lo stesso snapshot e il catalogo
    // non cambia: dal M2.3 (AD-030) una discovery che non cambia il catalogo
    // non si journala, e l'esito lo dichiara senza posizione del record.
    assert_eq!(
        second.journal_sequence, None,
        "una discovery identica non si journala: {second:?}"
    );
    assert!(
        !second.is_journaled(),
        "nessun record di discovery per uno snapshot identico: {second:?}"
    );

    let after: Vec<String> = registry.sessions().map(|s| s.id.to_string()).collect();
    assert_eq!(
        after, identifiers,
        "gli identificativi Totum restano stabili"
    );
    let record = registry.session(&target).expect("sessione dopo il riavvio");
    assert_eq!(record.state, SessionState::Input);
    assert_eq!(record.revision, 1);

    lifecycle.stop().expect("arresto cooperativo");
    let live: Vec<_> = registry.sessions().cloned().collect();
    drop(journal);

    let journal = open_journal(&root);
    let mut rebuilt = Registry::new();
    totum_daemon::event_normalizer::replay(&journal, &mut rebuilt).expect("replay del journal");
    let replayed: Vec<_> = rebuilt.sessions().cloned().collect();
    assert_eq!(replayed, live);
}
