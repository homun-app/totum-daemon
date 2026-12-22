//! Finestra di pairing servita dal processo residente (D12 P6).
//!
//! La specifica è [`docs/pairing-endpoint.md`](../../../docs/pairing-endpoint.md):
//! il servizio apre una finestra su richiesta dell'amministrazione locale,
//! ascolta su due porte effimere e guida la stessa cerimonia di
//! [`super::flow`] sulla connessione del controller. Il codice lungo non
//! attraversa mai la rete: sta soltanto nel QR.
//!
//! Regole:
//!
//! - al massimo una finestra viva per processo: `open` su una finestra in
//!   ascolto restituisce **la stessa** finestra — stesso identificativo, stesso
//!   QR e stesso codice breve — così chi la chiede la riprende (AD-070); su
//!   una in attesa di conferma o in commit rifiuta con `alreadyOpen`, e
//!   `cancelPairing` la chiude dal computer. Un record terminale viene
//!   sostituito, un record `committing` residuo viene riconciliato in avanti
//!   dal thread dell'hub e un record `open` o `proposed` senza finestra viva è
//!   il residuo di una cerimonia fallita e viene annullato; le aperture
//!   concorrenti sono serializzate;
//! - la porta QR non invia nulla prima dello scambio; la porta manuale invia
//!   subito `window` senza i due codici, perché il client C1 rifiuta un
//!   `window` inatteso e il percorso del codice breve ne ha bisogno;
//! - ogni porta accetta una sola connessione: la prima vince e l'altra viene
//!   chiusa. Il flusso è quello di D12, NDJSON con schema 1 e righe da 64 KiB;
//! - il commit passa dal thread dell'hub, unico proprietario del journal
//!   (AD-029): la cerimonia manda un [`Job`] e attende la ricevuta;
//! - alla scadenza il record diventa `expired`, la fase lo dichiara e la
//!   decisione locale in sospeso viene sciolta senza commit. Un guasto del
//!   commit porta la fase a `failed` con motivo `internal`; un telefono che
//!   porta la chiave di una voce attiva la porta a `failed` con motivo
//!   `alreadyPaired` e il rapporto nomina la voce (AD-070);
//! - la conferma locale porta i grant con cui l'associazione nasce (AD-071):
//!   una voce `pending`, che si attiva al primo contatto del telefono.
//!
//! Una finestra annullata o sostituita non scrive più `pairing.json` (revisione
//! di sicurezza su AD-070): ogni scrittura del record — dalla cerimonia, dalla
//! sua conclusione, da un errore di trasporto — passa dal lock della finestra e
//! avviene soltanto se il thread è ancora quello della finestra corrente
//! (`window.token`); [`Service::open`] cambia il token prima di toccare il
//! record, così il thread di una finestra precedente non può sovrascrivere
//! quella nuova. E il thread della cerimonia legge `halted` a ogni giro e prima
//! di ogni riga, non solo alla scadenza di una lettura: un telefono che
//! inonda il canale non ritarda l'annullamento.
//!
//! Dal D16 (AD-058) il servizio scrive nel log del processo — se il residente
//! gli ha consegnato il canale con [`Service::with_log`] — aperture,
//! conferma, rifiuto e scadenza della finestra, con l'identificativo opaco
//! del controller e mai il suo nome. Ogni evento è affidato al log fuori dal
//! lock dello stato della finestra: nessuna scrittura avviene sotto quel lock.

use std::error::Error;
use std::fmt;
use std::io::{BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use socket2::{Domain, Protocol, Socket, Type};
use totum_contract::{PairingConflict, PairingPending, PairingPhase, PairingReason};

use super::ceremony::{self, ControllerDescription, Session};
use super::commit::{CommitError, Committed};
use super::flow::{self, Channel, FlowError, Host, Pending};
use super::{Record, State, load, save};
use crate::channel::cert;
use crate::controller_registry::ControllerGrants;
use crate::diagnostics::events::{Event, EventLog};
use crate::platform::{self, SharedRoot, VerifiedRoot};

/// Attesa fra due tentativi di accettazione senza connessioni.
pub const ACCEPT_POLL: Duration = Duration::from_millis(50);

/// Scadenza di una singola lettura dalla connessione: serve a rivalutare la
/// finestra anche quando il controller tace.
pub const CHANNEL_POLL: Duration = Duration::from_millis(200);

/// Attesa massima della ricevuta del commit dal thread dell'hub.
pub const COMMIT_TIMEOUT: Duration = Duration::from_secs(30);

/// Attesa massima della riconciliazione di un record `committing` residuo,
/// entro lo scambio amministrativo di cinque secondi.
pub const RECONCILE_TIMEOUT: Duration = Duration::from_secs(3);

/// Attesa massima di `cancelPairing` perché una finestra in attesa di conferma
/// si concluda con il rifiuto del telefono, entro lo scambio amministrativo.
pub const CANCEL_TIMEOUT: Duration = Duration::from_secs(3);

/// Ogni quanto `cancelPairing` riguarda se la finestra si è conclusa.
const CANCEL_POLL: Duration = Duration::from_millis(20);

/// Ricevuta di un lavoro per il thread dell'hub: l'esito del commit e il
/// record aggiornato, oppure il rifiuto del thread dell'hub.
pub type Reply = Result<(Committed, Record), JobFailure>;

/// Il rifiuto di un lavoro affidato al thread dell'hub. Il conflitto con una
/// voce attiva (AD-070) attraversa il canale dei lavori con la voce che lo
/// causa — il telefono e il computer devono saperla nominare —; ogni altro
/// errore è un dettaglio.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobFailure {
    /// Dettaglio tecnico dell'errore.
    pub detail: String,
    /// La voce attiva con la stessa chiave del telefono: identificativo e
    /// nome.
    pub conflict: Option<(String, String)>,
}

impl JobFailure {
    /// Il rifiuto di un errore qualsiasi del commit.
    pub fn of(error: &super::commit::CommitError) -> Self {
        match error {
            super::commit::CommitError::Conflict {
                controller_id,
                name,
            } => Self {
                detail: error.to_string(),
                conflict: Some((controller_id.clone(), name.clone())),
            },
            other => Self {
                detail: other.to_string(),
                conflict: None,
            },
        }
    }
}

impl From<String> for JobFailure {
    fn from(detail: String) -> Self {
        Self {
            detail,
            conflict: None,
        }
    }
}

