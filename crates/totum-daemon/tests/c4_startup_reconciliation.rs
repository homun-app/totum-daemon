//! Prove di C4 (AD-037): alla riconciliazione dell'hub le richieste non
//! concluse diventano `outcomeUnknown`, perché nessuna può più essere decisa né
//! ricevere un esito. La riconciliazione è esplicita — il daemon residente la
//! chiede al primo giro di supervisione completato — e l'apertura del journal
//! resta fedele: una richiesta rimessa da un adapter torna decidibile.
//!
//! La prova usa un journal reale e il solo hub in libreria: nessun adapter,
//! nessun canale e nessun comando.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use totum_contract::ids::{RequestId, SessionId};
use totum_contract::surface_b::{ActionDigest, RequestKind, RequestState, StructuredAction};
use totum_daemon::authz::{Admission, Authorizer, Policy, Provenance, RequestDraft};
use totum_daemon::hub::{Hub, HubOptions};
use totum_daemon::journal::Journal;
use totum_daemon::platform;
use totum_daemon::requests::{self, Decision, RequestKey, Requests};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/c4-startup-tests");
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
    if platform::is_elevated().expect("rilevamento dell'elevazione") {
        eprintln!("prova saltata: esecuzione elevata, la radice di stato verrebbe rifiutata");
        return true;
    }
    false
}

fn open_journal(root: &Path) -> Journal {
    let verified = platform::prepare_root(root).expect("radice verificata");
    let locked = platform::lock(verified).expect("lock della radice");
    Journal::open(locked.share())
        .expect("apertura del journal")
        .0
}

fn session() -> SessionId {
    "session-1".parse().expect("identificatore di sessione")
}

fn digest() -> ActionDigest {
    "0123456789abcdef0123456789abcdef"
        .parse()
        .expect("impronta sintetica")
}

fn draft(request_id: &str, expires_at_unix_ms: Option<u64>) -> RequestDraft {
    RequestDraft {
        request_id: request_id.parse().expect("richiesta"),
        session_id: session(),
        project: None,
        session_revision: 1,
        kind: RequestKind::Approval,
        action: StructuredAction {
            description: "Run the project test suite".to_owned(),
            digest: digest(),
        },
        explanation: None,
        expires_at_unix_ms,
        reported_risk: None,
    }
}

fn admit(authz: &mut Authorizer, request_id: &str, expires_at_unix_ms: Option<u64>) -> Admission {
    authz
        .admit(
            "ref.adapter",
            Provenance::Verified,
            draft(request_id, expires_at_unix_ms),
            Instant::now(),
        )
        .expect("richiesta ammessa")
}

fn key(request_id: &str) -> RequestKey {
    RequestKey::new(session(), request_id.parse().expect("richiesta"))
}

/// Un journal con una richiesta per ogni stato: tre non concluse (pending,
/// decided, deliveryFailed) e tre concluse (applied, outcomeUnknown,
/// expired). L'apertura dell'hub deve chiudere soltanto le prime tre.
#[test]
fn c4_p01_every_unfinished_request_becomes_uncertain_after_a_restart() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let root = scratch.0.join("state");
    let mut journal = open_journal(&root);
    let mut authz = Authorizer::new(Policy::conservative());
    let mut requests = Requests::new();
    let mut events = Vec::new();

    let pending = key("request-pending");
    events.push(
        requests
            .open(admit(&mut authz, "request-pending", None).request().clone())
            .expect("apertura"),
    );

    let decided = key("request-decided");
    events.push(
        requests
            .open(admit(&mut authz, "request-decided", None).request().clone())
            .expect("apertura"),
    );
    events.push(
        requests
            .decide(&decided, 1, Decision::Approve { digest: digest() })
            .expect("decisione"),
    );

    let delivery_failed = key("request-delivery-failed");
    events.push(
        requests
            .open(
                admit(&mut authz, "request-delivery-failed", None)
                    .request()
                    .clone(),
            )
            .expect("apertura"),
    );
    events.push(
        requests
            .decide(&delivery_failed, 1, Decision::Approve { digest: digest() })
            .expect("decisione"),
    );
    events.push(
        requests
            .mark_delivery_failed(&delivery_failed)
            .expect("consegna fallita"),
    );

    let applied = key("request-applied");
    events.push(
        requests
            .open(admit(&mut authz, "request-applied", None).request().clone())
            .expect("apertura"),
    );
    events.push(
        requests
            .decide(&applied, 1, Decision::Approve { digest: digest() })
            .expect("decisione"),
    );
    events.push(requests.mark_applied(&applied).expect("applicata"));

    let uncertain = key("request-uncertain");
    events.push(
        requests
            .open(
                admit(&mut authz, "request-uncertain", None)
                    .request()
                    .clone(),
            )
            .expect("apertura"),
    );
    events.push(
        requests
            .decide(&uncertain, 1, Decision::Approve { digest: digest() })
            .expect("decisione"),
    );
    events.push(
        requests
            .mark_outcome_unknown(&uncertain)
            .expect("esito incerto"),
    );

    events.push(
        requests
            .open(
                admit(&mut authz, "request-expired", Some(1_000))
                    .request()
                    .clone(),
            )
            .expect("apertura"),
    );
    events.extend(requests.expire(2_000));

    for event in &events {
        requests::append(&mut journal, event).expect("evento journalato");
    }

    // Il difetto: prima della riconciliazione la richiesta pendente è ancora
    // decidibile dopo il replay.
    let mut probe = Requests::new();
    requests::replay(&journal, &mut probe).expect("replay");
    assert!(probe.get(&pending).expect("richiesta").is_decidable());

    // L'apertura da sola non riconcilia: le richieste riammesse da un adapter
    // devono restare decidibili (M2.2 H11).
    let mut hub = Hub::open(journal, Vec::new(), HubOptions::default()).expect("hub aperto");
    let target = session();
    let state = |hub: &Hub, request_id: &str| {
        hub.request(
            &target,
            &request_id.parse::<RequestId>().expect("richiesta"),
        )
        .expect("richiesta nota")
        .state()
    };
    assert!(matches!(
        state(&hub, "request-pending"),
        RequestState::Pending | RequestState::Decided | RequestState::DeliveryFailed
    ));

    assert_eq!(
        hub.reconcile_requests().expect("riconciliazione"),
        3,
        "si chiudono soltanto le tre richieste non concluse"
    );
    for request_id in [
        "request-pending",
        "request-decided",
        "request-delivery-failed",
    ] {
        assert_eq!(
            state(&hub, request_id),
            RequestState::OutcomeUnknown,
            "una richiesta non conclusa è incerta: {request_id}"
        );
    }
    assert_eq!(state(&hub, "request-applied"), RequestState::Applied);
    assert_eq!(
        state(&hub, "request-uncertain"),
        RequestState::OutcomeUnknown
    );
    assert_eq!(state(&hub, "request-expired"), RequestState::Expired);
    // Una seconda riconciliazione non ha più nulla da chiudere.
    assert_eq!(hub.reconcile_requests().expect("seconda"), 0);

    // Un hub riaperto dopo le chiusure le ritrova journalate, senza nuove
    // transizioni e senza riconciliare di nuovo.
    drop(hub);
    let journal = open_journal(&root);
    let mut hub = Hub::open(journal, Vec::new(), HubOptions::default()).expect("hub riaperto");
    for request_id in [
        "request-pending",
        "request-decided",
        "request-delivery-failed",
    ] {
        assert_eq!(state(&hub, request_id), RequestState::OutcomeUnknown);
    }
    assert_eq!(hub.reconcile_requests().expect("di nuovo"), 0);
}
