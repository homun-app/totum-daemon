//! Stato di dominio dell'adapter: esecuzioni note, segnali in attesa,
//! collegamenti, revisioni e capability per sessione.
//!
//! Una sola tabella serve la discovery e gli eventi: nessuno stato duplicato.
//! Le funzioni sono pure rispetto all'I/O: restituiscono gli eventi da emettere
//! e il risultato di discovery da inviare, così da essere provabili senza
//! processi né socket.
//!
//! Regole della specifica che la tabella incarna:
//!
//! - il segnale di hook più recente vince; lo `status` della discovery vale
//!   solo per un'esecuzione che non ha ancora ricevuto segnali;
//! - un segnale per un'esecuzione non ancora scoperta si conserva, al massimo
//!   [`MAX_PENDING`] esecuzioni con il solo ultimo stato;
//! - dopo `SessionEnd` un'esecuzione non accetta altri segnali e non compare
//!   più nella discovery: la sua conclusione è già stata comunicata;
//! - la revisione è per sessione, parte da 1 e cresce di 1 a ogni evento
//!   emesso; la discovery non la cambia;
//! - un guasto della discovery non fa sparire le sessioni note e non ne
//!   inventa lo stato: le riporta tutte in `unknown`;
//! - da M5, `receiveApproval` e `decideApproval` sono disponibili per una
//!   sessione soltanto se l'adapter ha già ricevuto un segnale dall'hook di
//!   quella esecuzione, cioè se il plugin di Totum vi è caricato; altrimenti
//!   compaiono come assenti con motivo `sessionNotPrepared`;
//! - da M5, una sessione elencata da una discovery e assente dalla successiva
//!   è scomparsa: la tabella lo dice con [`SessionTable::take_vanished`],
//!   perché le sue richieste di approvazione non possono più essere decise;
//! - da M5, la tabella ricorda per quali sessioni l'ultimo risultato di
//!   discovery ha dichiarato le due capability delle approvazioni
//!   ([`SessionTable::approvals_reported`]): l'hub accetta una `requestRaised`
//!   soltanto dopo quel risultato, quindi fino ad allora una richiesta si
//!   trattiene;
//! - da M5.1, il segnale che rende pronta un'esecuzione che l'ultimo risultato
//!   ha riportato all'hub **senza** le capability delle approvazioni produce
//!   anche un avviso all'hub ([`SignalOutcome::hint`], inviato come
//!   `discoveryHint`): una volta per passaggio, cioè finché un risultato non
//!   la riporta di nuovo; mai per un'esecuzione che l'hub non conosce ancora,
//!   che una discovery non elenca più o che il segnale stesso conclude;
//! - da M6.1, `receiveInput` e `reply` sono disponibili per una sessione
//!   soltanto se è preparata **e** il canale della sua conversazione è
//!   collegato ([`SessionTable::channel_connected`]); altrimenti compaiono
//!   come assenti con `previewNotEnabled` (preparata) o `sessionNotPrepared`.
//!   L'acquisto del canale da parte di una sessione già riportata senza
//!   `receiveInput` produce lo stesso avviso di M5.1
//!   ([`SessionTable::channel_connected`] restituisce le sessioni da
//!   avvisare).
//! - da M6.2, una sessione background di Totum (`kind: background` e nome
//!   `totum-`) offre le richieste di input anche senza canale, perché la
//!   `reply` passa da `claude --resume`; la tabella ne conserva la directory
//!   canonica ([`SessionTable::background_cwd`]), che è quella del sender.

use std::collections::{BTreeMap, BTreeSet, VecDeque, btree_map};
use std::path::{Path, PathBuf};

use totum_contract::ids::{
    AdapterInstanceId, CapabilityId, ConversationId, DiscoveryId, ExecutionId, InvalidValue,
    ProductId, ProjectId, RuntimeInstanceId, SessionId, TechnicalSurfaceId,
};
use totum_contract::limits::MAX_DISCOVERED_SESSIONS;
use totum_contract::surface_c::{
    AdapterHello, CompletionReason, ConversationRef, DiscoveryResult, ExecutionRef,
    ProjectDescriptor, RuntimeInstance, RuntimeState, SessionDescriptor, SessionEvent,
    SessionEventKind, SessionMode, SessionState, UnavailableCapability,
    UnavailableCapabilityReason,
};
use totum_contract::version::ADAPTER_SUPPORTED_RANGE;

use crate::ids;
use crate::state::SignalEffect;

/// Esecuzioni in attesa di discovery per cui si conserva l'ultimo segnale.
pub(crate) const MAX_PENDING: usize = 256;

/// Capability dichiarate dall'adapter, nell'ordine dell'handshake (M6.1).
const DECLARED: [&str; 6] = [
    "discoverSessions",
    "readStatus",
    "receiveApproval",
    "decideApproval",
    "receiveInput",
    "reply",
];

/// Le capability delle approvazioni: disponibili per una sessione soltanto
/// con il plugin di Totum caricato (M5).
const APPROVAL: [&str; 2] = ["receiveApproval", "decideApproval"];

/// Le capability delle richieste di input: disponibili soltanto con il plugin
/// caricato **e** il canale della conversazione collegato (M6.1).
const INPUT: [&str; 2] = ["receiveInput", "reply"];

/// Chiave di un'esecuzione viva: conversazione di Claude Code e PID.
type ExecutionKey = (String, u32);

/// Progetto di un'esecuzione: impronta stabile del `cwd` canonico.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectInfo {
    pub(crate) project_id: ProjectId,
    pub(crate) label: Option<String>,
}

impl ProjectInfo {
    pub(crate) fn of(canonical_cwd: &Path) -> Option<Self> {
        Some(Self {
            project_id: ids::project_id(canonical_cwd)?,
            label: ids::project_label(canonical_cwd),
        })
    }
}

/// Voce di `claude agents --json` ammessa dal filtro della radice.
#[derive(Debug, Clone)]
pub(crate) struct DiscoveredExecution {
    pub(crate) cc_session_id: String,
    pub(crate) pid: u32,
    pub(crate) started_at: u64,
    pub(crate) project: ProjectInfo,
    /// `cwd` canonico della voce, dentro la radice: la directory della
    /// sessione, che è il `cwd` del sender del resume (M6.2).
    pub(crate) cwd: PathBuf,
    /// Sessione background avviata da Totum: `kind: background` e nome
    /// `totum-`. Sono le sole che M6.2 può riprendere.
    pub(crate) background: bool,
    /// Stato normalizzato dallo `status` della voce.
    pub(crate) status_state: SessionState,
}

/// Esito di una discovery.
#[derive(Debug, Default)]
pub(crate) enum DiscoveryOutcome {
    /// `agents` è terminato con 0 e le voci ammesse sono state filtrate.
    Listed(Vec<DiscoveredExecution>),
    /// `agents` è fallito, scaduto o ha prodotto JSON non valido.
    #[default]
    Failed,
}

struct Execution {
    session_id: SessionId,
    conversation_id: ConversationId,
    execution_id: ExecutionId,
    project: ProjectInfo,
    /// `cwd` canonico dell'ultima discovery: il sender del resume parte qui
    /// (M6.2).
    cwd: PathBuf,
    /// Sessione background avviata da Totum (M6.2), dall'ultima discovery.
    background: bool,
    /// Stato dell'ultimo `status` della discovery: vale solo senza segnali.
    status_state: SessionState,
    /// Stato dell'ultimo segnale di hook, se l'esecuzione ne ha ricevuto uno.
    hook_state: Option<SessionState>,
    /// L'adapter ha già ricevuto un segnale valido dall'hook di questa
    /// esecuzione: il plugin di Totum vi è caricato.
    prepared: bool,
    /// M6.1: esiste una connessione di canale per la conversazione
    /// dell'esecuzione.
    channel: bool,
    /// M5.1: in questo passaggio, dall'ultimo risultato di discovery in poi,
    /// è già partito un `discoveryHint` per l'esecuzione. Ogni risultato lo
    /// azzera: un avviso per passaggio.
    hinted: bool,
    /// Conclusione dopo `SessionEnd`: l'esecuzione non accetta più segnali.
    ended: Option<CompletionReason>,
    /// Presente nell'ultima discovery riuscita.
    listed: bool,
    attached: bool,
    /// Revisione dell'ultimo evento emesso; il prossimo è `revision + 1`.
    revision: u64,
}

impl Execution {
    fn new(entry: &DiscoveredExecution, prepared: bool, channel: bool) -> Option<Self> {
        Some(Self {
            session_id: ids::session_id(&entry.cc_session_id, entry.pid, entry.started_at)?,
            conversation_id: ids::conversation_id(&entry.cc_session_id)?,
            execution_id: ids::execution_id(entry.pid, entry.started_at)?,
            project: entry.project.clone(),
            cwd: entry.cwd.clone(),
            background: entry.background,
            status_state: entry.status_state,
            hook_state: None,
            prepared,
            channel,
            hinted: false,
            ended: None,
            listed: true,
            attached: false,
            revision: 0,
        })
    }

    fn state(&self) -> SessionState {
        self.hook_state.unwrap_or(self.status_state)
    }

    /// Elencata dall'ultima discovery riuscita e non conclusa: ogni risultato
    /// di discovery la dichiara all'hub, quindi è stata nell'ultimo.
    fn is_declared(&self) -> bool {
        self.listed && self.ended.is_none()
    }

    /// Collegata e non conclusa: può ricevere una richiesta di approvazione.
    fn can_raise(&self) -> bool {
        self.attached && self.ended.is_none()
    }

