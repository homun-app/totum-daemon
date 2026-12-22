//! Daemon residente: supervisione dell'hub e riepilogo (M2.3, AD-030).
//!
//! L'hub ([`Hub`]) resta senza lock e senza thread. Questo modulo è il suo
//! unico proprietario nel processo residente: un [`Supervisor`] lo possiede in
//! modo esclusivo, un giro ([`Supervisor::tick`]) dopo l'altro sul thread
//! dell'hub, e ne pubblica il riepilogo in una [`SummaryCell`].
//!
//! Regole dell'incremento:
//!
//! - ogni giro legge gli adapter entro [`PUMP_BUDGET`], avvia gli adapter non
//!   pronti il cui tentativo è dovuto, azzera i fallimenti consecutivi di chi
//!   resta pronto da [`STABLE_AFTER`], rifà la discovery di chi è pronto ogni
//!   [`DISCOVERY_INTERVAL`] e pubblica il riepilogo se qualcosa è cambiato;
//! - un avviso di discovery dell'adapter (M5.1, AD-034) è servito dal giro
//!   che lo legge, o da quello subito dopo: l'adapter pronto e segnato rifà
//!   la discovery appena il limite per adapter lo consente, gli avvisi
//!   arrivati nel frattempo si fondono in quella sola discovery e la discovery
//!   fatta per un avviso vale anche come periodica. Dopo una discovery che ha
//!   servito un avviso l'adapter attende almeno [`HINT_DISCOVERY_INTERVAL`] o,
//!   se è di più, [`HINT_DISCOVERY_SPACING`] volte la durata della discovery
//!   dalla sua fine; e ogni giro serve al più una discovery per avviso fra
//!   tutti gli adapter. La discovery è sincrona sul thread dell'hub, e così un
//!   adapter lento che avvisa senza sosta non ne occupa che una piccola parte;
//! - il primo avvio di ogni adapter è dovuto subito; dopo un fallimento, o
//!   dopo una perdita osservata dal giro, il tentativo successivo è dovuto
//!   dopo [`backoff_delay`], che cresce fino a 60 secondi e non scende mai
//!   sotto il secondo; l'attesa è una durata misurata dall'ultimo fallimento,
//!   mai un istante calcolato in anticipo, così non esiste un trabocco che la
//!   renda immediata;
//! - ogni volta che il supervisore conclude che un adapter non è pronto — un
//!   tentativo fallito, una discovery che lo ha perso, una perdita osservata
//!   dal giro — chiede all'hub di applicare la perdita con [`Hub::mark_lost`],
//!   che è idempotente: nulla si journala se nessuna sessione cambia;
//! - se una chiamata all'hub fallisce, il supervisore pubblica il riepilogo
//!   con stato `faulted`, ferma gli adapter e il ciclo termina: il daemon resta
//!   in esecuzione e continua a rispondere a `getStatus`, che legge la cella.
//!   Lo stesso accade se il ciclo va in panico, così nessun adapter resta in
//!   esecuzione senza supervisione;
//! - un giro senza lavoro è seguito da un'attesa di al più [`IDLE_WAIT`]: il
//!   thread dell'hub non fa mai attesa attiva.
//!
//! Dal M3.2 (AD-032) il thread dell'hub serve anche l'endpoint del controller
//! di prova ([`crate::controller`]), che gli arriva soltanto per canale — su
//! socket di dominio Unix a macOS e Linux, su named pipe a Windows dal M3.3
//! (AD-033), con lo stesso giro:
//!
//! - l'attesa fra due giri senza lavoro è l'attesa delle richieste
//!   dell'endpoint, così una richiesta non aspetta mai la fine di un sonno;
//!   ogni giro serve al più [`controller::REQUEST_BATCH`] richieste prima di
//!   tornare agli adapter;
//! - chiusa l'apertura di una connessione, ogni giro consegna a ogni stream
//!   aperto ciò che `poll` produce a lotti di [`controller::POLL_LIMIT`] e
//!   manda un battito dopo [`controller::HEARTBEAT_INTERVAL`] senza consegne;
//! - l'hub resta del thread dell'hub: quando si blocca, il ciclo termina e
//!   con esso i canali verso le connessioni, che si chiudono.
//!
//! Le costanti sono pubbliche per le prove e non sono configurabili in questo
//! incremento. Il modulo non apre canali e non espone comandi.
//!
//! Dal D15 (AD-051) ogni thread del residente condivide la richiesta di
//! arresto ordinato ([`crate::shutdown::Shutdown`]): il ciclo di supervisione
//! esce prima di un nuovo giro — nessun adapter parte dopo la richiesta — e
//! chiude l'hub e il journal sul thread dell'hub, che ne resta il solo
//! proprietario; i cicli di accettazione dell'endpoint del controller e del
//! canale TLS escono senza più accettare; [`Resident::stop`] attende i loro
//! thread entro la scadenza complessiva. Le connessioni aperte si chiudono con
//! il rilascio dei canali in uscita, lo stesso percorso dell'hub che si blocca.
//!
/// Dal D16 (AD-058) il residente scrive i suoi eventi nel log del processo,
/// attraverso il canale che lo [`Startup`](crate::startup::Startup) apre dopo
/// il lock: gli eventi della supervisione degli adapter — affidati al log a
/// giro concluso, mai mentre l'hub è impegnato —, le scritture fallite del
/// journal, le revoche applicate dal thread dell'hub e i controller che si
/// collegano e si scollegano dal canale. Il thread dell'hub non produce un
/// evento finché il binario non ha scritto `daemon.started`
/// ([`Resident::started`]): ogni esecuzione comincia con quel record.
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::sync::{Arc, Barrier, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use std::sync::mpsc;

#[cfg(windows)]
use crate::admin::pipe::Wake;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use crate::channel;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use crate::channel::surface::{self, Sink};
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use crate::controller;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use crate::controller_registry::{self, ControllerGrants};
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use crate::pairing::endpoint;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use crate::platform::SharedRoot;
use crate::shutdown::Shutdown;

use totum_contract::ids::{ProductId, TechnicalSurfaceId};
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use totum_contract::surface_a::ChannelSummary;
use totum_contract::surface_a::{
    AdapterSummary, AdapterSummaryState, HubSummary, HubSummaryState, SessionCounts,
    SessionStateCount,
};
use totum_contract::surface_c::SessionState;

use crate::adapter_host::{HostConfig, HostState};
use crate::administration::{self, AdapterEntry};
use crate::diagnostics::events::{Event, EventLog};
use crate::hub::{Hub, HubAdapter, HubError, HubOptions, involves_a_write};
use crate::journal::Journal;
use crate::platform::VerifiedRoot;

/// Budget di lettura degli adapter in ogni giro.
pub const PUMP_BUDGET: Duration = Duration::from_millis(100);

/// Attesa massima del thread fra due giri senza lavoro.
pub const IDLE_WAIT: Duration = Duration::from_millis(50);

/// Tempo per cui un adapter deve restare pronto prima che i suoi fallimenti
/// consecutivi tornino a zero.
pub const STABLE_AFTER: Duration = Duration::from_secs(60);

/// Intervallo fra due discovery di un adapter pronto.
pub const DISCOVERY_INTERVAL: Duration = Duration::from_secs(30);

/// Intervallo minimo fra due discovery dovute agli avvisi di uno stesso
/// adapter (M5.1): al più una al secondo, quando la discovery è rapida. Gli
/// avvisi arrivati prima restano pendenti e si fondono in quella successiva.
pub const HINT_DISCOVERY_INTERVAL: Duration = Duration::from_secs(1);

/// Quante volte la durata di una discovery per avviso sta, come minimo, fra la
/// sua fine e la discovery per avviso successiva dello stesso adapter (M5.1),
/// quando questo tempo supera [`HINT_DISCOVERY_INTERVAL`]. La discovery è
/// sincrona sul thread dell'hub: così le discovery per avviso di un adapter
/// occupano al più circa un decimo del thread, qualunque sia la lentezza delle
/// sue risposte.
pub const HINT_DISCOVERY_SPACING: u32 = 10;

/// Attesa più lunga fra due tentativi.
const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// Richieste della superficie B che il canale verso il thread dell'hub tiene
/// in coda prima che un thread di connessione attenda (D13 P5). È la capacità
/// che P4 lasciava a chi costruisce il [`Sink`]: il processo residente la fissa
/// qui, allo stesso valore del lotto del thread dell'hub.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub const REQUEST_BATCH: usize = controller::REQUEST_BATCH;

/// Attesa dopo un errore di accettazione sul canale, così un errore
/// persistente non diventa un ciclo attivo.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
const ACCEPT_BACKOFF: Duration = Duration::from_secs(1);

/// Attesa del thread che accetta le connessioni del canale quando nessuna è in
/// arrivo (D15): la richiesta di arresto la interrompe subito.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
const ACCEPT_POLL: Duration = Duration::from_millis(50);

/// Attesa fra due controlli della fine di un thread nell'arresto ordinato.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
const RELEASE_POLL: Duration = Duration::from_millis(10);

/// Attesa prima del tentativo successivo, in base ai fallimenti consecutivi:
/// zero con nessun fallimento, poi 1, 2, 4, 8, 16, 32 secondi e 60 secondi da
/// sette fallimenti in poi. Non va mai in overflow.
pub fn backoff_delay(consecutive_failures: u32) -> Duration {
    match consecutive_failures {
        0 => Duration::ZERO,
        1..=6 => Duration::from_secs(1_u64 << (consecutive_failures - 1)),
        _ => MAX_BACKOFF,
    }
}

/// Adapter che l'hub residente deve avviare: le voci di `adapters.json`, lette
/// con il lettore di D10 dalla radice verificata. Un file assente non configura
/// nulla; un documento illeggibile, malformato o con un adapter non ammesso è
/// un errore che nomina il file.
///
/// I nomi ammessi sono quelli di [`administration::declared_identity`]:
/// `reference`, l'adapter sintetico di D6, `claude-code` e `zcode`, gli
/// adapter di prodotto privati (M7.1, AD-049), e `gemini-cli`, l'adapter ACP
/// di AD-056 che dal N4 (AD-059) avvia sessioni. Prodotto e superficie attesi
/// sono quelli dichiarati dalla tabella e quindi quelli che l'adapter deve
/// dichiarare nell'hello: una discrepanza ferma la generazione. Gli argomenti
/// della voce sono passati
/// verbatim. Il nome è verificato anche qui, voce per voce, e non soltanto dal
/// lettore di D10: se un incremento futuro ammettesse nel file altri adapter,
/// l'hub residente continuerebbe a rifiutarli finché non sarà collegato
/// esplicitamente. L'host non entra mai in quarantena, perché la politica di
/// riavvio appartiene al [`Supervisor`] e non all'host.
pub fn configured_adapters(root: &VerifiedRoot) -> Result<Vec<HubAdapter>, ResidentError> {
    let adapters = administration::load_adapters(root).map_err(ResidentError::Adapters)?;
    adapters.entries().iter().map(resident_adapter).collect()
}

/// Legge i progetti consentiti all'avvio (N2, AD-059), con la regola di
/// [`configured_adapters`]: un file assente è un elenco vuoto; un documento
/// presente ma inutilizzabile — malformato, incoerente, con protezioni
/// errate — o di schema futuro è un errore che nomina il file, e il file non
/// viene mai riparato né interpretato con valori predefiniti. Da N3 (AD-059)
/// l'elenco letto è quello che l'hub riceve all'apertura e di cui resta
/// l'unico proprietario: lo risolve nel `cwd` di un `sessionStart`.
pub fn check_projects(root: &VerifiedRoot) -> Result<administration::Projects, ResidentError> {
    administration::load_projects(root).map_err(ResidentError::Projects)
}

fn resident_adapter(entry: &AdapterEntry) -> Result<HubAdapter, ResidentError> {
    let Some((product, surface)) = administration::declared_identity(&entry.name) else {
        return Err(ResidentError::UnsupportedAdapter {
            name: entry.name.clone(),
        });
    };
    let mut host = HostConfig::new(
        entry.program.clone(),
        ProductId::new(product).map_err(ResidentError::InvalidIdentifier)?,
        TechnicalSurfaceId::new(surface).map_err(ResidentError::InvalidIdentifier)?,
    )
    .map_err(ResidentError::Host)?;
    host.arguments = entry.arguments.iter().map(OsString::from).collect();
    host.quarantine = false;
    Ok(HubAdapter {
        name: entry.name.clone(),
        host,
    })
}

/// Guasto dell'avvio dell'hub residente, prima della prontezza.
#[derive(Debug)]
pub enum ResidentError {
    /// `adapters.json` non è leggibile o non è valido.
    Adapters(administration::AdminError),
    /// `projects.json` non è leggibile o non è valido (N2).
    Projects(administration::AdminError),
    /// L'hub non si è aperto, oppure lo scollegamento delle sessioni di una
    /// vita precedente non è stato journalato.
    Hub(HubError),
    /// Configurazione dell'host non ammessa: percorso non assoluto, che il
    /// lettore di D10 già rifiuta.
    Host(crate::adapter_host::HostError),
    /// Un identificatore della configurazione non ha il formato del contratto.
    InvalidIdentifier(totum_contract::ids::InvalidValue),
    /// Una voce di `adapters.json` nomina un adapter che l'hub residente non
    /// avvia: oggi sono ammessi soltanto quelli di
    /// [`administration::declared_identity`].
    UnsupportedAdapter {
        /// Nome dell'adapter non ammesso.
        name: String,
    },
    /// Il journal è già stato ceduto a un hub residente.
    AlreadyStarted,
    /// Il thread dell'hub non è stato creato.
    Thread {
        /// Errore di sistema.
        detail: String,
    },
    /// Il thread che serve l'endpoint del controller non è stato creato
    /// (M3.2, M3.3).
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    ControllerThread {
        /// Errore di sistema.
        detail: String,
    },
    /// L'endpoint del controller non è stato avviato: un'istanza della pipe
    /// non è stata creata oppure il thread che la serve non è partito (M3.3,
    /// Windows).
    #[cfg(target_os = "windows")]
    Controller(crate::admin::AdminError),
    /// Il canale del controller non si è aperto: configurazione assente o non
    /// valida, certificato non costruibile, trasporto TLS non costruibile o
    /// porta non apribile (D13 P5).
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    Channel(crate::channel::ChannelError),
    /// Il thread che accetta le connessioni del canale non è stato creato
    /// (D13 P5).
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    ChannelThread {
        /// Errore di sistema.
        detail: String,
    },
}

impl fmt::Display for ResidentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Adapters(error) => write!(
                formatter,
                "lettura di {} fallita: {error}",
                administration::ADAPTERS_FILE
            ),
            Self::Projects(error) => write!(
                formatter,
                "lettura di {} fallita: {error}",
                administration::PROJECTS_FILE
            ),
            Self::Hub(error) => write!(formatter, "apertura dell'hub fallita: {error}"),
            Self::Host(error) => write!(formatter, "configurazione dell'adapter: {error}"),
            Self::InvalidIdentifier(error) => {
                write!(formatter, "identificatore non valido: {error}")
            }
            Self::UnsupportedAdapter { name } => write!(
                formatter,
                "{}: adapter {name:?} non ammesso, l'hub residente avvia soltanto {}",
                administration::ADAPTERS_FILE,
                administration::admitted_names()
            ),
            Self::AlreadyStarted => {
                formatter.write_str("l'hub residente è già stato avviato su questo stato")
            }
            Self::Thread { detail } => {
                write!(formatter, "thread dell'hub non creato: {detail}")
            }
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            Self::ControllerThread { detail } => {
                write!(
                    formatter,
                    "thread dell'endpoint del controller non creato: {detail}"
                )
            }
            #[cfg(target_os = "windows")]
            Self::Controller(error) => {
                write!(
                    formatter,
                    "avvio dell'endpoint del controller fallito: {error}"
                )
            }
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            Self::Channel(error) => write!(formatter, "apertura del canale fallita: {error}"),
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            Self::ChannelThread { detail } => {
                write!(formatter, "thread del canale non creato: {detail}")
            }
        }
    }
}