/// Lavoro che la cerimonia affida al thread dell'hub, perché il journal ha un
/// solo proprietario (AD-029).
pub enum Job {
    /// Commit dell'associazione con l'accesso esclusivo al journal dell'hub.
    Commit {
        /// Record al momento della conferma locale.
        record: Box<Record>,
        /// Sessione derivata dalla cerimonia.
        session: Box<Session>,
        /// Controller descritto nel payload.
        description: ControllerDescription,
        /// I grant scelti alla conferma, con cui la voce nasce (AD-071).
        grants: ControllerGrants,
        /// Ricevuta per il thread della cerimonia.
        reply: Sender<Reply>,
    },
    /// Riconciliazione in avanti di un record `committing` residuo.
    Reconcile {
        /// Record da riconciliare.
        record: Box<Record>,
        /// Ricevuta per chi ha aperto la finestra.
        reply: Sender<Reply>,
    },
}

/// Finestra restituita da [`Service::open`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Opened {
    /// Identificativo della cerimonia.
    pub pairing_id: String,
    /// URI `totum://pair/1?...` del QR, il solo canale che porta il codice
    /// lungo.
    pub qr: String,
    /// Indirizzi `host:porta` della porta manuale.
    pub manual: Vec<String>,
    /// Codice breve di sei cifre.
    pub short_code: String,
    /// Scadenza in millisecondi dall'epoca Unix.
    pub expires_at_ms: u64,
}

/// Fase osservabile della finestra, con gli stessi campi del contratto.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StatusView {
    /// Fase corrente.
    pub phase: PairingPhase,
    /// Identificativo della finestra, assente quando non ce n'è una.
    pub pairing_id: Option<String>,
    /// Scadenza della finestra, assente quando non ce n'è una.
    pub expires_at_ms: Option<u64>,
    /// Controller in attesa della conferma locale.
    pub pending: Option<PairingPending>,
    /// Motivo dell'ultima conclusione.
    pub reason: Option<PairingReason>,
    /// Il telefono già attivo con la stessa chiave, con `alreadyPaired`
    /// (AD-070).
    pub conflict: Option<PairingConflict>,
}

impl StatusView {
    /// Nessuna finestra: la risposta a `pairingStatus` di un processo che non
    /// ne ha mai aperta una.
    pub fn inactive() -> Self {
        Self {
            phase: PairingPhase::Inactive,
            pairing_id: None,
            expires_at_ms: None,
            pending: None,
            reason: None,
            conflict: None,
        }
    }

    /// Vero se la finestra è viva: in ascolto, in attesa di conferma o in
    /// commit. Un riavvio del daemon non la interrompe.
    pub fn is_active(&self) -> bool {
        is_active(self.phase)
    }
}

/// Decisione locale presa con [`Service::confirm`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Decision {
    /// Vero se l'associazione è accettata.
    pub accepted: bool,
    /// Motivo, solo per un rifiuto.
    pub reason: Option<PairingReason>,
}

/// Rifiuto di una richiesta della finestra, con il codice del contratto.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EndpointError {
    /// Codice stabile del contratto.
    pub reason: PairingReason,
    /// Descrizione breve, senza segreti della cerimonia.
    pub detail: String,
}

impl EndpointError {
    fn new(reason: PairingReason, detail: &str) -> Self {
        Self {
            reason,
            detail: detail.to_owned(),
        }
    }

    fn already_open() -> Self {
        Self::new(
            PairingReason::AlreadyOpen,
            "una finestra di pairing è già viva",
        )
    }

    fn unavailable(detail: &str) -> Self {
        Self::new(PairingReason::Unavailable, detail)
    }

    fn internal(detail: &str) -> Self {
        Self::new(PairingReason::Internal, detail)
    }
}

impl fmt::Display for EndpointError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:?}: {}", self.reason, self.detail)
    }
}

impl Error for EndpointError {}

/// Servizio della finestra di pairing.
///
/// Nasce all'avvio del processo residente, non ascolta nulla finché
/// [`Self::open`] non apre una finestra e non tiene mai una porta aperta fra
/// due finestre.
pub struct Service {
    shared: SharedRoot,
    jobs: Option<Sender<Job>>,
    state: Mutex<Window>,
    /// Serializza le aperture: fra il controllo di fase e la pubblicazione
    /// della finestra il record non deve essere sostituito da una seconda
    /// apertura concorrente.
    opening: Mutex<()>,
    next_token: AtomicU64,
    /// Porta del canale TLS già in ascolto all'avvio: entra nel QR come
    /// `tls=<porta>` perché il client la usi dopo la cerimonia. Assente senza
    /// canale abilitato; il servizio non apre né chiude quel listener.
    channel: Option<u16>,
    /// Canale verso il log del processo residente (D16): `None` in un
    /// processo senza log o quando l'apertura è fallita.
    log: Option<EventLog>,
}

impl fmt::Debug for Service {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let phase = lock(&self.state).phase;
        formatter
            .debug_struct("Service")
            .field("phase", &phase)
            .field("connected", &self.jobs.is_some())
            .finish_non_exhaustive()
    }
}

impl Service {
    /// Servizio collegato al thread dell'hub.
    ///
    /// `channel` è la porta del canale TLS quando il residente la ascolta:
    /// senza canale il QR resta quello di D12 P6.
    pub fn new(shared: SharedRoot, jobs: Sender<Job>, channel: Option<u16>) -> Self {
        Self {
            shared,
            jobs: Some(jobs),
            state: Mutex::new(Window::default()),
            opening: Mutex::new(()),
            next_token: AtomicU64::new(0),
            channel,
            log: None,
        }
    }

    /// Servizio senza collegamento con l'hub: ogni apertura è `unavailable`.
    /// È lo stato di un processo che non ha un thread dell'hub.
    pub fn unattached(shared: SharedRoot) -> Self {
        Self {
            shared,
            jobs: None,
            state: Mutex::new(Window::default()),
            opening: Mutex::new(()),
            next_token: AtomicU64::new(0),
            channel: None,
            log: None,
        }
    }

    /// Lo stesso servizio con il log del processo residente (D16): da qui
    /// apertura, conferma, rifiuto e scadenza della finestra vi sono scritti.
    pub fn with_log(mut self, log: EventLog) -> Self {
        self.log = Some(log);
        self
    }

    /// Affida un evento della finestra al log, fuori dai lock del servizio.
    fn note(&self, event: Event) {
        if let Some(log) = &self.log {
            log.record(event);
        }
    }