    /// M5.1 (esteso da M6.1): l'esecuzione deve un avviso all'hub, con cui
    /// l'adapter sollecita la discovery successiva. Si chiede dopo aver
    /// applicato il segnale che l'ha resa pronta, o dopo che il canale si è
    /// collegato. Deve l'avviso quando l'ultimo risultato l'ha riportata
    /// all'hub senza le capability delle approvazioni — `approvals_reported` è
    /// quanto l'hub ha nel catalogo — oppure, con il canale collegato, senza
    /// `receiveInput`; e nel passaggio, da quel risultato in poi, non ne è
    /// ancora partito uno: l'hub lo apprende soltanto con una discovery nuova.
    /// Una conclusione non deve nulla, perché nessuna discovery la riporterà
    /// pronta; senza canale la regola delle approvazioni resta quella di
    /// M5.1, perché `receiveInput` non può comparire.
    fn owes_hint(
        &self,
        approvals_reported: &BTreeSet<SessionId>,
        input_reported: &BTreeSet<SessionId>,
    ) -> bool {
        self.is_declared()
            && !self.hinted
            && (!approvals_reported.contains(&self.session_id)
                || (self.channel && !input_reported.contains(&self.session_id)))
    }
}

/// Esito dell'applicazione di un segnale a un'esecuzione.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct SignalOutcome {
    /// Sessione Totum dell'esecuzione, se l'adapter la conosce.
    pub(crate) session_id: Option<SessionId>,
    /// Eventi da emettere alle sessioni collegate, in ordine.
    pub(crate) events: Vec<SessionEvent>,
    /// M5.1: il segnale ha reso pronta un'esecuzione che l'ultimo risultato di
    /// discovery ha riportato all'hub senza le capability delle approvazioni.
    /// L'adapter avvisa l'hub con un `discoveryHint` per `session_id`, subito
    /// dopo gli eventi e una volta per passaggio. Non richiede il collegamento.
    pub(crate) hint: bool,
    /// L'esecuzione è collegata e non conclusa: può ricevere una richiesta.
    pub(crate) attached: bool,
    /// Revisione corrente della sessione dopo il segnale: quella
    /// dell'evento appena emesso, oppure l'ultima emessa in precedenza.
    pub(crate) revision: u64,
}

/// Applica un effetto a un'esecuzione e restituisce l'evento di dominio, se lo
/// stato normalizzato è cambiato — oppure se è il primo evento di una sessione
/// collegata (M5).
fn apply(execution: &mut Execution, effect: SignalEffect) -> Option<SessionEventKind> {
    if execution.ended.is_some() {
        return None;
    }
    match effect {
        SignalEffect::None => None,
        SignalEffect::State(state) => {
            // Uno stato uguale al precedente non produce eventi. Fa eccezione
            // una sessione collegata che non ha ancora emesso alcun evento:
            // l'hub non ne conosce nessuna revisione, e una richiesta di
            // approvazione deve poterne citare una (M5).
            let unchanged = execution.hook_state == Some(state)
                && !(execution.attached && execution.revision == 0);
            if unchanged {
                None
            } else {
                execution.hook_state = Some(state);
                Some(SessionEventKind::Updated { state, mode: None })
            }
        }
        SignalEffect::Ended(completion) => {
            execution.ended = Some(completion);
            Some(SessionEventKind::Ended { completion })
        }
    }
}

/// La tabella delle sessioni.
pub(crate) struct SessionTable {
    runtime_id: RuntimeInstanceId,
    product_id: ProductId,
    surface_id: TechnicalSurfaceId,
    declared: Vec<CapabilityId>,
    /// Capability delle approvazioni, disponibili solo per una sessione il cui
    /// plugin è caricato.
    approval: Vec<CapabilityId>,
    /// Capability delle richieste di input (M6.1).
    input: Vec<CapabilityId>,
    executions: BTreeMap<ExecutionKey, Execution>,
    pending: VecDeque<(ExecutionKey, SignalEffect)>,
    /// Sessioni scomparse nell'ultima discovery riuscita, in attesa di essere
    /// lette con [`Self::take_vanished`].
    vanished: Vec<SessionId>,
    /// Sessioni per cui l'ultimo risultato di discovery **costruito** dichiara
    /// entrambe le capability delle approvazioni. L'adapter lo invia subito
    /// dopo (se l'invio fallisce, il processo termina), ed è ciò che l'hub
    /// ha nel catalogo: accetta una `requestRaised` per una sessione soltanto
    /// dopo quel risultato (M5, «Richiesta trattenuta»).
    approvals_reported: BTreeSet<SessionId>,
    /// Come `approvals_reported`, per `receiveInput` e `reply` (M6.1): l'hub
    /// accetta una `requestRaised` di tipo `input` soltanto dopo il risultato
    /// che le dichiara.
    input_reported: BTreeSet<SessionId>,
    /// Conversazioni con una connessione di canale collegata (M6.1). Non
    /// dipende dalla vita delle esecuzioni: un canale può arrivare prima che
    /// la discovery elenchi l'esecuzione, e resta dopo che la tabella la
    /// dimentica.
    channels: BTreeSet<String>,
    /// `Stop` di un'esecuzione che al momento del segnale non poteva ancora
    /// ricevere una richiesta: la discovery non l'aveva elencata oppure l'hub
    /// non l'aveva collegata. La richiesta di input si apre quando la
    /// discovery la elenca come background di Totum e l'hub la collega
    /// (M6.2). Un nuovo turno, la fine della sessione o l'uscita della voce
    /// dalla discovery la rendono stantia e la scartano.
    stops: BTreeSet<ExecutionKey>,
}

impl SessionTable {
    pub(crate) fn new() -> Result<Self, InvalidValue> {
        Ok(Self {
            runtime_id: RuntimeInstanceId::new(ids::RUNTIME_ID)?,
            product_id: ProductId::new(ids::PRODUCT_ID)?,
            surface_id: TechnicalSurfaceId::new(ids::TECHNICAL_SURFACE_ID)?,
            declared: capabilities(&DECLARED)?,
            approval: capabilities(&APPROVAL)?,
            input: capabilities(&INPUT)?,
            executions: BTreeMap::new(),
            pending: VecDeque::new(),
            vanished: Vec::new(),
            approvals_reported: BTreeSet::new(),
            input_reported: BTreeSet::new(),
            channels: BTreeSet::new(),
            stops: BTreeSet::new(),
        })
    }

    /// Vero se l'ultimo risultato di discovery ha dichiarato per `session_id`
    /// entrambe le capability delle approvazioni (M5). L'hub verifica la
    /// provenienza di una `requestRaised` sul catalogo che aggiorna con le
    /// discovery: prima di quel risultato la sospende come non verificata,
    /// quindi una richiesta che arriva prima si trattiene.
    pub(crate) fn approvals_reported(&self, session_id: &SessionId) -> bool {
        self.approvals_reported.contains(session_id)
    }

    /// Vero se l'ultimo risultato di discovery ha dichiarato per `session_id`
    /// `receiveInput` e `reply` (M6.1). Una richiesta di input aperta prima si
    /// trattiene, come le approvazioni in M5.
    pub(crate) fn inputs_reported(&self, session_id: &SessionId) -> bool {
        self.input_reported.contains(session_id)
    }

    /// Il canale della conversazione `cc_session_id` si è collegato (M6.1).
    /// Le sessioni collegate che l'ultimo risultato ha riportato all'hub senza
    /// `receiveInput` ricevono un avviso di discovery, una volta per
    /// passaggio: sono quelle restituite, nell'ordine della tabella.
    pub(crate) fn channel_connected(&mut self, cc_session_id: &str) -> Vec<SessionId> {
        self.channels.insert(cc_session_id.to_owned());
        let mut hinted = Vec::new();
        for execution in self.executions.values_mut() {
            if execution.conversation_id.as_str() == cc_session_id {
                execution.channel = true;
                if execution.owes_hint(&self.approvals_reported, &self.input_reported) {
                    execution.hinted = true;
                    hinted.push(execution.session_id.clone());
                }
            }
        }
        hinted
    }

    /// Il canale della conversazione si è chiuso (M6.1): le sue sessioni non
    /// offrono più `receiveInput` e `reply` alla discovery successiva.
    pub(crate) fn channel_disconnected(&mut self, cc_session_id: &str) {
        self.channels.remove(cc_session_id);
        for execution in self.executions.values_mut() {
            if execution.conversation_id.as_str() == cc_session_id {
                execution.channel = false;
            }
        }
    }

    /// Messaggio di handshake dell'adapter.
    pub(crate) fn hello(&self, instance: AdapterInstanceId) -> AdapterHello {
        AdapterHello {
            adapter_instance_id: instance,
            product_id: self.product_id.clone(),
            technical_surface_id: self.surface_id.clone(),
            adapter_version: env!("CARGO_PKG_VERSION").to_owned(),
            supported_protocol: ADAPTER_SUPPORTED_RANGE,
            declared_capabilities: self.declared.clone(),
        }
    }

    /// Applica un segnale già attribuito all'esecuzione (`cc_session_id`,
    /// `pid`) e dice che ne è seguito: eventi da emettere alle sessioni
    /// collegate, sessione, revisione e se può ricevere una richiesta.
    ///
    /// Qualunque segnale valido, anche senza effetto sullo stato, prova che il
    /// plugin di Totum è caricato nell'esecuzione. Se così l'esecuzione diventa
    /// pronta mentre l'hub la conosce ancora senza le capability delle
    /// approvazioni, lo segnala con [`SignalOutcome::hint`] (M5.1).
    pub(crate) fn apply_signal(
        &mut self,
        cc_session_id: &str,
        pid: u32,
        effect: SignalEffect,
    ) -> SignalOutcome {
        let key = (cc_session_id.to_owned(), pid);
        let mut outcome = SignalOutcome::default();
        if let Some(execution) = self.executions.get_mut(&key) {
            execution.prepared = true;
            if let Some(event) = apply(execution, effect)
                && execution.attached
            {
                execution.revision += 1;
                outcome.events.push(SessionEvent {
                    session_id: execution.session_id.clone(),
                    revision: execution.revision,
                    event,
                });
            }
            outcome.attached = execution.can_raise();
            outcome.revision = execution.revision;
            outcome.session_id = Some(execution.session_id.clone());
            // Dopo `apply`: un segnale che conclude l'esecuzione non avvisa.
            outcome.hint = execution.owes_hint(&self.approvals_reported, &self.input_reported);
            if outcome.hint {
                execution.hinted = true;
            }
            return outcome;
        }
        // Esecuzione non ancora scoperta: si conserva soltanto l'ultimo
        // effetto, per al massimo MAX_PENDING esecuzioni (si scarta la più
        // vecchia). Un segnale senza effetto non cancella lo stato conservato,
        // ma vale lo stesso come prova del plugin.
        let known = self.pending.iter().any(|(stored, _)| *stored == key);
        if effect != SignalEffect::None || !known {
            self.pending.retain(|(stored, _)| *stored != key);
            self.pending.push_back((key, effect));
            while self.pending.len() > MAX_PENDING {
                self.pending.pop_front();
            }
        }
        outcome
    }