impl std::error::Error for ResidentError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Adapters(error) => Some(error),
            Self::Projects(error) => Some(error),
            Self::Hub(error) => Some(error),
            Self::Host(error) => Some(error),
            Self::InvalidIdentifier(error) => Some(error),
            Self::AlreadyStarted | Self::Thread { .. } | Self::UnsupportedAdapter { .. } => None,
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            Self::ControllerThread { .. } => None,
            #[cfg(target_os = "windows")]
            Self::Controller(error) => Some(error),
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            Self::Channel(error) => Some(error),
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            Self::ChannelThread { .. } => None,
        }
    }
}

/// Cella del riepilogo dell'hub: l'unica memoria condivisa fra il thread
/// dell'hub e il canale amministrativo (AD-029).
///
/// Lo scrittore è uno solo, il thread dell'hub, che vi sostituisce il valore
/// alla fine di un giro in cui qualcosa è cambiato. Il canale amministrativo
/// la legge per rispondere a `getStatus` e non attende mai l'hub: sotto il
/// lock si copia soltanto un [`Arc`] — il riepilogo è immutabile e chi ne
/// tiene una copia vede il valore di quando lo ha letto — e il valore, se
/// serve possederlo, è clonato fuori dal lock. Il lock non è mai tenuto
/// durante un'operazione di I/O. Non contiene stato di dominio: soltanto nomi,
/// stati e conteggi.
#[derive(Clone, Debug, Default)]
pub struct SummaryCell(Arc<Mutex<Option<Arc<HubSummary>>>>);

impl SummaryCell {
    /// Cella vuota: il rapporto che la legge non porta il riepilogo.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sostituisce il riepilogo corrente.
    pub fn publish(&self, summary: HubSummary) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(summary));
    }

    /// Riepilogo corrente condiviso, `None` finché non è stato pubblicato.
    /// Sotto il lock si copia soltanto l'`Arc`: due letture senza una
    /// pubblicazione in mezzo condividono lo stesso valore.
    fn shared(&self) -> Option<Arc<HubSummary>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Copia del riepilogo corrente, `None` finché non è stato pubblicato.
    /// L'`Arc` è copiato sotto il lock e il valore è clonato fuori, così chi
    /// attende il lock non aspetta mai una copia del riepilogo.
    pub fn current(&self) -> Option<HubSummary> {
        self.shared().map(|summary| (*summary).clone())
    }
}

/// Esito di un giro di supervisione.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Round {
    /// Il giro ha letto messaggi, avviato o perso un adapter o rifatto una
    /// discovery: il giro seguente parte subito.
    Busy,
    /// Nulla da fare: il thread può attendere prima del giro seguente.
    Idle,
}

/// Supervisione di un adapter.
#[derive(Debug, Default)]
struct Supervision {
    /// Fallimenti consecutivi: crescono a ogni tentativo fallito o perdita e
    /// tornano a zero dopo [`STABLE_AFTER`] di adapter pronto.
    consecutive_failures: u32,
    /// Istante dell'ultimo fallimento, da cui si misura l'attesa del tentativo
    /// successivo. `None` quando nessun fallimento è pendente: prima del primo
    /// tentativo, che è dovuto subito, e dopo un avvio riuscito.
    failed_at: Option<Instant>,
    /// Da quando l'adapter è pronto; `None` quando non lo è.
    ready_since: Option<Instant>,
    /// Istante dell'ultima discovery, all'avvio o a intervallo di discovery.
    last_discovery: Option<Instant>,
    /// Ultima discovery che ha servito un avviso di discovery (M5.1): in quale
    /// giro è stata fatta e quanto è durata, da cui si misura il limite per
    /// adapter. `None` quando nessuna è stata fatta in questa generazione: la
    /// prima è dovuta subito.
    last_hint_discovery: Option<HintDiscovery>,
}

/// Ultima discovery di un adapter che ha servito un avviso di discovery
/// (M5.1).
#[derive(Debug)]
struct HintDiscovery {
    /// Istante del giro in cui è stata fatta.
    at: Instant,
    /// Quanto ha occupato il thread dell'hub, dalla richiesta dello snapshot
    /// al pong che chiude la barriera.
    lasted: Duration,
}

impl HintDiscovery {
    /// Attesa minima prima della discovery per avviso successiva: il maggiore
    /// fra un secondo dal giro in cui è stata fatta e dieci volte la sua
    /// durata dalla sua fine, che sono undici dall'inizio. Non va mai in
    /// overflow: una durata enorme attende per sempre, finché un fallimento
    /// non riparte il limite con la generazione nuova.
    fn interval(&self) -> Duration {
        HINT_DISCOVERY_INTERVAL.max(self.lasted.saturating_mul(HINT_DISCOVERY_SPACING + 1))
    }
}

impl Supervision {
    /// Un fallimento o una perdita: conta e riparte l'attesa da qui. Il
    /// limite delle discovery per avviso riparte con la generazione nuova,
    /// il cui avvio rifà comunque la discovery.
    fn failed(&mut self, now: Instant) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        self.failed_at = Some(now);
        self.ready_since = None;
        self.last_hint_discovery = None;
    }

    /// Un avvio riuscito: azzera l'attesa e riparte da qui sia la stabilità
    /// sia l'intervallo di discovery.
    fn became_ready(&mut self, now: Instant) {
        self.ready_since = Some(now);
        self.failed_at = None;
        self.last_discovery = Some(now);
    }

    /// Vero se il tentativo successivo è dovuto all'istante dato: subito
    /// quando nessun fallimento è pendente, altrimenti quando dall'ultimo
    /// fallimento è trascorsa l'attesa crescente.
    ///
    /// L'attesa è una durata, misurata con una sottrazione satura, e non un
    /// istante calcolato in anticipo: non esiste un trabocco che possa rendere
    /// il tentativo immediato, qualunque sia il numero di fallimenti.
    fn attempt_due(&self, now: Instant) -> bool {
        self.failed_at.is_none_or(|failed_at| {
            now.saturating_duration_since(failed_at) >= backoff_delay(self.consecutive_failures)
        })
    }

    /// Vero se una discovery per un avviso di discovery (M5.1) è dovuta
    /// all'istante dato: subito quando l'adapter non ne ha avuta una in questa
    /// generazione, altrimenti quando dall'ultima è trascorso il suo intervallo
    /// ([`HintDiscovery::interval`]). Anche la durata è satura: un istante
    /// precedente all'ultima discovery non la rende mai dovuta.
    fn hint_discovery_due(&self, now: Instant) -> bool {
        self.last_hint_discovery
            .as_ref()
            .is_none_or(|last| now.saturating_duration_since(last.at) >= last.interval())
    }

    /// Da quando l'adapter attende una discovery per avviso (M5.1): dal giro
    /// dell'ultima, o da quando è pronto se in questa generazione non ne ha
    /// avute. È ciò che decide, fra più adapter dovuti nello stesso giro,
    /// quale è servito per primo.
    fn hint_waiting_since(&self, now: Instant) -> Instant {
        self.last_hint_discovery
            .as_ref()
            .map(|last| last.at)
            .or(self.ready_since)
            .unwrap_or(now)
    }

    /// Una discovery che ha trovato l'adapter segnato da un avviso (M5.1):
    /// consuma il limite, qualunque sia stata la scadenza che l'ha fatta
    /// partire. `now` è l'istante del giro: da qui l'adapter attende almeno un
    /// secondo, o di più se la durata — che si dichiara subito dopo con
    /// [`Self::hint_discovery_lasted`] — lo impone.
    fn hint_discovery_done(&mut self, now: Instant) {
        self.last_hint_discovery = Some(HintDiscovery {
            at: now,
            lasted: Duration::ZERO,
        });
    }

    /// Quanto è durata la discovery per avviso appena registrata con
    /// [`Self::hint_discovery_done`], da chiamare subito dopo: la successiva
    /// attende fino a dieci volte la durata dopo la fine di questa, quando
    /// questo va oltre il secondo già dovuto dal giro. Senza una discovery
    /// appena registrata non fa nulla.
    fn hint_discovery_lasted(&mut self, lasted: Duration) {
        if let Some(last) = self.last_hint_discovery.as_mut() {
            last.lasted = lasted;
        }
    }
}

/// Orologio delle durate del supervisore: l'istante reale, in produzione
/// [`Instant::now`]. Le discovery sono sincrone sul thread dell'hub e durano
/// un tempo che l'istante iniettato in [`Supervisor::tick`] non dice: le prove
/// del crate lo fissano da sé, così la quota delle discovery per avviso (M5.1)
/// si prova senza attendere davvero.
type Clock = Box<dyn FnMut() -> Instant + Send>;

/// Supervisore dell'hub residente: ne è l'unico proprietario e tiene, per
/// ogni adapter configurato, fallimenti consecutivi, istante del prossimo
/// tentativo e istante dell'ultima volta in cui è diventato pronto.
pub struct Supervisor {
    hub: Hub,
    supervision: BTreeMap<String, Supervision>,
    /// Prima chiamata fallita, finché il supervisore vive.
    fault: Option<String>,
    summary: SummaryCell,
    /// Orologio con cui si misura quanto una discovery occupa il thread
    /// dell'hub (M5.1).
    clock: Clock,
    /// Se la riconciliazione delle richieste all'avvio (C4, AD-037) è già
    /// avvenuta: si fa una sola volta, al primo giro completato.
    requests_reconciled: bool,
    /// Canale verso il log del processo (D16): gli eventi di un giro gli sono
    /// affidati a giro concluso, fuori da ogni percorso che può bloccare
    /// l'hub. `None` senza log, per le prove e quando l'apertura è fallita.
    log: Option<EventLog>,
}

impl fmt::Debug for Supervisor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Supervisor")
            .field("supervision", &self.supervision)
            .field("fault", &self.fault)
            .finish_non_exhaustive()
    }
}

impl Supervisor {
    /// Supervisore di un hub aperto. Ogni adapter configurato parte con il
    /// primo tentativo dovuto subito; nessun adapter viene avviato qui.
    pub fn new(hub: Hub, summary: SummaryCell) -> Self {
        Self::with_clock(hub, summary, Box::new(Instant::now))
    }

    /// Come [`Self::new`], con l'orologio delle durate al posto di
    /// [`Instant::now`].
    fn with_clock(hub: Hub, summary: SummaryCell, clock: Clock) -> Self {
        let supervision = hub
            .adapter_names()
            .map(|name| (name.to_owned(), Supervision::default()))
            .collect();
        Self {
            hub,
            supervision,
            fault: None,
            summary,
            clock,
            requests_reconciled: false,
            log: None,
        }
    }

    /// Lo stesso supervisore con il log del processo (D16): da qui gli
    /// avvii, le perdite e le attese degli adapter vi sono scritti.
    pub(crate) fn with_log(mut self, log: EventLog) -> Self {
        self.log = Some(log);
        self
    }

    /// Hub supervisionato, in sola lettura.
    pub fn hub(&self) -> &Hub {
        &self.hub
    }

    /// Hub supervisionato, esclusivo: è l'accesso del giro sul thread
    /// dell'hub, che resta il solo proprietario (M3.2, AD-029).
    pub(crate) fn hub_mut(&mut self) -> &mut Hub {
        &mut self.hub
    }

    /// Ferma gli adapter e restituisce il journal, come [`Hub::close`]: chi
    /// ha finito di supervisionare chiude l'hub e può rileggere ciò che ha
    /// scritto. Il supervisore non esiste più, quindi nessun altro giro segue.
    pub fn close(self) -> Result<Journal, HubError> {
        self.hub.close()
    }

    /// Riepilogo corrente dell'hub, nello stato in cui si trova: è ciò che
    /// viene pubblicato nella cella.
    pub fn summary(&self) -> HubSummary {
        build_summary(&self.hub, &self.supervision, self.fault.is_some())
    }

    /// Pubblica il riepilogo corrente nella cella.
    pub fn publish(&self) {
        self.summary.publish(self.summary());
    }

