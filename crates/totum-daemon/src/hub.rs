//! Nucleo dell'hub: un solo proprietario di catalogo, journal, richieste,
//! autorizzazione, comandi e stream (M2.2, AD-029).
//!
//! [`Hub`] possiede in modo esclusivo il [`Journal`], il [`Registry`], le
//! [`Requests`], l'[`Authorizer`], i [`Commands`], l'[`HubStream`], la tabella
//! dei controller e un [`AdapterLifecycle`] per ogni adapter configurato.
//! Nessun lock e nessun thread: chi possiede l'hub lo usa da solo, e gli altri
//! componenti vi arrivano con canali (M2.3).
//!
//! Regole dell'incremento:
//!
//! - `open` rifà il replay dei domini del catalogo, delle richieste e dei
//!   comandi, riconcilia i comandi e non pubblica nulla; i cursori vivono
//!   soltanto nell'istanza che li ha emessi;
//! - `start_adapter` avvia il processo, completa l'handshake, esegue una
//!   discovery, collega le sessioni non concluse e pubblica la vista di ogni
//!   sessione che la discovery o il collegamento hanno creato o modificato;
//! - `pump` legge i messaggi disponibili degli adapter in esecuzione: gli
//!   eventi aggiornano il catalogo, le richieste del runtime passano dalla
//!   verifica di provenienza (AD-019) prima di aprirsi, e le scadenze chiudono
//!   le richieste ancora decidibili;
//! - ogni transizione del catalogo o di una richiesta pubblica un documento
//!   della superficie B (`sessionUpdate` oppure `requestUpdate`) nello stream
//!   della sessione, con l'identificatore Totum e mai con quello del runtime,
//!   e con il progetto della sessione nell'evento: così la visibilità non
//!   consulta il catalogo (M3.1, AD-031);
//! - `submit` verifica che i grant del controller coprano la sessione — `hub`,
//!   il progetto della sessione o la sessione stessa — prima di ogni
//!   altra informazione su richiesta o comando, poi segue l'ordine di M2.2 fino
//!   alla consegna verso l'identificativo del runtime; un comando registrato
//!   appartiene al controller che l'ha inviato, e lo stesso identificativo da
//!   un altro controller è un conflitto di idempotenza, mai la ricevuta altrui;
//! - `register_controller` rifiuta una destinazione di sessione che il catalogo
//!   non ha: gli id Totum sono sequenziali, e un grant su un id futuro
//!   coprirebbe una sessione mai vista. Le destinazioni `hub` e di progetto
//!   non si verificano, perché coprono anche le sessioni che non esistono
//!   ancora;
//! - una scrittura rifiutata dal journal, o una vista che il contratto non
//!   accetta, blocca l'hub fino alla riapertura: lo stato in memoria potrebbe
//!   essere già avanti rispetto al journal e non si scrive più sopra.
//!
//! Regole della perdita di un adapter (M2.3, AD-030):
//!
//! - se la lettura di un adapter in `pump` o durante l'avvio fallisce con un
//!   errore dell'host, o se il catalogo rifiuta uno dei suoi messaggi con un
//!   errore contestuale, l'hub lo perde: ne ferma il processo, journala
//!   `AdapterLost` per la sua istanza e pubblica la vista di ogni sessione
//!   cambiata, che passa a `unknown`; `pump` prosegue con gli altri adapter e
//!   restituisce `Ok`, e un avvio fallito non è un errore dell'hub;
//! - ogni passaggio dallo stato `Ready` a uno stato diverso passa di qui: la
//!   perdita si applica dove l'hub vede l'host cambiare stato — anche quando è
//!   una consegna a lasciarlo non pronto — e [`Hub::mark_lost`] la applica a
//!   richiesta, in modo idempotente, a un adapter che non è più pronto;
//! - `mark_detached_unknown` applica la stessa perdita, all'avvio, alle istanze
//!   il cui stato journalato non è più attuale;
//! - `rediscover` ripete discovery e collegamenti di un adapter `Ready`, così
//!   una sessione nata fuori da Totum viene vista senza riavviarlo; una
//!   discovery che non cambia il catalogo non si journala e non pubblica viste;
//!
//! Regole dell'avviso di discovery (M5.1, AD-034):
//!
//! - un `discoveryHint` dell'adapter lo segna come «da riscoprire» e nulla
//!   altro: non modifica il catalogo, non si journala, non si pubblica e non
//!   cambia la sospensione; `sessionIds` è informativo e nessuno lo verifica;
//! - `pump` non rifà la discovery da sé, così la sua durata resta limitata dal
//!   budget: chi possiede l'hub legge gli adapter segnati con
//!   [`Hub::is_hinted`] e decide quando rifarla — il supervisore del daemon
//!   residente al più una volta al secondo per adapter, al più una per giro
//!   fra tutti gli adapter e, se la precedente è stata lunga, a distanza di
//!   dieci volte la sua durata dalla sua fine;
//! - la discovery di un adapter segnato — all'avvio, a intervallo o per un
//!   altro avviso — azzera il segno; un avviso arrivato mentre quella
//!   discovery era in corso lo rialza, perché annuncia un cambiamento
//!   successivo al suo snapshot.
//!
//! Regole dell'avvio di una sessione dal controller (N3, AD-059):
//!
//! - [`Hub::start_session`] segue l'ordine della specifica: grant — progetto,
//!   azione, classe massima — prima di ogni altra informazione, poi il
//!   comando già registrato, poi progetto dell'elenco e prodotto risolto a un
//!   solo adapter `ready` con `startTask` efficace, poi conferma, scadenza e
//!   limite di un avvio in corso per controller, e soltanto alla fine
//!   `accepted` e il `sessionStart` all'adapter: l'esito non si attende;
//! - l'hub è l'unico proprietario dell'elenco dei progetti e l'unico a
//!   conoscerne i percorsi: al telefono [`Hub::list_projects`] dà
//!   identificativi ed etichette, all'adapter il solo `cwd` dell'operazione,
//!   e nel journal resta il digest del prompt; da N7 il thread dell'hub
//!   cambia l'elenco dal canale amministrativo — le stesse funzioni della
//!   libreria di `totum projects`, sotto il lock di processo — e lo consegna
//!   di nuovo all'hub con [`Hub::replace_projects`], senza riavvio;
//! - un `sessionStartResult` letto da `pump` si applica dopo la verifica di
//!   provenienza — operazione in corso su quell'adapter, descrittore che
//!   nomina il progetto dell'operazione, un runtime di quell'adapter e una
//!   sessione che il catalogo non conosce con altri riferimenti —; una
//!   violazione sospende l'adapter e chiude il comando come incerto, un
//!   risultato per un'operazione che non è in corso perde l'adapter; catalogo
//!   e comando si chiudono in un solo `append`, e la sessione nuova è
//!   collegata e pubblicata a revisione zero;
//! - un adapter che si perde con un avvio in corso chiude subito quel comando
//!   come `outcomeUnknown` con `connectionLost`; alla riapertura valgono le
//!   regole di D8 P4. Gli eventi del log (D16) prodotti dall'hub —
//!   `session.started`, `session.start_failed`, `session.start_uncertain` —
//!   restano in memoria finché chi lo supervisiona non li ritira con
//!   [`Hub::take_log_events`].
//!
//! Il modulo non apre canali e non parla il protocollo dei controller; il
//! thread che lo usa in modo esclusivo è nel modulo `resident`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use totum_contract::envelope::{ApiSurface, Envelope, MessageType};
use totum_contract::error::{EncodeError, ErrorCode, ProtocolError};
use totum_contract::ids::{
    CommandId, ConversationId, ExecutionId, InvalidValue, MessageId, OperationId, ProductId,
    ProjectId, RequestId, SessionId,
};
use totum_contract::limits::{MAX_LISTED_PROJECTS, MAX_MESSAGE_BYTES, MAX_PROJECT_AGENTS};
use totum_contract::message::{Body, ControllerMessage, Message};
use totum_contract::surface_b::{
    CommandBody, CommandLookupResult, CommandReceipt, CommandState, CommandSubmit,
    ControllerAction, ProjectList, ProjectView, RequestKind, RequestState, RequestUpdate,
    SessionUpdate, SessionView, StartSession,
};
use totum_contract::surface_c::{
    ConversationRef, ExecutionRef, RequestRaised, RequestResolved, RuntimeState, SessionEvent,
    SessionStartOutcome, SessionStartResult, UnknownOutcomeReason,
};
use totum_contract::version::ADMIN_SURFACE_VERSION;

use crate::adapter_host::{
    AdapterEvent, AdapterHost, HostConfig, HostError, HostState, RESPONSE_TIMEOUT,
};
use crate::administration::Projects;
use crate::authz::{
    Admission, Authorization, Authorizer, AuthzError, Grant, Policy, Provenance, ProvenanceFault,
    RequestDraft, START_RISK, StartAuthorization, StartDraft, Suspension,
};
use crate::command_dispatch::{self, Commands, DispatchError};
use crate::controller_registry::ControllerGrants;
use crate::diagnostics::events::{Event, SessionStart as SessionStartLog};
use crate::event_normalizer::{self, NormalizerError};
use crate::journal::{Journal, JournalError};
use crate::lifecycle::{AdapterLifecycle, DiscoveryOutcome, LifecycleError};
use crate::registry::{
    ProjectSnapshot, Registry, RegistryError, RegistryEvent, RuntimeRecord, RuntimeSnapshot,
    SessionRecord, SessionSnapshot, TotumSessionId,
};
use crate::requests::{self, Decision, RequestError, RequestEvent, RequestKey, Requests};
use crate::streaming::{
    self, Destination, Heartbeat, HubStream, Poll, Resume, Snapshot, StreamError, StreamEvent,
    StreamEventId, StreamId,
};

/// Capability effettiva con cui una sessione può far aprire una richiesta di
/// approvazione.
const RECEIVE_APPROVAL: &str = "receiveApproval";
/// Capability effettiva con cui una sessione può far aprire una richiesta di
/// input.
const RECEIVE_INPUT: &str = "receiveInput";
/// Capability effettiva con cui una sessione può ricevere una decisione
/// remota su un'approvazione.
const DECIDE_APPROVAL: &str = "decideApproval";
/// Capability effettiva con cui una sessione può ricevere una risposta a una
/// richiesta di input.
const REPLY: &str = "reply";

/// Capability effettiva con cui un runtime di un adapter può avviare una
/// sessione (N3, AD-059): `listProjects` e `startSession` usano la stessa
/// regola.
const START_TASK: &str = "startTask";

/// Margine, in byte, che un `projectList` lascia all'involucro del messaggio
/// che lo porta: identificativi dell'hub e della richiesta, fino a 128 byte
/// ciascuno, superficie, versione e tipo.
const PROJECT_LIST_MARGIN: usize = 1024;

/// Capability effettiva con cui una sessione può far aprire una richiesta del
/// tipo indicato, e dichiararne chiusa quella stessa richiesta: la provenienza
/// si verifica con la stessa regola su `requestRaised` e `requestResolved`
/// (AD-019).
fn receive_capability(kind: RequestKind) -> &'static str {
    match kind {
        RequestKind::Approval => RECEIVE_APPROVAL,
        RequestKind::Input => RECEIVE_INPUT,
    }
}

/// Adapter configurato nell'hub: il nome con cui l'hub lo indica e la
/// configurazione del suo host. Il processo non parte finché l'hub non riceve
/// [`Hub::start_adapter`].
pub struct HubAdapter {
    pub name: String,
    pub host: HostConfig,
}

/// Opzioni dell'hub. La policy predefinita è quella prudente di AD-019: ogni
/// azione sconosciuta vale `high`.
#[derive(Default)]
pub struct HubOptions {
    pub policy: Policy,
    /// L'elenco dei progetti consentiti (N3, AD-059), letto dal residente
    /// all'avvio: l'hub ne è l'unico proprietario e risolve da qui il `cwd`
    /// di un avvio. L'elenco vuoto non consente avvii.
    pub projects: Projects,
}

/// Errore dell'hub. Incapsula gli errori dei moduli sottostanti e aggiunge i
/// rifiuti che appartengono al solo hub.
#[derive(Debug)]
pub enum HubError {
    /// Non esiste un adapter configurato con quel nome.
    UnknownAdapter,
    /// Due adapter configurati con lo stesso nome.
    DuplicateAdapter {
        name: String,
    },
    /// Il controller non è registrato.
    UnknownController,
    /// Il controller è già registrato.
    DuplicateController,
    /// Una destinazione di sessione dei grant non è nel catalogo.
    UnknownDestination,
    /// L'autorizzazione ha rifiutato la decisione o l'avvio.
    Denied(AuthzError),
    /// Un `sessionStartResult` nomina un'operazione che non è in corso su
    /// quell'adapter (N3, AD-059): l'adapter non è affidabile e viene perso.
    StartNotInProgress {
        operation_id: String,
    },
    /// Una scrittura precedente è fallita e l'hub si è bloccato: lo stato in
    /// memoria può essere avanti rispetto al journal e ogni mutazione è
    /// rifiutata fino alla riapertura. `detail` descrive il primo errore.
    Faulted {
        detail: String,
    },
    /// Uno stato che l'hub non ammette: un record del catalogo senza il suo
    /// runtime, una provenienza verificata senza sessione. È un errore
    /// dell'hub, non dell'adapter o del controller.
    Inconsistent {
        detail: &'static str,
    },
    Host(HostError),
    Lifecycle(LifecycleError),
    Registry(RegistryError),
    Requests(RequestError),
    Dispatch(DispatchError),
    Stream(StreamError),
    Normalizer(NormalizerError),
    Journal(JournalError),
    Encode(EncodeError),
    /// Un identificatore letto dal catalogo o dal journal non ha il formato
    /// del contratto.
    InvalidIdentifier(InvalidValue),
}

impl fmt::Display for HubError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownAdapter => formatter.write_str("adapter sconosciuto"),
            Self::DuplicateAdapter { name } => write!(formatter, "adapter duplicato: {name}"),
            Self::UnknownController => formatter.write_str("controller sconosciuto"),
            Self::DuplicateController => formatter.write_str("controller già registrato"),
            Self::UnknownDestination => {
                formatter.write_str("destinazione di sessione assente dal catalogo")
            }
            Self::Denied(error) => write!(formatter, "decisione negata: {error}"),
            Self::StartNotInProgress { operation_id } => write!(
                formatter,
                "risultato di avvio per un'operazione non in corso: {operation_id}"
            ),
            Self::Faulted { detail } => {
                write!(formatter, "hub bloccato da una scrittura fallita: {detail}")
            }
            Self::Inconsistent { detail } => {
                write!(formatter, "stato dell'hub incoerente: {detail}")
            }
            Self::Host(error) => write!(formatter, "host: {error}"),
            Self::Lifecycle(error) => write!(formatter, "ciclo di vita: {error}"),
            Self::Registry(error) => write!(formatter, "catalogo: {error}"),
            Self::Requests(error) => write!(formatter, "richieste: {error}"),
            Self::Dispatch(error) => write!(formatter, "consegna: {error}"),
            Self::Stream(error) => write!(formatter, "flusso: {error}"),
            Self::Normalizer(error) => write!(formatter, "normalizzatore: {error}"),
            Self::Journal(error) => write!(formatter, "journal: {error}"),
            Self::Encode(error) => write!(formatter, "codifica del documento B: {error}"),
            Self::InvalidIdentifier(error) => {
                write!(formatter, "identificatore non valido: {error}")
            }
        }
    }
}

