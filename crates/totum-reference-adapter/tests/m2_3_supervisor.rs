//! Prove supplementari di M2.3 sul supervisore dell'hub residente
//! (`totum_daemon::resident`), aggiunte dall'implementatore a completamento
//! delle nove di accettazione di `m2_3_hub.rs`, che provano l'hub in libreria:
//! qui l'hub è posseduto dal supervisore e i giri sono guidati con un istante
//! iniettato, così le attese crescenti, l'intervallo di discovery e la
//! stabilità si provano senza attendere davvero.
//!
//! La radice di stato è una sottochiave che la piattaforma crea con 0700, così
//! la prova non dipende dall'umask del processo.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use totum_contract::surface_a::{AdapterSummaryState, HubSummaryState};
use totum_contract::surface_c::SessionState;
use totum_daemon::adapter_host::{HostConfig, HostState};
use totum_daemon::event_normalizer::{self, Decoded};
use totum_daemon::hub::{Hub, HubAdapter, HubError, HubOptions};
use totum_daemon::journal::{Journal, JournalBudget, JournalError, Position};
use totum_daemon::platform;
use totum_daemon::registry::{RegistryEvent, SessionRecord};
use totum_daemon::resident::{Round, SummaryCell, Supervisor};

const ADAPTER: &str = "reference";
const INSTANCE: &str = "ref.adapter";
const PATIENCE: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(20);

// --- attrezzatura -----------------------------------------------------------

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/m2-3-supervisor-tests");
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

fn open_journal(scratch: &Scratch) -> Journal {
    let verified = platform::prepare_root(&scratch.0.join("state")).expect("radice verificata");
    let locked = platform::lock(verified).expect("lock della radice");
    Journal::open(locked.share())
        .expect("apertura del journal")
        .0
}