    /// Un giro di supervisione, all'istante dato:
    ///
    /// 1. `pump` con budget [`PUMP_BUDGET`];
    /// 2. per ogni adapter non pronto il cui tentativo è dovuto, `start_adapter`;
    ///    una perdita osservata dal giro conta come un fallimento;
    /// 3. i fallimenti consecutivi tornano a zero quando l'adapter è pronto da
    ///    [`STABLE_AFTER`];
    /// 4. `rediscover` per ogni adapter pronto ogni [`DISCOVERY_INTERVAL`] e,
    ///    per un adapter pronto che ha mandato un avviso di discovery (M5.1),
    ///    appena il limite per adapter lo consente — e al più una discovery per
    ///    avviso per giro, fra tutti gli adapter;
    /// 5. al primo giro completato, la riconciliazione delle richieste rimaste
    ///    senza ammissione (C4, AD-037): ogni adapter configurato ha ormai
    ///    tentato l'avvio e quelli pronti hanno rimesso le proprie, quindi le
    ///    altre sono di una vita precedente e nessuno le potrà più decidere;
    /// 6. se qualcosa è cambiato, pubblicazione del riepilogo.
    ///
    /// Ogni volta che il giro conclude che un adapter non è pronto, la perdita
    /// passa dall'hub al catalogo con [`Hub::mark_lost`], in modo idempotente,
    /// prima di contare il fallimento.
    ///
    /// L'istante dato è quello della supervisione: scadenze, intervalli e
    /// stabilità si misurano da lì. Quanto una discovery occupa davvero il
    /// thread lo dice invece l'orologio del supervisore: è la sua durata che,
    /// quando è il caso, allunga l'attesa della discovery per avviso
    /// successiva.
    ///
    /// Un errore di qualunque chiamata all'hub — lo stato `faulted` o una
    /// scrittura rifiutata — blocca il supervisore: pubblica il riepilogo con
    /// stato `faulted`, ferma gli adapter e restituisce l'errore. I giri
    /// successivi restituiscono lo stesso `faulted` e non toccano più nulla.
    ///
    /// Gli eventi del log (D16) — avvio, prontezza, uscita e attesa di un
    /// adapter — sono raccolti durante il giro e affidati al log a giro
    /// concluso, anche quando il giro fallisce: nessuna scrittura avviene
    /// mentre l'hub è impegnato, e con un hub bloccato gli adapter fermati
    /// dall'arresto non lasciano un evento di uscita, perché non sono usciti
    /// da sé.
    pub fn tick(&mut self, now: Instant) -> Result<Round, HubError> {
        let Self {
            hub,
            supervision,
            fault,
            summary,
            clock,
            requests_reconciled,
            log,
        } = self;
        if let Some(detail) = fault {
            return Err(HubError::Faulted {
                detail: detail.clone(),
            });
        }
        let mut busy = false;
        let mut events = Vec::new();
        let round = hub.pump(PUMP_BUDGET).and_then(|applied| {
            busy |= applied > 0;
            // La discovery per avviso di questo giro, se c'è: una sola, per
            // tutti gli adapter.
            let served = hinted_to_serve(hub, supervision, now);
            for (name, supervision) in supervision.iter_mut() {
                busy |= settle(
                    hub,
                    name,
                    supervision,
                    now,
                    &mut **clock,
                    served.as_deref() == Some(name.as_str()),
                    &mut events,
                )?;
            }
            if !*requests_reconciled {
                // Primo giro completato: ogni adapter configurato ha tentato
                // l'avvio e quelli pronti hanno rimesso le proprie richieste,
                // che restano decidibili. Le altre non hanno più una strada.
                busy |= hub.reconcile_requests()? > 0;
                *requests_reconciled = true;
            }
            Ok(())
        });
        // N3: gli esiti degli avvii letti dal giro — o dalla perdita che il
        // giro ha applicato — arrivano al log con gli altri eventi, a giro
        // concluso e anche quando il giro fallisce.
        events.extend(hub.take_log_events());
        if let Some(log) = log {
            for event in events {
                log.record(event);
            }
        }
        match round {
            Ok(()) => {
                if busy {
                    summary.publish(build_summary(hub, supervision, false));
                }
                Ok(if busy { Round::Busy } else { Round::Idle })
            }
            Err(error) => Err(halt(hub, supervision, fault, summary, error)),
        }
    }

    /// Blocca la supervisione come dopo una scrittura fallita: ferma gli
    /// adapter, conserva la causa se è la prima e pubblica il riepilogo con
    /// stato `faulted`. È ciò che il thread fa quando il ciclo è terminato per
    /// un panico; dopo, [`Supervisor::tick`] non fa più nulla.
    fn halt(&mut self, detail: &str) {
        let Self {
            hub,
            supervision,
            fault,
            summary,
            ..
        } = self;
        halt(
            hub,
            supervision,
            fault,
            summary,
            HubError::Faulted {
                detail: detail.to_owned(),
            },
        );
    }
}

/// Un giro di supervisione di un adapter. Restituisce `true` se ha fatto
/// qualcosa che può cambiare il riepilogo. `hint_of_the_round` dice se la
/// discovery per avviso di questo giro (M5.1) spetta a questo adapter. Gli
/// eventi del log (D16) sono accodati in `events` con l'istante del giro.
fn settle(
    hub: &mut Hub,
    name: &str,
    supervision: &mut Supervision,
    now: Instant,
    clock: &mut (dyn FnMut() -> Instant + Send),
    hint_of_the_round: bool,
    events: &mut Vec<Event>,
) -> Result<bool, HubError> {
    let ready = hub.adapter_state(name) == Some(HostState::Ready);

    // Perdita osservata dal giro: era pronto e non lo è più. La perdita arriva
    // al catalogo qui, in modo idempotente, e conta come un fallimento, così
    // il riavvio segue la stessa attesa crescente.
    if !ready && supervision.ready_since.take().is_some() {
        return departed(hub, name, supervision, now, events);
    }
    if ready {
        return settle_ready(
            hub,
            name,
            supervision,
            now,
            clock,
            hint_of_the_round,
            events,
        );
    }
    if supervision.attempt_due(now) {
        hub.start_adapter(name)?;
        // `adapter.started` dice che il processo è partito: un avvio fallito
        // prima di crearlo — un programma assente — lascia soltanto la
        // perdita e l'attesa del tentativo successivo.
        if hub.adapter_spawned(name) == Some(true) {
            events.push(Event::AdapterStarted(name.to_owned()));
        }
        if hub.adapter_state(name) == Some(HostState::Ready) {
            supervision.became_ready(now);
            events.push(Event::AdapterReady(name.to_owned()));
        } else {
            return departed(hub, name, supervision, now, events);
        }
        return Ok(true);
    }
    Ok(false)
}

/// Conclude che l'adapter non è pronto — un tentativo fallito, una discovery
/// che lo ha perso oppure una perdita osservata dal giro — e fa arrivare la
/// perdita al catalogo prima di contare il fallimento.
///
/// [`Hub::mark_lost`] journala `AdapterLost` soltanto se qualche sessione
/// cambia: l'hub applica già la perdita dove vede l'host cambiare stato, e
/// ripeterla qui non scrive nulla; un percorso che la lasciasse indietro la
/// troverebbe comunque applicata da questo giro. Restituisce `true`, perché un
/// fallimento cambia il riepilogo. Nel log (D16) l'uscita dell'adapter è
/// scritta prima della perdita al catalogo — l'adapter è uscito anche se il
/// catalogo non può registrarla — e soltanto se il suo processo era partito;
/// l'attesa del tentativo successivo segue il fallimento contato.
fn departed(
    hub: &mut Hub,
    name: &str,
    supervision: &mut Supervision,
    now: Instant,
    events: &mut Vec<Event>,
) -> Result<bool, HubError> {
    if hub.adapter_spawned(name) == Some(true) {
        events.push(Event::AdapterExited(name.to_owned()));
    }
    hub.mark_lost(name)?;
    supervision.failed(now);
    events.push(Event::AdapterBackoff(name.to_owned()));
    Ok(true)
}

/// L'adapter a cui il giro serve la discovery per avviso (M5.1): fra quelli
/// pronti, segnati e il cui limite è scaduto, quello che aspetta da più
/// tempo — da quando, lo dice [`Supervision::hint_waiting_since`] — e, a
/// parità di attesa, il primo per nome. `None` quando nessuno è dovuto.
///
/// È la quota del thread dell'hub: la discovery è sincrona, e senza questa
/// regola tanti adapter che avvisano insieme occuperebbero il thread per
/// altrettante discovery di seguito, ritardando gli altri adapter e i
/// controller. Chi resta segnato trova il giro subito dopo, che parte senza
/// attesa. La discovery periodica non è toccata: resta una per adapter.
fn hinted_to_serve(
    hub: &Hub,
    supervision: &BTreeMap<String, Supervision>,
    now: Instant,
) -> Option<String> {
    supervision
        .iter()
        .filter(|(name, _)| {
            hub.is_hinted(name) && hub.adapter_state(name) == Some(HostState::Ready)
        })
        .filter(|(_, state)| state.hint_discovery_due(now))
        .min_by_key(|(name, state)| (state.hint_waiting_since(now), *name))
        .map(|(name, _)| name.clone())
}

/// Il giro di un adapter pronto: la discovery per un avviso (M5.1), quella a
/// intervalli e l'azzeramento dei fallimenti dopo [`STABLE_AFTER`].
///
/// `hint_of_the_round` dice se la discovery per avviso di questo giro — al più
/// una per tutti gli adapter, scelta da [`hinted_to_serve`] — spetta a questo
/// adapter. Un avviso pendente è servito appena il limite per adapter lo
/// consente, e la discovery che lo serve vale anche come periodica, perché
/// l'intervallo riparte da lì. Se è la scadenza periodica a far rifare la
/// discovery e l'adapter è comunque segnato, la stessa discovery serve
/// entrambe e consuma il limite.
///
/// La discovery è sincrona e dura quanto `rediscover` impiega, dalla richiesta
/// dello snapshot al pong che chiude la barriera: lo dice l'orologio del
/// supervisore, e un adapter che risponde lentamente, ma entro i limiti
/// dell'host, prima della discovery per avviso successiva attende dalla fine
/// di questa [`HINT_DISCOVERY_SPACING`] volte il tempo che ha occupato. Gli
/// avvisi arrivati mentre la discovery era in corso restano nell'hub e trovano
/// il limite già ripartito: si fondono nella successiva, per quanti siano.
fn settle_ready(
    hub: &mut Hub,
    name: &str,
    supervision: &mut Supervision,
    now: Instant,
    clock: &mut (dyn FnMut() -> Instant + Send),
    hint_of_the_round: bool,
    events: &mut Vec<Event>,
) -> Result<bool, HubError> {
    // L'adapter è pronto da questo giro soltanto se la supervisione non lo
    // aveva ancora visto pronto: un avvio riuscito, oppure un adapter già
    // pronto quando la supervisione lo incontra per la prima volta.
    let first_sight = supervision.ready_since.is_none();
    let since = *supervision.ready_since.get_or_insert(now);
    if first_sight {
        events.push(Event::AdapterReady(name.to_owned()));
    }
    let stable = now.saturating_duration_since(since) >= STABLE_AFTER;
    let hinted = hub.is_hinted(name);
    let for_a_hint = hint_of_the_round && hinted && supervision.hint_discovery_due(now);
    let periodic = supervision
        .last_discovery
        .is_none_or(|last| now.saturating_duration_since(last) >= DISCOVERY_INTERVAL);
    if !for_a_hint && !periodic {
        return Ok(settle_stable(supervision, stable));
    }
    // Di un adapter segnato si misura quanto la discovery occupa il thread.
    let began = if hinted { Some(clock()) } else { None };
    hub.rediscover(name)?;
    supervision.last_discovery = Some(now);
    if let Some(began) = began {
        supervision.hint_discovery_done(now);
        supervision.hint_discovery_lasted(clock().saturating_duration_since(began));
    }
    if hub.adapter_state(name) != Some(HostState::Ready) {
        // La discovery ha perso l'adapter: è un fallimento di questo giro.
        return departed(hub, name, supervision, now, events);
    }
    settle_stable(supervision, stable);
    Ok(true)
}

/// Azzera i fallimenti di un adapter pronto da abbastanza; `true` se li ha
/// azzerati.
fn settle_stable(supervision: &mut Supervision, stable: bool) -> bool {
    if stable && supervision.consecutive_failures != 0 {
        supervision.consecutive_failures = 0;
        return true;
    }
    false
}

/// Blocca il supervisore: ferma gli adapter, conserva la prima causa e
/// pubblica il riepilogo con stato `faulted`.
fn halt(
    hub: &mut Hub,
    supervision: &BTreeMap<String, Supervision>,
    fault: &mut Option<String>,
    summary: &SummaryCell,
    error: HubError,
) -> HubError {
    hub.stop_adapters();
    if fault.is_none() {
        *fault = Some(error.to_string());
    }
    summary.publish(build_summary(hub, supervision, true));
    error
}

/// Stato di sessione che nel riepilogo si ordina per nome wire e non per
/// dichiarazione.
#[derive(Clone, Copy, Debug)]
struct ByWireName(SessionState);

impl PartialEq for ByWireName {
    fn eq(&self, other: &Self) -> bool {
        self.0.wire_name() == other.0.wire_name()
    }
}

impl Eq for ByWireName {}

impl PartialOrd for ByWireName {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ByWireName {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.wire_name().cmp(other.0.wire_name())
    }
}

/// Riepilogo dell'hub: adapter in ordine di nome con lo stato che la
/// supervisione attribuisce loro, e sessioni del catalogo divise fra concluse
/// e in corso per stato, in ordine di nome dello stato.
fn build_summary(
    hub: &Hub,
    supervision: &BTreeMap<String, Supervision>,
    faulted: bool,
) -> HubSummary {
    let mut by_state: BTreeMap<ByWireName, u64> = BTreeMap::new();
    let mut total = 0u64;
    let mut ended = 0u64;
    for record in hub.sessions() {
        total = total.saturating_add(1);
        if record.is_ended() {
            ended = ended.saturating_add(1);
        } else {
            let count = by_state.entry(ByWireName(record.state)).or_insert(0);
            *count = count.saturating_add(1);
        }
    }
    let adapters = supervision
        .iter()
        .map(|(name, supervision)| AdapterSummary {
            name: name.clone(),
            state: adapter_summary_state(hub, name, supervision),
            generation: hub.adapter_generation(name).unwrap_or(0),
            consecutive_failures: u64::from(supervision.consecutive_failures),
        })
        .collect();
    HubSummary {
        state: if faulted {
            HubSummaryState::Faulted
        } else {
            HubSummaryState::Running
        },
        adapters,
        sessions: SessionCounts {
            total,
            ended,
            by_state: by_state
                .into_iter()
                .map(|(state, count)| SessionStateCount {
                    state: state.0,
                    count,
                })
                .collect(),
        },
    }
}

/// Stato con cui la supervisione riporta un adapter: `ready` se l'host è
/// pronto, `starting` se nessun tentativo è ancora concluso, `backoff` negli
/// altri casi, perché un tentativo concluso senza successo attende il
/// successivo. Anche nell'hub bloccato, dove gli adapter sono fermi e nessun
/// tentativo seguirà, un adapter già avviato resta `backoff`: lo stato
/// `faulted` dell'hub dice che non ripartirà.
fn adapter_summary_state(hub: &Hub, name: &str, supervision: &Supervision) -> AdapterSummaryState {
    if hub.adapter_state(name) == Some(HostState::Ready) {
        AdapterSummaryState::Ready
    } else if supervision.consecutive_failures > 0
        || hub
            .adapter_generation(name)
            .is_some_and(|generation| generation > 0)
    {
        AdapterSummaryState::Backoff
    } else {
        AdapterSummaryState::Starting
    }
}