impl std::error::Error for HubError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Denied(error) => Some(error),
            Self::Host(error) => Some(error),
            Self::Lifecycle(error) => Some(error),
            Self::Registry(error) => Some(error),
            Self::Requests(error) => Some(error),
            Self::Dispatch(error) => Some(error),
            Self::Stream(error) => Some(error),
            Self::Normalizer(error) => Some(error),
            Self::Journal(error) => Some(error),
            Self::Encode(error) => Some(error),
            Self::InvalidIdentifier(error) => Some(error),
            _ => None,
        }
    }
}

impl From<StreamError> for HubError {
    fn from(error: StreamError) -> Self {
        match error {
            StreamError::UnknownController => Self::UnknownController,
            StreamError::DuplicateController => Self::DuplicateController,
            other => Self::Stream(other),
        }
    }
}

impl From<command_dispatch::DispatchError> for HubError {
    fn from(error: command_dispatch::DispatchError) -> Self {
        Self::Dispatch(error)
    }
}

/// Vero se l'errore nasce da una scrittura che il journal non ha accettato o
/// da un documento che il contratto non ha codificato, o di cui non accetta
/// l'identificatore: in tutti questi casi lo stato in memoria è già mutato e
/// non coincide più con il journal.
pub(crate) fn involves_a_write(error: &HubError) -> bool {
    matches!(
        error,
        HubError::Journal(_)
            | HubError::Normalizer(_)
            | HubError::Stream(_)
            | HubError::Encode(_)
            | HubError::InvalidIdentifier(_)
            | HubError::Inconsistent { .. }
            | HubError::Lifecycle(LifecycleError::Normalizer(_))
            | HubError::Requests(
                RequestError::Journal(_) | RequestError::Encode(_) | RequestError::TooLarge { .. }
            )
            | HubError::Dispatch(
                DispatchError::Journal(_)
                    | DispatchError::Encode(_)
                    | DispatchError::TooLarge { .. }
            )
    )
}

/// Propaga l'errore di una mutazione. Se la scrittura non è passata, l'hub si
/// blocca: la prima causa è conservata e tutte le mutazioni successive sono
/// rifiutate finché l'hub non viene riaperto.
fn failed(fault: &mut Option<String>, error: HubError) -> HubError {
    if fault.is_none() && involves_a_write(&error) {
        *fault = Some(error.to_string());
    }
    error
}

/// Vero se l'errore descrive una perdita dell'adapter (M2.3): un guasto del
/// suo host — processo terminato, canale chiuso, frame ostile, messaggio
/// inatteso — oppure un rifiuto contestuale del catalogo, che nella lettura è
/// una sessione sconosciuta o ambigua o una revisione regressiva. In entrambi
/// i casi l'adapter non è più affidabile e l'hub lo perde, senza che l'errore
/// esca da `pump` o da un avvio come errore dell'hub.
fn is_adapter_fault(error: &HubError) -> bool {
    matches!(
        error,
        HubError::Host(_)
            | HubError::Lifecycle(LifecycleError::Host(_))
            | HubError::Registry(_)
            | HubError::StartNotInProgress { .. }
    )
}

/// Vero se l'errore rimprovera il chiamante e non l'adapter: un nome non
/// configurato oppure un adapter già in esecuzione, in quarantena o non
/// avviato. L'adapter non viene toccato e l'errore resta al chiamante.
fn is_caller_fault(error: &HubError) -> bool {
    matches!(
        error,
        HubError::UnknownAdapter
            | HubError::Lifecycle(LifecycleError::NotStarted)
            | HubError::Lifecycle(LifecycleError::Host(
                HostError::AlreadyRunning | HostError::Quarantined | HostError::NotRunning
            ))
    )
}

fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

impl From<NormalizerError> for HubError {
    fn from(error: NormalizerError) -> Self {
        Self::Normalizer(error)
    }
}

impl From<RequestError> for HubError {
    fn from(error: RequestError) -> Self {
        Self::Requests(error)
    }
}

impl From<JournalError> for HubError {
    fn from(error: JournalError) -> Self {
        Self::Journal(error)
    }
}

/// Nucleo dell'hub (M2.2). Possiede in modo esclusivo journal, catalogo,
/// richieste, autorizzazione, comandi, stream e adapter: non contiene lock né
/// thread e si usa da un solo proprietario (AD-029).
pub struct Hub {
    /// Adapter configurati, per nome. Dichiarati prima del journal: se l'hub
    /// viene abbandonato senza [`Hub::close`], i processi vengono terminati
    /// prima che il journal rilasci la radice.
    adapters: BTreeMap<String, AdapterLifecycle>,
    /// Adapter che hanno ricevuto un avviso di discovery dopo la loro ultima
    /// discovery (M5.1), per nome: la discovery di quell'adapter li rimuove.
    hinted: BTreeSet<String>,
    /// Controller registrati con il grant di autorizzazione.
    grants: BTreeMap<String, Grant>,
    /// Ammissioni in memoria delle richieste ancora decidibili. Si perdono
    /// alla riapertura: l'adapter deve ripresentare la richiesta.
    admissions: BTreeMap<RequestKey, Admission>,
    registry: Registry,
    requests: Requests,
    commands: Commands,
    authz: Authorizer,
    streams: HubStream,
    /// L'elenco dei progetti consentiti (N3, AD-059), di proprietà
    /// dell'hub: il solo posto dove un `projectId` diventa un `cwd`.
    projects: Projects,
    /// Avvii in corso, per identificativo di operazione (N3, AD-059):
    /// un'operazione `sessionStart` accettata dall'adapter il cui esito non è
    /// ancora arrivato. Vivi soltanto in questa istanza dell'hub: alla
    /// riapertura li chiude la riconciliazione dei comandi.
    starting: BTreeMap<OperationId, StartInProgress>,
    /// Eventi del log (D16) prodotti dall'hub e non ancora scritti (N3): chi
    /// lo supervisiona li ritira a giro concluso, mai mentre l'hub è impegnato.
    log_events: Vec<Event>,
    /// Prossimo numero dell'identificativo di un evento pubblicato.
    next_event: u64,
    /// Prossimo nonce di un ping di barriera.
    next_ping: u64,
    /// Prima scrittura fallita, finché l'hub non viene riaperto.
    fault: Option<String>,
    journal: Journal,
}

/// Un avvio in corso (N3, AD-059): l'operazione consegnata a un adapter, il
/// comando che l'ha chiesta e ciò che serve a chiuderla e a verificarne il
/// risultato — controller, agente, progetto, adapter e istanza. Il `cwd` e il
/// prompt non vi entrano: hanno già raggiunto l'adapter e non si conservano.
#[derive(Clone, Debug)]
struct StartInProgress {
    operation_id: OperationId,
    command_id: CommandId,
    controller_id: String,
    product_id: ProductId,
    project_id: ProjectId,
    /// Nome dell'adapter configurato, come compare nel log.
    adapter: String,
    /// Identità dichiarata nell'hello, a cui appartiene la sessione nata.
    instance: String,
}

/// Esito di una lettura degli adapter.
#[derive(Default)]
struct Drained {
    /// Messaggi letti e applicati. Un messaggio che il catalogo rifiuta e che
    /// fa perdere l'adapter non è stato applicato e non conta.
    applied: usize,
    /// Sessioni di cui la lettura, o una perdita avvenuta durante la lettura,
    /// ha pubblicato la vista.
    views: BTreeSet<TotumSessionId>,
}

/// Sessioni del catalogo di un adapter, in ordine di identificativo Totum.
fn adapter_sessions<'a>(
    registry: &'a Registry,
    adapter_instance_id: &'a str,
) -> impl Iterator<Item = &'a SessionRecord> + 'a {
    registry
        .sessions()
        .filter(move |record| record.adapter_instance_id == adapter_instance_id)
}

impl Hub {
    /// Apre l'hub su un journal già aperto e rifà il replay dei domini del
    /// catalogo, delle richieste e dei comandi; poi riconcilia i comandi e ne
    /// journala gli eventi. Non avvia gli adapter e non pubblica nulla negli
    /// stream: lo snapshot dopo la riapertura contiene esattamente gli eventi
    /// di prima. I cursori precedenti non valgono (AD-020, AD-029).
    pub fn open(
        journal: Journal,
        adapters: Vec<HubAdapter>,
        options: HubOptions,
    ) -> Result<Hub, HubError> {
        let mut slots = BTreeMap::new();
        for adapter in adapters {
            if slots.contains_key(&adapter.name) {
                return Err(HubError::DuplicateAdapter { name: adapter.name });
            }
            let host = AdapterHost::new(adapter.host);
            slots.insert(adapter.name, AdapterLifecycle::new(host));
        }

        let mut journal = journal;
        let mut registry = Registry::new();
        event_normalizer::replay(&journal, &mut registry).map_err(HubError::Normalizer)?;
        let mut requests = Requests::new();
        requests::replay(&journal, &mut requests).map_err(HubError::Requests)?;
        let mut commands = Commands::new();
        command_dispatch::replay(&journal, &mut commands).map_err(HubError::Dispatch)?;
        let reconciliation = commands.reconcile().map_err(HubError::Dispatch)?;
        for event in &reconciliation {
            command_dispatch::append(&mut journal, event).map_err(HubError::Dispatch)?;
        }
        // Gli identificativi degli eventi ripartono oltre l'ultima sequenza
        // del journal: non coincidono con quelli di una vita precedente,
        // perché ogni evento pubblicato occupa almeno un record.
        let next_event = journal
            .statistics()
            .map_err(HubError::Journal)?
            .high_water
            .saturating_add(1);

        Ok(Self {
            adapters: slots,
            hinted: BTreeSet::new(),
            grants: BTreeMap::new(),
            admissions: BTreeMap::new(),
            registry,
            requests,
            commands,
            authz: Authorizer::new(options.policy),
            streams: HubStream::new(),
            projects: options.projects,
            starting: BTreeMap::new(),
            log_events: Vec::new(),
            next_event,
            next_ping: 0,
            fault: None,
            journal,
        })
    }

    /// Avvia un adapter configurato: processo, handshake, discovery e
    /// collegamento di tutte le sessioni non concluse che la discovery dichiara.
    /// Restituisce quante sessioni ha collegato.
    ///
    /// Prima di restituire attende, con un ping, che l'adapter abbia scritto
    /// tutto ciò che i collegamenti hanno prodotto, e applica quei messaggi.
    /// Pubblica poi la vista di ogni sessione che la discovery o il
    /// collegamento hanno creato o modificato e di cui la lettura non ha già
    /// pubblicato la vista, anche a revisione zero: una sessione che la
    /// discovery ha appena creato e che al collegamento non ha prodotto alcun
    /// evento è visibile al controller senza aspettare la sua prima
    /// transizione, che pubblicherà la vista nuova.
    ///
    /// Un adapter che non parte, o che si perde durante l'avvio, non è un errore
    /// dell'hub (M2.3): l'hub lo perde e restituisce `Ok(0)`; la supervisione
    /// legge lo stato dell'host per sapere che il tentativo è fallito. Restano
    /// errori le precondizioni del chiamante — adapter sconosciuto o già in
    /// esecuzione — e le scritture fallite, che bloccano l'hub.
    pub fn start_adapter(&mut self, name: &str) -> Result<usize, HubError> {
        self.require_healthy()?;
        match self.start(name).and_then(|()| self.reconnect(name)) {
            Ok(attached) => Ok(attached),
            Err(error) => self.after_failure(name, error),
        }
    }

    /// Nuova discovery di un adapter `Ready`: la seconda metà di
    /// [`Hub::start_adapter`], che la riusa. Dichiara di nuovo le sessioni,
    /// collega quelle non concluse che non erano ancora collegate, attende con
    /// un ping ciò che i collegamenti hanno prodotto e pubblica le viste
    /// cambiate. Restituisce quante sessioni ha collegato. Una discovery che
    /// l'adapter non serve è una perdita, come un avvio fallito.
    ///
    /// È anche la risposta dell'hub a un avviso di discovery (M5.1): la
    /// discovery azzera il segno dell'adapter, e un avviso che l'adapter ha
    /// scritto dopo il risultato — prima del pong che chiude la barriera —
    /// viene letto dalla lettura finale e lo rialza.
    pub fn rediscover(&mut self, name: &str) -> Result<usize, HubError> {
        self.require_healthy()?;
        match self.reconnect(name) {
            Ok(attached) => Ok(attached),
            Err(error) => self.after_failure(name, error),
        }
    }

    /// Sessioni di una vita precedente che nessun adapter `Ready` sostiene
    /// (M2.3): journala `AdapterLost` per ogni istanza che ha sessioni non
    /// concluse e nessun adapter pronto con quell'identità in questo hub,
    /// pubblica le viste e restituisce quante sessioni sono cambiate.
    ///
    /// Lo stato journalato di una vita precedente non è attuale finché
    /// l'adapter non lo ridichiara: il daemon la chiama una volta subito dopo
    /// [`Hub::open`]. [`Hub::open`] non la chiama da sé, così la riapertura
    /// di M2.2 continua a non pubblicare nulla. Ripeterla è innocuo: una
    /// sessione già `unknown` con revisione d'origine zero non cambia più.
    pub fn mark_detached_unknown(&mut self) -> Result<usize, HubError> {
        self.require_healthy()?;
        let sustained: BTreeSet<String> = self
            .adapters
            .values()
            .filter(|lifecycle| lifecycle.state() == HostState::Ready)
            .filter_map(|lifecycle| {
                lifecycle
                    .identity()
                    .map(|identity| identity.adapter_instance_id.clone())
            })
            .collect();
        let detached: BTreeSet<String> = self
            .registry
            .sessions()
            .filter(|record| !record.is_ended())
            .map(|record| record.adapter_instance_id.clone())
            .filter(|instance| !sustained.contains(instance.as_str()))
            .collect();
        let mut views = BTreeSet::new();
        let mut changed = 0usize;
        for instance in &detached {
            changed += self.apply_loss(instance, &mut views)?;
        }
        Ok(changed)
    }

    /// Chiude come esito incerto le richieste che non sono arrivate a una
    /// conclusione e non hanno un'ammissione in memoria (C4, AD-037): sono
    /// quelle di una vita precedente che nessun adapter ha ripresentato.
    /// Le richieste riammesse da un adapter restano, perché la loro decisione
    /// è ancora possibile. Il daemon la chiama al primo giro di supervisione
    /// completato, quando ogni adapter configurato ha tentato l'avvio e quelli
    /// pronti hanno ripresentato le proprie richieste; journala gli eventi e
    /// pubblica le viste. Restituisce quante richieste ha chiuso.
    pub fn reconcile_requests(&mut self) -> Result<usize, HubError> {
        self.require_healthy()?;
        let unfinished: Vec<RequestKey> = self
            .requests
            .iter()
            .filter(|(key, record)| !record.is_concluded() && !self.admissions.contains_key(key))
            .map(|(key, _)| key.clone())
            .collect();
        let mut closed = 0;
        for key in unfinished {
            let event = self
                .requests
                .mark_outcome_unknown(&key)
                .map_err(HubError::Requests)?;
            self.commit_request(&event)?;
            closed += 1;
        }
        Ok(closed)
    }

    /// Applica al catalogo la perdita di un adapter configurato che non è più
    /// pronto (M2.3): journala `AdapterLost` per la sua istanza, pubblica la
    /// vista di ogni sessione cambiata e restituisce quante sessioni sono
    /// cambiate. È l'operazione idempotente con cui chi supervisiona l'hub fa
    /// arrivare al catalogo ogni passaggio da `Ready` a uno stato diverso:
    /// l'hub applica già la perdita dove vede l'host cambiare stato, quindi
    /// ripeterla trova sessioni già `unknown` e non scrive nulla.
    ///
    /// Un adapter ancora pronto, o che non ha mai completato l'handshake in
    /// questo hub e non ha un'istanza da perdere, non cambia nulla.
    pub fn mark_lost(&mut self, name: &str) -> Result<usize, HubError> {
        self.require_healthy()?;
        if self.adapter_state(name) == Some(HostState::Ready) {
            return Ok(0);
        }
        self.lose(name, &mut BTreeSet::new())
    }