    /// Apre una finestra: persiste il record, deriva i codici, carica o crea
    /// il certificato per il `pin` e mette in ascolto le due porte.
    ///
    /// Tutto avviene prima della risposta, così `openPairing` non promette una
    /// finestra che non esiste ancora. Un errore dopo la persistenza del
    /// record lo annulla, perché una finestra che nessuno osserva non deve
    /// bloccare la successiva.
    pub fn open(self: &Arc<Self>, now_ms: u64) -> Result<Opened, EndpointError> {
        let _opening = lock(&self.opening);
        let Some(jobs) = self.jobs.clone() else {
            return Err(EndpointError::unavailable(
                "il processo non ha un thread dell'hub a cui affidare il commit",
            ));
        };
        // Il token della finestra che sta per nascere: da questo momento
        // nessun thread di una finestra precedente — annullata, conclusa,
        // rimasta indietro — può scrivere `pairing.json`, perché il controllo
        // del token nelle scritture (AD-070) vede già quello nuovo.
        let token = self.next_token.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut window = lock(&self.state);
            if window.phase == PairingPhase::Listening
                && let Some(opened) = &window.opened
            {
                // AD-070: una finestra in ascolto è la stessa per chi la
                // chiede — il benvenuto, «Pair a phone», un'applicazione
                // riavviata — e il suo codice è ancora quello da scansionare.
                return Ok(opened.clone());
            }
            if is_active(window.phase) {
                return Err(EndpointError::already_open());
            }
            window.token = token;
        }
        let root = self.shared.verified_root();
        let mut record = match load(root) {
            Ok(record) => record,
            Err(_) => {
                return Err(EndpointError::internal(
                    "la lettura di pairing.json è fallita",
                ));
            }
        };
        if let Some(stored) = record.as_mut() {
            if stored.state() == State::Committing {
                let (reply, answer) = mpsc::channel();
                jobs.send(Job::Reconcile {
                    record: Box::new(stored.clone()),
                    reply,
                })
                .map_err(|_| {
                    EndpointError::unavailable("il thread dell'hub non è raggiungibile")
                })?;
                match answer.recv_timeout(RECONCILE_TIMEOUT) {
                    Ok(Ok((_committed, reconciled))) => *stored = reconciled,
                    Ok(Err(_)) => {
                        // Un commit impossibile è stato abbandonato su disco
                        // (conflitto permanente nel registro): si riparte dal
                        // record riletto, che non blocca più la finestra.
                        match load(root) {
                            Ok(Some(reloaded)) if reloaded.state() != State::Committing => {
                                *stored = reloaded;
                            }
                            _ => {
                                return Err(EndpointError::internal(
                                    "la riconciliazione del pairing è fallita",
                                ));
                            }
                        }
                    }
                    Err(_) => {
                        return Err(EndpointError::internal(
                            "il thread dell'hub non ha risposto alla riconciliazione",
                        ));
                    }
                }
            }
            if stored.expire_if_due(now_ms) && save(root, stored).is_err() {
                return Err(EndpointError::internal(
                    "la persistenza della scadenza è fallita",
                ));
            }
            if matches!(stored.state(), State::Open | State::Proposed) {
                // Nessuna finestra è viva in memoria, quindi il record non può
                // appartenere a una cerimonia in corso: è il residuo di una
                // cerimonia fallita e non deve bloccare la successiva fino
                // alla scadenza.
                if stored.cancel(now_ms).is_err() || save(root, stored).is_err() {
                    return Err(EndpointError::internal(
                        "la chiusura del record residuo è fallita",
                    ));
                }
            }
            if stored.state() == State::Committing {
                return Err(EndpointError::already_open());
            }
        }