/// Ciclo del thread dell'hub: un giro dopo l'altro finché una chiamata non
/// blocca l'hub o finché non è richiesto l'arresto ordinato (D15). Un giro
/// senza lavoro è seguito da un'attesa di al più [`IDLE_WAIT`], così il thread
/// non fa mai attesa attiva: l'attesa è la prima fase del giro seguente, che
/// una richiesta del controller — o la richiesta di arresto — interrompe
/// subito. Il ciclo è protetto da [`guarded`]: quando termina, le richieste
/// dell'endpoint e i canali in uscita delle connessioni vengono rilasciati con
/// esso, così l'hub bloccato chiude tutte le connessioni del controller.
///
/// All'arresto ordinato il ciclo esce prima di un nuovo giro — nessun adapter
/// parte dopo la richiesta — e l'hub si chiude qui, con [`Supervisor::close`]:
/// gli adapter supervisionati vengono fermati e il journal, che resta di
/// proprietà esclusiva di questo thread fino alla fine (AD-029), si chiude con
/// il suo rilascio. Un errore della chiusura non impedisce il rilascio del
/// journal, che avviene comunque, ed è un passo dell'arresto fallito.
///
/// Dal D16 (AD-058) una scrittura del journal fallita che blocca l'hub è
/// scritta nel log come `journal.write_failed` prima che il ciclo termini: il
/// daemon resta in esecuzione e continua a rispondere, ma la causa è nei log.
fn supervise(
    slot: &mut Option<Supervisor>,
    mut requests: Requests,
    shutdown: Shutdown,
    log: Option<EventLog>,
    gate: Arc<Barrier>,
) {
    // D16: nessun evento del thread dell'hub precede `daemon.started`, che il
    // binario scrive prima di rilasciare questo cancello.
    gate.wait();
    if let Some(supervisor) = slot.as_mut() {
        guarded(supervisor, |supervisor| {
            let mut wait = Duration::ZERO;
            while !shutdown.is_requested() {
                match requests.serve(supervisor.hub_mut(), wait) {
                    Ok(served) => {
                        if shutdown.is_requested() {
                            break;
                        }
                        match supervisor.tick(Instant::now()) {
                            Ok(Round::Busy) => wait = Duration::ZERO,
                            Ok(Round::Idle) => {
                                wait = if served { Duration::ZERO } else { IDLE_WAIT };
                            }
                            Err(error) => {
                                journal_write_failed(log.as_ref(), &error);
                                break;
                            }
                        }
                        if requests.poll(supervisor.hub_mut(), Instant::now()) {
                            wait = Duration::ZERO;
                        }
                    }
                    Err(error) => {
                        supervisor.halt(&error.to_string());
                        journal_write_failed(log.as_ref(), &error);
                        break;
                    }
                }
            }
        });
    }
    match slot.take().map(Supervisor::close) {
        Some(Ok(journal)) => drop(journal),
        Some(Err(error)) => shutdown.fail("chiusura dell'hub", error),
        None => {}
    }
}

/// Scrive `journal.write_failed` per un errore che ha bloccato l'hub (D16):
/// una scrittura che il journal non ha accettato, oppure l'hub già bloccato
/// da quella scrittura. Gli altri errori dell'hub non passano di qui, perché
/// non lo bloccano.
fn journal_write_failed(log: Option<&EventLog>, error: &HubError) {
    let write = involves_a_write(error) || matches!(error, HubError::Faulted { .. });
    if write && let Some(log) = log {
        log.record(Event::JournalWriteFailed);
    }
}

/// Lavori della finestra di pairing serviti dal thread dell'hub (D12 P6).
///
/// Il journal ha un solo proprietario (AD-029): il commit dell'associazione e
/// la riconciliazione di un record `committing` passano da qui, con l'accesso
/// esclusivo dell'hub, e la risposta torna al thread della cerimonia.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
struct PairingWorker {
    jobs: mpsc::Receiver<endpoint::Job>,
    shared: SharedRoot,
    /// Il log del processo (D16): la revoca di una `pending` sostituita da
    /// una cerimonia nuova vi è scritta (AD-070).
    log: Option<EventLog>,
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
impl PairingWorker {
    fn new(jobs: mpsc::Receiver<endpoint::Job>, shared: SharedRoot, log: Option<EventLog>) -> Self {
        Self { jobs, shared, log }
    }

    /// Serve i lavori già in coda; vero se ne ha servito almeno uno.
    fn drain(&mut self, hub: &mut Hub) -> bool {
        let mut served = false;
        loop {
            let Ok(job) = self.jobs.try_recv() else {
                return served;
            };
            served = true;
            match job {
                endpoint::Job::Commit {
                    mut record,
                    session,
                    description,
                    grants,
                    reply,
                } => {
                    let result = crate::pairing::commit::run(
                        &self.shared,
                        &mut record,
                        now_unix_ms(),
                        &session,
                        &description,
                        &grants,
                        hub.journal_mut(),
                        self.log.as_ref(),
                    )
                    .map(|committed| (committed, *record))
                    .map_err(|error| endpoint::JobFailure::of(&error));
                    let _ = reply.send(result);
                }
                endpoint::Job::Reconcile { mut record, reply } => {
                    let result = match crate::pairing::commit::reconcile(
                        &self.shared,
                        &mut record,
                        now_unix_ms(),
                        hub.journal_mut(),
                        self.log.as_ref(),
                    ) {
                        Ok(Some(committed)) => Ok((committed, *record)),
                        Ok(None) => Err("il record non è più in commit".to_owned().into()),
                        Err(error) => Err(endpoint::JobFailure::of(&error)),
                    };
                    let _ = reply.send(result);
                }
            }
        }
    }
}

/// Ogni quanto il residente revoca le associazioni in attesa scadute
/// (AD-070): la lettura del registro è senza lock e una voce scaduta non ha
/// fretta — il canale la rifiuta comunque come una revocata.
pub const PENDING_SWEEP_INTERVAL: Duration = Duration::from_secs(10);

/// Lavori dell'amministrazione dei controller serviti dal thread dell'hub
/// (D14): la revoca scrive il registro e pubblica l'evento nel journal, che ha
/// un solo proprietario (AD-029). Dal D16 (AD-058) una revoca che ha cambiato
/// il registro è scritta nel log come `controller.revoked`. Dal N7 (AD-059) lo
/// stesso thread serve le modifiche all'elenco dei progetti consentiti, con
/// le stesse funzioni della libreria di `totum projects`: l'hub prende in
/// carico l'elenco com'è rimasto scritto, e la traccia `admin.changed` la
/// lascia l'amministrazione nel log del processo. Da AD-070 lo stesso giro
/// revoca le voci `pending` scadute — `controllerChanged` `revoked` nel
/// journal e `controller.revoked` nel log — e da AD-071 serve il cambio dei
/// grant e la rinomina di un telefono, applicando i grant all'hub subito.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
struct ManageWorker {
    jobs: mpsc::Receiver<crate::admin::manage::Job>,
    shared: SharedRoot,
    log: Option<EventLog>,
    /// Quando è stata l'ultima pulizia delle associazioni in attesa scadute.
    swept: Option<Instant>,
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
impl ManageWorker {
    fn new(
        jobs: mpsc::Receiver<crate::admin::manage::Job>,
        shared: SharedRoot,
        log: Option<EventLog>,
    ) -> Self {
        Self {
            jobs,
            shared,
            log,
            swept: None,
        }
    }

    /// Serve i lavori già in coda e, ogni [`PENDING_SWEEP_INTERVAL`] — e al
    /// primo giro, che è l'avvio —, revoca le associazioni in attesa scadute
    /// (AD-070); vero se ha fatto qualcosa.
    fn drain(&mut self, hub: &mut Hub, mut broker: Option<&mut surface::Broker>) -> bool {
        let mut served = false;
        while let Ok(job) = self.jobs.try_recv() {
            served = true;
            match job {
                crate::admin::manage::Job::Revoke {
                    controller_id,
                    reply,
                } => {
                    let result = crate::admin::manage::serve_revoke(
                        &self.shared,
                        &controller_id,
                        hub.journal_mut(),
                    );
                    // La revoca applicata è scritta qui, dove è avvenuta: la
                    // connessione del controller che si chiude è una
                    // conseguenza, registrata da chi la chiude come
                    // disconnessione. Una voce già revocata non lascia traccia.
                    if matches!(
                        result,
                        Ok(crate::admin::manage::Revoked { changed: true, .. })
                    ) && let Some(log) = &self.log
                    {
                        log.record(Event::ControllerRevoked(controller_id));
                    }
                    let _ = reply.send(result);
                }
                // N7: la modifica scrive l'elenco sul journal dell'hub, e
                // l'hub prende in carico quello com'è rimasto: da qui
                // `listProjects` e `startSession` lo vedono senza riavvio.
                crate::admin::manage::Job::AddProject {
                    path,
                    label,
                    confirmed,
                    reply,
                } => {
                    let result = crate::admin::projects::serve_add_project(
                        &self.shared,
                        hub.journal_mut(),
                        self.log.as_ref(),
                        &path,
                        label.as_deref(),
                        confirmed,
                    );
                    if let Ok((_, projects)) = &result {
                        hub.replace_projects(projects.clone());
                    }
                    let _ = reply.send(result);
                }
                crate::admin::manage::Job::RemoveProject { project_id, reply } => {
                    let result = crate::admin::projects::serve_remove_project(
                        &self.shared,
                        hub.journal_mut(),
                        self.log.as_ref(),
                        &project_id,
                    );
                    if let Ok((_, projects)) = &result {
                        hub.replace_projects(projects.clone());
                    }
                    let _ = reply.send(result);
                }
                // AD-071: i permessi sono verificati dall'hub, scritti nel
                // registro e applicati all'hub senza riavvio. Se l'hub non li
                // ha applicati, il telefono è dimenticato: la sua connessione
                // si chiude qui.
                crate::admin::manage::Job::SetGrants {
                    controller_id,
                    grants,
                    confirmed,
                    reply,
                } => {
                    let outcome = crate::admin::manage::serve_set_grants(
                        &self.shared,
                        hub,
                        &controller_id,
                        &grants,
                        confirmed,
                        self.log.as_ref(),
                    );
                    if outcome.forgotten
                        && let Some(broker) = broker.take()
                    {
                        broker.disconnect_controller(hub, &controller_id);
                    }
                    let _ = reply.send(outcome.result);
                }
                crate::admin::manage::Job::Rename {
                    controller_id,
                    name,
                    reply,
                } => {
                    let result = crate::admin::manage::serve_rename(
                        &self.shared,
                        &controller_id,
                        &name,
                        hub.journal_mut(),
                        self.log.as_ref(),
                    );
                    let _ = reply.send(result);
                }
            }
        }
        let now = Instant::now();
        if self
            .swept
            .is_none_or(|last| now.duration_since(last) >= PENDING_SWEEP_INTERVAL)
        {
            self.swept = Some(now);
            self.sweep(hub);
        }
        served
    }

    /// Revoca le associazioni in attesa scadute (AD-070): una lettura senza
    /// lock del registro e, solo se c'è qualcosa da revocare, la revoca vera
    /// — `controllerChanged` `revoked` nel journal e `controller.revoked` nel
    /// log del processo. Un errore è segnalato e ritentato al giro successivo:
    /// una voce scaduta è già rifiutata dal canale come una revocata.
    fn sweep(&self, hub: &mut Hub) {
        match administration::Administration::expire_pending(
            &self.shared,
            now_unix_ms(),
            hub.journal_mut(),
        ) {
            Ok(revoked) => {
                if let Some(log) = &self.log {
                    for id in revoked {
                        log.record(Event::ControllerRevoked(id));
                    }
                }
            }
            Err(error) => eprintln!(
                "totum-daemon: associazioni in attesa scadute non revocate: {}",
                error
            ),
        }
    }
}

/// Richieste in attesa del thread dell'hub: l'endpoint del controller (M3.2,
/// AD-032; M3.3, AD-033) e, se il canale è acceso, la superficie B del canale
/// (D13 P5). Il servizio del controller e il broker della superficie B girano
/// qui, perché il thread dell'hub è l'unico proprietario dell'hub (AD-029).
///
/// [`Requests::serve`] attende fino a `wait` la prima richiesta del primo
/// canale ancora aperto — prima l'endpoint locale, poi la superficie — e poi
/// serve fino a [`REQUEST_BATCH`] richieste già in coda, da entrambi, senza
/// attendere la fine di un'attesa. Vero se ha servito qualcosa. `Err` soltanto
/// quando l'hub va bloccato.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
struct Requests {
    inbox: mpsc::Receiver<controller::Request>,
    service: controller::Service,
    /// Falso quando più nessun mittente esiste: il daemon gira senza endpoint
    /// del controller, oppure il suo listener è terminato.
    connected: bool,
    /// Richieste della superficie B, `None` quando il canale è spento.
    surface: Option<mpsc::Receiver<surface::Request>>,
    broker: Option<surface::Broker>,
    /// Falso quando il canale della superficie B non ha più mittenti: nessuna
    /// connessione del canale è aperta o il canale è spento.
    surface_open: bool,
    /// Lavori della finestra di pairing (D12 P6), `None` quando il processo
    /// non la serve.
    pairing: Option<PairingWorker>,
    /// Lavori dell'amministrazione dei controller (D14).
    manage: Option<ManageWorker>,
}

/// Prima richiesta letta in un giro, con il canale da cui arriva.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
enum First {
    Controller(controller::Request),
    Surface(surface::Request),
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
impl Requests {
    fn new(
        shared: SharedRoot,
        inbox: mpsc::Receiver<controller::Request>,
        surface: Option<mpsc::Receiver<surface::Request>>,
        pairing: Option<PairingWorker>,
        manage: Option<ManageWorker>,
    ) -> Self {
        Self {
            manage,
            inbox,
            service: controller::Service::new(controller_registry::LOCAL_TEST_ID),
            connected: true,
            surface_open: surface.is_some(),
            // AD-071: il broker rilegge stato e grant delle voci dal registro
            // quando serve `Attach` e `Grants`.
            broker: surface.as_ref().map(|_| surface::Broker::new(shared)),
            surface,
            pairing,
        }
    }

    fn serve(&mut self, hub: &mut Hub, wait: Duration) -> Result<bool, HubError> {
        let mut served = match &mut self.pairing {
            Some(pairing) => pairing.drain(hub),
            None => false,
        };
        if let Some(manage) = &mut self.manage {
            served |= manage.drain(hub, self.broker.as_mut());
        }
        let mut budget = controller::REQUEST_BATCH;
        let first = self.wait_for_first(wait);
        let now = Instant::now();
        served |= match first {
            Some(First::Controller(request)) => {
                budget -= 1;
                self.service.serve(hub, request, now)?;
                true
            }
            Some(First::Surface(request)) => {
                budget -= 1;
                self.serve_surface(hub, request, now)?;
                true
            }
            None => false,
        };
        while budget > 0 && self.connected {
            match self.inbox.try_recv() {
                Ok(request) => {
                    budget -= 1;
                    self.service.serve(hub, request, now)?;
                    served = true;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.connected = false;
                    break;
                }
            }
        }
        while budget > 0 && self.surface_open {
            let received = match &mut self.surface {
                Some(surface) => surface.try_recv(),
                None => break,
            };
            match received {
                Ok(request) => {
                    budget -= 1;
                    self.serve_surface(hub, request, now)?;
                    served = true;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.surface_open = false;
                    break;
                }
            }
        }
        Ok(served)
    }