    /// Generazione dell'host di un adapter configurato: avanza a ogni avvio,
    /// anche fallito, ed è zero prima del primo.
    pub fn adapter_generation(&self, name: &str) -> Option<u64> {
        self.adapters.get(name).map(AdapterLifecycle::generation)
    }

    /// Vero se la generazione corrente di un adapter configurato ha avviato
    /// il proprio processo (D16): distingue un avvio fallito prima del
    /// processo da un adapter partito e poi uscito.
    pub fn adapter_spawned(&self, name: &str) -> Option<bool> {
        self.adapters.get(name).map(AdapterLifecycle::spawned)
    }

    /// Legge e applica i messaggi disponibili degli adapter in esecuzione,
    /// finché non ce ne sono più o finché il budget non è esaurito. Almeno un
    /// giro di sondaggio viene sempre fatto. Scaduti i messaggi, chiude le
    /// richieste la cui scadenza è passata. Restituisce quanti messaggi ha
    /// applicato: un messaggio che il catalogo rifiuta e che fa perdere
    /// l'adapter non conta.
    ///
    /// Un avviso di discovery (M5.1) conta come applicato, perché segna
    /// l'adapter, ma `pump` non rifà da sé la discovery: la sua durata resta
    /// limitata dal budget, e rifarla spetta a chi possiede l'hub.
    ///
    /// Un adapter la cui lettura fallisce, o che il catalogo rifiuta, viene
    /// perso durante il giro: la lettura prosegue con gli altri adapter e
    /// l'esito resta `Ok`. Solo una scrittura fallita la interrompe.
    pub fn pump(&mut self, budget: Duration) -> Result<usize, HubError> {
        self.require_healthy()?;
        let running: Vec<String> = self
            .adapters
            .iter()
            .filter(|(_, lifecycle)| lifecycle.state() == HostState::Ready)
            .map(|(name, _)| name.clone())
            .collect();
        let deadline = Instant::now().checked_add(budget);
        let drained = self.drain(&running, deadline)?;
        self.expire_requests()?;
        Ok(drained.applied)
    }

    /// Journal dell'hub, esclusivo: è l'accesso riservato al thread dell'hub
    /// per le operazioni che devono scrivere con lo stesso journal del
    /// catalogo, come il commit del pairing (D12 P6).
    pub(crate) fn journal_mut(&mut self) -> &mut Journal {
        &mut self.journal
    }

    /// Ferma gli adapter e restituisce il journal, così che lo si possa
    /// riaprire nello stesso processo. Il catalogo non cambia.
    pub fn close(mut self) -> Result<Journal, HubError> {
        for lifecycle in self.adapters.values_mut() {
            lifecycle.stop().map_err(HubError::Lifecycle)?;
        }
        Ok(self.journal)
    }

    /// Ferma gli adapter senza restituire il journal. È ciò che fa chi
    /// supervisiona l'hub quando una scrittura lo ha bloccato: gli esiti degli
    /// arresti non cambiano più nulla, perché l'hub non riprenderà.
    pub(crate) fn stop_adapters(&mut self) {
        for name in self.adapters.keys().cloned().collect::<Vec<_>>() {
            self.stop_adapter(&name);
        }
    }

    /// Stato dell'host di un adapter configurato.
    pub fn adapter_state(&self, name: &str) -> Option<HostState> {
        self.adapters.get(name).map(AdapterLifecycle::state)
    }

    /// Nomi degli adapter configurati, in ordine di nome.
    pub fn adapter_names(&self) -> impl Iterator<Item = &str> {
        self.adapters.keys().map(String::as_str)
    }

    /// Vero se l'adapter configurato ha ricevuto un avviso di discovery (M5.1)
    /// dopo la sua ultima discovery: fino alla discovery successiva —
    /// [`Hub::rediscover`], quella periodica o il nuovo avvio dopo una perdita
    /// — c'è motivo di rifarla. L'avviso non concede nulla: si limita a
    /// accorciare l'attesa di una discovery che decide da sé il catalogo. Un
    /// nome non configurato non è mai segnato.
    pub fn is_hinted(&self, name: &str) -> bool {
        self.hinted.contains(name)
    }

    /// Adapter configurati che hanno ricevuto un avviso di discovery dopo la
    /// loro ultima discovery (M5.1), in ordine di nome. È una lettura: il
    /// segno si toglie la discovery dell'adapter, non questa chiamata, così
    /// chi la legge e non può ancora rifarla non perde l'avviso.
    pub fn hinted_adapters(&self) -> impl Iterator<Item = &str> {
        self.adapters
            .keys()
            .filter(|name| self.hinted.contains(*name))
            .map(String::as_str)
    }

    /// Sospensione attiva delle decisioni remote di un adapter, per istanza.
    pub fn suspension(&self, adapter_instance_id: &str) -> Option<Suspension> {
        self.authz.suspension(adapter_instance_id)
    }

    /// Tutte le sessioni del catalogo, in ordine di identificativo Totum.
    pub fn sessions(&self) -> impl Iterator<Item = &SessionRecord> {
        self.registry.sessions()
    }

    /// Sessione del catalogo che un adapter dichiara con quell'identificativo
    /// del runtime.
    pub fn session_for_provider(
        &self,
        adapter_instance_id: &str,
        provider_session_id: &str,
    ) -> Option<&SessionRecord> {
        self.registry
            .session_for_provider(adapter_instance_id, provider_session_id)
    }

    /// Richiesta per sessione Totum e identificativo del runtime.
    pub fn request(
        &self,
        session: &SessionId,
        request: &RequestId,
    ) -> Option<&requests::RequestRecord> {
        self.requests
            .get(&RequestKey::new(session.clone(), request.clone()))
    }

    /// Tutte le richieste note, in ordine di chiave.
    pub fn requests(&self) -> impl Iterator<Item = (&RequestKey, &requests::RequestRecord)> {
        self.requests.iter()
    }

    /// Stato corrente di un comando, dopo una disconnessione avvenuta fra
    /// invio e ack. È la consultazione senza chiamante, usata dalle prove.
    pub fn lookup(&self, command: &CommandId) -> CommandLookupResult {
        self.commands.lookup(command)
    }

    /// Stato corrente di un comando, ristretto al controller che lo ha
    /// registrato (M3.2): l'endpoint della superficie B consulta a nome di un
    /// controller, e la ricevuta di un comando appartiene soltanto a chi lo ha
    /// inviato. Per ogni altro controller l'esito è `notFound`.
    pub fn lookup_for(&self, controller: &str, command: &CommandId) -> CommandLookupResult {
        self.commands.lookup_for(controller, command)
    }

    /// Chiude uno stream perché la sua connessione è terminata, da una parte o
    /// dall'altra (M3.2). Il cursore resta valido: un client che riconnette lo
    /// può ripresentare. È un'operazione di memoria e non scrive nel journal.
    pub fn disconnect(&mut self, stream: StreamId) -> Result<(), HubError> {
        self.streams.disconnect(stream).map_err(HubError::from)
    }

    /// Battito di uno stream aperto (M3.2): ripete l'ultimo cursore consegnato
    /// e dichiara se restano eventi visibili oltre, senza emettere token nuovi
    /// e senza consegnare nulla.
    pub fn heartbeat(&mut self, stream: StreamId) -> Result<Heartbeat, HubError> {
        self.streams
            .heartbeat(&self.journal, stream)
            .map_err(HubError::from)
    }

    /// Registra un controller con i suoi grant. Dai grant ricava le
    /// destinazioni visibili negli stream e il grant di autorizzazione: le
    /// stesse destinazioni, i tipi di richiesta e la classe massima. La
    /// copertura è gerarchica (AD-031): `hub` copre ogni sessione, un progetto
    /// le proprie sessioni e una sessione soltanto se stessa.
    ///
    /// Una destinazione di sessione che il catalogo non ha è
    /// [`HubError::UnknownDestination`]: gli id Totum sono sequenziali, e un
    /// grant su un id futuro coprirebbe una sessione che nessuno ha ancora
    /// visto. `hub` e i progetti non si verificano. Ogni destinazione è
    /// verificata prima di qualunque mutazione, quindi una registrazione
    /// rifiutata non lascia traccia. Come ogni mutazione, la registrazione è
    /// rifiutata dopo [`HubError::Faulted`].
    pub fn register_controller(
        &mut self,
        id: &str,
        grants: ControllerGrants,
    ) -> Result<(), HubError> {
        self.require_healthy()?;
        if self.grants.contains_key(id) {
            return Err(HubError::DuplicateController);
        }
        self.check_destinations(&grants)?;
        let mut grant = Grant::new(id, grants.max_class);
        for destination in grants.destinations.iter().cloned() {
            grant = grant.with_destination(destination);
        }
        for kind in grants.kinds {
            grant = grant.with_kind(kind);
        }
        // N3 (AD-059): le azioni concesse entrano nel grant dell'hub.
        for action in &grants.actions {
            grant = grant.with_action(*action);
        }
        self.streams
            .register(id, streaming::Grants::new(grants.destinations))?;
        self.grants.insert(id.to_owned(), grant);
        Ok(())
    }

    /// Registra il controller o aggiorna i suoi grant se è già registrato
    /// (D13 P4).
    ///
    /// È il percorso del canale del controller: una riconnessione porta i
    /// grant correnti del registro, e una riduzione chiude gli stream aperti
    /// con `grantsChanged` come la primitiva di D9, senza registrare due volte
    /// lo stesso controller. Le destinazioni di sessione restano verificate
    /// come in [`Hub::register_controller`].
    pub fn sync_controller(&mut self, id: &str, grants: ControllerGrants) -> Result<(), HubError> {
        self.require_healthy()?;
        self.check_destinations(&grants)?;
        if !self.grants.contains_key(id) {
            return self.register_controller(id, grants);
        }
        let mut grant = Grant::new(id, grants.max_class);
        for destination in grants.destinations.iter().cloned() {
            grant = grant.with_destination(destination);
        }
        for kind in grants.kinds {
            grant = grant.with_kind(kind);
        }
        for action in &grants.actions {
            grant = grant.with_action(*action);
        }
        self.grants.insert(id.to_owned(), grant);
        self.streams
            .set_controller_grants(id, grants.destinations)
            .map_err(HubError::Stream)?;
        Ok(())
    }

    /// Le destinazioni di sessione dei grant devono esistere nel catalogo,
    /// per [`Hub::register_controller`] come per [`Hub::sync_controller`].
    fn check_destinations(&self, grants: &ControllerGrants) -> Result<(), HubError> {
        for destination in &grants.destinations {
            if let Destination::Session(session_id) = destination
                && self.registry.session_by_id(session_id).is_none()
            {
                return Err(HubError::UnknownDestination);
            }
        }
        Ok(())
    }

    /// Verifica che i grant possano applicarsi a un controller (AD-071) senza
    /// mutare nulla: la stessa regola di [`Hub::sync_controller`] — hub
    /// funzionante e destinazioni di sessione note al catalogo. È il controllo
    /// che precede la scrittura del registro quando i permessi di un telefono
    /// cambiano con il daemon acceso: un rifiuto qui lascia il registro
    /// intatto. Il controller non deve essere collegato: i grant si cambiano
    /// anche a telefono spento.
    pub fn check_controller_grants(&self, grants: &ControllerGrants) -> Result<(), HubError> {
        self.require_healthy()?;
        self.check_destinations(grants)
    }

    /// Toglie un controller dall'hub senza scrivere il journal (AD-071):
    /// nessun grant in memoria e gli stream chiusi. È ciò che segue a una
    /// modifica dei grant che il registro ha già accettato e l'hub non riesce
    /// ad applicare — il telefono resta senza accesso finché non si ricollega
    /// e rilegge il registro — e vale anche a hub bloccato. Vero se il
    /// controller era registrato.
    pub fn forget_controller(&mut self, id: &str) -> bool {
        let registered = self.grants.remove(id).is_some();
        self.streams.forget_controller(id) | registered
    }

    /// Snapshot coerente alla posizione corrente del journal, limitato ai
    /// grant correnti del controller.
    pub fn snapshot(&mut self, controller: &str) -> Result<Snapshot, HubError> {
        self.streams
            .snapshot(&self.journal, controller)
            .map_err(HubError::from)
    }

    /// Riprende da un cursore emesso da questa istanza.
    pub fn resume(
        &mut self,
        controller: &str,
        cursor: &streaming::Cursor,
    ) -> Result<Resume, HubError> {
        self.streams
            .resume(&self.journal, controller, cursor)
            .map_err(HubError::from)
    }

    /// Consegna gli eventi visibili successivi di uno stream aperto.
    pub fn poll(&mut self, stream: StreamId, limit: usize) -> Result<Poll, HubError> {
        self.streams
            .poll(&self.journal, stream, limit)
            .map_err(HubError::from)
    }