    /// Collega una sessione. Una sessione sconosciuta o conclusa non produce
    /// errori; un secondo `attach` non cambia nulla.
    pub(crate) fn attach(&mut self, session_id: &SessionId) {
        if let Some(execution) = self.find_mut(session_id)
            && execution.listed
            && execution.ended.is_none()
        {
            execution.attached = true;
        }
    }

    /// Scollega una sessione: non produce più eventi ma continua a seguire i
    /// segnali.
    pub(crate) fn detach(&mut self, session_id: &SessionId) {
        if let Some(execution) = self.find_mut(session_id) {
            execution.attached = false;
        }
    }

    /// Vero se l'esecuzione può ancora essere collegata (M7-C1): è elencata
    /// dall'ultima discovery riuscita e non è conclusa, oppure non è ancora
    /// stata scoperta e conserva un effetto che non l'ha conclusa. Una
    /// esecuzione scomparsa dalla discovery non ha più né tabella né effetto
    /// conservato, e una conclusa non lo può più essere: una loro richiesta di
    /// approvazione non si trattiene.
    pub(crate) fn may_attach(&self, cc_session_id: &str, pid: u32) -> bool {
        let key = (cc_session_id.to_owned(), pid);
        match self.executions.get(&key) {
            Some(execution) => execution.is_declared(),
            None => self.pending.iter().any(|(stored, effect)| {
                *stored == key && !matches!(effect, SignalEffect::Ended(_))
            }),
        }
    }

    /// Dopo il collegamento: la conversazione e il PID dell'esecuzione
    /// collegata di `session_id`, se può ricevere una richiesta (M7-C1).
    pub(crate) fn attached_execution(&self, session_id: &SessionId) -> Option<(String, u32)> {
        self.executions.iter().find_map(|(key, execution)| {
            (execution.session_id == *session_id && execution.can_raise()).then(|| key.clone())
        })
    }

    /// M7-C1: per questa esecuzione è già partito un `discoveryHint` in
    /// questo passaggio (M5.1), quindi una richiesta trattenuta non deve
    /// avvisare di nuovo. Un'esecuzione sconosciuta alla tabella non è stata
    /// avvisata da qui.
    pub(crate) fn already_hinted(&self, cc_session_id: &str, pid: u32) -> bool {
        self.executions
            .get(&(cc_session_id.to_owned(), pid))
            .is_some_and(|execution| execution.hinted)
    }

    /// Applica l'esito di una discovery e restituisce il risultato da inviare
    /// all'hub con lo stesso `discoveryId`.
    pub(crate) fn discovery_result(
        &mut self,
        discovery_id: DiscoveryId,
        outcome: DiscoveryOutcome,
        runtime_version: &str,
    ) -> DiscoveryResult {
        let failed = matches!(outcome, DiscoveryOutcome::Failed);
        if let DiscoveryOutcome::Listed(listed) = outcome {
            self.reconcile(listed);
        }
        // La versione ignota degrada il runtime anche con discovery sana.
        let runtime_state = if failed || runtime_version == ids::UNKNOWN_VERSION {
            RuntimeState::Degraded
        } else {
            RuntimeState::Available
        };
        // Ogni risultato chiude il passaggio degli avvisi di discovery (M5.1):
        // da qui ciò che l'hub sa è ciò che questo risultato dichiara, e una
        // esecuzione che vi compare senza le capability delle approvazioni
        // può avvisare di nuovo, una volta sola.
        for execution in self.executions.values_mut() {
            execution.hinted = false;
        }
        let mut projects: BTreeMap<ProjectId, ProjectDescriptor> = BTreeMap::new();
        let mut sessions = Vec::new();
        for execution in self.executions.values() {
            // Una conclusione è già stata comunicata con `ended`; una
            // esecuzione scomparsa dall'ultima discovery riuscita non è più
            // dichiarata (il catalogo la porta a `offline`).
            if !execution.is_declared() {
                continue;
            }
            // Regola di onestà: un guasto della discovery non inventa stati.
            let state = if failed {
                SessionState::Unknown
            } else {
                execution.state()
            };
            projects
                .entry(execution.project.project_id.clone())
                .or_insert_with(|| ProjectDescriptor {
                    project_id: execution.project.project_id.clone(),
                    label: execution.project.label.clone(),
                });
            sessions.push(self.descriptor(execution, state));
        }
        // Ciò che questo risultato dirà all'hub sulle approvazioni: l'adapter
        // lo invia subito dopo, quindi da qui in avanti una `requestRaised`
        // per queste sessioni trova le capability nel catalogo dell'hub.
        self.approvals_reported = sessions
            .iter()
            .filter(|session| declares_approvals(session))
            .map(|session| session.session_id.clone())
            .collect();
        // Lo stesso per le richieste di input (M6.1).
        self.input_reported = sessions
            .iter()
            .filter(|session| declares_input(session))
            .map(|session| session.session_id.clone())
            .collect();
        DiscoveryResult {
            discovery_id,
            runtimes: vec![RuntimeInstance {
                runtime_id: self.runtime_id.clone(),
                product_id: self.product_id.clone(),
                technical_surface_id: self.surface_id.clone(),
                runtime_version: runtime_version.to_owned(),
                state: runtime_state,
                declared_capabilities: Vec::new(),
            }],
            projects: projects.into_values().collect(),
            sessions,
        }
    }

    fn descriptor(&self, execution: &Execution, state: SessionState) -> SessionDescriptor {
        let (declared_capabilities, unavailable_capabilities) = self.capabilities_of(execution);
        SessionDescriptor {
            session_id: execution.session_id.clone(),
            project_id: execution.project.project_id.clone(),
            runtime_id: self.runtime_id.clone(),
            mode: SessionMode::Observed,
            state,
            conversation: ConversationRef {
                conversation_id: execution.conversation_id.clone(),
            },
            execution: ExecutionRef {
                execution_id: execution.execution_id.clone(),
            },
            declared_capabilities,
            unavailable_capabilities,
        }
    }

    /// Capability di una sessione. Quelle di osservazione ci sono sempre; le
    /// approvazioni soltanto se l'adapter ha già ricevuto un segnale
    /// dall'hook dell'esecuzione, altrimenti compaiono come assenti con motivo
    /// `sessionNotPrepared`: senza plugin non arriva nessuna richiesta da
    /// decidere. Le richieste di input (M6.1) richiedono in più il canale
    /// collegato; una sessione background di Totum le offre anche senza
    /// canale, perché la consegna passa dal resume (M6.2). Senza né canale né
    /// background compaiono con `previewNotEnabled`.
    fn capabilities_of(
        &self,
        execution: &Execution,
    ) -> (Vec<CapabilityId>, Vec<UnavailableCapability>) {
        let mut declared: Vec<CapabilityId> = self
            .declared
            .iter()
            .filter(|capability| {
                !self.approval.contains(capability) && !self.input.contains(capability)
            })
            .cloned()
            .collect();
        let mut unavailable = Vec::new();
        if execution.prepared {
            declared.extend(self.approval.iter().cloned());
        } else {
            unavailable.extend(self.approval.iter().cloned().map(|capability| {
                UnavailableCapability {
                    capability,
                    reason: UnavailableCapabilityReason::SessionNotPrepared,
                }
            }));
        }
        let deliverable = execution.channel || execution.background;
        if execution.prepared && deliverable {
            declared.extend(self.input.iter().cloned());
        } else {
            let reason = if execution.prepared {
                UnavailableCapabilityReason::PreviewNotEnabled
            } else {
                UnavailableCapabilityReason::SessionNotPrepared
            };
            unavailable.extend(
                self.input
                    .iter()
                    .cloned()
                    .map(|capability| UnavailableCapability { capability, reason }),
            );
        }
        (declared, unavailable)
    }

    /// La directory di una sessione background di Totum, viva, non conclusa e
    /// presente nell'ultima discovery: è il `cwd` del sender del resume
    /// (M6.2). `None` per una sessione foreground, conclusa, svanita dalla
    /// discovery o sconosciuta.
    pub(crate) fn background_cwd(&self, cc_session_id: &str, pid: u32) -> Option<PathBuf> {
        self.executions
            .get(&(cc_session_id.to_owned(), pid))
            .filter(|execution| {
                execution.background && execution.listed && execution.ended.is_none()
            })
            .map(|execution| execution.cwd.clone())
    }

    /// Ricorda il `Stop` di un'esecuzione che ora non può ricevere la
    /// richiesta di input: la discovery non l'ha ancora elencata, oppure la
    /// sua sessione non è collegata (M6.2). Il segnale non si ripete, quindi
    /// scartarlo perderebbe l'attesa dell'agente.
    pub(crate) fn note_stop(&mut self, cc_session_id: &str, pid: u32) {
        self.stops.insert((cc_session_id.to_owned(), pid));
    }

    /// Un nuovo turno o la fine della sessione rendono stantio un `Stop`
    /// ricordato (M6.2).
    pub(crate) fn clear_stop(&mut self, cc_session_id: &str, pid: u32) {
        self.stops.remove(&(cc_session_id.to_owned(), pid));
    }