        let mut record =
            Record::start(now_ms).map_err(|_| EndpointError::internal("record rifiutato"))?;
        if save(root, &record).is_err() {
            return Err(EndpointError::internal(
                "la persistenza del nuovo record è fallita",
            ));
        }
        let prepared = Self::prepare(root, &record);
        let (codes, pin, qr_listener, manual_listener) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                let _ = record.cancel(now_ms);
                let _ = save(root, &record);
                return Err(error);
            }
        };
        let qr_port = match qr_listener.local_addr() {
            Ok(address) => address.port(),
            Err(_) => {
                return Err(Self::abandon(root, record, now_ms, "porta QR illeggibile"));
            }
        };
        let manual_port = match manual_listener.local_addr() {
            Ok(address) => address.port(),
            Err(_) => {
                return Err(Self::abandon(
                    root,
                    record,
                    now_ms,
                    "porta manuale illeggibile",
                ));
            }
        };
        let manual = addresses(manual_port);
        let qr = build_qr(
            &record,
            codes.long(),
            &pin,
            &platform::hostname(),
            &addresses(qr_port),
            self.channel,
        );
        let opened = Opened {
            pairing_id: record.pairing_id().to_owned(),
            qr,
            manual,
            short_code: codes.short().to_owned(),
            expires_at_ms: record.expires_at_ms(),
        };

        {
            let mut window = lock(&self.state);
            if is_active(window.phase) {
                drop(window);
                return Err(Self::abandon(
                    root,
                    record,
                    now_ms,
                    "una seconda apertura ha vinto la gara",
                ));
            }
            *window = Window {
                token,
                phase: PairingPhase::Listening,
                pairing_id: Some(record.pairing_id().to_owned()),
                expires_at_ms: Some(record.expires_at_ms()),
                record: Some(record.clone()),
                pending: None,
                reason: None,
                conflict: None,
                decision: None,
                opened: Some(opened.clone()),
                halted: Arc::new(AtomicBool::new(false)),
            };
        }

        let service = Arc::clone(self);
        let halted = lock(&self.state).halted.clone();
        if thread::Builder::new()
            .name("totum-pairing".to_owned())
            .spawn(move || service.accept(token, qr_listener, manual_listener, halted))
            .is_err()
        {
            self.abandon_token(token, now_ms);
            return Err(EndpointError::internal(
                "il thread della finestra non è partito",
            ));
        }
        self.note(Event::PairingOpened);

        Ok(opened)
    }

    /// Stato della finestra: la stessa vista che `pairingStatus` riporta.
    pub fn status(&self) -> StatusView {
        lock(&self.state).view()
    }

    /// Annulla la finestra corrente dal computer (AD-070, `cancelPairing`) e
    /// restituisce il rapporto dopo l'annullamento.
    ///
    /// In ascolto chiude le porte e annulla il record, con il motivo
    /// `cancelled`; una connessione appena accettata è interrotta. In attesa
    /// della conferma vale «Decline»: il telefono riceve `cancelled` con
    /// `localConfirmation`, e l'annullamento attende che la cerimonia lo
    /// abbia registrato — entro [`CANCEL_TIMEOUT`]. In commit non può nulla:
    /// la finestra si conclude da sola e il rapporto lo dice. Una finestra
    /// già conclusa, o assente, resta com'è.
    pub fn cancel(&self, now_ms: u64) -> StatusView {
        let interrupt = {
            let mut window = lock(&self.state);
            window.halted.store(true, Ordering::SeqCst);
            match window.phase {
                PairingPhase::Listening => {
                    // Il thread di accettazione non è più quello della
                    // finestra: al giro successivo esce e chiude le porte.
                    let token = self.next_token.fetch_add(1, Ordering::SeqCst) + 1;
                    window.token = token;
                    if let Some(record) = window.record.as_mut() {
                        let _ = record.cancel(now_ms);
                        let _ = save(self.shared.verified_root(), record);
                    }
                    window.phase = PairingPhase::Cancelled;
                    window.reason = Some(PairingReason::Cancelled);
                    window.pending = None;
                    window.decision = None;
                    window.opened = None;
                    true
                }
                PairingPhase::AwaitingConfirmation => {
                    window.opened = None;
                    // Il rifiuto passa dalla decisione: la cerimonia lo
                    // registra e chiude da sé.
                    window
                        .decision
                        .take()
                        .is_some_and(|decision| decision.send(None).is_ok())
                }
                PairingPhase::Inactive
                | PairingPhase::Committing
                | PairingPhase::Confirmed
                | PairingPhase::Cancelled
                | PairingPhase::Failed
                | PairingPhase::Expired => false,
            }
        };
        if interrupt {
            self.note(Event::PairingDeclined);
            // Una finestra in attesa di conferma si conclude con il rifiuto
            // del telefono: lo si attende, così chi annulla non trova una
            // finestra viva subito dopo.
            let deadline = std::time::Instant::now() + CANCEL_TIMEOUT;
            while lock(&self.state).phase == PairingPhase::AwaitingConfirmation
                && std::time::Instant::now() < deadline
            {
                thread::sleep(CANCEL_POLL);
            }
        }
        self.status()
    }

    /// Consegna la decisione locale della finestra indicata.
    ///
    /// La decisione deve arrivare mentre il controller è in attesa: in ogni
    /// altra fase, o con un identificativo diverso, la richiesta è rifiutata
    /// senza toccare la cerimonia.
    pub fn confirm(
        &self,
        pairing_id: &str,
        grants: Option<&ControllerGrants>,
    ) -> Result<Decision, EndpointError> {
        let accepted = grants.is_some();
        let mut window = lock(&self.state);
        match window.phase {
            PairingPhase::Inactive => Err(EndpointError::new(
                PairingReason::NoWindow,
                "nessuna finestra di pairing",
            )),
            PairingPhase::Listening => Err(EndpointError::new(
                PairingReason::WrongPhase,
                "nessun controller è ancora stato proposto",
            )),
            PairingPhase::AwaitingConfirmation => {
                if window.pairing_id.as_deref() != Some(pairing_id) {
                    return Err(EndpointError::new(
                        PairingReason::PairingMismatch,
                        "l'identificativo non è quello della finestra corrente",
                    ));
                }
                let decision = window.decision.take().ok_or_else(|| {
                    EndpointError::new(
                        PairingReason::WrongPhase,
                        "la decisione è già stata consegnata",
                    )
                })?;
                decision.send(grants.cloned()).map_err(|_| {
                    EndpointError::new(
                        PairingReason::WrongPhase,
                        "la cerimonia non attende più la decisione",
                    )
                })?;
                Ok(Decision {
                    accepted,
                    reason: if accepted {
                        None
                    } else {
                        Some(PairingReason::LocalConfirmation)
                    },
                })
            }
            _ => Err(EndpointError::new(
                PairingReason::WrongPhase,
                "la finestra non attende una decisione",
            )),
        }
    }

    /// Derivazioni che non toccano lo stato persistito: codici, `pin` del
    /// certificato e i due listener già in ascolto.
    fn prepare(
        root: &VerifiedRoot,
        record: &Record,
    ) -> Result<(ceremony::Codes, String, TcpListener, TcpListener), EndpointError> {
        let codes = ceremony::codes(record)
            .map_err(|_| EndpointError::internal("codici della finestra non derivabili"))?;
        let certificate = cert::load_or_create(root)
            .map_err(|_| EndpointError::unavailable("certificato dell'hub non disponibile"))?;
        let pin = hex(&certificate.sha256());
        let qr =
            bind_listener().map_err(|_| EndpointError::internal("la porta QR non è apribile"))?;
        let manual = bind_listener()
            .map_err(|_| EndpointError::internal("la porta manuale non è apribile"))?;
        Ok((codes, pin, qr, manual))
    }

    /// Recupera il record della cerimonia dalla finestra: da quel momento il
    /// thread della connessione lo possiede e lo persiste a ogni transizione.
    fn take_record(&self, token: u64) -> Option<Record> {
        let mut window = lock(&self.state);
        if window.token != token {
            return None;
        }
        window.record.take()
    }

    fn expires_at(&self, token: u64) -> Option<u64> {
        let window = lock(&self.state);
        if window.token != token {
            return None;
        }
        window.expires_at_ms
    }

    /// Ciclo di accettazione di una finestra: una connessione per porta, la
    /// prima vince, e la scadenza chiude le porte anche senza connessioni.
    fn accept(
        self: Arc<Self>,
        token: u64,
        qr: TcpListener,
        manual: TcpListener,
        halted: Arc<AtomicBool>,
    ) {
        loop {
            {
                let window = lock(&self.state);
                if window.token != token
                    || window.phase != PairingPhase::Listening
                    || halted.load(Ordering::SeqCst)
                {
                    return;
                }
            }
            let Some(expires_at_ms) = self.expires_at(token) else {
                return;
            };
            if now_ms() >= expires_at_ms {
                self.expire(token);
                return;
            }
            match qr.accept() {
                Ok((stream, _)) => {
                    drop(manual);
                    self.connection(token, stream, false, Arc::clone(&halted));
                    return;
                }
                Err(error) if transient(&error) => {}
                Err(_) => {
                    self.fail(token);
                    return;
                }
            }
            match manual.accept() {
                Ok((stream, _)) => {
                    drop(qr);
                    self.connection(token, stream, true, Arc::clone(&halted));
                    return;
                }
                Err(error) if transient(&error) => {}
                Err(_) => {
                    self.fail(token);
                    return;
                }
            }
            thread::sleep(ACCEPT_POLL);
        }
    }

    /// Una connessione accettata: la cerimonia di D12, con la ricevuta del
    /// commit affidata al thread dell'hub.
    fn connection(
        self: &Arc<Self>,
        token: u64,
        stream: TcpStream,
        manual: bool,
        halted: Arc<AtomicBool>,
    ) {
        let Some(mut record) = self.take_record(token) else {
            return;
        };
        let deadline_ms = record.expires_at_ms();
        let mut channel = match SocketChannel::new(stream, deadline_ms, Arc::clone(&halted)) {
            Ok(channel) => channel,
            Err(_) => {
                self.abort(token, record, PairingReason::LinkLost);
                return;
            }
        };
        if manual
            && channel
                .send(&json!({
                    "schemaVersion": flow::CHANNEL_SCHEMA_VERSION,
                    "kind": "window",
                    "pairingId": record.pairing_id(),
                    "salt": record.salt(),
                    "expiresAtMs": record.expires_at_ms(),
                }))
                .is_err()
        {
            self.abort(token, record, PairingReason::LinkLost);
            return;
        }
        let (decisions, decision) = mpsc::channel();
        let mut host = EndpointHost {
            service: Arc::clone(self),
            token,
            decision: Some(decisions),
            in_doubt: false,
        };
        let confirm = move |_: &Pending| -> Option<ControllerGrants> {
            // L'attesa riguarda ogni [`CHANNEL_POLL`]: un annullamento dal
            // computer (`cancelPairing`) interrompe anche questa.
            let mut remaining = deadline_ms.saturating_sub(now_ms());
            loop {
                if remaining == 0 || halted.load(Ordering::SeqCst) {
                    return None;
                }
                let wait = remaining.min(u64::try_from(CHANNEL_POLL.as_millis()).unwrap_or(200));
                match decision.recv_timeout(Duration::from_millis(wait)) {
                    Ok(grants) => return grants,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                }
                remaining = deadline_ms.saturating_sub(now_ms());
            }
        };
        let outcome = flow::run_channel(&mut record, &mut channel, now_ms, confirm, &mut host);
        if outcome.is_err() {
            self.finish_failure(token, record, host.in_doubt);
        }
    }

    fn abort(&self, token: u64, mut record: Record, reason: PairingReason) {
        // Il lock della finestra col controllo del token (AD-070): una finestra
        // annullata o sostituita non riceve più scritture.
        let current = {
            let mut window = lock(&self.state);
            if window.token != token {
                false
            } else {
                let _ = record.cancel(now_ms());
                let _ = save(self.shared.verified_root(), &record);
                window.phase = PairingPhase::Cancelled;
                window.reason = Some(reason);
                window.pending = None;
                window.decision = None;
                window.record = Some(record);
                true
            }
        };
        if current {
            self.note(Event::PairingDeclined);
        }
    }

    /// Nessuna connessione entro la scadenza: il record scade e la fase lo
    /// dichiara. Una decisione in sospeso viene sciolta senza commit.
    fn expire(&self, token: u64) {
        let expired = {
            let mut window = lock(&self.state);
            if window.token != token
                || !matches!(
                    window.phase,
                    PairingPhase::Listening | PairingPhase::AwaitingConfirmation
                )
            {
                false
            } else {
                if let Some(record) = window.record.as_mut() {
                    record.expire_if_due(now_ms());
                    let _ = save(self.shared.verified_root(), record);
                }
                window.phase = PairingPhase::Expired;
                window.reason = Some(PairingReason::Expired);
                window.pending = None;
                window.decision = None;
                true
            }
        };
        if expired {
            self.note(Event::PairingExpired);
        }
    }

    /// Errore di accettazione: una connessione non è più servibile. Nel log
    /// (D16) la finestra che si chiude qui non è confermata: `pairing.declined`.
    fn fail(&self, token: u64) {
        let current = {
            let mut window = lock(&self.state);
            if window.token != token {
                false
            } else {
                if let Some(record) = window.record.as_mut() {
                    let _ = record.cancel(now_ms());
                    let _ = save(self.shared.verified_root(), record);
                }
                window.phase = PairingPhase::Failed;
                window.reason = Some(PairingReason::Internal);
                window.pending = None;
                window.decision = None;
                true
            }
        };
        if current {
            self.note(Event::PairingDeclined);
        }
    }

    /// La cerimonia è terminata con un errore che non ha già chiuso la
    /// finestra: la fase diventa `failed` senza inventare un'associazione.
    ///
    /// Se il commit non è mai stato affidato all'hub, il record viene
    /// annullato e persistito: altrimenti resterebbe `open`/`proposed` su
    /// disco e la finestra successiva lo vedrebbe ancora vivo. Un commit in
    /// dubbio (invio riuscito, ricevuta mancante o in errore) lascia invece il
    /// record al disco: la transizione può essere già avvenuta nel thread
    /// dell'hub e una scrittura concorrente la sovrascriverebbe. Un record
    /// `committing` residuo viene riconosciuto all'apertura successiva.
    ///
    /// Nel log (D16) una finestra che si chiude qui senza conferma è
    /// `pairing.declined`, soltanto se la cerimonia non l'aveva già chiusa
    /// con il suo motivo: in quel caso l'evento è già stato scritto.
    fn finish_failure(&self, token: u64, mut record: Record, in_doubt: bool) {
        let unclosed = {
            // Il lock della finestra, tenuto dal controllo del token alla
            // scrittura (AD-070): una finestra annullata o sostituita non
            // riceve più scritture, e il record di prima non sovrascrive
            // quello nuova.
            let mut window = lock(&self.state);
            if window.token != token {
                return;
            }
            if !in_doubt {
                if !record.state().is_terminal() {
                    let _ = record.cancel(now_ms());
                }
                let _ = save(self.shared.verified_root(), &record);
            }
            let unclosed = !terminal(window.phase);
            if unclosed {
                window.phase = PairingPhase::Failed;
                window.reason = Some(PairingReason::Internal);
            }
            window.pending = None;
            window.decision = None;
            window.record = Some(record);
            unclosed
        };
        if unclosed {
            self.note(Event::PairingDeclined);
        }
    }

    /// Annulla un record che non è mai stato osservato in una finestra.
    fn abandon(
        root: &VerifiedRoot,
        mut record: Record,
        now_ms: u64,
        detail: &str,
    ) -> EndpointError {
        let _ = record.cancel(now_ms);
        let _ = save(root, &record);
        EndpointError::internal(detail)
    }

    /// Annulla la finestra indicata, se è ancora quella corrente.
    fn abandon_token(&self, token: u64, now_ms: u64) {
        let mut window = lock(&self.state);
        if window.token != token {
            return;
        }
        if let Some(mut record) = window.record.take() {
            let _ = record.cancel(now_ms);
            let _ = save(self.shared.verified_root(), &record);
        }
        *window = Window::default();
    }
}