    /// Decisione di una richiesta, nell'ordine fissato da M2.2:
    ///
    /// 1. controller sconosciuto: [`HubError::UnknownController`];
    /// 2. il grant si verifica prima di ogni altra informazione su richiesta e
    ///    comando: una sessione fuori dalla copertura dei grant — `hub`, il
    ///    suo progetto o la sessione stessa (AD-031) — è `SessionNotGranted`;
    /// 3. un comando già registrato dallo stesso controller con lo stesso
    ///    identificativo restituisce la sua ricevuta, senza una seconda
    ///    consegna; un payload diverso, oppure lo stesso identificativo da un
    ///    altro controller, è un conflitto di idempotenza;
    /// 4. richiesta assente, o presente senza ammissione in memoria (dopo una
    ///    riapertura, finché l'adapter non la ripresenta): ricevuta `rejected`
    ///    con `targetUnavailable`, riprovabile;
    /// 5. richiesta non più decidibile: `alreadyResolved`, oppure
    ///    `requestExpired` se scaduta;
    /// 6. revisione o impronta diverse: `staleRevision`; tipo di decisione che
    ///    non corrisponde alla richiesta: `invalidPayload`; capability effettiva
    ///    mancante per la consegna: `unsupportedCapability`;
    /// 7. [`Authorizer::authorize`]: un rifiuto è [`HubError::Denied`];
    /// 8. la decisione si journala e si pubblica come `decided`, poi la consegna
    ///    raggiunge l'adapter con l'identificativo del runtime della sessione;
    /// 9. l'esito chiude la richiesta: `succeeded` in `applied`, `rejected` o
    ///    `failed` in `deliveryFailed`, un esito incerto in `outcomeUnknown`.
    ///
    /// I rifiuti dal punto 4 al punto 6 sono ricevute non registrate: non si
    /// journala nulla e la richiesta resta com'era. `stop` non ha una richiesta
    /// su cui decidere e riceve `unsupportedCapability`.
    pub fn submit(
        &mut self,
        controller: &str,
        submit: CommandSubmit,
    ) -> Result<CommandReceipt, HubError> {
        self.require_healthy()?;
        let grant = self
            .grants
            .get(controller)
            .ok_or(HubError::UnknownController)?;
        let now = unix_millis();

        // 2. La copertura della sessione precede ogni altra informazione. Il
        // progetto si legge dal catalogo: una sessione sconosciuta non è
        // coperta da `project:<p>` e resta coperta da `hub` e da `session:<s>`.
        // Un progetto che non si converte vale come assente: prima della
        // copertura il controller non deve distinguere un errore di catalogo
        // da `SessionNotGranted`.
        let project = self.session_project(&submit.session_id).ok().flatten();
        if !grant.covers_session(&submit.session_id, project.as_ref()) {
            return Err(HubError::Denied(AuthzError::SessionNotGranted));
        }

        if let Some(receipt) = self.commands.registered(&submit, controller)? {
            return Ok(receipt);
        }

        let CommandSubmit {
            command_id,
            session_id,
            expires_at_unix_ms,
            command,
        } = submit;
        let (request_id, request_revision, action_digest, confirmed, decision) = match &command {
            CommandBody::Approve {
                request_id,
                request_revision,
                action_digest,
                confirmed,
            } => (
                request_id,
                *request_revision,
                action_digest,
                *confirmed,
                Decision::Approve {
                    digest: action_digest.clone(),
                },
            ),
            CommandBody::Reject {
                request_id,
                request_revision,
                action_digest,
                confirmed,
                reason,
            } => (
                request_id,
                *request_revision,
                action_digest,
                *confirmed,
                Decision::Reject {
                    digest: action_digest.clone(),
                    reason: reason.clone(),
                },
            ),
            CommandBody::Reply {
                request_id,
                request_revision,
                action_digest,
                confirmed,
                text,
            } => (
                request_id,
                *request_revision,
                action_digest,
                *confirmed,
                Decision::Reply {
                    digest: action_digest.clone(),
                    text: text.clone(),
                },
            ),
            CommandBody::Stop => {
                return Ok(rejection(
                    &command_id,
                    ProtocolError::new(ErrorCode::UnsupportedCapability, false),
                ));
            }
        };
        let key = RequestKey::new(session_id.clone(), request_id.clone());

        let Some(record) = self.requests.get(&key) else {
            return Ok(rejection(
                &command_id,
                ProtocolError::new(ErrorCode::TargetUnavailable, true),
            ));
        };
        let (revision, digest, kind) = (
            record.revision(),
            record.descriptor().action.digest.clone(),
            record.descriptor().kind,
        );
        if !record.is_decidable() {
            let code = if record.state() == RequestState::Expired {
                ErrorCode::RequestExpired
            } else {
                ErrorCode::AlreadyResolved
            };
            return Ok(rejection(&command_id, ProtocolError::new(code, false)));
        }
        let expired = record
            .descriptor()
            .expires_at_unix_ms
            .is_some_and(|expires| expires <= now);
        if expired {
            // La scadenza è passata ma la chiusura arriva con il prossimo giro
            // di `pump`: nessuna decisione la prende nel frattempo.
            return Ok(rejection(
                &command_id,
                ProtocolError::new(ErrorCode::RequestExpired, false),
            ));
        }
        let Some(admission) = self.admissions.get(&key) else {
            return Ok(rejection(
                &command_id,
                ProtocolError::new(ErrorCode::TargetUnavailable, true),
            ));
        };
        if request_revision != revision || action_digest != &digest {
            return Ok(rejection(
                &command_id,
                ProtocolError::new(ErrorCode::StaleRevision, false),
            ));
        }
        if decision.kind() != kind {
            return Ok(rejection(
                &command_id,
                ProtocolError::invalid_payload("the decision kind does not match the request kind"),
            ));
        }
        let Some(session) = self.registry.session_by_id(&session_id) else {
            return Err(self.blocked(HubError::Inconsistent {
                detail: "la richiesta appartiene a una sessione che il catalogo non ha",
            }));
        };
        let delivery_capability = match kind {
            RequestKind::Approval => DECIDE_APPROVAL,
            RequestKind::Input => REPLY,
        };
        let capable = session
            .capabilities
            .iter()
            .any(|capability| capability.as_str() == delivery_capability);
        let runtime_session =
            SessionId::new(&session.provider_session_id).map_err(HubError::InvalidIdentifier)?;
        let adapter_instance = session.adapter_instance_id.clone();
        if !capable {
            return Ok(rejection(
                &command_id,
                ProtocolError::new(ErrorCode::UnsupportedCapability, false),
            ));
        }

        let authorization = self
            .authz
            .authorize(admission, grant, confirmed)
            .map_err(HubError::Denied)?;
        let submit = CommandSubmit {
            command_id,
            session_id,
            expires_at_unix_ms,
            command,
        };
        if expires_at_unix_ms.is_some_and(|expires| expires <= now) {
            // Scaduto all'arrivo: registrato come scaduto, come in D8, senza
            // operazioni e senza toccare la richiesta.
            return self.deliver(
                &authorization,
                submit,
                &adapter_instance,
                &runtime_session,
                now,
            );
        }

        let event = self
            .requests
            .decide(&key, request_revision, decision)
            .map_err(HubError::Requests)?;
        self.commit_request(&event)?;

        let receipt = self.deliver(
            &authorization,
            submit,
            &adapter_instance,
            &runtime_session,
            now,
        )?;
        let outcome = match receipt.state {
            CommandState::Succeeded => self.requests.mark_applied(&key),
            CommandState::Rejected | CommandState::Failed => {
                self.requests.mark_delivery_failed(&key)
            }
            CommandState::OutcomeUnknown => self.requests.mark_outcome_unknown(&key),
            CommandState::Submitted
            | CommandState::Accepted
            | CommandState::Dispatched
            | CommandState::Cancelled
            | CommandState::Expired => return Ok(receipt),
        };
        let event = outcome.map_err(HubError::Requests)?;
        self.commit_request(&event)?;
        Ok(receipt)
    }

    /// Avvia una sessione per conto di un controller (N3, AD-059), in
    /// quest'ordine:
    ///
    /// 1. controller sconosciuto: [`HubError::UnknownController`];
    /// 2. grant — copertura del progetto, poi l'azione e la classe massima —:
    ///    un rifiuto è [`HubError::Denied`] e non registra nulla;
    /// 3. comando già registrato: la ricevuta corrente, senza una seconda
    ///    operazione, oppure un conflitto di idempotenza;
    /// 4. progetto nell'elenco e prodotto risolto a un solo adapter `ready`
    ///    con `startTask` efficace e non sospeso: `invalidPayload`,
    ///    `targetUnavailable` e `unsupportedCapability` sono ricevute non
    ///    registrate, la sospensione è `Denied`;
    /// 5. conferma esplicita: `Denied(ConfirmationRequired)`, non registrata;
    /// 6. scaduto all'arrivo: `expired`, registrato; un altro avvio dello
    ///    stesso controller ancora in corso: `rateLimited`, non registrato;
    /// 7. `accepted` journalato, poi `sessionStart` all'adapter con il `cwd`
    ///    dell'elenco: `dispatched` oppure `rejected`, journalati. L'esito
    ///    non si attende: arriva con [`AdapterEvent::SessionStartResult`] e
    ///    `pump` lo applica.
    ///
    /// Il `cwd` è il solo percorso che lascia l'hub e va soltanto
    /// all'adapter: nel journal resta il digest del prompt, mai il testo.
    pub fn start_session(
        &mut self,
        controller: &str,
        start: StartSession,
    ) -> Result<CommandReceipt, HubError> {
        self.require_healthy()?;
        let grant = self
            .grants
            .get(controller)
            .ok_or(HubError::UnknownController)?;
        // 2. Il grant precede ogni informazione sul progetto e sull'adapter:
        // per chi non ha `hub`, un progetto sconosciuto e uno non concesso
        // hanno lo stesso rifiuto.
        if !grant.covers_project(&start.project_id) {
            return Err(HubError::Denied(AuthzError::ProjectNotGranted));
        }
        if !grant.permits(ControllerAction::StartSession) {
            return Err(HubError::Denied(AuthzError::ActionNotGranted));
        }
        if grant.max_class() < START_RISK {
            return Err(HubError::Denied(AuthzError::ClassAboveGrant {
                risk: START_RISK,
                granted: grant.max_class(),
            }));
        }
        // 3. Già registrato: ricevuta corrente oppure conflitto.
        if let Some(receipt) = self.commands.registered_start(&start, controller)? {
            return Ok(receipt);
        }
        let command_id = start.command_id.clone();
        // 4. Progetto dell'elenco e prodotto: rifiuti non registrati.
        let Some(project) = self.projects.get(start.project_id.as_str()) else {
            return Ok(refused(
                &command_id,
                ErrorCode::InvalidPayload,
                "projectNotListed",
                false,
            ));
        };
        let cwd = project.path.clone();
        let (name, instance) = match self.adapters_for(&start.product_id).as_slice() {
            [] => {
                return Ok(if self.product_is_ready(&start.product_id) {
                    refused(
                        &command_id,
                        ErrorCode::UnsupportedCapability,
                        "startTaskUnavailable",
                        true,
                    )
                } else {
                    refused(
                        &command_id,
                        ErrorCode::TargetUnavailable,
                        "productUnavailable",
                        true,
                    )
                });
            }
            [only] => only.clone(),
            _ => {
                return Ok(refused(
                    &command_id,
                    ErrorCode::InvalidPayload,
                    "productAmbiguous",
                    false,
                ));
            }
        };
        if let Some(suspension) = self.authz.suspension(&instance) {
            return Err(HubError::Denied(AuthzError::Suspended {
                reason: suspension.reason(),
            }));
        }
        // 5. La conferma esplicita: un avvio è sempre di classe `high`.
        let draft = StartDraft {
            command_id: command_id.clone(),
            product_id: start.product_id.clone(),
            project_id: start.project_id.clone(),
            prompt_digest: command_dispatch::prompt_digest(&start.prompt),
        };
        let authorization = self
            .authz
            .authorize_start(&instance, grant, &draft, start.confirmed)
            .map_err(HubError::Denied)?;
        // 6. Scaduto all'arrivo: registrato come `expired`, senza operazione.
        //    Poi il limite di un avvio in corso per controller.
        let now = unix_millis();
        let expired = start
            .expires_at_unix_ms
            .is_some_and(|expires| expires <= now);
        if !expired && self.commands.start_in_course(controller) {
            return Ok(refused(
                &command_id,
                ErrorCode::RateLimited,
                "startInProgress",
                true,
            ));
        }
        // 7. `accepted`, poi il `sessionStart`.
        self.deliver_start(&authorization, &name, &instance, start, &cwd, now)
    }

    /// Dove il controller può avviare una sessione (N3, AD-059): una voce per
    /// progetto dell'elenco coperto dal grant — `hub` oppure `project:<id>` —
    /// se il grant comprende l'azione e la classe `high`; altrimenti un
    /// elenco vuoto. `agents` sono gli agenti che un adapter `ready` può
    /// avviare, cioè quelli dei suoi runtime con `startTask` efficace, in
    /// ordine, distinti e al più 16. Nessun percorso, e nulla si journala.
    ///
    /// Le voci sono in ordine di `projectId` e al più 64; un elenco che non
    /// sta in un messaggio viene accorciato dal fondo — con un margine per
    /// l'involucro — e lo dichiara con `truncated`, come `logRecords`.
    pub fn list_projects(&self, controller: &str) -> Result<ProjectList, HubError> {
        let grant = self
            .grants
            .get(controller)
            .ok_or(HubError::UnknownController)?;
        let mut list = ProjectList {
            projects: Vec::new(),
            truncated: false,
        };
        // Per chi non ha l'azione, o non raggiunge la classe di un avvio,
        // l'authorizzatore non ammetterebbe nulla: l'elenco è vuoto.
        if grant.permits(ControllerAction::StartSession) && grant.max_class() >= START_RISK {
            let agents = self.startable_products()?;
            for project in self.projects.entries() {
                let project_id = ProjectId::new(project.project_id.as_str())
                    .map_err(HubError::InvalidIdentifier)?;
                if grant.covers_project(&project_id) {
                    list.projects.push(ProjectView {
                        project_id,
                        label: Some(project.label().to_owned()),
                        agents: agents.clone(),
                    });
                }
            }
            if list.projects.len() > MAX_LISTED_PROJECTS {
                list.projects.truncate(MAX_LISTED_PROJECTS);
                list.truncated = true;
            }
        }
        Ok(fit_project_list(list))
    }

    /// Consegna all'hub l'elenco dei progetti com'è rimasto scritto (N7,
    /// AD-059): è ciò che il thread dell'hub fa dopo aver cambiato
    /// `projects.json` dal canale amministrativo, così `listProjects` e
    /// `startSession` vedono la modifica senza riavvio. L'hub resta l'unico
    /// proprietario dell'elenco; un avvio in corso e le sessioni già nate
    /// conservano il progetto che avevano, e nulla si journala — l'evento
    /// `projectChanged` l'ha pubblicato la modifica.
    pub fn replace_projects(&mut self, projects: Projects) {
        self.projects = projects;
    }

