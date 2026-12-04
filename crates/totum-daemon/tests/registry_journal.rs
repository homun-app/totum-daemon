//! Persistenza del registry nel journal D4: append, riapertura e replay (D7).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use totum_contract::ids::{
    CapabilityId, ConversationId, ExecutionId, ProjectId, RuntimeInstanceId, SessionId,
};
use totum_contract::surface_c::{
    ConversationRef, DiscoveryResult, ExecutionRef, ProjectDescriptor, RuntimeInstance,
    RuntimeState, SessionDescriptor, SessionEvent, SessionEventKind, SessionMode, SessionState,
};
use totum_daemon::event_normalizer::{self, NormalizerError};
use totum_daemon::journal::Journal;
use totum_daemon::platform;
use totum_daemon::registry::{AdapterIdentity, Registry};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace root")
            .join("target/registry-unit-tests");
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

fn open_journal(root: &Path) -> Journal {
    let verified = platform::prepare_root(root).expect("radice verificata");
    let locked = platform::lock(verified).expect("lock della radice");
    Journal::open(locked.share())
        .expect("apertura del journal")
        .0
}

fn adapter() -> AdapterIdentity {
    AdapterIdentity {
        adapter_instance_id: "ref.adapter".to_owned(),
        product_id: "reference".to_owned(),
        technical_surface_id: "synthetic".to_owned(),
        adapter_version: "0.1.0".to_owned(),
    }
}

fn discovery() -> DiscoveryResult {
    DiscoveryResult {
        discovery_id: "disc.one".parse().expect("discovery"),
        runtimes: vec![RuntimeInstance {
            runtime_id: "rt.alpha".parse::<RuntimeInstanceId>().expect("runtime"),
            product_id: "reference".parse().expect("prodotto"),
            technical_surface_id: "synthetic".parse().expect("superficie"),
            runtime_version: "0.1.0".to_owned(),
            state: RuntimeState::Available,
            declared_capabilities: vec!["readStatus".parse::<CapabilityId>().expect("capability")],
        }],
        projects: vec![ProjectDescriptor {
            project_id: "proj.one".parse().expect("progetto"),
            label: Some("Synthetic".to_owned()),
        }],
        sessions: vec![SessionDescriptor {
            session_id: "sess.one".parse::<SessionId>().expect("sessione"),
            project_id: "proj.one".parse::<ProjectId>().expect("progetto"),
            runtime_id: "rt.alpha".parse().expect("runtime"),
            mode: SessionMode::Observed,
            state: SessionState::Working,
            conversation: ConversationRef {
                conversation_id: "conv.one".parse::<ConversationId>().expect("conversazione"),
            },
            execution: ExecutionRef {
                execution_id: "exec.one".parse::<ExecutionId>().expect("esecuzione"),
            },
            declared_capabilities: vec!["readStatus".parse().expect("capability")],
            unavailable_capabilities: Vec::new(),
        }],
    }
}

fn session_event(revision: u64, state: SessionState) -> SessionEvent {
    SessionEvent {
        session_id: "sess.one".parse().expect("sessione"),
        revision,
        event: SessionEventKind::Updated { state, mode: None },
    }
}

#[test]
fn the_journal_rebuilds_the_same_catalog_after_a_reopen() {
    let scratch = Scratch::new();
    let root = scratch.0.join("state");
    let mut registry = Registry::new();
    {
        let mut journal = open_journal(&root);
        let snapshot = registry
            .apply_discovery(
                adapter(),
                vec!["readStatus".parse().expect("capability")],
                discovery(),
            )
            .expect("the first discovery creates the catalog");
        event_normalizer::append(&mut journal, &snapshot).expect("snapshot nel journal");
        let change = registry
            .apply_session_event("ref.adapter", session_event(1, SessionState::Input))
            .expect("evento")
            .expect("evento nuovo");
        let sequence = event_normalizer::append(&mut journal, &change).expect("evento nel journal");
        assert_eq!(sequence, 2);
    }

    let journal = open_journal(&root);
    let mut rebuilt = Registry::new();
    event_normalizer::replay(&journal, &mut rebuilt).expect("replay");
    let expected: Vec<_> = registry.sessions().cloned().collect();
    let actual: Vec<_> = rebuilt.sessions().cloned().collect();
    assert_eq!(actual, expected);
    assert_eq!(actual[0].state, SessionState::Input);
    assert_eq!(actual[0].revision, 1);
}

#[test]
fn a_payload_without_the_expected_document_stops_the_replay() {
    let scratch = Scratch::new();
    let root = scratch.0.join("state");
    {
        let mut journal = open_journal(&root);
        journal
            .append(&[b"not a registry event"])
            .expect("payload grezzo");
    }
    let journal = open_journal(&root);
    let mut registry = Registry::new();
    match event_normalizer::replay(&journal, &mut registry) {
        Err(NormalizerError::Decode(_)) => {}
        other => panic!("atteso un errore di decodifica, trovato {other:?}"),
    }
}