    /// L'attesa del giro: la prima richiesta del primo canale ancora aperto.
    ///
    /// Se l'endpoint locale è aperto si attende su di lui; se non lo è, sulla
    /// superficie. Senza canali aperti l'attesa è un sonno. Il timeout
    /// dell'endpoint non raddoppia l'attesa sulla superficie: le richieste già
    /// in coda le legge comunque lo svuotamento del giro.
    fn wait_for_first(&mut self, wait: Duration) -> Option<First> {
        if self.connected {
            match self.inbox.recv_timeout(wait) {
                Ok(request) => return Some(First::Controller(request)),
                Err(mpsc::RecvTimeoutError::Timeout) => return None,
                Err(mpsc::RecvTimeoutError::Disconnected) => self.connected = false,
            }
        }
        if self.surface_open {
            let received = match &mut self.surface {
                Some(surface) => surface.recv_timeout(wait),
                None => {
                    self.surface_open = false;
                    return None;
                }
            };
            match received {
                Ok(request) => return Some(First::Surface(request)),
                Err(mpsc::RecvTimeoutError::Timeout) => return None,
                Err(mpsc::RecvTimeoutError::Disconnected) => self.surface_open = false,
            }
        }
        if !wait.is_zero() {
            // Senza canali nessuna richiesta può arrivare: l'attesa è quella
            // del giro senza lavoro.
            thread::sleep(wait);
        }
        None
    }

    fn serve_surface(
        &mut self,
        hub: &mut Hub,
        request: surface::Request,
        now: Instant,
    ) -> Result<(), HubError> {
        match &mut self.broker {
            Some(broker) => broker.serve(hub, request, now),
            None => Ok(()),
        }
    }

    fn poll(&mut self, hub: &mut Hub, now: Instant) -> bool {
        let mut delivered = self.service.has_streams() && self.service.poll(hub, now);
        if let Some(broker) = &mut self.broker {
            delivered |= broker.poll(hub, now);
        }
        delivered
    }
}

/// Sui sistemi senza endpoint del controller nessuna richiesta arriva e
/// l'attesa di un giro senza lavoro è un sonno.
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
struct Requests;

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
impl Requests {
    fn serve(&mut self, _hub: &mut Hub, wait: Duration) -> Result<bool, HubError> {
        if !wait.is_zero() {
            thread::sleep(wait);
        }
        Ok(false)
    }

    fn poll(&mut self, _hub: &mut Hub, _now: Instant) -> bool {
        false
    }
}

/// Esegue `body` sul supervisore e, se va in panico, applica lo stesso esito
/// di una scrittura fallita: riepilogo `faulted` e adapter fermati, così
/// nessun adapter resta in esecuzione senza nessuno che lo supervisioni. Il
/// panico resta segnalato dal sistema sul canale di errore.
fn guarded(supervisor: &mut Supervisor, body: impl FnOnce(&mut Supervisor)) {
    let panicked =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body(supervisor))).is_err();
    if panicked {
        supervisor.halt(PANIC_DETAIL);
    }
}

/// Causa registrata quando il thread dell'hub è terminato per un panico.
const PANIC_DETAIL: &str = "il thread dell'hub è terminato per un panico";

/// Hub residente avviato: il thread che lo supervisiona, la cella del
/// riepilogo che il canale amministrativo legge e, se `local-test` era
/// abilitato all'avvio, l'endpoint del controller con il thread che lo serve
/// — su macOS e Linux il percorso del socket, su Windows il nome della pipe — e
/// infine il canale TLS, se `channel.json` lo accende (D13 P5).
#[derive(Debug)]
pub struct Resident {
    summary: SummaryCell,
    thread: thread::JoinHandle<()>,
    /// Cancello di partenza del thread dell'hub (D16): lo trattiene finché
    /// il binario non ha scritto `daemon.started`.
    gate: Arc<Barrier>,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    controller: Option<Serving>,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    channel: Option<ChannelServing>,
}

/// Endpoint del controller in ascolto, con il suo indirizzo e il thread che
/// serve le connessioni. Il listener appartiene a quel thread: se il ciclo
/// termina, l'endpoint viene rilasciato con esso.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
#[derive(Debug)]
struct Serving {
    path: std::path::PathBuf,
    thread: thread::JoinHandle<()>,
}

impl Resident {
    /// Cella del riepilogo: la stessa che il canale amministrativo legge.
    pub fn summary(&self) -> SummaryCell {
        self.summary.clone()
    }

    /// Vero finché il thread dell'hub sta girando: diventa falso quando una
    /// scrittura fallita, un panico o l'arresto ordinato hanno fermato l'hub.
    pub fn is_running(&self) -> bool {
        !self.thread.is_finished()
    }

    /// Rilascia il thread dell'hub (D16): fino a qui non ha prodotto alcun
    /// evento e non ha supervisionato gli adapter. Il binario lo chiama
    /// dopo aver scritto `daemon.started` — o dopo aver deciso di non
    /// scriverlo, perché l'arresto era già richiesto —, così quel record è il
    /// primo di ogni esecuzione.
    pub fn started(&self) {
        self.gate.wait();
    }

    /// Arresto ordinato (D15): attende la fine del thread dell'hub — che ha
    /// fermato gli adapter e chiuso il journal — e poi quella dei thread che
    /// servono l'endpoint del controller e il canale TLS, ciascuno al più fino
    /// a `deadline`. Le connessioni attive si chiudono con il rilascio dei
    /// loro canali in uscita, che segue la fine del thread dell'hub.
    ///
    /// `Err` nomina il primo thread che non ha fatto in tempo: la scadenza
    /// complessiva decide dell'uscita, e un thread rimasto indietro termina con
    /// il processo. Un thread già terminato per un guasto non costa alcuna
    /// attesa.
    pub fn stop(self, deadline: Instant) -> Result<(), String> {
        // Il journal si chiude sul thread dell'hub: è lui il primo atteso.
        finished("il thread dell'hub", self.thread, deadline)?;
        if let Some(controller) = self.controller {
            finished(
                "il servizio dell'endpoint del controller",
                controller.thread,
                deadline,
            )?;
        }
        if let Some(channel) = self.channel {
            finished(
                "l'accettazione del canale del controller",
                channel.thread,
                deadline,
            )?;
        }
        Ok(())
    }

    /// Indirizzo dell'endpoint del controller creato all'avvio (M3.2): il
    /// percorso del socket su macOS e Linux, il nome della pipe su Windows;
    /// `None` quando `local-test` non era abilitato o non era integro.
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub fn controller_endpoint(&self) -> Option<&std::path::Path> {
        self.controller
            .as_ref()
            .map(|serving| serving.path.as_path())
    }

    /// Vero finché il thread che accetta le connessioni del controller sta
    /// girando (M3.2): `None` senza endpoint del controller.
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub fn is_serving_controller(&self) -> Option<bool> {
        self.controller
            .as_ref()
            .map(|serving| !serving.thread.is_finished())
    }

    /// Porta del canale TLS in ascolto (D13 P5): `None` quando `channel.json`
    /// è assente o spegne l'ascolto.
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub fn channel_port(&self) -> Option<u16> {
        self.channel.as_ref().map(|serving| serving.port)
    }

    /// Vero finché il thread che accetta le connessioni del canale sta
    /// girando (D13 P5): `None` senza canale.
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub fn is_serving_channel(&self) -> Option<bool> {
        self.channel
            .as_ref()
            .map(|serving| !serving.thread.is_finished())
    }
}

/// Cancello di partenza del thread dell'hub (D16): due parti — il thread e il
/// binario, che lo apre con [`Resident::started`].
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn start_gate() -> Arc<Barrier> {
    Arc::new(Barrier::new(2))
}

/// Attende la fine di un thread, al più fino a `deadline`, e lo raccoglie.
/// `Err` se non ha fatto in tempo: il suo handle è rilasciato e il thread
/// termina con il processo, perché raccoglierlo a forza bloccherebbe oltre la
/// scadenza.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn finished(what: &str, thread: thread::JoinHandle<()>, deadline: Instant) -> Result<(), String> {
    while !thread.is_finished() {
        if Instant::now() >= deadline {
            return Err(format!("{what} non è terminato entro la scadenza"));
        }
        thread::sleep(RELEASE_POLL);
    }
    let _ = thread.join();
    Ok(())
}

/// Avvio dell'hub residente sullo stato che [`Startup`](crate::startup::Startup)
/// ha già aperto (M2.3), nell'ordine fissato dalla specifica: `adapters.json`
/// viene letto una sola volta — e da N2 (AD-059) con lui `projects.json`, con
/// la stessa regola: assente è un elenco vuoto, inutilizzabile ferma l'avvio
/// —, l'hub si apre sul journal dello `Startup` — che
/// da qui gli appartiene —, le sessioni di una vita precedente passano a
/// `unknown` ([`Hub::mark_detached_unknown`]), il primo riepilogo è pubblicato
/// con gli adapter ancora `starting` a generazione zero e infine parte il
/// thread dell'hub. La prontezza del daemon non attende gli adapter.
///
/// Dal D13 P5 `channel.json` viene letto prima della prontezza: se accende
/// l'ascolto, il certificato dell'hub è preparato con [`channel::cert`], il
/// trasporto TLS con [`channel::tls`] e il listener è aperto con
/// [`channel::Server::bind`] — una porta occupata è un avvio non riuscito, non
/// una porta diversa. Il listener ascolta su tutte le interfacce; i limiti sono
/// quelli del modello. Le connessioni sono accettate da un thread che affida
/// ciascuna a un thread proprio: la prima consegna e la superficie B non
/// trattengono l'accettazione delle successive, e la scadenza di cinque
/// secondi resta quella dell'handshake.
///
/// Se lo [`Startup`] ha creato l'endpoint del controller (M3.2, M3.3), l'hub
/// riceve qui la registrazione di `local-test` con i suoi grant fissi — prima
/// che il thread parta, perché da quel momento l'hub ha un solo proprietario
/// (AD-029) — e il thread dell'hub attende le richieste dell'endpoint al posto
/// di dormire fra un giro e l'altro, sui tre sistemi. Il thread che serve
/// l'endpoint del controller parte per ultimo — su macOS e Linux accetta le
/// connessioni del socket, su Windows crea le istanze della pipe e le tiene —:
/// una connessione accettata prima che il thread dell'hub giri attende sul
/// canale, e l'hub bloccato chiude tutte le connessioni. Se il servizio non
/// parte, l'avvio è non riuscito prima della prontezza. Anche il canale parte
/// per ultimo, dopo il thread dell'hub: una connessione accettata prima che
/// l'hub giri attende sul canale delle richieste.
///
/// L'hub usa la policy prudente di AD-019: non legge `policy.json`. Dal M3.2
/// il controller di prova decide, ma la policy locale dell'amministrazione
/// non alimenta ancora l'hub.
///
/// Dal D15 (AD-051) `shutdown` è la richiesta di arresto ordinato condivisa con
/// il canale amministrativo e con i segnali: qui viene collegata al canale — che
/// da questo momento serve `shutdown` — e a ogni thread, così il ciclo di
/// supervisione e i cicli di accettazione escono quando è richiesta.
///
/// Dal D16 (AD-058) il log del processo — il canale che lo [`Startup`] ha
/// aperto dopo il lock, se l'apertura è riuscita — è consegnato a chi produce
/// eventi: la supervisione degli adapter, il thread dell'hub per le revoche e
/// le scritture fallite del journal, il servizio della finestra di pairing e
/// le connessioni del canale. Il thread dell'hub resta dietro un cancello
/// finché il binario non ha scritto `daemon.started` con [`Resident::started`],
/// e il canale amministrativo riceve il log per servire `readLog` e dichiararne
/// lo stato; senza log riceve lo stesso il collegamento, con l'indisponibilità.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub fn start(
    startup: &mut crate::startup::Startup,
    shutdown: &Shutdown,
) -> Result<Resident, ResidentError> {
    let log = startup.log();
    let adapters = configured_adapters(startup.verified_root())?;
    // N2: l'elenco dei progetti è letto qui, una sola volta e prima che
    // l'hub apra — è il cancello dell'avvio; da N3 l'hub lo riceve e ne
    // resta l'unico proprietario.
    check_projects(startup.verified_root())?;
    let settings = channel::load(startup.verified_root()).map_err(ResidentError::Channel)?;
    // N3: l'elenco dei progetti è dell'hub, che lo riceve all'apertura.
    let projects = check_projects(startup.verified_root())?;
    let channel = match settings {
        Some(settings) if settings.enabled() => {
            let certificate = channel::cert::load_or_create(startup.verified_root())
                .map_err(ResidentError::Channel)?;
            let config =
                channel::tls::server_config(&certificate, channel::AnyP256ClientVerifier::new())
                    .map_err(ResidentError::Channel)?;
            let server = channel::Server::bind(settings.port(), config, channel::Limits::default())
                .map_err(ResidentError::Channel)?;
            // Il listener non bloccante è ciò che fa uscire il suo thread sulla
            // richiesta di arresto; se non si imposta, quel thread resta dentro
            // `accept` e la scadenza complessiva decide dell'uscita.
            if let Err(error) = server.set_nonblocking(true) {
                eprintln!(
                    "totum-daemon: listener del canale non impostabile in modalità non bloccante: {error}; l'arresto ordinato potrà non completarsi"
                );
            }
            Some(server)
        }
        _ => None,
    };
    // D12 P7: la porta che il QR dichiara è quella del listener effettivamente
    // aperto, non quella della configurazione.
    let channel_port = channel.as_ref().map(channel::Server::port);
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    let controller = startup.take_controller();
    let journal = startup
        .take_journal()
        .ok_or(ResidentError::AlreadyStarted)?;
    let mut hub = Hub::open(
        journal,
        adapters,
        HubOptions {
            projects,
            ..HubOptions::default()
        },
    )
    .map_err(ResidentError::Hub)?;
    hub.mark_detached_unknown().map_err(ResidentError::Hub)?;
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    if controller.is_some() {
        hub.register_controller(
            controller_registry::LOCAL_TEST_ID,
            ControllerGrants::local_test(),
        )
        .map_err(ResidentError::Hub)?;
    }
    let summary = startup.hub_summary();
    let supervisor = match &log {
        Some(log) => Supervisor::new(hub, summary.clone()).with_log(log.clone()),
        None => Supervisor::new(hub, summary.clone()),
    };
    supervisor.publish();
    let (handle, requests) = mailbox();
    let (sink, surface) = if channel.is_some() {
        let (sender, receiver) = mpsc::sync_channel(REQUEST_BATCH);
        (Some(Sink::new(sender)), Some(receiver))
    } else {
        (None, None)
    };
    // D12 P6: la finestra di pairing lavora sul thread dell'hub per il commit
    // e per la riconciliazione; il canale amministrativo la comanda.
    let (pairing_jobs, pairing_receiver) = mpsc::channel();
    let pairing_service = Arc::new({
        let service = endpoint::Service::new(startup.shared().clone(), pairing_jobs, channel_port);
        match &log {
            Some(log) => service.with_log(log.clone()),
            None => service,
        }
    });
    startup
        .admin()
        .pairing()
        .attach_pairing(Arc::clone(&pairing_service));
    // D14: l'elenco e la revoca dei controller dal canale amministrativo; la
    // revoca è un lavoro del thread dell'hub, proprietario del journal.
    let (manage_jobs, manage_receiver) = mpsc::channel();
    startup
        .admin()
        .pairing()
        .attach_manage(crate::admin::manage::Link {
            shared: startup.shared().clone(),
            jobs: manage_jobs,
            channel: match channel_port {
                Some(port) => ChannelSummary::Listening { port },
                None => ChannelSummary::Off,
            },
        });
    // D16: il canale amministrativo legge il log e ne dichiara lo stato.
    startup.admin().pairing().attach_log(log.clone());
    let inbox = Requests::new(
        startup.shared(),
        requests,
        surface,
        Some(PairingWorker::new(
            pairing_receiver,
            startup.shared().clone(),
            log.clone(),
        )),
        Some(ManageWorker::new(
            manage_receiver,
            startup.shared().clone(),
            log.clone(),
        )),
    );
    // D15: il canale amministrativo serve `shutdown` da questo momento, prima
    // della prontezza.
    startup.admin().pairing().attach_shutdown(shutdown.clone());
    let stopping = shutdown.clone();
    let supervised = log.clone();
    let gate = start_gate();
    let opened = Arc::clone(&gate);
    let thread = thread::Builder::new()
        .name("totum-hub".to_owned())
        .spawn(move || supervise(&mut Some(supervisor), inbox, stopping, supervised, opened))
        .map_err(|error| ResidentError::Thread {
            detail: error.to_string(),
        })?;
    let controller = match controller {
        Some(listener) => {
            let path = listener.endpoint_path().to_path_buf();
            let thread = serve_controller(listener, handle, shutdown)?;
            Some(Serving { path, thread })
        }
        None => None,
    };
    let channel = match channel {
        Some(server) => {
            let port = server.port();
            let sink = sink.expect("il canale è acceso soltanto con un Sink");
            let thread = serve_channel(server, startup.shared(), sink, shutdown.clone(), log)?;
            Some(ChannelServing { port, thread })
        }
        None => None,
    };
    Ok(Resident {
        summary,
        thread,
        gate,
        controller,
        channel,
    })
}