    /// Eventi del log (D16) prodotti dall'hub e non ancora scritti (N3):
    /// l'esito degli avvii di sessione. Chi lo supervisiona li ritira a giro
    /// concluso e li affida al log fuori da ogni percorso che può bloccare
    /// l'hub. La chiamata li toglie: una seconda chiamata restituisce quelli
    /// prodotti nel frattempo.
    pub fn take_log_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.log_events)
    }

    /// Rifiuta ogni mutazione dopo una scrittura fallita.
    fn require_healthy(&self) -> Result<(), HubError> {
        match &self.fault {
            None => Ok(()),
            Some(detail) => Err(HubError::Faulted {
                detail: detail.clone(),
            }),
        }
    }

    /// Propaga un errore bloccando l'hub.
    fn blocked(&mut self, error: HubError) -> HubError {
        failed(&mut self.fault, error)
    }

    /// Propaga l'esito di una scrittura sul journal.
    fn committed<T, E>(&mut self, result: Result<T, E>) -> Result<T, HubError>
    where
        HubError: From<E>,
    {
        result.map_err(|error| self.blocked(HubError::from(error)))
    }

    /// Avvia il processo di un adapter `Stopped` e completa l'handshake.
    /// L'identità dichiarata nell'hello resta al ciclo di vita.
    fn start(&mut self, name: &str) -> Result<(), HubError> {
        let lifecycle = self
            .adapters
            .get_mut(name)
            .ok_or(HubError::UnknownAdapter)?;
        lifecycle.start().map_err(HubError::Lifecycle)
    }

    /// Discovery, collegamenti, barriera e prima lettura di un adapter pronto:
    /// la seconda metà di [`Hub::start_adapter`] e tutto [`Hub::rediscover`].
    /// Restituisce quante sessioni ha collegato.
    ///
    /// Collega le sessioni non concluse che la discovery dichiara e che non
    /// erano già collegate. Poi attende, con un ping, che l'adapter abbia
    /// scritto tutto ciò che i collegamenti hanno prodotto, e applica quei
    /// messaggi: se l'adapter si perde in questa lettura, la perdita è già
    /// stata applicata e registrata dalla lettura stessa. Pubblica infine la
    /// vista di ogni sessione che la discovery, il collegamento o la perdita
    /// hanno cambiato e di cui non è già stata pubblicata la vista.
    fn reconnect(&mut self, name: &str) -> Result<usize, HubError> {
        let instance = self
            .lifecycle_mut(name)?
            .identity()
            .map(|identity| identity.adapter_instance_id.clone())
            .ok_or(HubError::Lifecycle(LifecycleError::NotStarted))?;
        let before: BTreeMap<TotumSessionId, SessionRecord> =
            adapter_sessions(&self.registry, &instance)
                .map(|record| (record.id.clone(), record.clone()))
                .collect();
        let outcome = self.discover(name)?;

        let mut attached = 0usize;
        for session_id in &outcome.session_ids {
            let ended = self
                .registry
                .session_for_provider(&instance, session_id.as_str())
                .is_some_and(SessionRecord::is_ended);
            let linked = self.lifecycle_mut(name)?.is_attached(session_id);
            if ended || linked {
                continue;
            }
            self.lifecycle_mut(name)?
                .attach(session_id)
                .map_err(HubError::Lifecycle)?;
            attached += 1;
        }

        // Barriera: l'adapter risponde al ping soltanto dopo aver scritto
        // ciò che i collegamenti hanno prodotto, così la lettura che segue
        // trova già in coda gli eventi di ogni sessione collegata.
        self.next_ping = self.next_ping.wrapping_add(1);
        let nonce = self.next_ping;
        self.lifecycle_mut(name)?
            .check_health(nonce)
            .map_err(HubError::Lifecycle)?;

        // La lettura ha un tetto: un adapter che continua a scrivere non
        // blocca l'avvio, e il resto arriva con i giri successivi di `pump`.
        let only = [name.to_owned()];
        let limit = Instant::now().checked_add(RESPONSE_TIMEOUT);
        let drained = self.drain(&only, limit)?;
        for record in adapter_sessions(&self.registry, &instance)
            .cloned()
            .collect::<Vec<_>>()
        {
            let unchanged = before.get(&record.id) == Some(&record);
            if drained.views.contains(&record.id) || unchanged {
                continue;
            }
            self.publish_session_view(&record)?;
        }
        Ok(attached)
    }

    /// Esito di un avvio o di una discovery falliti. Le precondizioni del
    /// chiamante restano errori e non toccano l'adapter. Una scrittura che il
    /// journal non ha accettato blocca l'hub, come ogni mutazione: il processo
    /// viene fermato e l'errore resta al chiamante. Qualunque altro guasto
    /// dell'adapter è una perdita: l'hub lo perde e restituisce `Ok(0)`,
    /// perché non ha collegato nulla e la supervisione legge dallo stato
    /// dell'host se e quando riprovare.
    fn after_failure(&mut self, name: &str, error: HubError) -> Result<usize, HubError> {
        if is_caller_fault(&error) {
            return Err(error);
        }
        if involves_a_write(&error) {
            self.stop_adapter(name);
            return Err(self.blocked(error));
        }
        self.lose(name, &mut BTreeSet::new())?;
        Ok(0)
    }

    /// Chiede l'arresto di un adapter senza curarsi dell'esito: la decisione
    /// che lo riguarda è già presa (una perdita o un hub bloccato) e un errore
    /// dell'arresto non la cambierebbe.
    fn stop_adapter(&mut self, name: &str) {
        if let Some(lifecycle) = self.adapters.get_mut(name) {
            let _ = lifecycle.stop();
        }
    }

    /// Perde un adapter (M2.3): ne ferma il processo, journala `AdapterLost`
    /// per la sua istanza e pubblica la vista di ogni sessione cambiata. Una
    /// perdita senza istanza dichiarata — l'handshake non è stato completato —
    /// o che non cambia alcuna sessione non journala nulla. Restituisce quante
    /// sessioni sono cambiate.
    fn lose(
        &mut self,
        name: &str,
        views: &mut BTreeSet<TotumSessionId>,
    ) -> Result<usize, HubError> {
        // L'istanza si legge prima dell'arresto: l'arresto cooperativo entro
        // la grazia di D6 chiude il processo, ma l'identità che ha dichiarato
        // resta quella a cui appartengono le sessioni da segnare.
        let instance = self
            .adapters
            .get_mut(name)
            .ok_or(HubError::UnknownAdapter)?
            .identity()
            .map(|identity| identity.adapter_instance_id.clone());
        self.stop_adapter(name);
        let Some(instance) = instance else {
            return Ok(0);
        };
        self.apply_loss(&instance, views)
    }

    /// Applica al catalogo la perdita di un'istanza e la journala, se cambia
    /// qualcosa; pubblica la vista di ogni sessione cambiata.
    fn apply_loss(
        &mut self,
        instance: &str,
        views: &mut BTreeSet<TotumSessionId>,
    ) -> Result<usize, HubError> {
        // Un avvio in corso su quell'istanza non avrà mai un esito: si chiude
        // subito come incerto, anche se nessuna sessione cambia (N3).
        self.close_starts_of(instance)?;
        let before: BTreeMap<TotumSessionId, SessionRecord> =
            adapter_sessions(&self.registry, instance)
                .map(|record| (record.id.clone(), record.clone()))
                .collect();
        let Some(event) = self.registry.adapter_lost(instance) else {
            return Ok(0);
        };
        let written = event_normalizer::append(&mut self.journal, &event);
        self.committed(written)?;
        let mut changed = 0usize;
        for record in adapter_sessions(&self.registry, instance)
            .cloned()
            .collect::<Vec<_>>()
        {
            if before.get(&record.id) == Some(&record) {
                continue;
            }
            self.publish_session_view(&record)?;
            views.insert(record.id.clone());
            changed += 1;
        }
        Ok(changed)
    }

    /// Esegue una discovery. Lo snapshot si journala soltanto se cambia il
    /// catalogo (M2.3, AD-030): una discovery identica alla precedente non
    /// scrive nulla. La discovery è anche la risposta all'avviso di discovery
    /// (M5.1): il segno si toglie qui, prima che lo snapshot venga chiesto,
    /// così un avviso scritto dall'adapter durante la discovery resta
    /// pendente e produce una discovery successiva.
    fn discover(&mut self, name: &str) -> Result<DiscoveryOutcome, HubError> {
        let Self {
            journal,
            registry,
            adapters,
            hinted,
            fault,
            ..
        } = self;
        hinted.remove(name);
        let lifecycle = adapters.get_mut(name).ok_or(HubError::UnknownAdapter)?;
        lifecycle
            .discover(registry, journal)
            .map_err(|error| failed(fault, HubError::Lifecycle(error)))
    }

    fn lifecycle_mut(&mut self, name: &str) -> Result<&mut AdapterLifecycle, HubError> {
        self.adapters.get_mut(name).ok_or(HubError::UnknownAdapter)
    }

    /// Adapter in esecuzione che ha dichiarato quell'identificativo d'istanza.
    fn adapter_of(&self, adapter_instance_id: &str) -> Option<&AdapterLifecycle> {
        self.adapters.values().find(|lifecycle| {
            lifecycle
                .identity()
                .is_some_and(|identity| identity.adapter_instance_id == adapter_instance_id)
        })
    }

    /// Legge il prossimo messaggio già disponibile di un adapter in
    /// esecuzione, con l'identificativo della sua istanza. `None` se non ha
    /// nulla da leggere.
    fn next_event_of(&mut self, name: &str) -> Result<Option<(AdapterEvent, String)>, HubError> {
        let lifecycle = self
            .adapters
            .get_mut(name)
            .ok_or(HubError::UnknownAdapter)?;
        if lifecycle.state() != HostState::Ready {
            return Ok(None);
        }
        let Some(instance) = lifecycle
            .identity()
            .map(|identity| identity.adapter_instance_id.clone())
        else {
            return Ok(None);
        };
        match lifecycle.host_mut().next_adapter_event(Duration::ZERO) {
            Ok(event) => Ok(Some((event, instance))),
            Err(HostError::Timeout { .. }) => Ok(None),
            Err(error) => Err(HubError::Host(error)),
        }
    }

    /// Legge e applica i messaggi già disponibili degli adapter indicati, un
    /// messaggio per adapter a ogni giro. Senza scadenza continua finché non
    /// resta nulla; con una scadenza fa sempre almeno un giro e poi si ferma
    /// quando la scadenza è passata.
    ///
    /// Un adapter la cui lettura fallisce, o il cui messaggio è rifiutato dal
    /// catalogo con un errore contestuale, viene perso durante il giro: gli
    /// altri adapter continuano a essere letti e la lettura resta `Ok`. Le
    /// viste pubblicate dalla perdita si sommano a quelle della lettura. Un
    /// avviso di discovery (M5.1) è applicato quando segna il suo adapter.
    fn drain(&mut self, names: &[String], deadline: Option<Instant>) -> Result<Drained, HubError> {
        let mut drained = Drained::default();
        let mut active: Vec<&str> = names.iter().map(String::as_str).collect();
        loop {
            let mut read = false;
            let mut lost: Vec<&str> = Vec::new();
            for name in &active {
                let mut fault = false;
                match self.next_event_of(name) {
                    Ok(Some((event, instance))) => {
                        read = true;
                        match self.apply_event(name, &instance, event, &mut drained.views) {
                            Ok(()) => drained.applied += 1,
                            Err(error) if is_adapter_fault(&error) => fault = true,
                            Err(error) => return Err(error),
                        }
                    }
                    Ok(None) => {}
                    Err(error) if is_adapter_fault(&error) => fault = true,
                    Err(error) => return Err(error),
                }
                if fault {
                    lost.push(*name);
                }
            }
            for name in lost {
                self.lose(name, &mut drained.views)?;
                active.retain(|active| *active != name);
            }
            let expired = deadline.is_some_and(|limit| Instant::now() >= limit);
            if !read || expired {
                break;
            }
        }
        Ok(drained)
    }

    /// Applica all'hub un messaggio letto da un adapter: `name` è l'adapter
    /// configurato e `instance` l'identità che ha dichiarato nell'hello, a cui
    /// appartengono le sessioni del catalogo.
    fn apply_event(
        &mut self,
        name: &str,
        instance: &str,
        event: AdapterEvent,
        views: &mut BTreeSet<TotumSessionId>,
    ) -> Result<(), HubError> {
        match event {
            AdapterEvent::Session(event) => {
                if let Some(view) = self.apply_session_event(instance, event)? {
                    views.insert(view);
                }
            }
            AdapterEvent::RequestRaised(raised) => self.raise_request(instance, raised)?,
            AdapterEvent::RequestResolved(resolved) => self.resolve_request(instance, resolved)?,
            // L'avviso segna l'adapter e basta: il catalogo, il journal, gli
            // stream e la sospensione restano come sono, e `sessionIds` non
            // viene confrontato con nulla.
            AdapterEvent::DiscoveryHint(_) => {
                self.hinted.insert(name.to_owned());
            }
            // L'esito di un avvio (N3): si applica dopo la verifica di
            // provenienza, e la sessione nuova è pubblicata a revisione zero.
            AdapterEvent::SessionStartResult(result) => {
                if let Some(view) = self.apply_start_result(name, instance, result)? {
                    views.insert(view);
                }
            }
        }
        Ok(())
    }

    /// Applica un evento di sessione al catalogo come in D7: un duplicato non
    /// produce nulla. Se il catalogo cambia, journala l'evento e pubblica la
    /// vista della sessione. Restituisce la sessione di cui ha pubblicato la
    /// vista.
    fn apply_session_event(
        &mut self,
        instance: &str,
        event: SessionEvent,
    ) -> Result<Option<TotumSessionId>, HubError> {
        let provider = event.session_id.to_string();
        let Some(applied) = self
            .registry
            .apply_session_event(instance, event)
            .map_err(HubError::Registry)?
        else {
            return Ok(None);
        };
        let written = event_normalizer::append(&mut self.journal, &applied);
        self.committed(written)?;
        let Some(record) = self.registry.session_for_provider(instance, &provider) else {
            return Err(self.blocked(HubError::Inconsistent {
                detail: "la sessione dell'evento applicato non è nel catalogo",
            }));
        };
        let record = record.clone();
        self.publish_session_view(&record)?;
        Ok(Some(record.id))
    }

    /// Apre una richiesta del runtime. La provenienza si verifica prima: senza,
    /// l'adapter viene sospeso e la richiesta non si apre, non si journala e
    /// non si pubblica; nessuna chiave viene costruita con l'identificativo del
    /// runtime, perché solo il catalogo decide a quale sessione Totum
    /// appartiene una richiesta. Con provenienza verificata, una chiave nuova
    /// si apre; una chiave già nota non si riapre e, se è ancora decidibile e
    /// l'hub non ha l'ammissione in memoria, viene ammessa di nuovo senza eventi
    /// nuovi.
    fn raise_request(&mut self, instance: &str, raised: RequestRaised) -> Result<(), HubError> {
        let provenance = self.provenance(
            instance,
            &raised.session_id,
            &[receive_capability(raised.kind)],
        );
        let now = Instant::now();
        if !provenance.is_verified() {
            self.authz.suspend_for_provenance(instance, now);
            return Ok(());
        }
        let Some(record) = self
            .registry
            .session_for_provider(instance, raised.session_id.as_str())
        else {
            return Err(self.blocked(HubError::Inconsistent {
                detail: "provenienza verificata per una sessione che il catalogo non ha",
            }));
        };
        let session_id = SessionId::new(record.id.as_str()).map_err(HubError::InvalidIdentifier)?;
        // Il progetto della sessione accompanga la richiesta nell'ammissione:
        // con la sessione è l'ambito che i grant devono coprire (AD-031).
        let project = record_project(record)?;
        let key = RequestKey::new(session_id.clone(), raised.request_id.clone());

        if let Some(record) = self.requests.get(&key) {
            // Una richiesta già conclusa — per esempio riconciliata all'avvio
            // (C4, AD-037) — resta chiusa: l'ammissione non si ricrea e
            // l'adapter non riceve un rifiuto esplicito. È il limite
            // dichiarato dalla specifica di C4.
            if record.is_decidable() && !self.admissions.contains_key(&key) {
                let descriptor = record.descriptor().clone();
                self.admissions.insert(
                    key,
                    self.authz
                        .readmit(instance, descriptor, Some(project.clone())),
                );
            }
            return Ok(());
        }

        let draft = RequestDraft {
            request_id: raised.request_id,
            session_id,
            project: Some(project),
            session_revision: raised.session_revision,
            kind: raised.kind,
            action: raised.action,
            explanation: raised.explanation,
            expires_at_unix_ms: raised.expires_at_unix_ms,
            reported_risk: raised.reported_risk,
        };
        // La provenienza è verificata: `admit` classifica e al più sospende per
        // le discrepanze di classe, ma non rifiuta l'ammissione.
        let admission = self
            .authz
            .admit(instance, provenance, draft, now)
            .map_err(HubError::Denied)?;
        let descriptor = admission.request().clone();
        let event = self.requests.open(descriptor).map_err(HubError::Requests)?;
        self.commit_request(&event)?;
        self.admissions.insert(key, admission);
        Ok(())
    }

    /// Chiude una richiesta con l'esito comunicato dal runtime, con le stesse
    /// verifiche di provenienza dell'apertura: la sessione dichiarata deve
    /// essere nel catalogo per lo stesso adapter, collegata e avere la
    /// capability di ricezione del tipo della richiesta che chiude. Una
    /// richiesta ignota o già chiusa non ha nulla da chiudere.
    fn resolve_request(
        &mut self,
        instance: &str,
        resolved: RequestResolved,
    ) -> Result<(), HubError> {
        let Some(record) = self
            .registry
            .session_for_provider(instance, resolved.session_id.as_str())
        else {
            // La sessione dichiarata non è nel catalogo per questo adapter.
            self.authz.suspend_for_provenance(instance, Instant::now());
            return Ok(());
        };
        let session_id = SessionId::new(record.id.as_str()).map_err(HubError::InvalidIdentifier)?;
        let key = RequestKey::new(session_id, resolved.request_id);
        // La capability richiesta è quella del tipo della richiesta che si
        // chiude. Di una richiesta ignota o già chiusa il tipo non è noto, e
        // nulla viene chiuso: la provenienza richiede allora una qualunque
        // capability di ricezione, cioè la verifica che si faceva già.
        let provenance = match self.requests.get(&key) {
            Some(request) => self.provenance(
                instance,
                &resolved.session_id,
                &[receive_capability(request.descriptor().kind)],
            ),
            None => self.provenance(
                instance,
                &resolved.session_id,
                &[RECEIVE_APPROVAL, RECEIVE_INPUT],
            ),
        };
        if !provenance.is_verified() {
            self.authz.suspend_for_provenance(instance, Instant::now());
            return Ok(());
        }
        match self.requests.resolve_by_runtime(&key, resolved.resolution) {
            Ok(event) => self.commit_request(&event),
            Err(RequestError::UnknownRequest) | Err(RequestError::AlreadyResolved { .. }) => Ok(()),
            Err(error) => Err(HubError::Requests(error)),
        }
    }

    /// Provenienza di un messaggio con cui l'adapter parla di una sessione del
    /// runtime. È verificata soltanto se la sessione è nel catalogo per lo
    /// stesso adapter, è collegata e ha fra le capability effettive almeno una
    /// di quelle richieste dal messaggio (M2.2, AD-019).
    fn provenance(&self, instance: &str, session_id: &SessionId, required: &[&str]) -> Provenance {
        let Some(record) = self
            .registry
            .session_for_provider(instance, session_id.as_str())
        else {
            return Provenance::Unverified(ProvenanceFault::UnknownSession);
        };
        let linked = self.adapter_of(instance).is_some_and(|lifecycle| {
            lifecycle.is_attached(session_id)
                && required.iter().any(|capability| {
                    record
                        .capabilities
                        .iter()
                        .any(|effective| effective.as_str() == *capability)
                })
        });
        if linked {
            Provenance::Verified
        } else {
            Provenance::Unverified(ProvenanceFault::WrongRole)
        }
    }

    /// Journala una transizione di una richiesta e pubblica il nuovo stato.
    /// Una richiesta che si chiude lascia la memoria.
    fn commit_request(&mut self, event: &RequestEvent) -> Result<(), HubError> {
        let written = requests::append(&mut self.journal, event);
        self.committed(written)?;
        let key = event.key();
        self.publish_request(&key)?;
        let closed = matches!(
            event,
            RequestEvent::Applied { .. }
                | RequestEvent::OutcomeUnknown { .. }
                | RequestEvent::ResolvedByRuntime { .. }
                | RequestEvent::Expired { .. }
        );
        if closed {
            self.admissions.remove(&key);
        }
        Ok(())
    }

    /// Chiude le richieste ancora decidibili la cui scadenza è passata.
    fn expire_requests(&mut self) -> Result<(), HubError> {
        for event in self.requests.expire(unix_millis()) {
            self.commit_request(&event)?;
        }
        Ok(())
    }

    /// Gli adapter pronti che possono avviare il prodotto — con almeno un
    /// runtime che ha `startTask` efficace e lo serve —, con il nome
    /// configurato e l'identità della loro istanza (N3, AD-059).
    fn adapters_for(&self, product: &ProductId) -> Vec<(String, String)> {
        self.adapters
            .iter()
            .filter(|(_, lifecycle)| lifecycle.state() == HostState::Ready)
            .filter_map(|(name, lifecycle)| {
                let instance = lifecycle.identity()?.adapter_instance_id.as_str();
                self.serves(instance, product)
                    .then(|| (name.clone(), instance.to_owned()))
            })
            .collect()
    }

    /// Vero se un runtime dell'istanza serve il prodotto con `startTask`
    /// efficace: è la regola con cui un adapter può avviare (N3).
    fn serves(&self, instance: &str, product: &ProductId) -> bool {
        self.registry.runtimes().any(|runtime| {
            runtime.adapter_instance_id == instance
                && runtime.product_id == product.as_str()
                && has_start_task(runtime)
        })
    }

    /// Vero se un adapter pronto ha un runtime che serve il prodotto, con o
    /// senza `startTask`: distingue un agente che non c'è da uno che c'è ma
    /// non può avviare.
    fn product_is_ready(&self, product: &ProductId) -> bool {
        self.adapters
            .values()
            .filter(|lifecycle| lifecycle.state() == HostState::Ready)
            .filter_map(|lifecycle| lifecycle.identity())
            .any(|identity| {
                let instance = identity.adapter_instance_id.as_str();
                self.registry.runtimes().any(|runtime| {
                    runtime.adapter_instance_id == instance
                        && runtime.product_id == product.as_str()
                })
            })
    }

    /// Gli agenti che un adapter `ready` può avviare (N3): i prodotti dei
    /// suoi runtime con `startTask` efficace, in ordine, distinti e al più
    /// 16.
    fn startable_products(&self) -> Result<Vec<ProductId>, HubError> {
        let mut products: BTreeSet<String> = BTreeSet::new();
        for lifecycle in self
            .adapters
            .values()
            .filter(|lifecycle| lifecycle.state() == HostState::Ready)
        {
            let Some(identity) = lifecycle.identity() else {
                continue;
            };
            let instance = identity.adapter_instance_id.as_str();
            for runtime in self
                .registry
                .runtimes()
                .filter(|runtime| runtime.adapter_instance_id == instance)
            {
                if has_start_task(runtime) {
                    products.insert(runtime.product_id.clone());
                }
            }
        }
        products
            .into_iter()
            .take(MAX_PROJECT_AGENTS)
            .map(|product| ProductId::new(product).map_err(HubError::InvalidIdentifier))
            .collect()
    }

    /// Consegna l'avvio all'adapter (N3): `accepted` — o `expired` — è
    /// journalato, poi il `sessionStart`; `dispatched` e l'operazione in
    /// corso restano in memoria fino all'esito. Come per le decisioni, una
    /// consegna che lascia l'host non più pronto è una perdita, applicata
    /// qui dove l'hub la vede.
    fn deliver_start(
        &mut self,
        authorization: &StartAuthorization,
        name: &str,
        instance: &str,
        start: StartSession,
        cwd: &str,
        now_unix_ms: u64,
    ) -> Result<CommandReceipt, HubError> {
        let command_id = start.command_id.clone();
        let product_id = start.product_id.clone();
        let project_id = start.project_id.clone();
        let delivered = {
            let Self {
                journal,
                commands,
                adapters,
                ..
            } = self;
            let lifecycle = adapters.get_mut(name).ok_or(HubError::UnknownAdapter)?;
            command_dispatch::start(
                commands,
                journal,
                lifecycle.host_mut(),
                authorization,
                start,
                cwd,
                now_unix_ms,
            )
        };
        let receipt = match delivered {
            Ok(receipt) => receipt,
            Err(error) => {
                let error = self.blocked(HubError::Dispatch(error));
                if !involves_a_write(&error) && self.adapter_state(name) != Some(HostState::Ready) {
                    self.mark_lost(name)?;
                }
                return Err(error);
            }
        };
        let operation_id = self
            .commands
            .get(&command_id)
            .filter(|_| receipt.state == CommandState::Dispatched)
            .and_then(|record| record.operation_id().cloned());
        if let Some(operation_id) = operation_id {
            self.starting.insert(
                operation_id.clone(),
                StartInProgress {
                    operation_id,
                    command_id,
                    controller_id: authorization.controller_id().to_owned(),
                    product_id,
                    project_id,
                    adapter: name.to_owned(),
                    instance: instance.to_owned(),
                },
            );
        }
        Ok(receipt)
    }

    /// Applica l'esito di un avvio letto da `pump` (N3, AD-059) e pubblica la
    /// vista della sessione nuova, se ne è nata una.
    ///
    /// **Provenienza.** L'operazione deve essere in corso su quell'adapter;
    /// con un descrittore, questo deve nominare il progetto dell'operazione,
    /// un runtime di quell'adapter e una sessione che il catalogo non
    /// conosce già con altri riferimenti — una discovery può averla
    /// dichiarata identica, e allora non cambia nulla. Una violazione
    /// sospende le decisioni remote dell'adapter e chiude il comando come
    /// `outcomeUnknown` con `noAcknowledgement`, senza applicare il
    /// descrittore; un risultato per un'operazione che non è in corso fa
    /// perdere l'adapter.
    fn apply_start_result(
        &mut self,
        name: &str,
        instance: &str,
        result: SessionStartResult,
    ) -> Result<Option<TotumSessionId>, HubError> {
        let SessionStartResult {
            operation_id,
            outcome,
            session,
        } = result;
        let in_course =
            self.starting
                .remove(&operation_id)
                .ok_or_else(|| HubError::StartNotInProgress {
                    operation_id: operation_id.to_string(),
                })?;
        let command_id = in_course.command_id.clone();
        let provider = session
            .as_deref()
            .map(|descriptor| descriptor.session_id.clone());
        let mut declared: Option<(TotumSessionId, Option<RegistryEvent>)> = None;
        if let Some(descriptor) = session.as_deref() {
            let known_elsewhere = self
                .registry
                .session_for_provider(instance, descriptor.session_id.as_str())
                .is_some_and(|record| {
                    record.project_id != in_course.project_id.as_str()
                        || record.runtime_id != descriptor.runtime_id.as_str()
                        || record.execution_id != descriptor.execution.execution_id.as_str()
                });
            let runtime_foreign = self.registry.runtimes().any(|runtime| {
                runtime.runtime_id == descriptor.runtime_id.as_str()
                    && runtime.adapter_instance_id != instance
            });
            if descriptor.project_id != in_course.project_id || runtime_foreign || known_elsewhere {
                self.authz.suspend_for_provenance(instance, Instant::now());
                let uncertain = SessionStartOutcome::OutcomeUnknown {
                    reason: UnknownOutcomeReason::NoAcknowledgement,
                };
                let event =
                    self.commands
                        .mark_start_resolved(&command_id, None, uncertain.clone())?;
                self.commit_start(None, &event)?;
                self.log_start(&in_course, None, &uncertain);
                return Ok(None);
            }
            // L'host impara la sessione prima che entri nel catalogo, con la
            // stessa verifica delle capability dichiarate di una discovery: un
            // rifiuto perde l'adapter prima che qualcosa si journali.
            let lifecycle = self.lifecycle_mut(name)?;
            lifecycle
                .host_mut()
                .declare_session(&descriptor.session_id, &descriptor.declared_capabilities)
                .map_err(|error| HubError::Lifecycle(LifecycleError::Host(error)))?;
            let identity = lifecycle
                .identity()
                .cloned()
                .ok_or(HubError::Lifecycle(LifecycleError::NotStarted))?;
            let capabilities = lifecycle.capabilities().to_vec();
            // Un runtime e un progetto che mancano nascono qui: il runtime
            // senza capability proprie ha quelle dell'adapter, come uno che
            // omette il campo nella discovery; il progetto nasce senza
            // etichetta — quella del telefono viene dall'elenco locale, non
            // dal catalogo — così la discovery che lo ridichiara non cambia
            // nulla e non si journala.
            let runtime = RuntimeSnapshot {
                runtime_id: descriptor.runtime_id.to_string(),
                product_id: in_course.product_id.to_string(),
                technical_surface_id: identity.technical_surface_id.clone(),
                runtime_version: identity.adapter_version.clone(),
                state: RuntimeState::Available,
                declared_capabilities: Vec::new(),
            };
            let project = ProjectSnapshot {
                project_id: descriptor.project_id.to_string(),
                label: None,
            };
            let snapshot = SessionSnapshot {
                session_id: descriptor.session_id.to_string(),
                project_id: descriptor.project_id.to_string(),
                runtime_id: descriptor.runtime_id.to_string(),
                mode: descriptor.mode,
                state: descriptor.state,
                conversation_id: descriptor.conversation.conversation_id.to_string(),
                execution_id: descriptor.execution.execution_id.to_string(),
                declared_capabilities: descriptor.declared_capabilities.clone(),
                unavailable_capabilities: descriptor.unavailable_capabilities.clone(),
            };
            declared = Some(self.registry.declare_session(
                identity,
                capabilities,
                runtime,
                project,
                snapshot,
            ));
        }
        // La ricevuta nomina la sessione tutte le volte che l'adapter l'ha
        // dichiarata, anche quando una discovery l'aveva già resa nota e
        // nessun evento di catalogo si è scritto.
        let born = declared.as_ref().map(|(id, _)| id.clone());
        let session_id = born
            .as_ref()
            .map(|id| SessionId::new(id.as_str()))
            .transpose()
            .map_err(|error| self.unpublished_identifier(error))?;
        // Catalogo e comando si chiudono in un solo `append`: o entrambi o
        // nessuno.
        let event =
            self.commands
                .mark_start_resolved(&command_id, session_id.clone(), outcome.clone())?;
        self.commit_start(
            declared.as_ref().and_then(|(_, event)| event.as_ref()),
            &event,
        )?;
        self.log_start(&in_course, session_id.as_ref(), &outcome);
        if let (Some(born), Some(provider)) = (born, provider) {
            // Subito dopo, la sessione è collegata e vive come ogni altra.
            self.lifecycle_mut(name)?
                .attach(&provider)
                .map_err(HubError::Lifecycle)?;
            let Some(record) = self.registry.session(&born).cloned() else {
                return Err(self.blocked(HubError::Inconsistent {
                    detail: "la sessione dichiarata da un avvio non è nel catalogo",
                }));
            };
            // La vista si pubblica soltanto per una sessione appena creata: una
            // che una discovery ha già dichiarato l'ha già avuta, alla stessa
            // revisione zero.
            if declared.as_ref().is_some_and(|(_, event)| event.is_some()) {
                self.publish_session_view(&record)?;
                return Ok(Some(born));
            }
        }
        Ok(None)
    }

    /// Journala la chiusura di un avvio e, se c'è, la dichiarazione della
    /// sessione nata, in un solo `append`: o entrambi o nessuno.
    fn commit_start(
        &mut self,
        declared: Option<&RegistryEvent>,
        resolved: &command_dispatch::CommandEvent,
    ) -> Result<(), HubError> {
        let registry_payload = match declared {
            Some(event) => Some(
                event_normalizer::encode(event)
                    .map_err(|error| self.blocked(HubError::Normalizer(error)))?,
            ),
            None => None,
        };
        let command_payload = command_dispatch::encode(resolved)
            .map_err(|error| self.blocked(HubError::Dispatch(error)))?;
        let mut payloads: Vec<&[u8]> = Vec::with_capacity(2);
        if let Some(payload) = registry_payload.as_deref() {
            payloads.push(payload);
        }
        payloads.push(command_payload.as_slice());
        let written = self.journal.append(&payloads);
        self.committed(written.map(|_| ()))
    }

    /// Affida al log (D16) l'esito di un avvio, con controller, adapter,
    /// progetto e sessione: mai il percorso né il prompt.
    fn log_start(
        &mut self,
        start: &StartInProgress,
        session: Option<&SessionId>,
        outcome: &SessionStartOutcome,
    ) {
        let ids = SessionStartLog {
            controller: start.controller_id.clone(),
            adapter: start.adapter.clone(),
            project: start.project_id.to_string(),
            session: session.map(|session| session.to_string()),
        };
        let event = match outcome {
            SessionStartOutcome::Started => Event::SessionStarted(ids),
            SessionStartOutcome::Failed { .. } => Event::SessionStartFailed(ids),
            SessionStartOutcome::OutcomeUnknown { .. } => Event::SessionStartUncertain(ids),
        };
        self.log_events.push(event);
    }

    /// Chiude come `outcomeUnknown` con `connectionLost` gli avvii in corso
    /// su un'istanza il cui adapter è stato perso (N3): non avranno mai un
    /// esito, e non se ne inventa uno.
    fn close_starts_of(&mut self, instance: &str) -> Result<(), HubError> {
        let pending: Vec<StartInProgress> = self
            .starting
            .values()
            .filter(|start| start.instance == instance)
            .cloned()
            .collect();
        for start in pending {
            self.starting.remove(&start.operation_id);
            let event = self
                .commands
                .mark_outcome_unknown(&start.command_id, UnknownOutcomeReason::ConnectionLost)
                .map_err(HubError::Dispatch)?;
            let written = command_dispatch::append(&mut self.journal, &event);
            self.committed(written.map(|_| ()))?;
            let uncertain = SessionStartOutcome::OutcomeUnknown {
                reason: UnknownOutcomeReason::ConnectionLost,
            };
            self.log_start(&start, None, &uncertain);
        }
        Ok(())
    }

    /// Consegna un comando autorizzato all'adapter che possiede la sessione,
    /// verso l'identificativo del runtime.
    ///
    /// Se la consegna fallisce lasciando l'host non più pronto — per esempio
    /// un evento incoerente arrivato mentre l'host attendeva l'operazione mette
    /// fine alla generazione — l'adapter è perso qui, nel punto in cui l'hub
    /// vede lo stato cambiato (M2.3): la perdita arriva al catalogo senza
    /// aspettare la lettura successiva. L'errore della consegna resta quello.
    fn deliver(
        &mut self,
        authorization: &Authorization,
        submit: CommandSubmit,
        adapter_instance: &str,
        runtime_session: &SessionId,
        now_unix_ms: u64,
    ) -> Result<CommandReceipt, HubError> {
        let (name, delivered) = {
            let Self {
                journal,
                commands,
                adapters,
                ..
            } = self;
            let (name, lifecycle) = adapters
                .iter_mut()
                .find(|(_, lifecycle)| {
                    lifecycle
                        .identity()
                        .is_some_and(|identity| identity.adapter_instance_id == adapter_instance)
                })
                .ok_or_else(|| HubError::Lifecycle(LifecycleError::NotStarted))?;
            let delivered = command_dispatch::dispatch_to(
                commands,
                journal,
                lifecycle.host_mut(),
                authorization,
                submit,
                now_unix_ms,
                runtime_session,
            );
            (name.clone(), delivered)
        };
        let error = match delivered {
            Ok(receipt) => return Ok(receipt),
            Err(error) => self.blocked(HubError::Dispatch(error)),
        };
        // Una scrittura rifiutata ha già bloccato l'hub, che non scrive più:
        // l'adapter lo ferma chi lo supervisiona. Per ogni altro errore, un
        // host che non è più pronto è una perdita, applicata come in `pump`.
        if !involves_a_write(&error) && self.adapter_state(&name) != Some(HostState::Ready) {
            self.mark_lost(&name)?;
        }
        Err(error)
    }

    /// Pubblica lo stato corrente di una richiesta come `requestUpdate`, con
    /// la revisione corrente che il controller rimanda nella decisione e il
    /// progetto della sessione nell'evento (AD-031).
    fn publish_request(&mut self, key: &RequestKey) -> Result<(), HubError> {
        let Some(record) = self.requests.get(key) else {
            return Err(self.blocked(HubError::Inconsistent {
                detail: "la richiesta di cui pubblicare lo stato non è nota",
            }));
        };
        let update = RequestUpdate {
            request: record.descriptor().clone(),
            state: record.state(),
            revision: record.revision(),
        };
        let project = self
            .session_project(&key.session_id)
            .map_err(|error| self.blocked(error))?;
        self.publish(
            MessageType::RequestUpdate,
            ControllerMessage::RequestUpdate(update),
            Destination::session(key.session_id.clone()),
            project,
        )
    }

    /// Pubblica la vista di una sessione del catalogo come `sessionUpdate`.
    /// Porta identificatori Totum e i due riferimenti opachi al runtime
    /// (AD-038): conversazione ed esecuzione arrivano dal catalogo, dove la
    /// discovery le rende obbligatorie, e per una vista nuova ci sono sempre.
    /// Il prodotto è quello del runtime che possiede la sessione. Come ogni
    /// fallimento di una pubblicazione, che arriva dopo l'evento di catalogo
    /// già journalato, un identificatore che il contratto non accetta blocca
    /// l'hub. Il progetto della sessione viaggia anche nell'evento (AD-031),
    /// così la visibilità non consulta il catalogo.
    fn publish_session_view(&mut self, record: &SessionRecord) -> Result<(), HubError> {
        let record = record.clone();
        let Some(product_id) = self
            .registry
            .runtimes()
            .find(|runtime| {
                runtime.adapter_instance_id == record.adapter_instance_id
                    && runtime.runtime_id == record.runtime_id
            })
            .map(|runtime| runtime.product_id.clone())
        else {
            return Err(self.blocked(HubError::Inconsistent {
                detail: "la sessione del catalogo non ha un runtime",
            }));
        };
        let view = SessionView {
            session_id: SessionId::new(record.id.as_str())
                .map_err(|error| self.unpublished_identifier(error))?,
            product_id: ProductId::new(product_id.as_str())
                .map_err(|error| self.unpublished_identifier(error))?,
            project_id: record_project(&record).map_err(|error| self.blocked(error))?,
            revision: record.revision,
            mode: record.mode,
            state: record.state,
            conversation: Some(ConversationRef {
                conversation_id: ConversationId::new(record.conversation_id.as_str())
                    .map_err(|error| self.unpublished_identifier(error))?,
            }),
            execution: Some(ExecutionRef {
                execution_id: ExecutionId::new(record.execution_id.as_str())
                    .map_err(|error| self.unpublished_identifier(error))?,
            }),
            capabilities: record.capabilities.clone(),
            unavailable_capabilities: record.unavailable_capabilities.clone(),
            ended: record.ended,
        };
        let destination = Destination::session(view.session_id.clone());
        let project = view.project_id.clone();
        self.publish(
            MessageType::SessionUpdate,
            ControllerMessage::SessionUpdate(SessionUpdate { session: view }),
            destination,
            Some(project),
        )
    }

    /// Errore di identificatore nella costruzione di un documento da
    /// pubblicare: passa dallo stesso blocco degli altri errori di
    /// pubblicazione, perché l'evento di dominio che doveva annunciare è già
    /// nel journal.
    fn unpublished_identifier(&mut self, error: InvalidValue) -> HubError {
        self.blocked(HubError::InvalidIdentifier(error))
    }

    /// Progetto di una sessione del catalogo, come identificatore del
    /// contratto. `None` per una sessione che il catalogo non ha.
    fn session_project(&self, session_id: &SessionId) -> Result<Option<ProjectId>, HubError> {
        self.registry
            .session_by_id(session_id)
            .map(record_project)
            .transpose()
    }

    /// Pubblica un documento della superficie B nello stream di una
    /// destinazione. L'identificatore del documento coincide con quello
    /// dell'evento: unico per ogni pubblicazione e stabile, perché il journal
    /// lo conserva con l'evento. `project` è il progetto della sessione a cui
    /// il documento si riferisce e viaggia con l'evento (AD-031). Ogni errore,
    /// di identificatore come di codifica o di journal, blocca l'hub: la
    /// transizione che il documento annunciava è già stata journalata.
    fn publish(
        &mut self,
        message_type: MessageType,
        body: ControllerMessage,
        destination: Destination,
        project: Option<ProjectId>,
    ) -> Result<(), HubError> {
        let sequence = self.next_event;
        self.next_event = sequence.saturating_add(1);
        let id = format!("totum.event.{sequence}");
        let message = Message {
            envelope: Envelope::new(
                ApiSurface::Controller,
                ADMIN_SURFACE_VERSION,
                MessageId::new(id.clone()).map_err(|error| self.unpublished_identifier(error))?,
                message_type,
            ),
            body: Body::Controller(body),
        };
        let payload = totum_contract::encode(&message)
            .map_err(|error| self.blocked(HubError::Encode(error)))?;
        let event = StreamEvent {
            event_id: StreamEventId::new(id)
                .map_err(|error| self.blocked(HubError::Stream(error)))?,
            destination,
            project,
            payload,
        };
        let published = streaming::publish(&mut self.journal, &event);
        self.committed(published.map(|_| ()))
    }
}

