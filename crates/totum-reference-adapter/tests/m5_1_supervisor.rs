//! Prove del supervisore dell'hub residente per M5.1
//! (`totum_daemon::resident`), aggiunte dall'implementatore a complemento
//! delle prove di accettazione di `m5_1_hint.rs`, che provano il binario reale:
//! l'avviso è servito dal giro che lo legge, al più una discovery per avviso
//! al secondo per adapter, gli avvisi ravvicinati si fondono in una sola
//! discovery e quella vale anche come periodica. I giri sono guidati con un
//! istante iniettato, così il limite e l'intervallo si provano senza attendere
//! davvero; l'adapter risponde in tempo reale, ma ogni discovery dell'hub si
//! chiude con un ping e gli avvisi delle modalità di prova sono scritti prima
//! del pong, quindi la lettura che segue li trova sempre.
//!
//! L'unica misura reale che entra nelle decisioni del supervisore è quanto una
//! discovery occupa il thread: dopo una discovery per avviso l'adapter attende
//! il maggiore fra un secondo e undici volte la sua durata. La prova legge
//! quella durata dal di fuori, dove è solo un tetto — quello del giro che l'ha
//! fatta —, e ne trae la scadenza che deve trovare la discovery successiva:
//! con l'adapter di riferimento resta il secondo della specifica, e lo
//! allunga soltanto una discovery più lenta di un undicesimo di secondo, che
//! su una macchina sotto carico può accadere.
//!
//! La radice di stato è una sottochiave che la piattaforma crea con 0700, così
//! la prova non dipende dall'umask del processo.
//! Specifica: `docs/m5-1-discovery-hint.md`.

#[path = "support/harness.rs"]
mod harness;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use totum_contract::ids::SessionId;
use totum_contract::surface_a::{AdapterSummaryState, HubSummaryState};
use totum_contract::surface_b::RequestState;
use totum_daemon::adapter_host::{HostConfig, HostState};
use totum_daemon::event_normalizer::{self, Decoded};
use totum_daemon::hub::{Hub, HubAdapter, HubOptions};
use totum_daemon::journal::{Journal, Position};
use totum_daemon::platform;
use totum_daemon::registry::RegistryEvent;
use totum_daemon::resident::{Round, SummaryCell, Supervisor};

const ADAPTER: &str = "reference";
const INSTANCE: &str = "ref.adapter";
const LATE: &str = "sess.late";
const LATE_REQUEST: &str = "req.late.one";
const SECOND: Duration = Duration::from_secs(1);
/// Un millisecondo meno del limite: il secondo non è ancora trascorso.
const ALMOST_A_SECOND: Duration = Duration::from_millis(999);
/// Quante volte la durata di una discovery per avviso sta, come minimo, fra
/// il giro in cui è fatta e la successiva: dieci volte dalla sua fine, undici
/// dall'inizio del giro.
const SPACING: u32 = 11;

// --- attrezzatura -----------------------------------------------------------

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/m5-1-supervisor-tests");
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