fn host_config(arguments: &[&str]) -> HostConfig {
    let mut host = HostConfig::new(
        PathBuf::from(env!("CARGO_BIN_EXE_totum-reference-adapter")),
        "reference".parse().expect("prodotto sintetico"),
        "synthetic".parse().expect("superficie sintetica"),
    )
    .expect("configurazione dell'host");
    host.arguments
        .extend(arguments.iter().map(|argument| (*argument).into()));
    host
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

/// Supervisore con l'adapter di riferimento nella modalità indicata.
fn supervisor(journal: Journal, arguments: &[String], cell: &SummaryCell) -> Supervisor {
    let names: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let adapter = HubAdapter {
        name: ADAPTER.to_owned(),
        host: host_config(&names),
    };
    let hub = Hub::open(journal, vec![adapter], HubOptions::default()).expect("hub aperto");
    Supervisor::new(hub, cell.clone())
}

/// Supervisore con un adapter il cui programma manca: ogni tentativo fallisce
/// e l'host resta `Stopped`, con la generazione che avanza a ogni tentativo.
fn supervisor_without_program(journal: Journal, cell: &SummaryCell) -> Supervisor {
    let mut host = host_config(&[]);
    host.executable = std::env::temp_dir().join("totum-m2-3-supervisor/does-not-exist");
    host.quarantine = false;
    let adapter = HubAdapter {
        name: ADAPTER.to_owned(),
        host,
    };
    let hub = Hub::open(journal, vec![adapter], HubOptions::default()).expect("hub aperto");
    Supervisor::new(hub, cell.clone())
}

fn adapter(cell: &SummaryCell) -> (AdapterSummaryState, u64, u64) {
    let summary = cell.current().expect("riepilogo pubblicato");
    assert_eq!(summary.state, HubSummaryState::Running, "{summary:?}");
    assert_eq!(summary.adapters.len(), 1, "{summary:?}");
    let adapter = &summary.adapters[0];
    assert_eq!(adapter.name, ADAPTER);
    (
        adapter.state,
        adapter.generation,
        adapter.consecutive_failures,
    )
}

fn sessions(cell: &SummaryCell) -> (u64, u64, Vec<(&'static str, u64)>) {
    let summary = cell.current().expect("riepilogo pubblicato");
    (
        summary.sessions.total,
        summary.sessions.ended,
        summary
            .sessions
            .by_state
            .iter()
            .map(|entry| (entry.state.wire_name(), entry.count))
            .collect(),
    )
}

fn records(supervisor: &Supervisor) -> Vec<SessionRecord> {
    let mut records: Vec<SessionRecord> = supervisor
        .hub()
        .sessions()
        .filter(|record| record.adapter_instance_id == INSTANCE)
        .cloned()
        .collect();
    records.sort_by(|left, right| left.id.cmp(&right.id));
    records
}

// --- prove ------------------------------------------------------------------

#[test]
fn the_first_attempt_is_due_immediately_and_each_failure_doubles_the_wait() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let cell = SummaryCell::new();
    let mut supervisor = supervisor_without_program(open_journal(&scratch), &cell);
    let start = Instant::now();

    // Il primo tentativo è dovuto subito e fallisce: un fallimento, un secondo
    // di attesa.
    assert_eq!(supervisor.tick(start).expect("giro"), Round::Busy);
    assert_eq!(adapter(&cell), (AdapterSummaryState::Backoff, 1, 1));
    assert_eq!(sessions(&cell), (0, 0, Vec::new()));

    // Un millisecondo prima della scadenza nessun tentativo è dovuto.
    assert_eq!(
        supervisor
            .tick(start + Duration::from_millis(999))
            .expect("giro"),
        Round::Idle
    );
    assert_eq!(adapter(&cell), (AdapterSummaryState::Backoff, 1, 1));
    // Alla scadenza il tentativo parte: due fallimenti, due secondi di attesa.
    assert_eq!(
        supervisor
            .tick(start + Duration::from_secs(1))
            .expect("giro"),
        Round::Busy
    );
    assert_eq!(adapter(&cell), (AdapterSummaryState::Backoff, 2, 2));
    assert_eq!(
        supervisor
            .tick(start + Duration::from_millis(2999))
            .expect("giro"),
        Round::Idle
    );
    assert_eq!(
        supervisor
            .tick(start + Duration::from_secs(3))
            .expect("giro"),
        Round::Busy
    );
    assert_eq!(adapter(&cell), (AdapterSummaryState::Backoff, 3, 3));
    // Il terzo fallimento attende quattro secondi, poi otto.
    assert_eq!(
        supervisor
            .tick(start + Duration::from_millis(6999))
            .expect("giro"),
        Round::Idle
    );
    assert_eq!(
        supervisor
            .tick(start + Duration::from_secs(7))
            .expect("giro"),
        Round::Busy
    );
    assert_eq!(adapter(&cell), (AdapterSummaryState::Backoff, 4, 4));
    assert_eq!(
        supervisor
            .tick(start + Duration::from_millis(14999))
            .expect("giro"),
        Round::Idle
    );
    assert_eq!(
        supervisor
            .tick(start + Duration::from_secs(15))
            .expect("giro"),
        Round::Busy
    );
    assert_eq!(adapter(&cell), (AdapterSummaryState::Backoff, 5, 5));
}

#[test]
fn a_lost_adapter_is_restarted_after_the_backoff_and_its_revision_keeps_growing() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let cell = SummaryCell::new();
    let mut supervisor = supervisor(open_journal(&scratch), &exit_once(&scratch), &cell);

    // Prima generazione: avvio, discovery, collegamenti ed eventi.
    assert_eq!(supervisor.tick(Instant::now()).expect("giro"), Round::Busy);
    assert_eq!(adapter(&cell), (AdapterSummaryState::Ready, 1, 0));
    assert_eq!(sessions(&cell), (3, 0, vec![("input", 3)]));
    let first = records(&supervisor);
    assert!(
        first
            .iter()
            .all(|record| record.revision == 1 && record.source_revision == 1),
        "{first:?}"
    );

    // L'adapter esce da solo dopo il primo ping: il giro successivo osserva la
    // perdita, che vale come un fallimento, e le sessioni passano a `unknown`.
    let mut lost_at = None;
    let deadline = Instant::now() + PATIENCE;
    while lost_at.is_none() {
        assert!(Instant::now() < deadline, "l'adapter non è stato perso");
        let now = Instant::now();
        let _ = supervisor
            .tick(now)
            .expect("la perdita non è un errore dell'hub");
        if adapter(&cell).0 == AdapterSummaryState::Backoff {
            lost_at = Some(now);
        } else {
            assert!(
                scratch.marker().exists(),
                "la prima generazione ha creato il marcatore"
            );
            std::thread::sleep(POLL);
        }
    }
    assert_eq!(adapter(&cell), (AdapterSummaryState::Backoff, 1, 1));
    assert_eq!(sessions(&cell), (3, 0, vec![("unknown", 3)]));
    let lost = records(&supervisor);
    for (before, after) in first.iter().zip(&lost) {
        assert_eq!(before.id, after.id);
        assert_eq!(after.state, SessionState::Unknown);
        assert_eq!(after.revision, before.revision + 1, "{after:?}");
        assert_eq!(after.source_revision, 0);
    }

    // Prima della scadenza dell'attesa non riparte; alla scadenza la seconda
    // generazione, con lo stesso programma, si comporta come `normal`.
    let lost_at = lost_at.expect("istante della perdita");
    assert_eq!(
        supervisor
            .tick(lost_at + Duration::from_millis(999))
            .expect("giro"),
        Round::Idle
    );
    assert_eq!(adapter(&cell).0, AdapterSummaryState::Backoff);
    assert_eq!(
        supervisor
            .tick(lost_at + Duration::from_secs(1))
            .expect("giro"),
        Round::Busy
    );
    assert_eq!(adapter(&cell), (AdapterSummaryState::Ready, 2, 1));
    assert_eq!(sessions(&cell), (3, 0, vec![("input", 3)]));
    let back = records(&supervisor);
    assert_eq!(back.len(), 3, "nessuna sessione duplicata: {back:?}");
    for (old, new) in lost.iter().zip(&back) {
        assert_eq!(new.id, old.id);
        assert_eq!(new.state, SessionState::Input);
        assert!(
            new.revision > old.revision,
            "{} poi {}",
            old.revision,
            new.revision
        );
        assert_eq!(
            new.source_revision, 1,
            "la revisione della generazione nuova"
        );
    }

    // I fallimenti non si azzerano al riavvio: soltanto dopo che l'adapter è
    // rimasto pronto per la stabilità dichiarata. Nel frattempo la discovery
    // si ripete ogni trenta secondi.
    let ready_at = lost_at + Duration::from_secs(1);
    assert_eq!(
        supervisor
            .tick(ready_at + Duration::from_secs(29))
            .expect("giro"),
        Round::Idle
    );
    assert_eq!(
        supervisor
            .tick(ready_at + Duration::from_secs(30))
            .expect("giro"),
        Round::Busy,
        "la discovery si ripete ogni trenta secondi"
    );
    assert_eq!(adapter(&cell), (AdapterSummaryState::Ready, 2, 1));
    assert_eq!(sessions(&cell), (3, 0, vec![("input", 3)]));
    assert_eq!(
        supervisor
            .tick(ready_at + Duration::from_secs(59))
            .expect("giro"),
        Round::Idle
    );
    assert_eq!(adapter(&cell), (AdapterSummaryState::Ready, 2, 1));
    assert_eq!(
        supervisor
            .tick(ready_at + Duration::from_secs(60))
            .expect("giro"),
        Round::Busy,
        "alla scadenza della stabilità i fallimenti si azzerano"
    );
    assert_eq!(adapter(&cell), (AdapterSummaryState::Ready, 2, 0));
}