#[cfg(test)]
impl Hub {
    /// Aggiunge un adapter il cui ciclo di vita è già avviato, senza processo:
    /// per le prove del crate che supervisionano adapter pronti senza avviare
    /// un binario.
    pub(crate) fn add_started_adapter(
        &mut self,
        name: String,
        lifecycle: AdapterLifecycle,
    ) -> Result<(), HubError> {
        if self.adapters.contains_key(&name) {
            return Err(HubError::DuplicateAdapter { name });
        }
        self.adapters.insert(name, lifecycle);
        Ok(())
    }
}

/// Progetto di una sessione del catalogo, come identificatore del contratto.
fn record_project(record: &SessionRecord) -> Result<ProjectId, HubError> {
    ProjectId::new(record.project_id.as_str()).map_err(HubError::InvalidIdentifier)
}

/// Ricevuta di un rifiuto che l'hub decide prima di registrare il comando.
fn rejection(command_id: &CommandId, error: ProtocolError) -> CommandReceipt {
    CommandReceipt {
        command_id: command_id.clone(),
        state: CommandState::Rejected,
        outcome: None,
        error: Some(error),
        session_id: None,
    }
}

/// Ricevuta di un rifiuto che l'hub decide prima di registrare un avvio (N3,
/// AD-059): `invalidPayload`, `targetUnavailable`, `unsupportedCapability` o
/// `rateLimited`, con il motivo redatto che distingue i casi.
fn refused(
    command_id: &CommandId,
    code: ErrorCode,
    detail: &'static str,
    retryable: bool,
) -> CommandReceipt {
    rejection(
        command_id,
        ProtocolError::new(code, retryable).with_detail(detail),
    )
}