/// Ospite della cerimonia su una connessione di rete.
struct EndpointHost {
    service: Arc<Service>,
    token: u64,
    /// Decisione locale non ancora consegnata alla finestra: `None` è il
    /// rifiuto, `Some` i grant accettati.
    decision: Option<Sender<Option<ControllerGrants>>>,
    /// Vero da quando il commit è stato affidato all'hub: la transizione può
    /// avvenire anche se la ricevuta manca o riporta un errore.
    in_doubt: bool,
}

impl Host for EndpointHost {
    fn verified_root(&self) -> &VerifiedRoot {
        self.service.shared.verified_root()
    }

    fn persist(&mut self, record: &Record) -> Result<(), FlowError> {
        // Il lock della finestra dal controllo del token alla scrittura
        // (AD-070): la cerimonia di una finestra annullata o sostituita non
        // scrive più `pairing.json` — lo scriverebbe sopra quella nuova — e
        // si ferma qui, come un controller che se ne va.
        let window = lock(&self.service.state);
        if window.token != self.token {
            return Err(FlowError::Closed);
        }
        save(self.service.shared.verified_root(), record)
            .map(|_| ())
            .map_err(FlowError::Pairing)
    }

    fn awaiting(&mut self, pending: &Pending) {
        let mut window = lock(&self.service.state);
        if window.token != self.token {
            return;
        }
        window.phase = PairingPhase::AwaitingConfirmation;
        window.pending = Some(PairingPending {
            code: pending.code().to_owned(),
            name: pending.name().to_owned(),
            fingerprint: pending.fingerprint().to_owned(),
            controller_id: pending.controller_id().to_owned(),
        });
        window.decision = self.decision.take();
    }