/// Riempie il journal con documenti estranei di `padding` byte finché una
/// scrittura non viene rifiutata perché estenderebbe il file.
fn fill_until_refused(journal: &mut Journal, padding: usize) {
    let document = format!(
        r#"{{"domain":"filler","schemaVersion":1,"padding":"{}"}}"#,
        "x".repeat(padding)
    );
    // Un documento di un dominio estraneo: i replay dei singoli domini lo
    // ignorano e l'hub si apre su un journal che lo contiene.
    loop {
        match journal.append(&[document.as_bytes()]) {
            Ok(_) => {}
            Err(JournalError::CapacityExhausted { .. }) => break,
            Err(error) => panic!("riempimento del journal non riuscito: {error}"),
        }
    }
}

#[test]
fn a_failed_write_halts_the_supervisor_stops_the_adapter_and_reports_faulted() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let cell = SummaryCell::new();
    // Un journal che non può crescere: la prima scrittura che estende il file
    // è rifiutata e annullata, senza pubblicare eventi (AD-025). Lo spazio
    // libero di un file appena creato viene esaurito con documenti estranei,
    // dal più grande al più piccolo, così anche il primo evento dell'hub — la
    // discovery, più grande dell'ultimo riempimento — non trova posto.
    let mut journal = open_journal(&scratch)
        .with_budget(JournalBudget {
            max_file_bytes: 2,
            maintenance_reserve: 1,
        })
        .expect("budget applicato");
    for padding in [60_000usize, 8_000, 2_000, 1_000, 300] {
        fill_until_refused(&mut journal, padding);
    }
    let mut supervisor = supervisor(journal, &[], &cell);

    // L'avvio journala la discovery: la scrittura è rifiutata e l'hub si blocca.
    let now = Instant::now();
    let error = supervisor
        .tick(now)
        .expect_err("il journal rifiuta di crescere");
    assert!(
        error.to_string().contains("journal"),
        "la causa è una scrittura rifiutata: {error}"
    );

    // Il supervisore ha pubblicato il riepilogo con stato `faulted`, ha fermato
    // l'adapter e non gira più: i giri successivi restituiscono lo stesso
    // blocco senza toccare nulla.
    assert_eq!(
        supervisor.hub().adapter_state(ADAPTER),
        Some(HostState::Stopped)
    );
    let summary = cell.current().expect("riepilogo pubblicato");
    assert_eq!(summary.state, HubSummaryState::Faulted, "{summary:?}");
    assert_eq!(summary.adapters.len(), 1);
    assert_eq!(summary.adapters[0].name, ADAPTER);
    assert_ne!(summary.adapters[0].state, AdapterSummaryState::Ready);
    let after = sessions(&cell);
    for _ in 0..3 {
        assert!(matches!(
            supervisor.tick(now),
            Err(HubError::Faulted { .. })
        ));
    }
    assert_eq!(
        sessions(&cell),
        after,
        "un supervisore bloccato non pubblica più"
    );
    assert_eq!(
        cell.current().map(|summary| summary.state),
        Some(HubSummaryState::Faulted)
    );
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