/// Vero se il runtime del catalogo ha `startTask` efficace (N3, AD-059).
fn has_start_task(runtime: &RuntimeRecord) -> bool {
    runtime
        .capabilities
        .iter()
        .any(|capability| capability.as_str() == START_TASK)
}

/// Accorcia un `projectList` finché sta in un messaggio, togliendo dal fondo
/// e dichiarando `truncated` (N3, AD-059): con identificativi di 128 byte ed
/// etichette di 256 caratteri, 64 voci possono superare i 64 KiB. Resta
/// sempre almeno una voce, che da sola ci sta per i limiti del contratto.
fn fit_project_list(mut list: ProjectList) -> ProjectList {
    let budget = MAX_MESSAGE_BYTES - PROJECT_LIST_MARGIN;
    while list.projects.len() > 1
        && serde_json::to_vec(&list).is_ok_and(|bytes| bytes.len() > budget)
    {
        list.projects.pop();
        list.truncated = true;
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    /// Radice di prova temporanea sotto `target`, come le prove del journal.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let base = Path::new(env!("CARGO_MANIFEST_DIR"))
                .ancestors()
                .nth(2)
                .expect("radice del workspace")
                .join("target/hub-unit-tests");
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

    /// Journal aperto su una radice di prova.
    fn journal_on(root: &Path) -> Journal {
        let verified = crate::platform::prepare_root(root).expect("radice verificata");
        let locked = crate::platform::lock(verified).expect("lock della radice");
        Journal::open(locked.share()).expect("journal aperto").0
    }

    /// Hub aperto su un journal reale, senza adapter.
    fn hub_on_a_journal(root: &Path) -> Hub {
        Hub::open(journal_on(root), Vec::new(), HubOptions::default()).expect("hub aperto")
    }

    /// Il `kind` di un evento del catalogo, come nel journal.
    fn registry_kind(event: &crate::registry::RegistryEvent) -> String {
        serde_json::to_value(event).expect("evento serializzabile")["kind"]
            .as_str()
            .expect("kind")
            .to_owned()
    }

    /// Quante viste di una sessione compaiono nello snapshot del controller.
    fn views_of(hub: &mut Hub, controller: &str, session: &str) -> usize {
        hub.snapshot(controller)
            .expect("snapshot")
            .events
            .iter()
            .filter(|event| {
                serde_json::from_str::<serde_json::Value>(&event.payload).is_ok_and(|document| {
                    document["type"] == "sessionUpdate"
                        && document["session"]["sessionId"] == session
                })
            })
            .count()
    }

    #[test]
    fn only_a_failed_write_blocks_the_hub() {
        let mut fault = None;
        // Un errore dell'host o un rifiuto dell'autorizzazione non blocca:
        // journal e stato in memoria coincidono ancora.
        failed(&mut fault, HubError::Host(HostError::NotRunning));
        failed(
            &mut fault,
            HubError::Denied(AuthzError::ConfirmationRequired),
        );
        assert!(fault.is_none());

        // Una scrittura che il journal non ha accettato blocca, e resta la
        // prima causa anche se una seconda scrittura fallisce.
        failed(
            &mut fault,
            HubError::Requests(RequestError::Journal(JournalError::InvalidBatch)),
        );
        let first = fault.clone().expect("l'hub si è bloccato");
        assert!(first.contains("richieste: journal"), "{first}");
        failed(&mut fault, HubError::Journal(JournalError::InvalidPage));
        assert_eq!(fault.as_deref(), Some(first.as_str()));
    }

    #[test]
    fn an_identifier_the_contract_refuses_in_a_publication_blocks_the_hub() {
        // Come una codifica rifiutata: l'evento che il documento annunciava è
        // già nel journal e non si pubblica più niente sopra.
        let mut fault = None;
        failed(
            &mut fault,
            HubError::InvalidIdentifier(InvalidValue {
                field: "MessageId",
                reason: "must not be empty",
            }),
        );
        let detail = fault.as_deref().expect("l'hub si è bloccato");
        assert!(detail.contains("identificatore non valido"), "{detail}");
        assert!(detail.contains("MessageId"), "{detail}");
    }

    #[test]
    fn a_blocked_hub_refuses_to_register_a_controller_and_leaves_nothing_behind() {
        let scratch = Scratch::new();
        let mut hub = hub_on_a_journal(&scratch.root());
        hub.register_controller("first", ControllerGrants::none())
            .expect("controller registrato");

        // Una scrittura rifiutata blocca l'hub: anche la registrazione, che è
        // una mutazione, viene rifiutata.
        assert!(matches!(
            hub.blocked(HubError::Journal(JournalError::InvalidBatch)),
            HubError::Journal(_)
        ));
        assert!(matches!(
            hub.register_controller("second", ControllerGrants::none()),
            Err(HubError::Faulted { .. })
        ));
        assert!(
            matches!(hub.snapshot("second"), Err(HubError::UnknownController)),
            "la registrazione rifiutata non lascia traccia"
        );
        // Le letture non sono mutazioni e restano possibili.
        hub.snapshot("first").expect("le letture restano ammesse");
        drop(hub);
    }

    /// AD-071: i grant si verificano senza mutare nulla — una destinazione di
    /// sessione che il catalogo non ha è rifiutata dal controllo e da
    /// `sync_controller`, che non lascia traccia — e un controller che l'hub
    /// non può più servire si dimentica: nessun grant, stream chiusi, nessuna
    /// lettura, anche a hub bloccato.
    #[test]
    fn grants_are_checked_before_writing_and_a_controller_can_be_forgotten() {
        let scratch = Scratch::new();
        let mut hub = hub_on_a_journal(&scratch.root());
        hub.register_controller("phone", ControllerGrants::none())
            .expect("controller registrato");
        let good = ControllerGrants::with_destinations(
            totum_contract::RiskClass::High,
            [Destination::hub()],
        );
        hub.check_controller_grants(&good)
            .expect("grant applicabili");
        // Un telefono non collegato si controlla lo stesso: i permessi si
        // cambiano anche a telefono spento.
        hub.check_controller_grants(&ControllerGrants::none())
            .expect("un controller sconosciuto all'hub non è un ostacolo");

        let unknown_session: SessionId = "session-1".parse().expect("sessione");
        let mut unknown = good.clone();
        unknown.destinations = BTreeSet::from([Destination::session(unknown_session)]);
        assert!(matches!(
            hub.check_controller_grants(&unknown),
            Err(HubError::UnknownDestination)
        ));
        assert!(matches!(
            hub.sync_controller("phone", unknown.clone()),
            Err(HubError::UnknownDestination)
        ));
        assert_eq!(
            hub.streams
                .grants("phone")
                .map(|grants| grants.destinations().clone()),
            Some(BTreeSet::new()),
            "un rifiuto non lascia traccia"
        );

        hub.sync_controller("phone", good.clone())
            .expect("grant applicati");
        let snapshot = hub.snapshot("phone").expect("snapshot");
        assert!(hub.forget_controller("phone"));
        assert!(
            !hub.forget_controller("phone"),
            "dimenticare due volte non è un errore"
        );
        assert!(
            matches!(
                hub.poll(snapshot.stream, 8),
                Err(HubError::Stream(StreamError::Closed(_)))
            ),
            "lo stream aperto è chiuso"
        );
        assert!(matches!(
            hub.snapshot("phone"),
            Err(HubError::UnknownController)
        ));
        // Registrato di nuovo dai grant del registro, torna a essere servito.
        hub.register_controller("phone", good.clone())
            .expect("registrato di nuovo");
        hub.snapshot("phone")
            .expect("snapshot dopo la registrazione");

        // A hub bloccato il controllo rifiuta — nulla si scrive — e il
        // controller si dimentica lo stesso.
        assert!(matches!(
            hub.blocked(HubError::Journal(JournalError::InvalidBatch)),
            HubError::Journal(_)
        ));
        assert!(matches!(
            hub.check_controller_grants(&good),
            Err(HubError::Faulted { .. })
        ));
        assert!(hub.forget_controller("phone"));
    }

    /// La riconciliazione all'avvio (C4, AD-037) chiude soltanto le richieste
    /// senza ammissione in memoria: una rimessa da un adapter resta decidibile.
    #[test]
    fn the_startup_reconciliation_leaves_the_requests_an_adapter_re_admitted() {
        let scratch = Scratch::new();
        let mut hub = hub_on_a_journal(&scratch.root());
        let session_id: SessionId = "session-1".parse().expect("sessione");
        let draft = |request_id: &str| RequestDraft {
            request_id: request_id.parse().expect("richiesta"),
            session_id: session_id.clone(),
            project: None,
            session_revision: 1,
            kind: RequestKind::Approval,
            action: totum_contract::surface_b::StructuredAction {
                description: "Run the project test suite".to_owned(),
                digest: "0123456789abcdef0123456789abcdef"
                    .parse()
                    .expect("impronta"),
            },
            explanation: None,
            expires_at_unix_ms: None,
            reported_risk: None,
        };
        let open = |hub: &mut Hub, request_id: &str, re_admitted: bool| {
            let admission = hub
                .authz
                .admit(
                    "ref.adapter",
                    Provenance::Verified,
                    draft(request_id),
                    Instant::now(),
                )
                .expect("ammessa");
            let key = RequestKey::new(session_id.clone(), request_id.parse().expect("richiesta"));
            let event = hub
                .requests
                .open(admission.request().clone())
                .expect("apertura");
            hub.commit_request(&event).expect("journal");
            if re_admitted {
                hub.admissions.insert(key.clone(), admission);
            }
            key
        };
        let adopted = open(&mut hub, "request-adopted", true);
        let orphan = open(&mut hub, "request-orphan", false);

        assert_eq!(hub.reconcile_requests().expect("riconciliazione"), 1);
        assert_eq!(
            hub.requests.get(&adopted).expect("richiesta").state(),
            RequestState::Pending,
            "una richiesta rimessa dall'adapter resta decidibile"
        );
        assert_eq!(
            hub.requests.get(&orphan).expect("richiesta").state(),
            RequestState::OutcomeUnknown
        );
        assert_eq!(hub.reconcile_requests().expect("seconda"), 0);
        drop(hub);
    }

    #[test]
    fn a_refusal_is_a_receipt_the_contract_accepts() {
        let receipt = rejection(
            &CommandId::new("cmd.one").expect("comando"),
            ProtocolError::new(ErrorCode::StaleRevision, false),
        );
        assert_eq!(receipt.state, CommandState::Rejected);
        assert!(receipt.outcome.is_none());
        assert_eq!(
            receipt.error.as_ref().map(|error| error.code),
            Some(ErrorCode::StaleRevision)
        );
        let message = Message {
            envelope: Envelope::new(
                ApiSurface::Controller,
                ADMIN_SURFACE_VERSION,
                MessageId::new("receipt").expect("identificatore"),
                MessageType::CommandReceipt,
            ),
            body: Body::Controller(ControllerMessage::CommandReceipt(receipt)),
        };
        assert!(totum_contract::encode(&message).is_ok());
    }

    /// Una discovery dichiara la sessione nata prima che il risultato arrivi
    /// (N3): il risultato chiude il comando con il `sessionId` di quella
    /// sessione, non scrive alcun evento di catalogo, non ripubblica la vista e
    /// non perde l'adapter.
    #[test]
    fn a_result_for_a_session_a_discovery_already_declared_closes_the_command_without_writing() {
        use crate::adapter_host::{FakeDiscovery, HostState, fake_adapter_with};
        use crate::administration::{Projects, resolve_directory};
        use crate::controller_registry::ControllerGrants;
        use crate::event_normalizer::{self, Decoded};
        use crate::journal::Position;
        use crate::lifecycle::AdapterLifecycle;
        use totum_contract::surface_b::ControllerAction;
        use totum_contract::surface_b::{CommandLookupOutcome, RiskClass, StartSession};
        use totum_contract::surface_c::{
            ProjectDescriptor, RuntimeInstance, RuntimeState, SessionMode,
        };

        // Il progetto dell'elenco è una cartella vera della piattaforma
        // corrente, sorella della radice di stato.
        let scratch = Scratch::new();
        let folder = scratch.root().parent().expect("cartella").join("progetto");
        std::fs::create_dir(&folder).expect("cartella di prova");
        let project = resolve_directory(folder.to_str().expect("percorso UTF-8"), Some("Prova"))
            .expect("progetto dell'elenco");
        let mut projects = Projects::empty();
        projects.add(project.clone()).expect("elenco");
        let mut hub = Hub::open(
            journal_on(&scratch.root()),
            Vec::new(),
            HubOptions {
                projects,
                ..HubOptions::default()
            },
        )
        .expect("hub aperto");
        let capabilities: Vec<totum_contract::ids::CapabilityId> = ["readStatus", "startTask"]
            .iter()
            .map(|name| name.parse().expect("capability"))
            .collect();
        let discovery = FakeDiscovery {
            runtimes: vec![RuntimeInstance {
                runtime_id: "rt.one".parse().expect("runtime"),
                product_id: "reference".parse().expect("prodotto"),
                technical_surface_id: "synthetic".parse().expect("superficie"),
                runtime_version: "0.1.0".to_owned(),
                state: RuntimeState::Available,
                declared_capabilities: capabilities.clone(),
            }],
            projects: vec![ProjectDescriptor {
                project_id: "proj.one".parse().expect("progetto"),
                label: None,
            }],
            sessions: Vec::new(),
        };
        let (host, _peer) = fake_adapter_with("ref.start", capabilities, discovery);
        let lifecycle = AdapterLifecycle::started(host).expect("adapter di prova avviato");
        hub.add_started_adapter("ref".to_owned(), lifecycle)
            .expect("adapter installato");
        assert_eq!(hub.rediscover("ref").expect("discovery"), 0);
        let mut grants = ControllerGrants::with_destinations(RiskClass::High, [Destination::hub()]);
        grants.actions.insert(ControllerAction::StartSession);
        hub.register_controller("controller-1", grants)
            .expect("controller registrato");
        assert_eq!(
            hub.list_projects("controller-1")
                .expect("elenco")
                .projects
                .len(),
            1,
            "l'adapter di prova può avviare `reference`"
        );

        // L'avvio è consegnato; l'esito resta nella coda dell'host, dove la
        // lettura che segue la discovery lo trova e lo parcheggia.
        let start = StartSession {
            command_id: "cmd.start-1".parse().expect("comando"),
            product_id: "reference".parse().expect("prodotto"),
            project_id: project.project_id.parse().expect("progetto"),
            prompt: "Spiega cosa cambia".to_owned(),
            confirmed: true,
            expires_at_unix_ms: None,
        };
        let receipt = hub.start_session("controller-1", start).expect("avvio");
        assert_eq!(receipt.state, CommandState::Dispatched, "{receipt:?}");
        assert_eq!(hub.rediscover("ref").expect("discovery"), 1);
        // La discovery ha già creato la sessione: è la prima del catalogo,
        // perché quello dell'adapter di prova non ne dichiarava alcuna.
        let declared_id = hub
            .session_for_provider("ref.start", "sess.started.1")
            .expect("la discovery ha dichiarato la sessione nata")
            .id
            .as_str()
            .to_owned();
        assert_eq!(declared_id, "totum.session.1");
        assert_eq!(
            views_of(&mut hub, "controller-1", &declared_id),
            1,
            "la discovery ha pubblicato la vista"
        );
        // Il risultato parcheggiato è stato letto e applicato dalla lettura
        // che chiude la discovery: nulla resta in coda.
        assert_eq!(hub.pump(Duration::ZERO).expect("lettura"), 0);

        // Il comando è concluso con l'identificatore della sessione che la
        // discovery aveva già dichiarato; la vista non è ripubblicata.
        let receipt = match hub.lookup(&"cmd.start-1".parse().expect("comando")).result {
            CommandLookupOutcome::Found { receipt } => receipt,
            CommandLookupOutcome::NotFound => panic!("comando registrato"),
        };
        assert_eq!(receipt.state, CommandState::Succeeded, "{receipt:?}");
        assert_eq!(
            receipt.session_id.as_ref().map(|id| id.as_str()),
            Some(declared_id.as_str())
        );
        assert_eq!(views_of(&mut hub, "controller-1", &declared_id), 1);
        let record = hub
            .session_for_provider("ref.start", "sess.started.1")
            .expect("sessione nel catalogo")
            .clone();
        assert_eq!(record.project_id, project.project_id);
        assert_eq!(record.mode, SessionMode::Managed);
        assert_eq!(hub.adapter_state("ref"), Some(HostState::Ready));
        assert_eq!(hub.suspension("ref.start"), None);

        // Nel catalogo soltanto discovery: la sessione l'ha creata la
        // discovery e il risultato non ha scritto nulla.
        let journal = hub.close().expect("hub chiuso");
        let stats = journal.statistics().expect("statistiche");
        let mut position = Position::new(stats.epoch, stats.floor);
        let mut kinds = Vec::new();
        while position.seq < stats.high_water {
            let page = journal.read_from(position, 16).expect("pagina");
            assert!(
                !page.events.is_empty(),
                "una pagina sotto l'high-water non è vuota"
            );
            for event in &page.events {
                if let Ok(Decoded::Event(event)) = event_normalizer::decode(&event.payload) {
                    kinds.push(registry_kind(&event));
                }
                position.seq = event.sequence;
            }
        }
        assert_eq!(
            kinds,
            ["discovery", "discovery"],
            "nessun evento `sessionDeclared`"
        );
    }

    /// Da N7 il thread dell'hub consegna all'hub l'elenco com'è rimasto
    /// scritto (AD-059): `listProjects` e `startSession` vedono subito la
    /// cartella aggiunta, e quella tolta non si avvia più, senza riavvio e
    /// senza scrivere nulla nel catalogo.
    #[test]
    fn a_replaced_project_list_is_seen_at_once_by_listing_and_starting() {
        use crate::administration::{Projects, resolve_directory};
        use crate::controller_registry::ControllerGrants;
        use totum_contract::error::ErrorCode;
        use totum_contract::surface_b::{CommandState, ControllerAction, RiskClass, StartSession};

        // Due cartelle vere della piattaforma corrente, sorelle della radice.
        let scratch = Scratch::new();
        let parent = scratch.root().parent().expect("cartella").to_path_buf();
        let folder = |name: &str| {
            let path = parent.join(name);
            std::fs::create_dir(&path).expect("cartella di prova");
            resolve_directory(path.to_str().expect("percorso UTF-8"), None)
                .expect("progetto dell'elenco")
        };
        let first = folder("primo");
        let second = folder("secondo");
        let mut listed = Projects::empty();
        listed.add(first.clone()).expect("elenco");
        let mut hub = Hub::open(
            journal_on(&scratch.root()),
            Vec::new(),
            HubOptions {
                projects: listed,
                ..HubOptions::default()
            },
        )
        .expect("hub aperto");
        let mut grants = ControllerGrants::with_destinations(RiskClass::High, [Destination::hub()]);
        grants.actions.insert(ControllerAction::StartSession);
        hub.register_controller("controller-1", grants)
            .expect("controller registrato");
        let start = |command: &str, project: &crate::administration::Project| StartSession {
            command_id: command.parse().expect("comando"),
            product_id: "reference".parse().expect("prodotto"),
            project_id: project.project_id.parse().expect("progetto"),
            prompt: "Spiega cosa cambia".to_owned(),
            confirmed: true,
            expires_at_unix_ms: None,
        };
        let ids = |hub: &Hub| -> Vec<String> {
            hub.list_projects("controller-1")
                .expect("elenco")
                .projects
                .into_iter()
                .map(|view| view.project_id.to_string())
                .collect()
        };

        // Prima della consegna la seconda cartella non è nell'elenco: un
        // avvio da lì è `invalidPayload`, la prima passa il controllo
        // dell'elenco e si ferma all'adapter, che qui non c'è.
        assert_eq!(ids(&hub), [first.project_id.as_str()]);
        let refused = hub
            .start_session("controller-1", start("cmd.before", &second))
            .expect("ricevuta");
        assert_eq!(refused.state, CommandState::Rejected, "{refused:?}");
        assert_eq!(
            refused.error.as_ref().map(|error| error.code),
            Some(ErrorCode::InvalidPayload)
        );

        // L'elenco com'è scritto dopo l'aggiunta: lo vede subito.
        let mut written = Projects::empty();
        written.add(first.clone()).expect("elenco");
        written.add(second.clone()).expect("elenco");
        hub.replace_projects(written);
        let mut expected = [first.project_id.as_str(), second.project_id.as_str()];
        expected.sort();
        assert_eq!(ids(&hub), expected);
        let receipt = hub
            .start_session("controller-1", start("cmd.added", &second))
            .expect("ricevuta");
        assert_eq!(receipt.state, CommandState::Rejected, "{receipt:?}");
        assert_eq!(
            receipt.error.as_ref().map(|error| error.code),
            Some(ErrorCode::TargetUnavailable),
            "la cartella è dell'elenco: manca soltanto l'adapter"
        );

        // E dopo la rimozione della prima: non si avvia più.
        let mut written = Projects::empty();
        written.add(second.clone()).expect("elenco");
        hub.replace_projects(written);
        assert_eq!(ids(&hub), [second.project_id.as_str()]);
        let refused = hub
            .start_session("controller-1", start("cmd.removed", &first))
            .expect("ricevuta");
        assert_eq!(refused.state, CommandState::Rejected, "{refused:?}");
        assert_eq!(
            refused.error.as_ref().map(|error| error.code),
            Some(ErrorCode::InvalidPayload)
        );

        // Nulla di tutto questo è nel catalogo.
        let journal = hub.close().expect("hub chiuso");
        let stats = journal.statistics().expect("statistiche");
        assert_eq!(stats.high_water, stats.floor, "nessun record scritto");
    }

    #[test]
    fn the_catalog_time_is_the_unix_time_in_milliseconds() {
        let before = unix_millis();
        assert!(before > 1_700_000_000_000, "{before}");
        assert!(unix_millis() >= before);
    }
}