/// Canale TLS in ascolto, con la porta effettiva e il thread che accetta le
/// connessioni (D13 P5). Il listener appartiene a quel thread: se il processo
/// termina o è richiesto l'arresto ordinato, il canale si chiude con esso.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
#[derive(Debug)]
struct ChannelServing {
    port: u16,
    thread: thread::JoinHandle<()>,
}

/// Avvia il thread che accetta le connessioni del canale (D13 P5), finché non
/// è richiesto l'arresto ordinato (D15).
///
/// Un errore qui è un avvio non riuscito, prima della prontezza. `log` è il
/// canale verso il log del processo (D16), per gli eventi dei controller.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn serve_channel(
    server: channel::Server,
    shared: SharedRoot,
    sink: Sink,
    shutdown: Shutdown,
    log: Option<EventLog>,
) -> Result<thread::JoinHandle<()>, ResidentError> {
    thread::Builder::new()
        .name("totum-channel".to_owned())
        .spawn(move || accept_channel(server, shared, sink, shutdown, log))
        .map_err(|error| ResidentError::ChannelThread {
            detail: error.to_string(),
        })
}

/// Accetta le connessioni del canale e affida ciascuna a un thread, finché non
/// è richiesto l'arresto ordinato (D15).
///
/// Un errore di accettazione riprende il ciclo dopo [`ACCEPT_BACKOFF`], che la
/// richiesta di arresto interrompe; una connessione rifiutata dai limiti o un
/// thread che non parte chiudono la sola connessione, senza un byte
/// applicativo. Con il listener non bloccante, l'attesa senza connessioni è
/// interrotta subito dalla richiesta di arresto; con quello bloccante — se la
/// modalità non si è potuta impostare — il ciclo esce alla connessione
/// successiva. Alla richiesta il listener si chiude con il thread e nessuna
/// connessione nuova è più accettata.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn accept_channel(
    server: channel::Server,
    shared: SharedRoot,
    sink: Sink,
    shutdown: Shutdown,
    log: Option<EventLog>,
) {
    while !shutdown.is_requested() {
        let accepted = match server.accept_raw() {
            Ok(Some(accepted)) => accepted,
            Ok(None) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                shutdown.wait_timeout(ACCEPT_POLL);
                continue;
            }
            Err(_) => {
                shutdown.wait_timeout(ACCEPT_BACKOFF);
                continue;
            }
        };
        // Una connessione accettata mentre l'arresto è richiesto non inizia
        // l'handshake: si chiude subito, senza alcun byte.
        if shutdown.is_requested() {
            return;
        }
        let shared = shared.clone();
        let sink = sink.clone();
        let stopping = shutdown.clone();
        let log = log.clone();
        let _ = thread::Builder::new()
            .name("totum-channel-conn".to_owned())
            .spawn(move || serve_channel_connection(accepted, &shared, &sink, &stopping, &log));
    }
}

/// Prima consegna e superficie B su una connessione autenticata (D13 P5).
///
/// L'ordine è quello del canale: la consegna `welcome`/`welcomeAck`/`ackOk`
/// precede qualunque messaggio della superficie B, e un controller revocato o
/// sconosciuto chiude la connessione senza contenuti. Un errore interrompe la
/// sola connessione, in silenzio: nessun dato applicativo, di percorso o di
/// credenziale finisce sui log.
///
/// Nel log del processo (D16) il controller comparisce due volte, come
/// `controller.connected` dopo la prima consegna riuscita e come
/// `controller.disconnected` quando la connessione si chiude, per qualunque
/// motivo — il client, una revoca, un errore di trasporto —; l'identificativo
/// è quello della voce nel registro, mai il nome. Una connessione rifiutata o
/// scaduta prima della consegna non lascia traccia.
///
/// Con l'arresto ordinato (D15) la connessione si chiude in due punti: dopo
/// l'handshake, se la richiesta è arrivata mentre era in corso, e durante la
/// superficie B, quando la fine del thread dell'hub rilascia i canali in uscita
/// — lo stesso percorso con cui l'hub bloccato chiude le connessioni.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn serve_channel_connection(
    accepted: channel::server::Accepted,
    shared: &SharedRoot,
    sink: &Sink,
    shutdown: &Shutdown,
    log: &Option<EventLog>,
) {
    let Ok(Some(mut session)) = accepted.handshake() else {
        return;
    };
    if shutdown.is_requested() {
        return;
    }
    match channel::contact::run(shared, &mut session, now_unix_ms()) {
        Ok(channel::contact::Outcome::Delivered { .. }) => {
            let controller = controller_on_channel(shared, session.peer_spki());
            let identified = match (log, controller) {
                (Some(log), Some(controller)) => {
                    log.record(Event::ControllerConnected(controller.clone()));
                    Some((log.clone(), controller))
                }
                _ => None,
            };
            let _ = channel::surface::serve_connection(shared, &mut session, sink);
            if let Some((log, controller)) = identified {
                log.record(Event::ControllerDisconnected(controller));
            }
        }
        Ok(_) => {}
        Err(_) => {}
    }
}

/// L'identificativo nel registro della voce la cui chiave pubblica ha
/// superato l'handshake (D16): `None` se il registro non si legge o la chiave
/// non è più di una voce, e allora il log non nomina nessuno.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn controller_on_channel(
    shared: &SharedRoot,
    spki: Option<[u8; channel::cert::COMPRESSED_KEY_BYTES]>,
) -> Option<String> {
    let registry = administration::load_registry(shared.verified_root()).ok()?;
    let public_key = controller_registry::hex_lower(&spki?);
    registry
        .by_public_key(&public_key)
        .map(|controller| controller.id.clone())
}

/// Istante corrente in millisecondi dall'epoca, per il primo contatto del
/// client sul canale.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Avvia il servizio dell'endpoint del controller e restituisce il thread che
/// lo tiene in ascolto (M3.2, M3.3), finché non è richiesto l'arresto
/// ordinato (D15).
///
/// Su macOS e Linux è il thread che accetta le connessioni del socket, e alla
/// richiesta di arresto esce e rimuove le voci dell'endpoint; su Windows il
/// listener crea qui le istanze della pipe e il thread restituito trattiene i
/// thread che le servono, quindi il nome resta in ascolto finché vive — e
/// sparisce quando la richiesta di arresto li fa terminare. Un errore qui è un
/// avvio non riuscito, prima della prontezza.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn serve_controller(
    listener: controller::Listener,
    hub: controller::HubHandle,
    shutdown: &Shutdown,
) -> Result<thread::JoinHandle<()>, ResidentError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let shutdown = shutdown.clone();
        thread::Builder::new()
            .name("totum-controller".to_owned())
            .spawn(move || listener.serve_until(hub, &shutdown))
            .map_err(|error| ResidentError::ControllerThread {
                detail: error.to_string(),
            })
    }
    #[cfg(target_os = "windows")]
    {
        use crate::admin::AdminError;
        let wake = Wake::new().map_err(|error| {
            ResidentError::Controller(AdminError::PipeCreate {
                endpoint: listener.endpoint_path().to_path_buf(),
                detail: format!("evento di risveglio dell'arresto ordinato non creato: {error}"),
            })
        })?;
        let serving = listener
            .start_until(hub, Some(wake.clone()))
            .map_err(ResidentError::Controller)?;
        // Il risveglio delle istanze segue la richiesta di arresto: un thread
        // attende la richiesta e segnala l'evento, che le istanze attendono
        // insieme al completamento di `ConnectNamedPipe`.
        let stop = shutdown.clone();
        let relayer = thread::Builder::new()
            .name("totum-controller-stop".to_owned())
            .spawn(move || {
                stop.wait();
                let _ = wake.signal();
            })
            .map_err(|error| ResidentError::ControllerThread {
                detail: error.to_string(),
            })?;
        thread::Builder::new()
            .name("totum-controller".to_owned())
            .spawn(move || {
                let _ = serving.join();
                let _ = relayer.join();
            })
            .map_err(|error| ResidentError::ControllerThread {
                detail: error.to_string(),
            })
    }
}

