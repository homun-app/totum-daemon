//! Prove del supervisore dell'hub residente per C4 (AD-037), aggiunte
//! dall'implementatore a complemento della prova d'accettazione di
//! `c4_startup_reconciliation.rs`: la riconciliazione delle richieste non
//! concluse avviene una sola volta, al primo giro completato, dopo il `settle`
//! di tutti gli adapter, e non tocca le richieste che un adapter pronto ha
//! rimesso.
//!
//! L'adapter di riferimento ha l'identità e le richieste stabili fra due vite,
//! quindi la seconda vita lo rimette davvero: in modalità `requests` le
//! richieste tornano decidibili, in modalità `normal` l'adapter è pronto ma non
//! le rimette e il primo giro le chiude. Specifica:
//! `docs/c4-startup-reconciliation.md`.

#[path = "support/harness.rs"]
mod harness;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use totum_contract::ids::SessionId;
use totum_contract::surface_b::RequestState;
use totum_daemon::adapter_host::{HostConfig, HostState};
use totum_daemon::hub::{Hub, HubAdapter, HubOptions};
use totum_daemon::journal::Journal;
use totum_daemon::platform;
use totum_daemon::resident::{Round, SummaryCell, Supervisor};

const ADAPTER: &str = "reference";
const INSTANCE: &str = "ref.adapter";
const PATIENCE: Duration = Duration::from_secs(10);

// --- attrezzatura -----------------------------------------------------------

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/c4-supervisor-tests");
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

fn open_journal(root: &Path) -> Journal {
    harness::open_journal(&root.join("state"))
}

fn adapter(mode: &str) -> HubAdapter {
    let mut host = HostConfig::new(
        PathBuf::from(env!("CARGO_BIN_EXE_totum-reference-adapter")),
        "reference".parse().expect("prodotto sintetico"),
        "synthetic".parse().expect("superficie sintetica"),
    )
    .expect("configurazione dell'host");
    if mode != "normal" {
        host.arguments.push(mode.into());
    }
    HubAdapter {
        name: ADAPTER.to_owned(),
        host,
    }
}

fn supervisor(journal: Journal, adapters: Vec<HubAdapter>, cell: &SummaryCell) -> Supervisor {
    let hub = Hub::open(journal, adapters, HubOptions::default()).expect("hub aperto");
    Supervisor::new(hub, cell.clone())
}

/// Un giro di supervisione. Può avviare il processo dell'adapter — al primo
/// giro e a ogni riavvio — e la `spawn` sta dentro la libreria: come ogni
/// avvio di un figlio, la chiamata passa dalla guardia dell'harness.
fn tick(supervisor: &mut Supervisor) -> Round {
    harness::spawning(|| supervisor.tick(Instant::now()))
        .unwrap_or_else(|error| panic!("giro fallito: {error:?}"))
}

/// Stato di una richiesta del runtime indicata per sessione e identificativo.
fn request_state(supervisor: &Supervisor, provider: &str, request: &str) -> Option<RequestState> {
    let hub = supervisor.hub();
    let record = hub.session_for_provider(INSTANCE, provider)?;
    let session = SessionId::new(record.id.as_str()).ok()?;
    hub.request(&session, &request.parse().expect("richiesta"))
        .map(|record| record.state())
}

/// Prima vita: l'adapter in modalità `requests` apre le due richieste e le
/// journala; il journal chiuso è lo stato lasciato all'avvio successivo.
fn life_with_requests(root: &Path) -> Journal {
    let cell = SummaryCell::new();
    let mut first = supervisor(open_journal(root), vec![adapter("requests")], &cell);
    let opened = |supervisor: &Supervisor| {
        request_state(supervisor, "sess.one", "req.approval.one") == Some(RequestState::Pending)
            && request_state(supervisor, "sess.two", "req.input.two") == Some(RequestState::Pending)
    };
    let deadline = Instant::now() + PATIENCE;
    while !opened(&first) {
        assert!(
            Instant::now() < deadline,
            "le richieste dell'adapter non si sono aperte"
        );
        tick(&mut first);
    }
    first.close().expect("hub chiuso")
}

// --- prove ------------------------------------------------------------------

#[test]
fn the_reconciliation_closes_the_orphans_once_and_only_at_the_first_round() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let journal = life_with_requests(&scratch.0);

    // Seconda vita senza adapter: nessuno può rimettere le richieste. Il primo
    // giro le chiude e, perché ha chiuso qualcosa, è occupato.
    let mut second = Supervisor::new(
        Hub::open(journal, Vec::new(), HubOptions::default()).expect("hub aperto"),
        SummaryCell::new(),
    );
    assert_eq!(
        tick(&mut second),
        Round::Busy,
        "la chiusura rende il giro occupato"
    );
    for (provider, request) in [
        ("sess.one", "req.approval.one"),
        ("sess.two", "req.input.two"),
    ] {
        assert_eq!(
            request_state(&second, provider, request),
            Some(RequestState::OutcomeUnknown),
            "una richiesta orfana è chiusa come incerta: {request}"
        );
    }

    // Una sola volta: il giro successivo non ha nulla da chiudere.
    assert_eq!(tick(&mut second), Round::Idle);
    assert_eq!(
        request_state(&second, "sess.one", "req.approval.one"),
        Some(RequestState::OutcomeUnknown)
    );
    second.close().expect("hub chiuso");
}

#[test]
fn a_request_the_ready_adapter_re_presented_stays_decidable() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let journal = life_with_requests(&scratch.0);

    // La seconda vita rimette le stesse richieste durante il `settle` del
    // primo giro: la riconciliazione di fine giro non le tocca.
    let cell = SummaryCell::new();
    let mut second = supervisor(journal, vec![adapter("requests")], &cell);
    assert_eq!(tick(&mut second), Round::Busy);
    assert_eq!(
        second.hub().adapter_state(ADAPTER),
        Some(HostState::Ready),
        "l'adapter è pronto e ha rimesso le richieste"
    );
    for (provider, request) in [
        ("sess.one", "req.approval.one"),
        ("sess.two", "req.input.two"),
    ] {
        assert_eq!(
            request_state(&second, provider, request),
            Some(RequestState::Pending),
            "una richiesta rimessa resta decidibile: {request}"
        );
    }
    // E il giro successivo non la chiude: la richiesta resta decidibile come
    // dopo il primo. Che una seconda riconciliazione non chiuda nulla è
    // provato da `c4_p01`, dove un secondo invito restituisce zero.
    tick(&mut second);
    assert_eq!(
        request_state(&second, "sess.two", "req.input.two"),
        Some(RequestState::Pending)
    );
    second.close().expect("hub chiuso");
}

#[test]
fn a_ready_adapter_that_did_not_re_present_leaves_the_request_to_the_reconciliation() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let journal = life_with_requests(&scratch.0);

    // La modalità `normal` ha la stessa identità e collega le stesse sessioni,
    // ma non apre richieste: quelle della vita precedente restano senza
    // ammissione e il primo giro le chiude, con l'adapter pronto.
    let cell = SummaryCell::new();
    let mut second = supervisor(journal, vec![adapter("normal")], &cell);
    assert_eq!(tick(&mut second), Round::Busy);
    assert_eq!(second.hub().adapter_state(ADAPTER), Some(HostState::Ready));
    for (provider, request) in [
        ("sess.one", "req.approval.one"),
        ("sess.two", "req.input.two"),
    ] {
        assert_eq!(
            request_state(&second, provider, request),
            Some(RequestState::OutcomeUnknown),
            "una richiesta non rimessa è chiusa come incerta: {request}"
        );
    }
    second.close().expect("hub chiuso");
}