    /// Dopo il collegamento: se per la sessione c'è un `Stop` ricordato e
    /// l'esecuzione è una sessione background viva di Totum, lo restituisce
    /// una volta sola con conversazione e pid, perché la richiesta di input
    /// si apra adesso (M6.2). Un'esecuzione foreground o conclusa non lo
    /// consuma: la richiesta non le spetta.
    pub(crate) fn take_attached_stop(&mut self, session_id: &SessionId) -> Option<(String, u32)> {
        let (key, attached) = self.executions.iter().find_map(|(key, execution)| {
            (execution.session_id == *session_id).then(|| {
                (
                    key.clone(),
                    execution.listed
                        && execution.background
                        && execution.ended.is_none()
                        && execution.attached,
                )
            })
        })?;
        if attached && self.stops.remove(&key) {
            Some(key)
        } else {
            None
        }
    }

    /// Allinea la tabella a un esito riuscito: le voci elencate sono le
    /// sessioni dichiarate. Le altre non sono più dichiarate né collegabili;
    /// quelle che hanno emesso eventi restano ricordate, perché le revisioni
    /// non regrediscono mai, le altre si dimenticano.
    fn reconcile(&mut self, listed: Vec<DiscoveredExecution>) {
        // Elencate dalla discovery precedente e non concluse: quelle che
        // questa non elenca più sono scomparse, anche quando la tabella le
        // dimentica. Una conclusione già comunicata con `ended` non lo è.
        let previously_listed: Vec<(ExecutionKey, SessionId)> = self
            .executions
            .iter()
            .filter(|(_, execution)| execution.listed && execution.ended.is_none())
            .map(|(key, execution)| (key.clone(), execution.session_id.clone()))
            .collect();
        for execution in self.executions.values_mut() {
            execution.listed = false;
        }
        // Limite del contratto sul numero di sessioni dichiarate.
        for entry in listed.into_iter().take(MAX_DISCOVERED_SESSIONS) {
            let key = (entry.cc_session_id.clone(), entry.pid);
            // Il canale può essere arrivato prima della discovery: la
            // presenza vive nella tabella, non nell'esecuzione.
            let channel = self.channels.contains(&entry.cc_session_id);
            // Un segnale arrivato prima della discovery si applica ora, e
            // vale come prova che il plugin è caricato.
            let pending = self.take_pending(&key);
            let effect = pending.unwrap_or(SignalEffect::None);
            match self.executions.entry(key) {
                btree_map::Entry::Occupied(slot) => {
                    let execution = slot.into_mut();
                    execution.listed = true;
                    execution.status_state = entry.status_state;
                    execution.project = entry.project;
                    execution.cwd = entry.cwd;
                    execution.background = entry.background;
                    execution.prepared |= pending.is_some();
                    execution.channel = channel;
                    apply(execution, effect);
                }
                btree_map::Entry::Vacant(slot) => {
                    if let Some(mut execution) = Execution::new(&entry, pending.is_some(), channel)
                    {
                        apply(&mut execution, effect);
                        slot.insert(execution);
                    }
                }
            }
        }
        self.executions.retain(|_, execution| {
            if execution.listed {
                return true;
            }
            execution.attached = false;
            execution.revision > 0
        });
        // Un `Stop` ricordato vale soltanto per un'esecuzione background di
        // Totum non conclusa: quello di un'esecuzione nota e diversa non
        // produrrà mai la richiesta (M6.2). Uno per un'esecuzione che la
        // discovery non ha ancora elencato resta, perché il segnale non si
        // ripete; il limite ne contiene la crescita.
        self.stops.retain(|key| {
            self.executions.get(key).is_none_or(|execution| {
                execution.listed && execution.background && execution.ended.is_none()
            })
        });
        while self.stops.len() > MAX_PENDING {
            let _ = self.stops.pop_first();
        }
        self.vanished = previously_listed
            .into_iter()
            .filter(|(key, _)| {
                !self
                    .executions
                    .get(key)
                    .is_some_and(|execution| execution.listed)
            })
            .map(|(_, session_id)| session_id)
            .collect();
    }

    /// Sessioni che l'ultima discovery riuscita non elenca più, fra quelle
    /// elencate dalla precedente (M5). Si legge dopo ogni discovery e si
    /// azzera: servono a chiudere ciò che la scomparsa dell'esecuzione rende
    /// impossibile. Un guasto della discovery non fa scomparire nessuna.
    pub(crate) fn take_vanished(&mut self) -> Vec<SessionId> {
        std::mem::take(&mut self.vanished)
    }

    fn take_pending(&mut self, key: &ExecutionKey) -> Option<SignalEffect> {
        let index = self.pending.iter().position(|(stored, _)| stored == key)?;
        self.pending.remove(index).map(|(_, effect)| effect)
    }

    fn find_mut(&mut self, session_id: &SessionId) -> Option<&mut Execution> {
        self.executions
            .values_mut()
            .find(|execution| execution.session_id == *session_id)
    }

    #[cfg(test)]
    fn pending_len(&self) -> usize {
        self.pending.len()
    }
}

/// Gli identificatori di una lista di capability, nell'ordine.
fn capabilities(names: &[&str]) -> Result<Vec<CapabilityId>, InvalidValue> {
    names.iter().map(|name| CapabilityId::new(*name)).collect()
}

/// Vero se la sessione dichiara tutte le capability `names`.
fn declares(session: &SessionDescriptor, names: &[&str]) -> bool {
    names.iter().all(|name| {
        session
            .declared_capabilities
            .iter()
            .any(|capability| capability.as_str() == *name)
    })
}

/// Vero se la sessione dichiara entrambe le capability delle approvazioni.
///
/// È quanto l'hub esige per accettare una `requestRaised` (M5, «Richiesta
/// trattenuta»): l'ultimo risultato di discovery deve avergliele riportate.
/// Chi costruisce il risultato e chi libera le richieste trattenute dopo il
/// suo invio guardano la stessa cosa.
pub(crate) fn declares_approvals(session: &SessionDescriptor) -> bool {
    declares(session, &APPROVAL)
}