    fn committing(&mut self, _pairing_id: &str) {
        let mut window = lock(&self.service.state);
        if window.token != self.token {
            return;
        }
        window.phase = PairingPhase::Committing;
        window.pending = None;
    }

    fn commit(
        &mut self,
        record: &mut Record,
        _now_ms: u64,
        session: Session,
        description: ControllerDescription,
        grants: &ControllerGrants,
    ) -> Result<Committed, FlowError> {
        let Some(jobs) = self.service.jobs.clone() else {
            return Err(FlowError::Remote {
                detail: "nessun collegamento con il thread dell'hub".to_owned(),
            });
        };
        let (reply, answer) = mpsc::channel();
        jobs.send(Job::Commit {
            record: Box::new(record.clone()),
            session: Box::new(session),
            description,
            grants: grants.clone(),
            reply,
        })
        .map_err(|_| FlowError::Remote {
            detail: "il thread dell'hub non è raggiungibile".to_owned(),
        })?;
        self.in_doubt = true;
        match answer.recv_timeout(COMMIT_TIMEOUT) {
            Ok(Ok((committed, current))) => {
                *record = current;
                Ok(committed)
            }
            // Il conflitto torna com'era — il telefono lo sa dal motivo e il
            // computer dalla voce (AD-070).
            Ok(Err(JobFailure {
                conflict: Some((controller_id, name)),
                ..
            })) => Err(FlowError::Commit(CommitError::Conflict {
                controller_id,
                name,
            })),
            Ok(Err(JobFailure { detail, .. })) => Err(FlowError::Remote { detail }),
            Err(_) => Err(FlowError::Remote {
                detail: "il thread dell'hub non ha risposto al commit".to_owned(),
            }),
        }
    }

    fn conflicted(&mut self, controller_id: &str, name: &str) {
        let mut window = lock(&self.service.state);
        if window.token != self.token || terminal(window.phase) {
            return;
        }
        window.conflict = Some(PairingConflict {
            controller_id: controller_id.to_owned(),
            name: name.to_owned(),
        });
    }

    fn cancelled(&mut self, reason: &'static str) {
        let event = {
            let mut window = lock(&self.service.state);
            if window.token != self.token {
                return;
            }
            let mut event = None;
            if !terminal(window.phase) {
                let mapped = match reason {
                    "attempts" => PairingReason::Attempts,
                    "controller" => PairingReason::Controller,
                    "linkLost" => PairingReason::LinkLost,
                    "localConfirmation" => PairingReason::LocalConfirmation,
                    "expired" => PairingReason::Expired,
                    "alreadyPaired" => PairingReason::AlreadyPaired,
                    _ => PairingReason::Internal,
                };
                window.phase = match mapped {
                    PairingReason::Expired => PairingPhase::Expired,
                    PairingReason::AlreadyPaired => PairingPhase::Failed,
                    _ => PairingPhase::Cancelled,
                };
                window.reason = Some(mapped);
                // D16: una scadenza durante la cerimonia è la finestra che
                // scade; ogni altro motivo è un pairing non confermato.
                event = Some(if mapped == PairingReason::Expired {
                    Event::PairingExpired
                } else {
                    Event::PairingDeclined
                });
            }
            window.pending = None;
            window.decision = None;
            event
        };
        if let Some(event) = event {
            self.service.note(event);
        }
    }

    fn finished(&mut self, record: &Record) {
        let event = {
            let mut window = lock(&self.service.state);
            if window.token != self.token {
                return;
            }
            // Una fase già conclusa dalla cerimonia — il conflitto con una
            // voce attiva, `failed` con `alreadyPaired` (AD-070) — non si
            // riscrive dallo stato del record.
            if !terminal(window.phase) {
                window.phase = phase_of(record.state());
            }
            let confirmed = matches!(record.state(), State::Confirmed | State::Closed);
            if record.state().is_terminal() {
                window.pending = None;
                window.decision = None;
            }
            window.record = Some(record.clone());
            // D16: l'associazione è scritta nel registro, con l'identificativo
            // opaco del controller e mai il nome che ha dichiarato.
            if confirmed {
                record
                    .controller()
                    .map(|controller| Event::PairingConfirmed(controller.id.clone()))
            } else {
                None
            }
        };
        if let Some(event) = event {
            self.service.note(event);
        }
    }
}

/// Canale della cerimonia su una connessione TCP: le stesse righe NDJSON del
/// canale di prova, con una scadenza di lettura che rivaluta la finestra — e
/// l'annullamento dal computer (AD-070).
struct SocketChannel {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    buffer: Vec<u8>,
    deadline_ms: u64,
    /// Vero quando `cancelPairing` ha chiuso la finestra: la prossima lettura
    /// che scade chiude anche questa connessione.
    halted: Arc<AtomicBool>,
}

impl SocketChannel {
    fn new(stream: TcpStream, deadline_ms: u64, halted: Arc<AtomicBool>) -> std::io::Result<Self> {
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(CHANNEL_POLL))?;
        stream.set_write_timeout(Some(CHANNEL_POLL))?;
        let writer = stream.try_clone()?;
        Ok(Self {
            reader: BufReader::new(stream),
            writer,
            buffer: Vec::new(),
            deadline_ms,
            halted,
        })
    }
}