/// Supervisore con l'adapter di riferimento nella modalità indicata, come lo
/// configura il daemon residente: senza quarantena, perché la politica di
/// riavvio appartiene al supervisore.
fn supervisor(journal: Journal, mode: &str, cell: &SummaryCell) -> Supervisor {
    let mut host = HostConfig::new(
        PathBuf::from(env!("CARGO_BIN_EXE_totum-reference-adapter")),
        "reference".parse().expect("prodotto sintetico"),
        "synthetic".parse().expect("superficie sintetica"),
    )
    .expect("configurazione dell'host");
    host.arguments.push(mode.into());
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

/// Stato della richiesta di `sess.late`, se si è aperta.
fn late_request(supervisor: &Supervisor) -> Option<RequestState> {
    let hub = supervisor.hub();
    let record = hub.session_for_provider(INSTANCE, LATE)?;
    let session = SessionId::new(record.id.as_str()).ok()?;
    hub.request(&session, &LATE_REQUEST.parse().expect("richiesta"))
        .map(|record| record.state())
}

fn hinted(supervisor: &Supervisor) -> bool {
    supervisor.hub().is_hinted(ADAPTER)
}

/// Un giro di supervisione. Può avviare il processo dell'adapter — al primo
/// giro e a ogni riavvio — e la `spawn` sta dentro la libreria: come ogni
/// avvio di un figlio, la chiamata passa dalla guardia dell'harness.
fn tick(supervisor: &mut Supervisor, now: Instant) -> Round {
    tick_timed(supervisor, now).0
}

/// Come [`tick`], con quanto il giro ha occupato davvero il thread di prova,
/// misurato dentro la guardia: l'attesa del proprio turno non dice nulla di
/// quanto una discovery è durata per il supervisore, che la misura con il suo
/// orologio intorno a `rediscover` e non la espone. Dal di fuori la durata del
/// giro è l'unico tetto di quella della discovery: non può essere durata di
/// più.
fn tick_timed(supervisor: &mut Supervisor, now: Instant) -> (Round, Duration) {
    harness::spawning(|| {
        let began = Instant::now();
        let round = supervisor
            .tick(now)
            .unwrap_or_else(|error| panic!("giro fallito: {error:?}"));
        (round, began.elapsed())
    })
}

/// L'istante da cui la discovery per avviso successiva a quella fatta nel giro
/// `at` è certamente dovuta: il maggiore fra un secondo e undici volte la
/// durata della discovery. Quella vera la conosce soltanto il supervisore e
/// dal di fuori non supera `round`, la durata del giro che l'ha fatta. Con una
/// discovery rapida — com'è quella dell'adapter di riferimento, pochi
/// millisecondi — resta il secondo della specifica; soltanto una più lunga di
/// un undicesimo di secondo lo supera, e allora è la quota del thread
/// dell'hub a volere l'attesa più lunga.
fn due_by(at: Instant, round: Duration) -> Instant {
    at + SECOND.max(round.saturating_mul(SPACING))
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

// --- prove ------------------------------------------------------------------

#[test]
fn a_hint_is_served_by_the_next_round_and_its_discovery_resets_the_periodic_interval() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let cell = SummaryCell::new();
    let mut supervisor = supervisor(open_journal(&scratch), "late-prepared", &cell);
    let start = Instant::now();

    // L'avvio legge l'avviso scritto al collegamento: l'adapter è pronto e
    // segnato, ma la richiesta non è ancora arrivata, perché l'adapter la
    // scrive soltanto dopo la discovery che dichiara le capability.
    assert_eq!(tick(&mut supervisor, start), Round::Busy);
    assert_eq!(adapter(&cell), (AdapterSummaryState::Ready, 1, 0));
    assert_eq!(sessions(&cell), (1, 0, vec![("approval", 1)]));
    assert!(hinted(&supervisor));
    assert_eq!(late_request(&supervisor), None);

    // Il giro seguente rifà la discovery per l'avviso: la sessione diventa
    // pronta e la richiesta, scritta subito dopo il risultato, si apre con la
    // provenienza verificata. L'avviso non è una perdita né un fallimento.
    // Qui il giro arriva dopo 900 ms, entro il secondo della specifica.
    let served = start + Duration::from_millis(900);
    assert_eq!(tick(&mut supervisor, served), Round::Busy);
    assert!(!hinted(&supervisor));
    assert_eq!(late_request(&supervisor), Some(RequestState::Pending));
    assert_eq!(supervisor.hub().suspension(INSTANCE), None);
    assert_eq!(
        supervisor.hub().adapter_state(ADAPTER),
        Some(HostState::Ready)
    );
    assert_eq!(adapter(&cell), (AdapterSummaryState::Ready, 1, 0));

    // La discovery fatta per l'avviso vale anche come periodica: l'intervallo
    // riparte da quel giro, non dall'avvio — trenta secondi dopo l'avvio non
    // è ancora dovuta —, e scade trenta secondi dopo.
    assert_eq!(
        tick(&mut supervisor, start + Duration::from_secs(30)),
        Round::Idle
    );
    assert_eq!(
        tick(&mut supervisor, served + Duration::from_secs(29)),
        Round::Idle
    );
    assert_eq!(
        tick(&mut supervisor, served + Duration::from_secs(30)),
        Round::Busy
    );
    assert_eq!(
        tick(&mut supervisor, served + Duration::from_secs(59)),
        Round::Idle
    );
    assert_eq!(
        tick(&mut supervisor, served + Duration::from_secs(60)),
        Round::Busy
    );

    // Nel journal restano la discovery dell'avvio e quella per avviso, che ha
    // cambiato le capability: le periodiche sono identiche e non si journalano.
    let journal = supervisor.close().expect("hub chiuso");
    let events = registry_events(&journal);
    assert_eq!(discoveries(&events), 2, "{events:?}");
}

#[test]
fn hints_without_end_cause_at_most_one_discovery_per_second_and_merge() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let cell = SummaryCell::new();
    // `hint-before-pong`: tre avvisi prima di ogni pong e, dopo la prima, una
    // discovery che cambia il catalogo, così ogni discovery si conta nel
    // journal.
    let mut supervisor = supervisor(open_journal(&scratch), "hint-before-pong", &cell);
    let start = Instant::now();

    // L'avvio legge i tre avvisi scritti prima del pong della sua barriera.
    assert_eq!(tick(&mut supervisor, start), Round::Busy);
    assert_eq!(adapter(&cell), (AdapterSummaryState::Ready, 1, 0));
    assert!(hinted(&supervisor));

    // Il primo avviso è servito subito...
    let first = start + Duration::from_millis(10);
    let (round, took) = tick_timed(&mut supervisor, first);
    assert_eq!(round, Round::Busy);
    // ...e quella discovery legge tre avvisi nuovi, scritti prima del suo
    // pong: restano pendenti.
    assert!(hinted(&supervisor));

    // Nel secondo successivo nessuna seconda discovery, per quanti avvisi
    // siano arrivati: l'attesa dopo una discovery per avviso non scende mai
    // sotto un secondo, quale sia stata la sua durata.
    assert_eq!(tick(&mut supervisor, first), Round::Idle);
    assert_eq!(tick(&mut supervisor, first + ALMOST_A_SECOND), Round::Idle);

    // Trascorso il secondo — o undici volte la durata, se la discovery è stata
    // lenta —, una sola discovery serve i tre avvisi: un giro nello stesso
    // istante non ne fa un'altra, e nemmeno uno un secondo meno un millisecondo
    // dopo.
    let second = due_by(first, took);
    let (round, took) = tick_timed(&mut supervisor, second);
    assert_eq!(round, Round::Busy);
    assert_eq!(tick(&mut supervisor, second), Round::Idle);
    assert_eq!(tick(&mut supervisor, second + ALMOST_A_SECOND), Round::Idle);
    let third = due_by(second, took);
    assert_eq!(tick(&mut supervisor, third), Round::Busy);
    assert_eq!(tick(&mut supervisor, third), Round::Idle);

    // Un adapter che avvisa senza sosta non è mai una perdita né un errore.
    assert_eq!(adapter(&cell), (AdapterSummaryState::Ready, 1, 0));
    assert_eq!(supervisor.hub().suspension(INSTANCE), None);

    // Nel journal l'avvio e le tre discovery per avviso: una per ogni attesa
    // scaduta — il secondo, o la quota di una discovery lenta —, non una per
    // ciascuno dei nove avvisi.
    let journal = supervisor.close().expect("hub chiuso");
    let events = registry_events(&journal);
    assert_eq!(discoveries(&events), 4, "{events:?}");
}