/// Vero se la sessione dichiara `receiveInput` e `reply` (M6.1): la stessa
/// regola delle approvazioni, per le richieste trattenute di tipo `input`.
pub(crate) fn declares_input(session: &SessionDescriptor) -> bool {
    declares(session, &INPUT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    const S1: &str = "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01";
    const S2: &str = "5d2e8f14-3a6b-4c7d-8e9f-0a1b2c3d4e02";
    const VERSION: &str = "2.1.332";

    fn entry(cc: &str, pid: u32, status: Option<&str>) -> DiscoveredExecution {
        DiscoveredExecution {
            cc_session_id: cc.to_owned(),
            pid,
            started_at: 1_796_398_588_002,
            project: ProjectInfo::of(Path::new("/t/root")).expect("progetto"),
            cwd: PathBuf::from("/t/root"),
            background: false,
            status_state: crate::state::discovery_state(status, None),
        }
    }

    fn session(cc: &str, pid: u32) -> SessionId {
        ids::session_id(cc, pid, 1_796_398_588_002).expect("sessione")
    }

    /// Applica un segnale e restituisce i soli eventi emessi.
    fn signal(
        table: &mut SessionTable,
        cc: &str,
        pid: u32,
        effect: SignalEffect,
    ) -> Vec<SessionEvent> {
        table.apply_signal(cc, pid, effect).events
    }

    /// Applica un segnale e dice se l'esecuzione deve un avviso all'hub (M5.1).
    fn hints(table: &mut SessionTable, cc: &str, pid: u32, effect: SignalEffect) -> bool {
        table.apply_signal(cc, pid, effect).hint
    }

    fn updated(event: &SessionEvent) -> SessionState {
        match &event.event {
            SessionEventKind::Updated { state, .. } => *state,
            other => panic!("atteso updated, trovato {other:?}"),
        }
    }

    fn states(result: &DiscoveryResult) -> BTreeMap<String, SessionState> {
        result
            .sessions
            .iter()
            .map(|s| (s.session_id.as_str().to_owned(), s.state))
            .collect()
    }

    /// Una discovery che elenca le esecuzioni date.
    fn discover(table: &mut SessionTable, listed: Vec<DiscoveredExecution>) -> DiscoveryResult {
        let id = DiscoveryId::new("d").expect("id");
        table.discovery_result(id, DiscoveryOutcome::Listed(listed), VERSION)
    }

    /// Il risultato deve rispettare il contratto: la codifica lo valida.
    fn assert_encodable(result: &DiscoveryResult) {
        use totum_contract::envelope::{ApiSurface, Envelope};
        use totum_contract::message::{AdapterMessage, Body, Message};
        let message = Message {
            envelope: Envelope::new(
                ApiSurface::Adapter,
                totum_contract::version::ADAPTER_SURFACE_VERSION,
                totum_contract::ids::MessageId::new("test").expect("id"),
                AdapterMessage::DiscoveryResult(result.clone()).message_type(),
            ),
            body: Body::Adapter(AdapterMessage::DiscoveryResult(result.clone())),
        };
        totum_contract::encode(&message).expect("risultato di discovery valido");
    }

    /// Capability dichiarate e assenti di una sessione nel risultato di una
    /// discovery.
    fn capabilities_of<'a>(
        result: &'a DiscoveryResult,
        session: &SessionId,
    ) -> (Vec<&'a str>, BTreeMap<&'a str, UnavailableCapabilityReason>) {
        let descriptor = result
            .sessions
            .iter()
            .find(|s| &s.session_id == session)
            .unwrap_or_else(|| panic!("sessione {session} assente dalla discovery"));
        let declared: Vec<&str> = descriptor
            .declared_capabilities
            .iter()
            .map(|c| c.as_str())
            .collect();
        let unavailable = descriptor
            .unavailable_capabilities
            .iter()
            .map(|u| (u.capability.as_str(), u.reason))
            .collect();
        (declared, unavailable)
    }

    /// Capability assenti di una sessione che non ha ancora ricevuto segnali
    /// dall'hook: senza plugin mancano approvazioni e input.
    fn not_prepared() -> BTreeMap<&'static str, UnavailableCapabilityReason> {
        BTreeMap::from([
            (
                "decideApproval",
                UnavailableCapabilityReason::SessionNotPrepared,
            ),
            (
                "receiveApproval",
                UnavailableCapabilityReason::SessionNotPrepared,
            ),
            (
                "receiveInput",
                UnavailableCapabilityReason::SessionNotPrepared,
            ),
            ("reply", UnavailableCapabilityReason::SessionNotPrepared),
        ])
    }

    /// Capability assenti di una sessione preparata ma senza canale: le
    /// richieste di input richiedono anche la connessione del canale (M6.1).
    fn preview_not_enabled() -> BTreeMap<&'static str, UnavailableCapabilityReason> {
        BTreeMap::from([
            (
                "receiveInput",
                UnavailableCapabilityReason::PreviewNotEnabled,
            ),
            ("reply", UnavailableCapabilityReason::PreviewNotEnabled),
        ])
    }

    /// Capability dichiarate da una sessione preparata con il canale
    /// collegato: tutte (M6.1).
    fn all_declared() -> Vec<&'static str> {
        vec![
            "discoverSessions",
            "readStatus",
            "receiveApproval",
            "decideApproval",
            "receiveInput",
            "reply",
        ]
    }

    /// Le quattro capability di una sessione preparata senza canale.
    fn prepared_capabilities() -> Vec<&'static str> {
        vec![
            "discoverSessions",
            "readStatus",
            "receiveApproval",
            "decideApproval",
        ]
    }

    fn table() -> SessionTable {
        SessionTable::new().expect("tabella")
    }

    #[test]
    fn hello_declares_the_capabilities_of_m4_m5_and_m6_1() {
        let hello = table().hello(AdapterInstanceId::new("claude-code.1").expect("id"));
        assert_eq!(hello.product_id.as_str(), "claude-code");
        assert_eq!(hello.technical_surface_id.as_str(), "cli");
        assert_eq!(hello.supported_protocol, ADAPTER_SUPPORTED_RANGE);
        let declared: Vec<&str> = hello
            .declared_capabilities
            .iter()
            .map(|c| c.as_str())
            .collect();
        assert_eq!(declared, all_declared());
    }

    #[test]
    fn discovery_result_follows_the_contract() {
        let mut table = table();
        let result = table.discovery_result(
            DiscoveryId::new("d1").expect("id"),
            DiscoveryOutcome::Listed(vec![entry(S1, 1, Some("busy")), entry(S2, 2, None)]),
            VERSION,
        );
        assert_encodable(&result);
        assert_eq!(result.runtimes.len(), 1);
        let runtime = &result.runtimes[0];
        assert_eq!(runtime.runtime_id.as_str(), "claude-code.local");
        assert_eq!(runtime.product_id.as_str(), "claude-code");
        assert_eq!(runtime.technical_surface_id.as_str(), "cli");
        assert_eq!(runtime.runtime_version, VERSION);
        assert_eq!(runtime.state, RuntimeState::Available);
        assert_eq!(result.projects.len(), 1);
        assert_eq!(result.projects[0].label.as_deref(), Some("root"));
        let one = result
            .sessions
            .iter()
            .find(|s| s.conversation.conversation_id.as_str() == S1)
            .expect("sessione S1");
        assert_eq!(one.execution.execution_id.as_str(), "1:1796398588002");
        assert_eq!(one.mode, SessionMode::Observed);
        assert_eq!(one.state, SessionState::Working);
        // Senza alcun segnale dall'hook la sessione non è preparata per le
        // approvazioni (M5).
        assert_eq!(
            capabilities_of(&result, &session(S1, 1)),
            (vec!["discoverSessions", "readStatus"], not_prepared())
        );
    }

    #[test]
    fn approval_capabilities_need_a_signal_from_the_hook_of_the_execution() {
        let mut table = table();
        let id = session(S1, 1);
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert_eq!(
            capabilities_of(&result, &id),
            (vec!["discoverSessions", "readStatus"], not_prepared())
        );
        // Un segnale di un'altra esecuzione non prepara questa.
        signal(
            &mut table,
            S1,
            2,
            SignalEffect::State(SessionState::Working),
        );
        signal(
            &mut table,
            S2,
            1,
            SignalEffect::State(SessionState::Working),
        );
        let result = discover(
            &mut table,
            vec![
                entry(S1, 1, Some("busy")),
                entry(S1, 2, Some("busy")),
                entry(S2, 1, Some("busy")),
            ],
        );
        assert_eq!(
            capabilities_of(&result, &id),
            (vec!["discoverSessions", "readStatus"], not_prepared())
        );
        let prepared = (prepared_capabilities(), preview_not_enabled());
        assert_eq!(capabilities_of(&result, &session(S1, 2)), prepared);
        assert_eq!(capabilities_of(&result, &session(S2, 1)), prepared);
        assert_encodable(&result);
        // Basta un segnale qualunque, anche senza effetto sullo stato, e
        // senza `attach`: dimostra che il plugin è caricato.
        signal(&mut table, S1, 1, SignalEffect::None);
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert_eq!(capabilities_of(&result, &id), prepared);
        assert_encodable(&result);
    }

    #[test]
    fn a_signal_before_discovery_prepares_the_session() {
        let mut table = table();
        // `SessionStart` non cambia lo stato, ma conta per il plugin.
        assert_eq!(
            table.apply_signal(S1, 1, SignalEffect::None),
            SignalOutcome::default()
        );
        assert_eq!(table.pending_len(), 1);
        // Un segnale senza effetto non cancella l'ultimo stato conservato.
        signal(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Working),
        );
        signal(&mut table, S1, 1, SignalEffect::None);
        assert_eq!(table.pending_len(), 1);
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        let prepared = (prepared_capabilities(), preview_not_enabled());
        assert_eq!(capabilities_of(&result, &session(S1, 1)), prepared);
        // Lo stato conservato è quello dell'ultimo segnale con effetto.
        assert_eq!(
            states(&result)[session(S1, 1).as_str()],
            SessionState::Working
        );
    }

    #[test]
    fn a_prepared_session_stays_prepared_across_discoveries() {
        let mut table = table();
        let id = session(S1, 1);
        discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        signal(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Completed),
        );
        // Scompare e riappare: senza eventi emessi viene dimenticata e
        // ricomincia non preparata.
        discover(&mut table, Vec::new());
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert_eq!(
            capabilities_of(&result, &id),
            (vec!["discoverSessions", "readStatus"], not_prepared())
        );
        // Una sessione che resta elencata conserva la preparazione.
        table.attach(&id);
        signal(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Working),
        );
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert_eq!(capabilities_of(&result, &id).1, preview_not_enabled());
        // Scompare e riappare: ha emesso eventi, resta ricordata e preparata.
        discover(&mut table, Vec::new());
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert_eq!(capabilities_of(&result, &id).1, preview_not_enabled());
    }

    #[test]
    fn the_outcome_tells_whether_a_request_can_be_raised() {
        let mut table = table();
        let id = session(S1, 1);
        // Esecuzione sconosciuta: nessuna sessione, nessuna richiesta.
        assert_eq!(
            table.apply_signal(S1, 1, SignalEffect::State(SessionState::Approval)),
            SignalOutcome::default()
        );
        discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        // Scoperta ma non collegata. Il segnale di sopra è arrivato prima
        // della discovery, che ha quindi riportato l'esecuzione già pronta
        // all'hub: questo non è il suo primo segnale e non avvisa (M5.1).
        let outcome = table.apply_signal(S1, 1, SignalEffect::State(SessionState::Approval));
        assert_eq!(
            outcome,
            SignalOutcome {
                session_id: Some(id.clone()),
                events: Vec::new(),
                hint: false,
                attached: false,
                revision: 0,
            }
        );
        table.attach(&id);
        // Collegata: il segnale emette l'evento e la revisione è la sua.
        let outcome = table.apply_signal(S1, 1, SignalEffect::State(SessionState::Approval));
        assert!(!outcome.hint);
        assert_eq!(outcome.session_id.as_ref(), Some(&id));
        assert!(outcome.attached);
        assert_eq!(outcome.revision, 1);
        assert_eq!(outcome.events.len(), 1);
        assert_eq!(outcome.events[0].revision, 1);
        assert_eq!(updated(&outcome.events[0]), SessionState::Approval);
        // Stato già `approval`: nessun evento, resta l'ultima revisione.
        let outcome = table.apply_signal(S1, 1, SignalEffect::State(SessionState::Approval));
        assert!(outcome.attached);
        assert!(outcome.events.is_empty());
        assert_eq!(outcome.revision, 1);
        // Una sessione scollegata non può ricevere richieste, ma segue i segnali.
        table.detach(&id);
        let outcome = table.apply_signal(S1, 1, SignalEffect::State(SessionState::Approval));
        assert!(!outcome.attached);
        assert_eq!(outcome.revision, 1);
        // Conclusa: non può più riceverne, e dopo `ended` nessun segnale ha
        // effetto.
        table.attach(&id);
        let outcome = table.apply_signal(S1, 1, SignalEffect::Ended(CompletionReason::Unknown));
        assert!(!outcome.attached);
        assert_eq!(outcome.events.len(), 1);
        assert_eq!(outcome.revision, 2);
        let outcome = table.apply_signal(S1, 1, SignalEffect::State(SessionState::Approval));
        assert!(!outcome.attached);
        assert!(outcome.events.is_empty());
        assert_eq!(outcome.revision, 2);
    }

    #[test]
    fn the_first_state_signal_of_an_attached_session_is_always_an_event() {
        let mut table = table();
        // Lo stato arriva prima della discovery: la sessione nasce già
        // `completed`, senza eventi emessi.
        signal(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Completed),
        );
        let id = session(S1, 1);
        discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        table.attach(&id);
        // L'hub non conosce alcuna revisione di questa sessione: il primo
        // segnale di stato è un evento anche se lo stato non cambia.
        let events = signal(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Completed),
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].revision, 1);
        assert_eq!(updated(&events[0]), SessionState::Completed);
        // Da qui in avanti uno stato uguale non produce eventi.
        assert!(
            signal(
                &mut table,
                S1,
                1,
                SignalEffect::State(SessionState::Completed)
            )
            .is_empty()
        );
    }

    #[test]
    fn approvals_are_reported_to_the_hub_only_by_the_discovery_that_declares_them() {
        let mut table = table();
        let id = session(S1, 1);
        // Alla prima discovery la sessione non è preparata.
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert!(!declares_approvals(&result.sessions[0]));
        assert!(!table.approvals_reported(&id));
        // Un segnale prepara la sessione, ma l'hub non lo sa ancora: una
        // richiesta che arrivasse ora si tratterrebbe.
        table.attach(&id);
        signal(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Approval),
        );
        assert!(!table.approvals_reported(&id));
        // La discovery successiva riporta le capability: da qui una
        // `requestRaised` è di provenienza verificata.
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert!(declares_approvals(&result.sessions[0]));
        assert!(table.approvals_reported(&id));
        // Un'altra sessione, mai segnalata, non riporta nulla.
        let result = discover(
            &mut table,
            vec![entry(S1, 1, Some("busy")), entry(S2, 2, Some("busy"))],
        );
        assert!(!declares_approvals(&result.sessions[1]));
        assert!(!table.approvals_reported(&session(S2, 2)));
        // Un guasto della discovery non ritira ciò che il risultato dichiara:
        // le capability della sessione restano le sue.
        table.discovery_result(
            DiscoveryId::new("d").expect("id"),
            DiscoveryOutcome::Failed,
            VERSION,
        );
        assert!(table.approvals_reported(&id));
        // Una sessione scomparsa non è più dichiarata.
        discover(&mut table, Vec::new());
        assert!(!table.approvals_reported(&id));
        // Riappare preparata, perché aveva emesso eventi: si riporta.
        discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert!(table.approvals_reported(&id));
    }

    #[test]
    fn a_prepared_execution_hints_the_hub_once_per_pass() {
        let mut table = table();
        let id = session(S1, 1);
        // Alla prima discovery l'hub riceve la sessione senza le capability
        // delle approvazioni.
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert!(!declares_approvals(&result.sessions[0]));
        table.attach(&id);
        // Il primo segnale la rende pronta: avvisa l'hub, con il suo stesso
        // `sessionId`, e porta il proprio evento.
        let outcome = table.apply_signal(S1, 1, SignalEffect::State(SessionState::Approval));
        assert!(outcome.hint);
        assert_eq!(outcome.session_id.as_ref(), Some(&id));
        assert_eq!(outcome.events.len(), 1);
        // Altri segnali, prima del risultato che la riporta, non ripetono
        // l'avviso.
        for effect in [
            SignalEffect::None,
            SignalEffect::State(SessionState::Completed),
            SignalEffect::State(SessionState::Approval),
        ] {
            assert!(!hints(&mut table, S1, 1, effect), "{effect:?}");
        }
        // Il risultato la riporta pronta: da qui nessun segnale avvisa più.
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert!(declares_approvals(&result.sessions[0]));
        assert!(!hints(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Working)
        ));
        assert!(!hints(&mut table, S1, 1, SignalEffect::None));
    }

    #[test]
    fn a_second_hint_needs_a_result_that_reports_the_execution_unprepared_again() {
        // Senza `attach`: l'avviso non richiede il collegamento.
        let mut table = table();
        discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert!(hints(&mut table, S1, 1, SignalEffect::None));
        assert!(!hints(&mut table, S1, 1, SignalEffect::None));
        // Anche un risultato fallito è un risultato: riporta l'esecuzione con
        // le capability che ora ha, e chiude il passaggio.
        table.discovery_result(
            DiscoveryId::new("d").expect("id"),
            DiscoveryOutcome::Failed,
            VERSION,
        );
        assert!(table.approvals_reported(&session(S1, 1)));
        assert!(!hints(&mut table, S1, 1, SignalEffect::None));
        // Un secondo avviso richiede che un risultato la riporti di nuovo
        // senza le capability. Accade se l'esecuzione scompare — la tabella
        // la dimentica, perché non ha emesso eventi — e riappare senza
        // segnali in attesa: il passaggio ricomincia.
        discover(&mut table, Vec::new());
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert!(!declares_approvals(&result.sessions[0]));
        assert!(hints(&mut table, S1, 1, SignalEffect::None));
        assert!(!hints(&mut table, S1, 1, SignalEffect::None));
    }

    #[test]
    fn every_result_that_reports_the_execution_reopens_the_pass() {
        // La regola «una volta per passaggio» vale di per sé, non per
        // interposto `prepared`: un'esecuzione che la tabella ricorda e che un
        // risultato riporta di nuovo senza le capability deve poter avvisare
        // un'altra volta. È uno stato che oggi il codice non produce —
        // un'esecuzione avvisata resta pronta finché la tabella la ricorda —
        // quindi lo si costruisce a mano, come farebbe un futuro «non più
        // pronta».
        let mut table = table();
        discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert!(hints(&mut table, S1, 1, SignalEffect::None));
        assert!(!hints(&mut table, S1, 1, SignalEffect::None));
        table
            .executions
            .get_mut(&(S1.to_owned(), 1))
            .expect("esecuzione ricordata")
            .prepared = false;
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert!(!declares_approvals(&result.sessions[0]));
        // Il risultato l'ha riportata di nuovo senza le capability: il
        // passaggio è riaperto, e il primo avviso lo chiude.
        assert!(hints(&mut table, S1, 1, SignalEffect::None));
        assert!(!hints(&mut table, S1, 1, SignalEffect::None));
    }

    #[test]
    fn a_signal_for_an_execution_the_hub_has_not_been_told_about_sends_no_hint() {
        let mut table = table();
        // Prima di qualunque discovery l'esecuzione è sconosciuta.
        assert!(!hints(&mut table, S1, 1, SignalEffect::None));
        // La discovery successiva la riporta già pronta: nessun avviso serve,
        // né prima né dopo.
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert!(declares_approvals(&result.sessions[0]));
        assert!(!hints(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Working)
        ));
    }

    #[test]
    fn a_signal_for_a_session_no_longer_reported_to_the_hub_sends_no_hint() {
        let mut table = table();
        let id = session(S1, 1);
        discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        table.attach(&id);
        signal(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Working),
        );
        // Scomparsa dalla discovery: la tabella la ricorda, perché ha emesso
        // eventi, ma l'hub non la riceve più in un risultato.
        discover(&mut table, Vec::new());
        assert!(!hints(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Completed)
        ));
        // Riappare preparata: la discovery la riporta con le capability, e
        // nessun segnale avvisa più.
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert!(declares_approvals(&result.sessions[0]));
        assert!(!hints(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Working)
        ));
    }

    #[test]
    fn a_concluding_signal_sends_no_hint() {
        let mut table = table();
        discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        table.attach(&session(S1, 1));
        // `SessionEnd` come primo segnale: l'esecuzione si conclude e nessuna
        // discovery la riporterà pronta. Un avviso non avrebbe scopo.
        let outcome = table.apply_signal(S1, 1, SignalEffect::Ended(CompletionReason::Unknown));
        assert!(!outcome.hint);
        assert_eq!(outcome.events.len(), 1);
        // Dopo la conclusione nessun segnale ha effetto.
        assert!(!hints(&mut table, S1, 1, SignalEffect::None));
        assert!(!hints(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Approval)
        ));
    }

    #[test]
    fn executions_prepared_together_hint_once_each_for_their_own_session() {
        let mut table = table();
        let result = discover(
            &mut table,
            vec![entry(S1, 1, Some("busy")), entry(S2, 2, Some("busy"))],
        );
        let unprepared = result
            .sessions
            .iter()
            .all(|session| !declares_approvals(session));
        assert!(unprepared);
        // Due esecuzioni riportate senza le capability diventano pronte prima
        // del risultato successivo: ciascuna avvisa una volta sola, per il
        // proprio `sessionId`, quello del `discoveryResult`.
        for (cc, pid) in [(S1, 1), (S2, 2)] {
            let id = session(cc, pid);
            assert!(result.sessions.iter().any(|s| s.session_id == id));
            let outcome = table.apply_signal(cc, pid, SignalEffect::None);
            assert!(outcome.hint, "{cc}");
            assert_eq!(outcome.session_id, Some(id));
            assert!(!hints(&mut table, cc, pid, SignalEffect::None), "{cc}");
        }
        // Un avviso per esecuzione e per passaggio: due in tutto.
        let result = discover(
            &mut table,
            vec![entry(S1, 1, Some("busy")), entry(S2, 2, Some("busy"))],
        );
        let prepared = result.sessions.iter().all(declares_approvals);
        assert!(prepared);
        assert!(!hints(&mut table, S1, 1, SignalEffect::None));
        assert!(!hints(&mut table, S2, 2, SignalEffect::None));
    }

    #[test]
    fn a_session_missing_from_a_successful_discovery_is_reported_once() {
        let mut table = table();
        // Alla prima discovery nessuna scomparsa.
        discover(
            &mut table,
            vec![entry(S1, 1, Some("busy")), entry(S2, 2, Some("busy"))],
        );
        assert!(table.take_vanished().is_empty());
        // Riappaiono in un altro ordine: nessuna scomparsa.
        discover(
            &mut table,
            vec![entry(S2, 2, Some("busy")), entry(S1, 1, Some("busy"))],
        );
        assert!(table.take_vanished().is_empty());
        // S2 scompare, anche senza eventi emessi: la tabella la dimentica,
        // la scomparsa resta riferita.
        discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert_eq!(table.take_vanished(), vec![session(S2, 2)]);
        assert!(table.take_vanished().is_empty());
        // Un guasto della discovery non fa scomparire nessuna.
        table.discovery_result(
            DiscoveryId::new("d").expect("id"),
            DiscoveryOutcome::Failed,
            VERSION,
        );
        assert!(table.take_vanished().is_empty());
        // Scompare anche una sessione che la tabella ricorda perché ha emesso
        // eventi.
        table.attach(&session(S1, 1));
        signal(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Completed),
        );
        discover(&mut table, Vec::new());
        assert_eq!(table.take_vanished(), vec![session(S1, 1)]);
        // Una conclusione comunicata con `ended` non è una scomparsa.
        let mut table = SessionTable::new().expect("tabella");
        discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        signal(
            &mut table,
            S1,
            1,
            SignalEffect::Ended(CompletionReason::Unknown),
        );
        assert!(table.take_vanished().is_empty());
        discover(&mut table, Vec::new());
        assert!(table.take_vanished().is_empty(), "era già conclusa");
    }

    #[test]
    fn unknown_version_degrades_the_runtime() {
        let mut table = table();
        let result = table.discovery_result(
            DiscoveryId::new("d1").expect("id"),
            DiscoveryOutcome::Listed(Vec::new()),
            ids::UNKNOWN_VERSION,
        );
        assert_eq!(result.runtimes[0].state, RuntimeState::Degraded);
        assert_encodable(&result);
    }

    #[test]
    fn the_first_signal_is_a_change_even_with_the_same_discovery_state() {
        let mut table = table();
        discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        let id = session(S1, 1);
        table.attach(&id);
        let events = signal(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Working),
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].session_id, id);
        assert_eq!(events[0].revision, 1);
        assert_eq!(updated(&events[0]), SessionState::Working);
        // Uno stato uguale al precedente non produce eventi.
        assert!(
            signal(
                &mut table,
                S1,
                1,
                SignalEffect::State(SessionState::Working)
            )
            .is_empty()
        );
        let events = signal(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Approval),
        );
        assert_eq!(events[0].revision, 2);
        assert_eq!(updated(&events[0]), SessionState::Approval);
        // La discovery riporta lo stato dell'ultimo segnale, non lo `status`.
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert_eq!(states(&result)[id.as_str()], SessionState::Approval);
    }

    #[test]
    fn a_signal_before_discovery_waits_for_it() {
        let mut table = table();
        assert!(
            signal(
                &mut table,
                S1,
                7,
                SignalEffect::State(SessionState::Completed)
            )
            .is_empty()
        );
        assert_eq!(table.pending_len(), 1);
        // Resta soltanto l'ultimo stato.
        table.apply_signal(S1, 7, SignalEffect::Ended(CompletionReason::Completed));
        assert_eq!(table.pending_len(), 1);
        let result = discover(&mut table, vec![entry(S1, 7, Some("busy"))]);
        // Conclusa prima di essere scoperta: non è più dichiarata.
        assert!(result.sessions.is_empty());
        assert_eq!(table.pending_len(), 0);
        // Dopo la conclusione nessun segnale ha effetto.
        assert!(
            signal(
                &mut table,
                S1,
                7,
                SignalEffect::State(SessionState::Working)
            )
            .is_empty()
        );
        assert_eq!(table.pending_len(), 0);
    }

    #[test]
    fn session_end_is_final() {
        let mut table = table();
        discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        let id = session(S1, 1);
        table.attach(&id);
        let events = signal(
            &mut table,
            S1,
            1,
            SignalEffect::Ended(CompletionReason::Unknown),
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].revision, 1);
        assert_eq!(
            events[0].event,
            SessionEventKind::Ended {
                completion: CompletionReason::Unknown
            }
        );
        // Una sessione conclusa non può più ricevere richieste.
        let outcome = table.apply_signal(S1, 1, SignalEffect::State(SessionState::Approval));
        assert!(!outcome.attached);
        assert!(outcome.events.is_empty());
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert!(result.sessions.is_empty());
        assert_encodable(&result);
    }

    #[test]
    fn signals_are_attributed_to_the_right_execution() {
        let mut table = table();
        discover(
            &mut table,
            vec![entry(S1, 501, Some("busy")), entry(S1, 502, Some("busy"))],
        );
        let a = session(S1, 501);
        let b = session(S1, 502);
        table.attach(&a);
        table.attach(&b);
        let events = signal(
            &mut table,
            S1,
            502,
            SignalEffect::State(SessionState::Completed),
        );
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].session_id, b);
        // Un PID che nessuna esecuzione dichiara resta in attesa.
        assert!(
            signal(
                &mut table,
                S1,
                999_999,
                SignalEffect::State(SessionState::Completed)
            )
            .is_empty()
        );
        assert_eq!(table.pending_len(), 1);
        let result = discover(
            &mut table,
            vec![entry(S1, 501, Some("busy")), entry(S1, 502, Some("busy"))],
        );
        let states = states(&result);
        assert_eq!(states[a.as_str()], SessionState::Working);
        assert_eq!(states[b.as_str()], SessionState::Completed);
        // Due esecuzioni della stessa conversazione: stesso conversationId.
        let conversations: BTreeSet<&str> = result
            .sessions
            .iter()
            .map(|s| s.conversation.conversation_id.as_str())
            .collect();
        assert_eq!(conversations, BTreeSet::from([S1]));
    }

    #[test]
    fn a_failed_discovery_keeps_known_sessions_as_unknown() {
        let mut table = table();
        discover(
            &mut table,
            vec![entry(S1, 1, Some("busy")), entry(S2, 2, Some("idle"))],
        );
        let failed = table.discovery_result(
            DiscoveryId::new("d2").expect("id"),
            DiscoveryOutcome::Failed,
            VERSION,
        );
        assert_encodable(&failed);
        assert_eq!(failed.runtimes[0].state, RuntimeState::Degraded);
        let known = states(&failed);
        assert_eq!(known.len(), 2);
        assert!(known.values().all(|state| *state == SessionState::Unknown));
        // La discovery successiva ripristina lo stato osservato.
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert_eq!(
            states(&result)[session(S1, 1).as_str()],
            SessionState::Working
        );
        // S2 non è più elencata: non è più dichiarata, nemmeno in caso di guasto.
        let failed = table.discovery_result(
            DiscoveryId::new("d4").expect("id"),
            DiscoveryOutcome::Failed,
            VERSION,
        );
        assert_eq!(states(&failed).len(), 1);
        assert_eq!(
            states(&failed)[session(S1, 1).as_str()],
            SessionState::Unknown
        );
    }

    #[test]
    fn vanished_executions_are_forgotten_unless_they_emitted_events() {
        let mut table = table();
        discover(
            &mut table,
            vec![entry(S1, 1, Some("busy")), entry(S2, 2, Some("busy"))],
        );
        let a = session(S1, 1);
        let b = session(S2, 2);
        table.attach(&a);
        table.attach(&b);
        // Solo `a` ha emesso un evento.
        table.apply_signal(S1, 1, SignalEffect::State(SessionState::Completed));
        let empty = discover(&mut table, Vec::new());
        assert!(empty.sessions.is_empty());
        assert_encodable(&empty);
        // Riappaiono: `a` riprende dalle sue revisioni, `b` ricomincia.
        discover(
            &mut table,
            vec![entry(S1, 1, Some("busy")), entry(S2, 2, Some("busy"))],
        );
        table.attach(&a);
        table.attach(&b);
        let events = signal(&mut table, S1, 1, SignalEffect::State(SessionState::Error));
        assert_eq!(events[0].revision, 2);
        let events = signal(&mut table, S2, 2, SignalEffect::State(SessionState::Error));
        assert_eq!(events[0].revision, 1);
    }

    #[test]
    fn detach_stops_events_but_not_the_signals() {
        let mut table = table();
        discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        let id = session(S1, 1);
        table.attach(&id);
        table.attach(&id);
        assert_eq!(
            signal(
                &mut table,
                S1,
                1,
                SignalEffect::State(SessionState::Completed)
            )
            .len(),
            1
        );
        table.detach(&id);
        assert!(signal(&mut table, S1, 1, SignalEffect::State(SessionState::Error)).is_empty());
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert_eq!(states(&result)[id.as_str()], SessionState::Error);
        // Un attach a una sessione sconosciuta non fa nulla.
        table.attach(&session(S2, 9));
        table.detach(&session(S2, 9));
        assert_encodable(&result);
    }

    #[test]
    fn pending_signals_are_bounded() {
        let mut table = table();
        for pid in 1..=MAX_PENDING as u32 + 2 {
            table.apply_signal(S1, pid, SignalEffect::State(SessionState::Working));
        }
        assert_eq!(table.pending_len(), MAX_PENDING);
        // Le più vecchie sono state scartate: le recenti si applicano ancora.
        let result = discover(
            &mut table,
            vec![entry(S1, MAX_PENDING as u32 + 2, Some("idle"))],
        );
        assert_eq!(
            states(&result)[session(S1, MAX_PENDING as u32 + 2).as_str()],
            SessionState::Working
        );
    }

    #[test]
    fn the_channel_extends_the_capabilities_of_a_prepared_session() {
        let mut table = table();
        let id = session(S1, 1);
        // Canale collegato prima della discovery: senza un segnale la
        // sessione resta non preparata, e il canale solo non basta.
        assert!(table.channel_connected(S1).is_empty());
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert_eq!(
            capabilities_of(&result, &id),
            (vec!["discoverSessions", "readStatus"], not_prepared())
        );
        // Il segnale prepara l'esecuzione: il risultato successivo la riporta
        // con tutte le capability.
        signal(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Working),
        );
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert_eq!(
            capabilities_of(&result, &id),
            (all_declared(), BTreeMap::new())
        );
        assert!(declares_input(&result.sessions[0]));
        assert!(table.inputs_reported(&id));
        // Chiuso il canale, il risultato successivo le ritira.
        table.channel_disconnected(S1);
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert_eq!(
            capabilities_of(&result, &id),
            (prepared_capabilities(), preview_not_enabled())
        );
        assert!(!declares_input(&result.sessions[0]));
        assert!(!table.inputs_reported(&id));
        // Una seconda sessione, mai segnalata e senza canale, non offre nulla.
        let result = discover(
            &mut table,
            vec![entry(S1, 1, Some("busy")), entry(S2, 2, Some("busy"))],
        );
        assert_eq!(
            capabilities_of(&result, &id),
            (prepared_capabilities(), preview_not_enabled())
        );
        assert_eq!(
            capabilities_of(&result, &session(S2, 2)),
            (vec!["discoverSessions", "readStatus"], not_prepared())
        );
        assert_encodable(&result);
    }

    #[test]
    fn a_stop_before_the_discovery_is_kept_for_the_background_session() {
        let mut table = table();
        let id = session(S1, 1);
        // Il `Stop` arriva prima che la discovery elenchi la sessione: si
        // ricorda, perché il segnale non si ripete.
        table.note_stop(S1, 1);
        let mut background = entry(S1, 1, Some("idle"));
        background.background = true;
        discover(&mut table, vec![background]);
        // Senza collegamento non si consuma.
        assert_eq!(table.take_attached_stop(&id), None);
        table.attach(&id);
        assert_eq!(table.take_attached_stop(&id), Some((S1.to_owned(), 1)));
        // Consumato una volta sola.
        assert_eq!(table.take_attached_stop(&id), None);
    }

    #[test]
    fn a_stop_is_dropped_for_a_foreground_session_or_a_new_turn() {
        let mut table = table();
        let id = session(S1, 1);
        // Un'esecuzione foreground non consuma il `Stop`: la discovery lo
        // scarta.
        table.note_stop(S1, 1);
        discover(&mut table, vec![entry(S1, 1, Some("idle"))]);
        table.attach(&id);
        assert_eq!(table.take_attached_stop(&id), None);
        // Un nuovo turno rende stantio quello di una sessione background.
        let mut background = entry(S1, 1, Some("idle"));
        background.background = true;
        discover(&mut table, vec![background]);
        table.note_stop(S1, 1);
        table.clear_stop(S1, 1);
        table.attach(&id);
        assert_eq!(table.take_attached_stop(&id), None);
    }

    #[test]
    fn a_background_session_declares_input_without_a_channel() {
        let mut table = table();
        let id = session(S1, 1);
        // Background di Totum: la consegna passa dal resume (M6.2), quindi il
        // canale non serve.
        let mut background = entry(S1, 1, Some("idle"));
        background.background = true;
        background.cwd = PathBuf::from("/t/root/sub");
        // Prima di un segnale resta non preparata, come ogni esecuzione.
        let result = discover(&mut table, vec![background.clone()]);
        assert_eq!(
            capabilities_of(&result, &id),
            (vec!["discoverSessions", "readStatus"], not_prepared())
        );
        signal(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Working),
        );
        let result = discover(&mut table, vec![background]);
        assert_eq!(
            capabilities_of(&result, &id),
            (all_declared(), BTreeMap::new())
        );
        assert!(declares_input(&result.sessions[0]));
        assert!(table.inputs_reported(&id));
        // La directory del sender del resume è quella canonica della discovery.
        assert_eq!(
            table.background_cwd(S1, 1),
            Some(PathBuf::from("/t/root/sub"))
        );
        // La stessa conversazione in primo piano, senza canale, ritira gli
        // input e non ha una directory di ripresa.
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert_eq!(
            capabilities_of(&result, &id),
            (prepared_capabilities(), preview_not_enabled())
        );
        assert_eq!(table.background_cwd(S1, 1), None);
        assert_encodable(&result);
    }

    #[test]
    fn a_background_session_that_left_the_discovery_has_no_resume_directory() {
        let mut table = table();
        let mut background = entry(S1, 1, Some("idle"));
        background.background = true;
        background.cwd = PathBuf::from("/t/root/sub");
        discover(&mut table, vec![background]);
        assert_eq!(
            table.background_cwd(S1, 1),
            Some(PathBuf::from("/t/root/sub"))
        );
        // Svanita dall'ultima discovery: nessuna consegna verso una
        // directory che l'hub non vede più (rilievo M5 della revisione).
        discover(&mut table, vec![]);
        assert_eq!(table.background_cwd(S1, 1), None);
    }

    #[test]
    fn acquiring_the_channel_hints_the_hub_once_per_pass() {
        let mut table = table();
        let id = session(S1, 1);
        discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        // Il segnale prepara la sessione; il risultato la riporta con le
        // approvazioni ma senza input, perché il canale non c'è.
        signal(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Working),
        );
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert!(declares_approvals(&result.sessions[0]));
        assert!(!declares_input(&result.sessions[0]));
        assert!(!table.inputs_reported(&id));
        // Il canale che si collega completa l'esecuzione: un avviso, una
        // volta per passaggio.
        assert_eq!(table.channel_connected(S1), vec![id.clone()]);
        assert!(table.channel_connected(S1).is_empty());
        // Il risultato successivo dichiara gli input e chiude il passaggio.
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert!(declares_input(&result.sessions[0]));
        assert!(table.inputs_reported(&id));
        // Un canale che si ricollega senza una nuova discovery non trova
        // nulla da avvisare: l'hub non ha mai smesso di conoscere gli input.
        table.channel_disconnected(S1);
        assert!(table.channel_connected(S1).is_empty());
    }

    #[test]
    fn a_channel_for_a_conversation_the_discovery_has_not_listed_waits_for_it() {
        let mut table = table();
        // Prima della discovery il canale è noto ma non c'è una sessione da
        // avvisare; la discovery successiva trova il canale già collegato.
        assert!(table.channel_connected(S1).is_empty());
        signal(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Working),
        );
        let result = discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert_eq!(
            capabilities_of(&result, &session(S1, 1)),
            (all_declared(), BTreeMap::new())
        );
        // Una seconda conversazione non collegata resta senza input.
        let result = discover(
            &mut table,
            vec![entry(S1, 1, Some("busy")), entry(S2, 2, Some("busy"))],
        );
        assert_eq!(
            capabilities_of(&result, &session(S2, 2)),
            (vec!["discoverSessions", "readStatus"], not_prepared())
        );
    }

    #[test]
    fn an_execution_may_be_attached_until_it_ends_or_vanishes() {
        let mut table = table();
        // Sconosciuta e senza segnali: non c'è nulla che la riguardi.
        assert!(!table.may_attach(S1, 1));
        // Un segnale conservato prima della discovery: può ancora essere
        // scoperta e collegata.
        signal(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Approval),
        );
        assert!(table.may_attach(S1, 1));
        // Un segnale che la conclude, sempre prima della discovery: non più.
        signal(
            &mut table,
            S2,
            2,
            SignalEffect::Ended(CompletionReason::Completed),
        );
        assert!(!table.may_attach(S2, 2));
        // Elencate dalla discovery: la prima sì, la seconda è già conclusa.
        discover(
            &mut table,
            vec![entry(S1, 1, Some("busy")), entry(S2, 2, Some("busy"))],
        );
        assert!(table.may_attach(S1, 1));
        assert!(!table.may_attach(S2, 2));
        // Un segnale che conclude un'esecuzione elencata.
        signal(
            &mut table,
            S1,
            1,
            SignalEffect::Ended(CompletionReason::Completed),
        );
        assert!(!table.may_attach(S1, 1));
        // Un'esecuzione elencata e mai collegata che scompare dalla
        // discovery: la tabella la dimentica e non resta alcun effetto
        // conservato che la riguardi.
        discover(&mut table, vec![entry(S1, 3, Some("busy"))]);
        signal(
            &mut table,
            S1,
            3,
            SignalEffect::State(SessionState::Approval),
        );
        assert!(table.may_attach(S1, 3));
        discover(&mut table, vec![]);
        assert!(!table.may_attach(S1, 3));
        // Un'esecuzione scomparsa che ha già emesso eventi resta in tabella
        // senza essere elencata: non può più essere collegata.
        let id = session(S1, 4);
        discover(&mut table, vec![entry(S1, 4, Some("busy"))]);
        table.attach(&id);
        signal(
            &mut table,
            S1,
            4,
            SignalEffect::State(SessionState::Working),
        );
        assert!(table.may_attach(S1, 4));
        discover(&mut table, vec![]);
        assert!(!table.may_attach(S1, 4));
    }

    #[test]
    fn an_execution_is_hinted_once_per_pass() {
        let mut table = table();
        discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        // Sconosciuta alla tabella: nessun avviso è ancora partito da qui.
        assert!(!table.already_hinted(S1, 9));
        assert!(hints(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Approval)
        ));
        assert!(table.already_hinted(S1, 1));
        // Lo stesso segnale, ancora nello stesso passaggio, non avvisa.
        assert!(!hints(
            &mut table,
            S1,
            1,
            SignalEffect::State(SessionState::Approval)
        ));
        // La discovery chiude il passaggio.
        discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert!(!table.already_hinted(S1, 1));
    }

    #[test]
    fn the_attached_execution_is_the_one_that_can_receive_a_request() {
        let mut table = table();
        let id = session(S1, 1);
        // Prima della discovery e del collegamento non c'è esecuzione.
        assert_eq!(table.attached_execution(&id), None);
        discover(&mut table, vec![entry(S1, 1, Some("busy"))]);
        assert_eq!(table.attached_execution(&id), None);
        table.attach(&id);
        assert_eq!(table.attached_execution(&id), Some((S1.to_owned(), 1)));
        // Una sessione che la tabella non conosce non ha esecuzioni collegate.
        assert_eq!(table.attached_execution(&session(S2, 2)), None);
        // Scollegata: non può ricevere una richiesta.
        table.detach(&id);
        assert_eq!(table.attached_execution(&id), None);
        // Ricollegata e poi conclusa: nemmeno.
        table.attach(&id);
        signal(
            &mut table,
            S1,
            1,
            SignalEffect::Ended(CompletionReason::Completed),
        );
        assert_eq!(table.attached_execution(&id), None);
        // Un'altra esecuzione collegata non confonde le due sessioni.
        let other = session(S2, 2);
        discover(&mut table, vec![entry(S2, 2, Some("busy"))]);
        table.attach(&other);
        assert_eq!(table.attached_execution(&other), Some((S2.to_owned(), 2)));
        assert_eq!(table.attached_execution(&id), None);
    }
}