impl Channel for SocketChannel {
    fn recv(&mut self) -> Result<Option<String>, FlowError> {
        loop {
            // L'annullamento dal computer (AD-070) si controlla a ogni giro e
            // prima di ogni riga, anche già in buffer: un telefono che manda
            // senza sosta non ritarda la chiusura.
            if self.halted.load(Ordering::SeqCst) {
                return Err(FlowError::Closed);
            }
            if let Some(position) = self.buffer.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=position).collect();
                return finish_line(line);
            }
            if self.buffer.len() > flow::MAX_LINE_BYTES {
                return Err(FlowError::LineTooLong);
            }
            let mut chunk = [0u8; 4096];
            match self.reader.read(&mut chunk) {
                Ok(0) => {
                    return if self.buffer.is_empty() {
                        Ok(None)
                    } else {
                        finish_line(std::mem::take(&mut self.buffer))
                    };
                }
                Ok(read) => self.buffer.extend_from_slice(&chunk[..read]),
                Err(error) if timeout(&error) => {
                    if now_ms() >= self.deadline_ms {
                        return Err(FlowError::Expired);
                    }
                    if self.halted.load(Ordering::SeqCst) {
                        // Annullata dal computer: come un controller che se ne
                        // va, senza inventare un motivo del telefono.
                        return Err(FlowError::Closed);
                    }
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(FlowError::Io(error)),
            }
        }
    }

    fn send(&mut self, value: &Value) -> Result<(), FlowError> {
        let line = serde_json::to_string(value).map_err(|error| FlowError::Serialize {
            detail: error.to_string(),
        })?;
        self.writer
            .write_all(line.as_bytes())
            .map_err(FlowError::Io)?;
        self.writer.write_all(b"\n").map_err(FlowError::Io)?;
        self.writer.flush().map_err(FlowError::Io)
    }
}

fn finish_line(line: Vec<u8>) -> Result<Option<String>, FlowError> {
    let text = String::from_utf8(line).map_err(|_| FlowError::InvalidMessage)?;
    let text = text.trim_end_matches(['\n', '\r']).trim();
    if text.is_empty() {
        return Err(FlowError::InvalidMessage);
    }
    Ok(Some(text.to_owned()))
}

fn timeout(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

fn transient(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::WouldBlock | ErrorKind::Interrupted | ErrorKind::TimedOut
    )
}

/// Finestra corrente del servizio.
#[derive(Debug)]
struct Window {
    token: u64,
    phase: PairingPhase,
    pairing_id: Option<String>,
    expires_at_ms: Option<u64>,
    /// Record mentre la finestra non ha ancora una connessione; il thread
    /// della cerimonia lo prende e lo possiede.
    record: Option<Record>,
    pending: Option<PairingPending>,
    reason: Option<PairingReason>,
    /// La voce attiva con la stessa chiave del telefono, con `alreadyPaired`.
    conflict: Option<PairingConflict>,
    decision: Option<Sender<Option<ControllerGrants>>>,
    /// La finestra come è stata aperta, finché è in ascolto: chi la chiede di
    /// nuovo la riceve (AD-070).
    opened: Option<Opened>,
    /// Vero quando `cancelPairing` ha chiuso la finestra.
    halted: Arc<AtomicBool>,
}

impl Window {
    /// Il rapporto di questa finestra, con gli stessi campi del contratto.
    fn view(&self) -> StatusView {
        StatusView {
            phase: self.phase,
            pairing_id: self.pairing_id.clone(),
            expires_at_ms: self.expires_at_ms,
            pending: self.pending.clone(),
            reason: self.reason,
            conflict: self.conflict.clone(),
        }
    }
}