/// Canale dall'endpoint del controller al thread dell'hub (M3.2): il lato che
/// il listener tiene e quello che il thread dell'hub attende.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn mailbox() -> (controller::HubHandle, mpsc::Receiver<controller::Request>) {
    let (sender, receiver) = mpsc::sync_channel(controller::REQUEST_BATCH);
    (controller::HubHandle::new(sender), receiver)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter_host::{FakePeer, fake_adapter};
    use crate::event_normalizer;
    use crate::lifecycle::AdapterLifecycle;
    use crate::platform;
    use crate::registry::{AdapterIdentity, Registry};
    use std::ffi::OsStr;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};
    use totum_contract::surface_a::HubSummaryState;
    use totum_contract::surface_c::{
        CompletionReason, ConversationRef, DiscoveryResult, ExecutionRef, ProjectDescriptor,
        RuntimeInstance, RuntimeState, SessionDescriptor, SessionEvent, SessionEventKind,
        SessionMode,
    };

    /// Radice di prova temporanea sotto `target`, come le prove dell'hub.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let base = Path::new(env!("CARGO_MANIFEST_DIR"))
                .ancestors()
                .nth(2)
                .expect("radice del workspace")
                .join("target/resident-unit-tests");
            std::fs::create_dir_all(&base).expect("directory di prova");
            let path = base.join(format!(
                "{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&path).expect("directory di prova");
            Self(path)
        }

        fn root(&self) -> PathBuf {
            self.0.join("state")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Apre il journal riprendendo il lock per un breve tratto: un processo
    /// figlio avviato da un'altra prova dello stesso binario può trattenere per
    /// un istante una copia del descrittore del lock, fra la `fork` e la
    /// chiusura `CLOEXEC` all'`exec`, e il lock appare ancora preso.
    fn open_journal(root: &Path) -> Journal {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let verified = platform::prepare_root(root).expect("radice verificata");
            match platform::lock(verified) {
                Ok(locked) => return Journal::open(locked.share()).expect("journal aperto").0,
                Err(platform::PlatformError::AlreadyRunning { .. })
                    if std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(error) => panic!("lock della radice: {error:?}"),
            }
        }
    }

    /// Journal con un catalogo di due sessioni, una delle quali conclusa.
    fn journal_with_a_catalog(root: &Path) {
        let mut journal = open_journal(root);
        let mut registry = Registry::new();
        let adapter = AdapterIdentity {
            adapter_instance_id: "ref.adapter".to_owned(),
            product_id: "reference".to_owned(),
            technical_surface_id: "synthetic".to_owned(),
            adapter_version: "0.1.0".to_owned(),
        };
        let descriptor = |session: &str, execution: &str, state: SessionState| SessionDescriptor {
            session_id: session.parse().expect("sessione"),
            project_id: "proj.one".parse().expect("progetto"),
            runtime_id: "rt.alpha".parse().expect("runtime"),
            mode: SessionMode::Observed,
            state,
            conversation: ConversationRef {
                conversation_id: "conv.shared".parse().expect("conversazione"),
            },
            execution: ExecutionRef {
                execution_id: execution.parse().expect("esecuzione"),
            },
            declared_capabilities: vec!["readStatus".parse().expect("capability")],
            unavailable_capabilities: Vec::new(),
        };
        let discovery = DiscoveryResult {
            discovery_id: "disc.one".parse().expect("discovery"),
            runtimes: vec![RuntimeInstance {
                runtime_id: "rt.alpha".parse().expect("runtime"),
                product_id: "reference".parse().expect("prodotto"),
                technical_surface_id: "synthetic".parse().expect("superficie"),
                runtime_version: "0.1.0".to_owned(),
                state: RuntimeState::Available,
                declared_capabilities: Vec::new(),
            }],
            projects: vec![ProjectDescriptor {
                project_id: "proj.one".parse().expect("progetto"),
                label: None,
            }],
            sessions: vec![
                descriptor("sess.one", "exec.one", SessionState::Working),
                descriptor("sess.two", "exec.two", SessionState::Input),
            ],
        };
        let snapshot = registry
            .apply_discovery(
                adapter,
                vec!["readStatus".parse().expect("capability")],
                discovery,
            )
            .expect("la prima discovery crea il catalogo");
        event_normalizer::append(&mut journal, &snapshot).expect("snapshot nel journal");
        let ended = registry
            .apply_session_event(
                "ref.adapter",
                SessionEvent {
                    session_id: "sess.two".parse().expect("sessione"),
                    revision: 1,
                    event: SessionEventKind::Ended {
                        completion: CompletionReason::Completed,
                    },
                },
            )
            .expect("fine")
            .expect("evento nuovo");
        event_normalizer::append(&mut journal, &ended).expect("evento nel journal");
    }

    fn counts(hub: &HubSummary) -> (u64, u64, Vec<(&'static str, u64)>) {
        (
            hub.sessions.total,
            hub.sessions.ended,
            hub.sessions
                .by_state
                .iter()
                .map(|entry| (entry.state.wire_name(), entry.count))
                .collect(),
        )
    }

    #[test]
    fn the_backoff_grows_from_one_second_to_a_sixty_second_ceiling() {
        let seconds = [0, 1, 2, 4, 8, 16, 32, 60, 60];
        for (failures, expected) in seconds.iter().enumerate() {
            assert_eq!(
                backoff_delay(u32::try_from(failures).expect("piccolo")),
                Duration::from_secs(*expected),
                "{failures} fallimenti consecutivi"
            );
        }
        assert_eq!(backoff_delay(u32::MAX), Duration::from_secs(60));
    }

    #[test]
    fn a_summary_cell_keeps_the_last_published_value() {
        let cell = SummaryCell::new();
        assert_eq!(cell.current(), None, "una cella nuova è vuota");
        let summary = HubSummary {
            state: HubSummaryState::Running,
            adapters: Vec::new(),
            sessions: SessionCounts {
                total: 0,
                ended: 0,
                by_state: Vec::new(),
            },
        };
        cell.publish(summary.clone());
        // Finché nulla viene pubblicato due letture condividono lo stesso
        // riepilogo: sotto il lock si copia soltanto l'`Arc`.
        let copy = cell.current().expect("riepilogo pubblicato");
        let shared = cell.shared().expect("riepilogo pubblicato");
        assert!(Arc::ptr_eq(
            &shared,
            &cell.shared().expect("riepilogo pubblicato")
        ));
        // La copia non cambia quando la cella ne riceve una nuova: il
        // riepilogo è immutabile e la pubblicazione ne crea un altro.
        cell.publish(HubSummary {
            state: HubSummaryState::Faulted,
            ..summary
        });
        assert_eq!(copy.state, HubSummaryState::Running);
        let current = cell.current().expect("riepilogo pubblicato");
        assert_eq!(current.state, HubSummaryState::Faulted);
        assert!(
            !Arc::ptr_eq(&shared, &cell.shared().expect("riepilogo pubblicato")),
            "una pubblicazione crea un riepilogo nuovo"
        );
    }

    #[test]
    fn a_failure_never_makes_the_next_attempt_due_at_once() {
        // L'attesa è una durata dall'ultimo fallimento, non un istante da
        // sommare: con qualunque numero di fallimenti consecutivi, fino al
        // massimo, il tentativo non è dovuto nello stesso istante e lo è
        // quando l'attesa è trascorsa.
        for previous in [0u32, 1, 2, 5, 6, 30, u32::MAX - 1] {
            let mut supervision = Supervision {
                consecutive_failures: previous,
                ..Supervision::default()
            };
            let now = Instant::now();
            supervision.failed(now);
            let failures = previous.saturating_add(1);
            assert_eq!(supervision.consecutive_failures, failures);
            let wait = backoff_delay(failures);
            assert!(
                !wait.is_zero(),
                "{failures} fallimenti: l'attesa non è nulla"
            );
            assert!(
                !supervision.attempt_due(now),
                "{failures} fallimenti: il tentativo non è dovuto nello stesso istante"
            );
            assert!(
                supervision.attempt_due(
                    now.checked_add(wait)
                        .expect("un istante dopo l'attesa crescente")
                ),
                "{failures} fallimenti: il tentativo è dovuto dopo {wait:?}"
            );
        }
        // Prima di qualunque fallimento il tentativo è dovuto subito.
        assert!(
            Supervision::default().attempt_due(Instant::now()),
            "il primo tentativo è dovuto subito"
        );
    }

    #[test]
    fn a_hint_discovery_is_due_at_once_and_then_once_per_second() {
        // La prima discovery per avviso è dovuta subito; dalla seconda in poi
        // una al secondo. Gli avvisi arrivati prima non la anticipano: restano
        // pendenti nell'hub e si fondono in quella.
        let mut supervision = Supervision::default();
        let first = Instant::now();
        assert!(
            supervision.hint_discovery_due(first),
            "la prima discovery per avviso è dovuta subito"
        );
        supervision.hint_discovery_done(first);
        let second = first
            .checked_add(Duration::from_secs(1))
            .expect("un secondo dopo");
        assert!(
            !supervision.hint_discovery_due(first),
            "nel secondo successivo nessuna seconda discovery è dovuta"
        );
        let just_before = second
            .checked_sub(Duration::from_millis(1))
            .expect("un millisecondo prima");
        assert!(!supervision.hint_discovery_due(just_before));
        assert!(
            supervision.hint_discovery_due(second),
            "trascorso il secondo la discovery è di nuovo dovuta"
        );

        // Un fallimento riparte il limite con la generazione nuova, il cui
        // avvio rifà comunque la discovery.
        supervision.failed(second);
        assert!(
            supervision.hint_discovery_due(second),
            "una generazione nuova non eredita l'attesa"
        );
    }

    // --- quota del thread dell'hub per le discovery per avviso (M5.1) ---------

    const SECOND: Duration = Duration::from_secs(1);
    const MILLIS: Duration = Duration::from_millis(1);
    /// Durata di una discovery «lunga»: due secondi.
    const LONG: Duration = Duration::from_secs(2);

    /// Orologio di prova: ogni lettura avanza di `step`, così una discovery
    /// «dura» esattamente un passo, qualunque tempo impieghi davvero.
    fn stepping_clock(step: Duration) -> Clock {
        let mut reading = Instant::now();
        Box::new(move || {
            reading += step;
            reading
        })
    }

    /// Supervisore con gli adapter di prova indicati, per nome, pronti e senza
    /// processo, e con l'orologio delle durate dato.
    fn supervised(scratch: &Scratch, names: &[&str], clock: Clock) -> (Supervisor, Vec<FakePeer>) {
        let mut hub = Hub::open(
            open_journal(&scratch.root()),
            Vec::new(),
            HubOptions::default(),
        )
        .expect("hub aperto");
        let mut peers = Vec::new();
        for name in names {
            let (host, peer) = fake_adapter(&format!("ref.{name}"));
            let lifecycle = AdapterLifecycle::started(host).expect("adapter di prova avviato");
            hub.add_started_adapter((*name).to_owned(), lifecycle)
                .expect("adapter di prova installato");
            peers.push(peer);
        }
        let supervisor = Supervisor::with_clock(hub, SummaryCell::new(), clock);
        (supervisor, peers)
    }

    fn tick(supervisor: &mut Supervisor, now: Instant) -> Round {
        supervisor
            .tick(now)
            .unwrap_or_else(|error| panic!("giro fallito: {error:?}"))
    }

    fn hinted(supervisor: &Supervisor, name: &str) -> bool {
        supervisor.hub().is_hinted(name)
    }

    fn discoveries(peers: &[FakePeer]) -> Vec<usize> {
        peers.iter().map(FakePeer::discoveries).collect()
    }

    #[test]
    fn the_wait_after_a_hint_discovery_is_a_second_or_ten_durations_after_its_end() {
        let mut supervision = Supervision::default();
        let done = Instant::now();
        supervision.hint_discovery_done(done);
        for (lasted, wait) in [
            (Duration::ZERO, SECOND),
            // Una discovery rapida lascia il limite a un secondo dal giro.
            (Duration::from_millis(50), SECOND),
            // Da un decimo di secondo in su vincono dieci volte la durata,
            // contate dalla fine della discovery.
            (Duration::from_millis(100), Duration::from_millis(1100)),
            (Duration::from_millis(101), Duration::from_millis(1111)),
            (LONG, 22 * SECOND),
        ] {
            supervision.hint_discovery_lasted(lasted);
            assert!(
                !supervision.hint_discovery_due(done + wait - MILLIS),
                "durata {lasted:?}: un millisecondo prima della fine dell'attesa la discovery non è dovuta"
            );
            assert!(
                supervision.hint_discovery_due(done + wait),
                "durata {lasted:?}: trascorsa l'attesa la discovery è dovuta"
            );
        }

        // Una durata enorme non va in overflow: la discovery non torna dovuta
        // finché un fallimento non riparte il limite con la generazione nuova.
        supervision.hint_discovery_lasted(Duration::MAX);
        assert!(!supervision.hint_discovery_due(done + 365 * 24 * 3600 * SECOND));
        supervision.failed(done);
        assert!(supervision.hint_discovery_due(done));

        // Senza una discovery appena registrata la durata non si aggancia a nulla.
        let mut orphan = Supervision::default();
        orphan.hint_discovery_lasted(LONG);
        assert!(orphan.hint_discovery_due(Instant::now()));
    }

    #[test]
    fn an_adapter_waits_for_a_hint_discovery_since_its_last_one_or_since_it_became_ready() {
        let mut supervision = Supervision::default();
        let ready = Instant::now();
        assert_eq!(
            supervision.hint_waiting_since(ready),
            ready,
            "prima di diventare pronto attende da adesso"
        );
        supervision.became_ready(ready);
        assert_eq!(supervision.hint_waiting_since(ready + 5 * SECOND), ready);
        supervision.hint_discovery_done(ready + SECOND);
        assert_eq!(
            supervision.hint_waiting_since(ready + 5 * SECOND),
            ready + SECOND,
            "dopo una discovery per avviso l'attesa conta dal suo giro"
        );
        supervision.failed(ready + 2 * SECOND);
        assert_eq!(
            supervision.hint_waiting_since(ready + 2 * SECOND),
            ready + 2 * SECOND,
            "una generazione nuova non eredita l'attesa"
        );
    }

    #[test]
    fn a_long_hint_discovery_postpones_the_next_one_by_ten_times_its_duration() {
        if platform::is_elevated().expect("elevazione") {
            eprintln!("prova saltata: esecuzione elevata");
            return;
        }
        let scratch = Scratch::new();
        // Ogni lettura dell'orologio avanza di due secondi: ogni discovery
        // «dura» due secondi, qualunque tempo impieghi davvero.
        let (mut supervisor, peers) = supervised(&scratch, &["reference"], stepping_clock(LONG));
        let t0 = Instant::now();
        assert_eq!(tick(&mut supervisor, t0), Round::Busy);
        assert_eq!(discoveries(&peers), [1]);

        // L'avviso è servito dal giro che lo legge...
        peers[0].hint("sess.one");
        let t1 = t0 + SECOND;
        assert_eq!(tick(&mut supervisor, t1), Round::Busy);
        assert!(!hinted(&supervisor, "reference"));
        assert_eq!(discoveries(&peers), [2]);

        // ...ma la discovery è durata due secondi, ed è finita a `t1 + 2 s`:
        // un secondo dopo la sua fine la successiva non è dovuta, lo è venti
        // secondi dopo.
        peers[0].hint("sess.one");
        assert_eq!(tick(&mut supervisor, t1 + 3 * SECOND), Round::Busy);
        assert!(hinted(&supervisor, "reference"));
        assert_eq!(discoveries(&peers), [2]);
        assert_eq!(
            tick(&mut supervisor, t1 + 22 * SECOND - MILLIS),
            Round::Idle
        );
        assert_eq!(discoveries(&peers), [2]);
        assert_eq!(tick(&mut supervisor, t1 + 22 * SECOND), Round::Busy);
        assert_eq!(discoveries(&peers), [3]);
        assert!(!hinted(&supervisor, "reference"));

        supervisor.close().expect("hub chiuso");
    }

    #[test]
    fn a_periodic_discovery_of_a_hinted_adapter_serves_the_hint_with_the_same_interval() {
        if platform::is_elevated().expect("elevazione") {
            eprintln!("prova saltata: esecuzione elevata");
            return;
        }
        let scratch = Scratch::new();
        let (mut supervisor, peers) = supervised(&scratch, &["reference"], stepping_clock(LONG));
        let t0 = Instant::now();
        assert_eq!(tick(&mut supervisor, t0), Round::Busy);
        assert_eq!(discoveries(&peers), [1]);

        // Trenta secondi dopo scade la discovery periodica: trova l'adapter
        // segnato, serve l'avviso e consuma il limite con la propria durata.
        peers[0].hint("sess.one");
        let periodic = t0 + 30 * SECOND;
        assert_eq!(tick(&mut supervisor, periodic), Round::Busy);
        assert!(!hinted(&supervisor, "reference"));
        assert_eq!(discoveries(&peers), [2]);

        peers[0].hint("sess.one");
        assert_eq!(tick(&mut supervisor, periodic + 3 * SECOND), Round::Busy);
        assert!(hinted(&supervisor, "reference"));
        assert_eq!(discoveries(&peers), [2]);
        assert_eq!(
            tick(&mut supervisor, periodic + 22 * SECOND - MILLIS),
            Round::Idle
        );
        assert_eq!(tick(&mut supervisor, periodic + 22 * SECOND), Round::Busy);
        assert_eq!(discoveries(&peers), [3]);
        assert!(!hinted(&supervisor, "reference"));

        supervisor.close().expect("hub chiuso");
    }

    #[test]
    fn two_hinted_adapters_due_in_the_same_round_get_one_discovery_each_in_turn() {
        if platform::is_elevated().expect("elevazione") {
            eprintln!("prova saltata: esecuzione elevata");
            return;
        }
        let scratch = Scratch::new();
        let (mut supervisor, peers) =
            supervised(&scratch, &["alpha", "beta"], Box::new(Instant::now));
        let t0 = Instant::now();
        assert_eq!(tick(&mut supervisor, t0), Round::Busy);
        assert_eq!(discoveries(&peers), [1, 1]);

        // Entrambi avvisano e nessuno dei due ha ancora una discovery per
        // avviso: sono dovuti nello stesso giro e hanno atteso lo stesso
        // tempo. Il giro ne serve uno solo — a parità di attesa, il primo per
        // nome — e l'altro resta segnato.
        peers[0].hint("sess.one");
        peers[1].hint("sess.two");
        let t1 = t0 + SECOND;
        assert_eq!(tick(&mut supervisor, t1), Round::Busy);
        assert_eq!(discoveries(&peers), [2, 1]);
        assert!(!hinted(&supervisor, "alpha"));
        assert!(hinted(&supervisor, "beta"));

        // Il giro subito dopo serve l'altro, e un terzo non rifà nulla: la
        // discovery è rapida e il limite resta di un secondo.
        assert_eq!(tick(&mut supervisor, t1), Round::Busy);
        assert_eq!(discoveries(&peers), [2, 2]);
        assert!(!hinted(&supervisor, "alpha"));
        assert!(!hinted(&supervisor, "beta"));
        assert_eq!(tick(&mut supervisor, t1), Round::Idle);
        assert_eq!(discoveries(&peers), [2, 2]);

        supervisor.close().expect("hub chiuso");
    }

    #[test]
    fn the_hint_discovery_goes_to_the_adapter_that_has_waited_longest() {
        if platform::is_elevated().expect("elevazione") {
            eprintln!("prova saltata: esecuzione elevata");
            return;
        }
        let scratch = Scratch::new();
        let (mut supervisor, peers) =
            supervised(&scratch, &["alpha", "beta"], Box::new(Instant::now));
        let t0 = Instant::now();
        assert_eq!(tick(&mut supervisor, t0), Round::Busy);

        // `beta` avvisa per primo e da solo, `alpha` un secondo dopo: ciascuno
        // è servito dal giro che legge il proprio avviso.
        peers[1].hint("sess.two");
        assert_eq!(tick(&mut supervisor, t0 + SECOND), Round::Busy);
        assert_eq!(discoveries(&peers), [1, 2]);
        peers[0].hint("sess.one");
        assert_eq!(tick(&mut supervisor, t0 + 2 * SECOND), Round::Busy);
        assert_eq!(discoveries(&peers), [2, 2]);

        // Avvisano di nuovo ed entrambi sono dovuti nello stesso giro: `beta`
        // è servito per primo, pur venendo dopo per nome, perché attende dalla
        // sua ultima discovery per avviso, fatta un secondo prima di quella
        // di `alpha`. `alpha` lo è nel giro successivo.
        peers[0].hint("sess.one");
        peers[1].hint("sess.two");
        let due = t0 + 4 * SECOND;
        assert_eq!(tick(&mut supervisor, due), Round::Busy);
        assert_eq!(discoveries(&peers), [2, 3]);
        assert!(hinted(&supervisor, "alpha"));
        assert!(!hinted(&supervisor, "beta"));
        assert_eq!(tick(&mut supervisor, due), Round::Busy);
        assert_eq!(discoveries(&peers), [3, 3]);
        assert!(!hinted(&supervisor, "alpha"));

        supervisor.close().expect("hub chiuso");
    }

    #[test]
    fn an_adapter_outside_the_declared_identities_is_refused_before_its_program_is_read() {
        let foreign = AdapterEntry {
            name: "other".to_owned(),
            program: "/nonexistent/adapter".to_owned(),
            product: "other".to_owned(),
            surface: "other".to_owned(),
            arguments: Vec::new(),
            revision: 1,
        };
        let error = resident_adapter(&foreign)
            .err()
            .expect("adapter non ammesso");
        assert!(
            matches!(&error, ResidentError::UnsupportedAdapter { name } if name == "other"),
            "{error:?}"
        );
        let message = error.to_string();
        assert!(
            message.contains("other"),
            "il messaggio nomina l'adapter: {message}"
        );
        assert!(
            message.contains(administration::ADAPTERS_FILE),
            "il messaggio nomina il file: {message}"
        );
        assert!(
            message.contains(administration::REFERENCE_ADAPTER),
            "il messaggio nomina i nomi ammessi: {message}"
        );
        assert!(
            message.contains(administration::CLAUDE_CODE_ADAPTER),
            "il messaggio nomina i nomi ammessi: {message}"
        );
        assert!(
            message.contains(administration::ZCODE_ADAPTER),
            "il messaggio nomina i nomi ammessi: {message}"
        );
        assert!(
            message.contains(administration::GEMINI_CLI_ADAPTER),
            "il messaggio nomina i nomi ammessi: {message}"
        );

        // La voce di riferimento è ammessa con il programma della voce e senza
        // quarantena: la politica di riavvio appartiene al supervisore. Il
        // programma è un percorso assoluto su ogni piattaforma.
        let program = std::env::current_exe()
            .expect("eseguibile della prova")
            .to_string_lossy()
            .into_owned();
        let reference = AdapterEntry {
            name: administration::REFERENCE_ADAPTER.to_owned(),
            program: program.clone(),
            product: "reference".to_owned(),
            surface: "synthetic".to_owned(),
            arguments: Vec::new(),
            revision: 1,
        };
        let adapter = resident_adapter(&reference).expect("la voce di riferimento è ammessa");
        assert_eq!(adapter.name, administration::REFERENCE_ADAPTER);
        assert!(!adapter.host.quarantine, "nessuna quarantena nel daemon");
        assert_eq!(adapter.host.executable, PathBuf::from(&program));
    }

    #[test]
    fn a_file_that_lists_another_adapter_fails_naming_the_file() {
        if platform::is_elevated().expect("elevazione") {
            eprintln!("prova saltata: esecuzione elevata");
            return;
        }
        let scratch = Scratch::new();
        let root = platform::prepare_root(&scratch.root()).expect("radice verificata");
        let program = std::env::current_exe().expect("eseguibile della prova");
        let document = serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 1,
            "adapters": [{
                "name": "other",
                "program": program.to_string_lossy(),
                "revision": 1
            }]
        }))
        .expect("documento JSON");
        let mut file = root
            .create_file(OsStr::new(administration::ADAPTERS_FILE))
            .expect("adapters.json creato");
        file.write_all(&document).expect("documento scritto");
        drop(file);

        let error = configured_adapters(&root)
            .err()
            .expect("un adapter diverso da reference è rifiutato");
        let message = error.to_string();
        assert!(
            message.contains(administration::ADAPTERS_FILE),
            "la diagnosi nomina il file: {message}"
        );
        assert!(
            message.contains("other"),
            "la diagnosi nomina l'adapter: {message}"
        );
    }

    #[test]
    fn a_schema_2_file_starts_a_product_adapter_with_its_arguments() {
        if platform::is_elevated().expect("elevazione") {
            eprintln!("prova saltata: esecuzione elevata");
            return;
        }
        let scratch = Scratch::new();
        let root = platform::prepare_root(&scratch.root()).expect("radice verificata");
        let program = std::env::current_exe().expect("eseguibile della prova");
        let arguments = [
            "--claude".to_owned(),
            std::env::temp_dir()
                .join("claude con uno spazio")
                .to_string_lossy()
                .into_owned(),
            "--observe-root".to_owned(),
            std::env::temp_dir()
                .join("progetto")
                .to_string_lossy()
                .into_owned(),
        ];
        let document = serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 2,
            "adapters": [{
                "name": "claude-code",
                "program": program.to_string_lossy(),
                "product": "claude-code",
                "surface": "cli",
                "arguments": arguments,
                "revision": 1
            }]
        }))
        .expect("documento JSON");
        let mut file = root
            .create_file(OsStr::new(administration::ADAPTERS_FILE))
            .expect("adapters.json creato");
        file.write_all(&document).expect("documento scritto");
        drop(file);

        let adapters = configured_adapters(&root).expect("schema 2 valido");
        assert_eq!(adapters.len(), 1);
        let adapter = &adapters[0];
        assert_eq!(adapter.name, administration::CLAUDE_CODE_ADAPTER);
        assert!(!adapter.host.quarantine, "nessuna quarantena nel daemon");
        assert_eq!(adapter.host.executable, program);
        assert_eq!(
            adapter.host.product_id.to_string(),
            "claude-code",
            "il prodotto atteso è quello dichiarato dall'adapter"
        );
        assert_eq!(
            adapter.host.technical_surface_id.to_string(),
            "cli",
            "la superficie attesa è quella dichiarata dall'adapter"
        );
        assert_eq!(
            adapter.host.arguments,
            arguments.iter().map(OsString::from).collect::<Vec<_>>(),
            "gli argomenti passano verbatim, spazi compresi"
        );
    }

    #[test]
    fn a_schema_2_file_starts_the_acp_adapter_of_gemini_cli() {
        // Dal N4 (AD-059) `gemini-cli` è ammesso: l'hub residente lo avvia
        // con prodotto `gemini-cli` e superficie `acp`, come dichiara l'hello.
        if platform::is_elevated().expect("elevazione") {
            eprintln!("prova saltata: esecuzione elevata");
            return;
        }
        let scratch = Scratch::new();
        let root = platform::prepare_root(&scratch.root()).expect("radice verificata");
        let program = std::env::current_exe().expect("eseguibile della prova");
        let arguments = [
            "--profile".to_owned(),
            "gemini".to_owned(),
            "--agent".to_owned(),
            std::env::temp_dir()
                .join("gemini")
                .to_string_lossy()
                .into_owned(),
            "--observe-root".to_owned(),
            std::env::temp_dir()
                .join("progetto con uno spazio")
                .to_string_lossy()
                .into_owned(),
        ];
        let document = serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 2,
            "adapters": [{
                "name": "gemini-cli",
                "program": program.to_string_lossy(),
                "product": "gemini-cli",
                "surface": "acp",
                "arguments": arguments,
                "revision": 1
            }]
        }))
        .expect("documento JSON");
        let mut file = root
            .create_file(OsStr::new(administration::ADAPTERS_FILE))
            .expect("adapters.json creato");
        file.write_all(&document).expect("documento scritto");
        drop(file);

        let adapters = configured_adapters(&root).expect("schema 2 valido");
        assert_eq!(adapters.len(), 1);
        let adapter = &adapters[0];
        assert_eq!(adapter.name, administration::GEMINI_CLI_ADAPTER);
        assert!(!adapter.host.quarantine, "nessuna quarantena nel daemon");
        assert_eq!(adapter.host.executable, program);
        assert_eq!(adapter.host.product_id.to_string(), "gemini-cli");
        assert_eq!(adapter.host.technical_surface_id.to_string(), "acp");
        assert_eq!(
            adapter.host.arguments,
            arguments.iter().map(OsString::from).collect::<Vec<_>>(),
            "gli argomenti passano verbatim, spazi compresi"
        );
    }

    #[test]
    fn a_supervisor_without_adapters_is_idle_and_reports_an_empty_hub() {
        if platform::is_elevated().expect("elevazione") {
            eprintln!("prova saltata: esecuzione elevata");
            return;
        }
        let scratch = Scratch::new();
        let cell = SummaryCell::new();
        let hub = Hub::open(
            open_journal(&scratch.root()),
            Vec::new(),
            HubOptions::default(),
        )
        .expect("hub aperto");
        let mut supervisor = Supervisor::new(hub, cell.clone());
        assert_eq!(supervisor.summary().state, HubSummaryState::Running);
        assert_eq!(counts(&supervisor.summary()), (0, 0, Vec::new()));
        assert_eq!(
            cell.current(),
            None,
            "nessun riepilogo prima della pubblicazione"
        );

        // Niente da fare: il giro è vuoto e non pubblica nulla.
        let now = Instant::now();
        assert_eq!(supervisor.tick(now).expect("giro"), Round::Idle);
        assert_eq!(cell.current(), None, "un giro senza lavoro non pubblica");
        supervisor.publish();
        let summary = cell.current().expect("riepilogo pubblicato");
        assert_eq!(summary.state, HubSummaryState::Running);
        assert!(summary.adapters.is_empty());
        assert_eq!(counts(&summary), (0, 0, Vec::new()));
    }

    #[test]
    fn the_summary_counts_the_catalog_and_the_detached_sessions_become_unknown() {
        if platform::is_elevated().expect("elevazione") {
            eprintln!("prova saltata: esecuzione elevata");
            return;
        }
        let scratch = Scratch::new();
        journal_with_a_catalog(&scratch.root());
        let cell = SummaryCell::new();
        let hub = Hub::open(
            open_journal(&scratch.root()),
            Vec::new(),
            HubOptions::default(),
        )
        .expect("hub aperto");
        let supervisor = Supervisor::new(hub, cell.clone());
        supervisor.publish();
        let summary = cell.current().expect("riepilogo pubblicato");
        assert_eq!(counts(&summary), (2, 1, vec![("working", 1)]));
        assert!(
            summary.adapters.is_empty(),
            "il riepilogo elenca soltanto gli adapter configurati: {:?}",
            summary.adapters
        );
        drop(supervisor);

        // Senza un adapter pronto che le sostenga, la sessione non conclusa di
        // una vita precedente passa a `unknown`: è ciò che il daemon fa
        // all'avvio, prima del primo riepilogo.
        let mut hub = Hub::open(
            open_journal(&scratch.root()),
            Vec::new(),
            HubOptions::default(),
        )
        .expect("hub riaperto");
        assert_eq!(hub.mark_detached_unknown().expect("scollegamento"), 1);
        let supervisor = Supervisor::new(hub, cell.clone());
        supervisor.publish();
        let summary = cell.current().expect("riepilogo pubblicato");
        assert_eq!(counts(&summary), (2, 1, vec![("unknown", 1)]));
    }

    #[test]
    fn a_panic_in_the_hub_cycle_faults_the_supervisor_and_it_never_ticks_again() {
        if platform::is_elevated().expect("elevazione") {
            eprintln!("prova saltata: esecuzione elevata");
            return;
        }
        let scratch = Scratch::new();
        let cell = SummaryCell::new();
        let hub = Hub::open(
            open_journal(&scratch.root()),
            Vec::new(),
            HubOptions::default(),
        )
        .expect("hub aperto");
        let mut supervisor = Supervisor::new(hub, cell.clone());
        supervisor.publish();
        assert_eq!(
            cell.current().map(|summary| summary.state),
            Some(HubSummaryState::Running)
        );

        // Il corpo va in panico: la protezione lo intercetta e il supervisore
        // finisce nello stesso stato di una scrittura fallita.
        guarded(&mut supervisor, |_| {
            panic!("panico di prova nel ciclo dell'hub")
        });
        let summary = cell.current().expect("riepilogo pubblicato");
        assert_eq!(summary.state, HubSummaryState::Faulted, "{summary:?}");
        assert_eq!(counts(&summary), (0, 0, Vec::new()));
        // La causa conservata è quella del panico, resa come la rende l'errore
        // dell'hub bloccato.
        assert!(matches!(
            supervisor.tick(Instant::now()),
            Err(HubError::Faulted { detail }) if detail.contains(PANIC_DETAIL)
        ));
        drop(supervisor);

        // Un corpo che termina normalmente non blocca nulla.
        let hub = Hub::open(
            open_journal(&scratch.root()),
            Vec::new(),
            HubOptions::default(),
        )
        .expect("hub riaperto");
        let mut supervisor = Supervisor::new(hub, cell.clone());
        supervisor.publish();
        guarded(&mut supervisor, |supervisor| {
            assert_eq!(supervisor.tick(Instant::now()).expect("giro"), Round::Idle);
        });
        assert_eq!(
            cell.current().map(|summary| summary.state),
            Some(HubSummaryState::Running)
        );
        assert_eq!(supervisor.tick(Instant::now()).expect("giro"), Round::Idle);
    }
}