#[test]
fn a_loss_observed_by_the_supervisor_reaches_the_catalog_once() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let cell = SummaryCell::new();
    let mut supervisor = supervisor(open_journal(&scratch), &exit_once(&scratch), &cell);

    // Prima generazione: avvio, discovery, collegamenti ed eventi.
    assert_eq!(supervisor.tick(Instant::now()).expect("giro"), Round::Busy);
    assert_eq!(adapter(&cell), (AdapterSummaryState::Ready, 1, 0));
    assert_eq!(sessions(&cell), (3, 0, vec![("input", 3)]));
    let first = records(&supervisor);

    // L'adapter esce da solo. Il giro che trova il canale chiuso perde
    // l'adapter e, nello stesso giro, osservando che non è più pronto, chiede
    // all'hub la perdita: era già applicata e non si riscrive.
    let mut lost_at = None;
    let deadline = Instant::now() + PATIENCE;
    while lost_at.is_none() {
        assert!(Instant::now() < deadline, "l'adapter non è stato perso");
        let now = Instant::now();
        let _ = supervisor
            .tick(now)
            .expect("la perdita non è un errore dell'hub");
        if adapter(&cell).0 == AdapterSummaryState::Backoff {
            lost_at = Some(now);
        } else {
            std::thread::sleep(POLL);
        }
    }
    assert_eq!(adapter(&cell), (AdapterSummaryState::Backoff, 1, 1));
    assert_eq!(sessions(&cell), (3, 0, vec![("unknown", 3)]));
    let lost = records(&supervisor);
    for (before, after) in first.iter().zip(&lost) {
        assert_eq!(before.id, after.id);
        assert_eq!(after.state, SessionState::Unknown);
        assert_eq!(after.revision, before.revision + 1, "{after:?}");
        assert_eq!(after.source_revision, 0);
    }

    // Prima che l'adapter riparta i giri non hanno lavoro.
    let lost_at = lost_at.expect("istante della perdita");
    assert_eq!(
        supervisor
            .tick(lost_at + Duration::from_millis(999))
            .expect("giro"),
        Round::Idle
    );

    // Alla scadenza dell'attesa riparte: la seconda generazione ridichiara le
    // sessioni e la discovery, che cambia il catalogo, si journala.
    assert_eq!(
        supervisor
            .tick(lost_at + Duration::from_secs(1))
            .expect("giro"),
        Round::Busy
    );
    assert_eq!(adapter(&cell), (AdapterSummaryState::Ready, 2, 1));
    assert_eq!(sessions(&cell), (3, 0, vec![("input", 3)]));

    // La discovery periodica è identica alla precedente: il giro ha fatto
    // lavoro, ma il journal non cresce (AD-030).
    let ready_at = lost_at + Duration::from_secs(1);
    assert_eq!(
        supervisor
            .tick(ready_at + Duration::from_secs(30))
            .expect("giro"),
        Round::Busy
    );
    assert_eq!(adapter(&cell), (AdapterSummaryState::Ready, 2, 1));

    // Nel journal restano la perdita, una sola, e le due discovery che hanno
    // cambiato il catalogo.
    let journal = supervisor.close().expect("hub chiuso");
    let events = registry_events(&journal);
    assert_eq!(losses(&events), 1, "{events:?}");
    assert_eq!(discoveries(&events), 2, "{events:?}");
}