impl Default for Window {
    fn default() -> Self {
        Self {
            token: 0,
            phase: PairingPhase::Inactive,
            pairing_id: None,
            expires_at_ms: None,
            record: None,
            pending: None,
            reason: None,
            conflict: None,
            decision: None,
            opened: None,
            halted: Arc::new(AtomicBool::new(false)),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn is_active(phase: PairingPhase) -> bool {
    matches!(
        phase,
        PairingPhase::Listening | PairingPhase::AwaitingConfirmation | PairingPhase::Committing
    )
}

fn terminal(phase: PairingPhase) -> bool {
    matches!(
        phase,
        PairingPhase::Confirmed
            | PairingPhase::Cancelled
            | PairingPhase::Failed
            | PairingPhase::Expired
    )
}

fn phase_of(state: State) -> PairingPhase {
    match state {
        State::Open => PairingPhase::Listening,
        State::Proposed => PairingPhase::AwaitingConfirmation,
        State::Committing => PairingPhase::Committing,
        State::Confirmed | State::Closed => PairingPhase::Confirmed,
        State::Expired => PairingPhase::Expired,
        State::Cancelled => PairingPhase::Cancelled,
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Costruisce l'URI del QR: `id`, `code`, `salt`, `exp`, `pin`, `name`, la
/// porta del canale quando c'è e un `addr` per famiglia.
fn build_qr(
    record: &Record,
    long_code: &str,
    pin: &str,
    name: &str,
    addresses: &[String],
    channel: Option<u16>,
) -> String {
    let mut uri = format!(
        "totum://pair/1?id={}&code={}&salt={}&exp={}&pin={}&name={}",
        record.pairing_id(),
        long_code,
        record.salt(),
        record.expires_at_ms(),
        pin,
        percent(name),
    );
    if let Some(port) = channel {
        // La porta è già canonica (u16): niente zeri iniziali né `0`.
        uri.push_str(&format!("&tls={port}"));
    }
    for address in addresses {
        uri.push_str("&addr=");
        uri.push_str(&percent(address));
    }
    uri
}

/// Codifica percentuale dei valori del QR: l'alfabeto non riservato di RFC
/// 3986 resta, il resto diventa `%XX`.
fn percent(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(char::from(byte));
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

/// Indirizzi da mettere nel QR per una porta: uno per famiglia, non di
/// loopback; senza interfacce utili la finestra resta apribile su `127.0.0.1`.
fn addresses(port: u16) -> Vec<String> {
    let mut addresses = Vec::new();
    if let Some(address) = primary(SocketAddr::from((Ipv4Addr::new(192, 0, 2, 1), 9)))
        && !address.ip().is_loopback()
    {
        addresses.push(format!("{}:{port}", address.ip()));
    }
    if let Some(address) = primary(SocketAddr::from((
        Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 1),
        9,
    ))) && !address.ip().is_loopback()
    {
        addresses.push(format!("[{}]:{port}", address.ip()));
    }
    if addresses.is_empty() {
        addresses.push(format!("127.0.0.1:{port}"));
    }
    addresses
}

/// Interfaccia che il sistema userebbe verso la rete di documentazione:
/// `connect` non invia pacchetti UDP e `local_addr` riporta l'indirizzo.
fn primary(remote: SocketAddr) -> Option<SocketAddr> {
    let local = if remote.is_ipv4() {
        SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
    } else {
        SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
    };
    let socket = UdpSocket::bind(local).ok()?;
    socket.connect(remote).ok()?;
    socket.local_addr().ok()
}

/// Due socket in ascolto su una porta effimera, dual-stack quando la
/// piattaforma lo consente.
fn bind_listener() -> std::io::Result<TcpListener> {
    match bind_ipv6() {
        Ok(listener) => Ok(listener),
        Err(_) => bind_ipv4(),
    }
}

fn bind_ipv6() -> std::io::Result<TcpListener> {
    let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
    // Su Windows il socket IPv6 è solo-IPv6 per impostazione predefinita.
    socket.set_only_v6(false)?;
    socket.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)).into())?;
    socket.listen(8)?;
    socket.set_nonblocking(true)?;
    Ok(socket.into())
}

fn bind_ipv4() -> std::io::Result<TcpListener> {
    let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
    socket.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)).into())?;
    socket.listen(8)?;
    socket.set_nonblocking(true)?;
    Ok(socket.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_percent_encoding_keeps_the_unreserved_alphabet() {
        assert_eq!(percent("Casa_di-Fabio 2"), "Casa_di-Fabio%202");
        assert_eq!(percent("[fe80::1]:5000"), "%5Bfe80%3A%3A1%5D%3A5000");
    }

    #[test]
    fn every_address_is_canonical_and_bounded() {
        for address in addresses(52101) {
            assert!(!address.is_empty());
            assert!(!address.contains(' '));
            assert!(
                address.rsplit_once(':').is_some_and(|(host, port)| {
                    !host.is_empty() && port.parse::<u16>().is_ok()
                }),
                "{address}"
            );
            assert_ne!(address, "127.0.0.1:0");
        }
    }

    #[test]
    fn the_channel_port_follows_the_name_and_precedes_the_addresses() {
        let record = Record::start(1_767_225_600_000).expect("record");
        let long_code = hex(&[0x22; 32]);
        let pin = hex(&[0x44; 32]);
        let addresses = vec!["192.0.2.10:5000".to_owned()];

        let with_channel = build_qr(&record, &long_code, &pin, "Studio", &addresses, Some(7777));
        assert!(
            with_channel.contains("&name=Studio&tls=7777&addr=192.0.2.10%3A5000"),
            "{with_channel}"
        );
        assert_eq!(with_channel.matches("&tls=").count(), 1, "{with_channel}");

        let without_channel = build_qr(&record, &long_code, &pin, "Studio", &addresses, None);
        assert!(!without_channel.contains("tls="), "{without_channel}");
        assert!(
            without_channel.contains("&name=Studio&addr="),
            "{without_channel}"
        );
    }

    /// Una radice di prova sotto `target`, bloccata e condivisa come nel
    /// residente: il servizio vi scrive `pairing.json`.
    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .ancestors()
                .nth(2)
                .expect("radice del workspace")
                .join("target")
                .join("endpoint-unit-tests");
            std::fs::create_dir_all(&base).expect("directory di prova");
            let path = base.join(format!(
                "{tag}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir(&path).expect("radice di prova");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
                    .expect("0700 alla radice di prova");
            }
            Self(path)
        }

        /// La radice bloccata e condivisa, come nel residente.
        fn shared(&self) -> SharedRoot {
            let verified = platform::prepare_root(&self.0).expect("radice verificata");
            platform::lock(verified).expect("lock").share()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Revisione di sicurezza su AD-070: la cerimonia di una finestra che non
    /// è più quella corrente — annullata o sostituita — non scrive il record,
    /// e si ferma; quella della finestra corrente sì.
    #[test]
    fn a_ceremony_of_a_replaced_window_cannot_write_the_record() {
        let scratch = Scratch::new("stale");
        let shared = scratch.shared();
        let (jobs, _queue) = mpsc::channel();
        let service = Arc::new(Service::new(shared.clone(), jobs, None));
        // La finestra corrente ha il token 7; il thread di prima ha il 6.
        lock(&service.state).token = 7;
        let record = Record::start(now_ms()).expect("record");
        let mut stale = EndpointHost {
            service: Arc::clone(&service),
            token: 6,
            decision: None,
            in_doubt: false,
        };
        assert!(matches!(stale.persist(&record), Err(FlowError::Closed)));
        assert!(
            load(shared.verified_root()).expect("lettura").is_none(),
            "il thread di prima non ha scritto nulla"
        );
        // La finestra corrente scrive, e la riga si rilegge.
        let mut current = EndpointHost {
            service: Arc::clone(&service),
            token: 7,
            decision: None,
            in_doubt: false,
        };
        current.persist(&record).expect("scritto");
        assert_eq!(
            load(shared.verified_root())
                .expect("lettura")
                .expect("record")
                .pairing_id(),
            record.pairing_id()
        );
        // Un annullamento cambia il token: il thread di prima, da allora, non
        // scrive più.
        lock(&service.state).token = 8;
        assert!(matches!(current.persist(&record), Err(FlowError::Closed)));
    }

    /// L'annullamento dal computer si vede a ogni giro della lettura, anche
    /// con una riga già in buffer: un telefono che manda senza sosta non
    /// ritarda la chiusura.
    #[test]
    fn a_halted_channel_closes_even_with_a_line_waiting() {
        use std::io::Write as _;

        let listener = TcpListener::bind("127.0.0.1:0").expect("ascolto di prova");
        let mut client =
            TcpStream::connect(listener.local_addr().expect("indirizzo")).expect("client di prova");
        let (server, _) = listener.accept().expect("connessione di prova");
        let halted = Arc::new(AtomicBool::new(false));
        let mut channel =
            SocketChannel::new(server, u64::MAX, Arc::clone(&halted)).expect("canale di prova");
        client
            .write_all(b"{\"kind\":\"share\"}\n{\"kind\":\"confirm\"}\n")
            .expect("due righe");
        // Il tempo di far arrivare un solo segmento: la prima lettura prende
        // entrambe, la seconda riga resta in buffer.
        thread::sleep(Duration::from_millis(50));
        assert_eq!(
            channel.recv().expect("la prima riga").as_deref(),
            Some("{\"kind\":\"share\"}")
        );
        assert!(!channel.buffer.is_empty(), "la seconda riga è in buffer");
        halted.store(true, Ordering::SeqCst);
        assert!(
            matches!(channel.recv(), Err(FlowError::Closed)),
            "l'annullamento prevale sulla riga che aspetta"
        );
    }
}