#[test]
fn without_a_hint_the_request_waits_for_the_periodic_discovery() {
    if skip_if_elevated() {
        return;
    }
    let scratch = Scratch::new();
    let cell = SummaryCell::new();
    let mut supervisor = supervisor(open_journal(&scratch), "late-prepared-silent", &cell);
    let start = Instant::now();

    assert_eq!(tick(&mut supervisor, start), Round::Busy);
    assert_eq!(adapter(&cell), (AdapterSummaryState::Ready, 1, 0));
    assert!(!hinted(&supervisor));

    // Nessun avviso: per ventinove secondi nessuna discovery e nessuna
    // richiesta, poi la discovery periodica la apre.
    for elapsed in [Duration::ZERO, SECOND, Duration::from_secs(29)] {
        assert_eq!(
            tick(&mut supervisor, start + elapsed),
            Round::Idle,
            "{elapsed:?}"
        );
        assert!(!hinted(&supervisor));
        assert_eq!(late_request(&supervisor), None, "{elapsed:?}");
    }
    assert_eq!(
        tick(&mut supervisor, start + Duration::from_secs(30)),
        Round::Busy
    );
    assert_eq!(late_request(&supervisor), Some(RequestState::Pending));
    assert_eq!(supervisor.hub().suspension(INSTANCE), None);
}
