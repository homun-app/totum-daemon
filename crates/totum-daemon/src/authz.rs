//! Autorizzazione delle decisioni remote secondo AD-019 (D8).
//!
//! Il modulo non parla il protocollo, non apre canali e non consegna comandi.
//! Classifica le richieste che l'host riporta, verifica i grant dei controller
//! e produce due tipi che non si costruiscono altrove: [`Admission`], ottenuta
//! soltanto dalla classificazione di provenienza verificata, e
//! [`Authorization`], ottenuta soltanto da un'ammissione e da un grant. La
//! classe effettiva è il più alto fra la classe riportata dall'adapter, quella
//! che la policy assegna all'azione e il minimo del tipo di richiesta; una
//! classe assente vale `high` con conferma esplicita.
//!
//! La sospensione è uno stato esplicito per adapter: una violazione di
//! provenienza sospende subito, tre discrepanze di classe nella finestra di
//! dieci minuti sospendono con la stessa regola, e soltanto l'amministrazione
//! locale riattiva. Le sessioni sospese restano osservabili e classificabili;
//! a essere rifiutate sono le decisioni remote.
//!
//! I grant sono a destinazioni e la copertura è gerarchica (M3.1, AD-031):
//! `hub` copre ogni sessione, `project:<p>` copre le sessioni del progetto
//! `<p>` e `session:<s>` copre la sola sessione `<s>`. È la stessa regola con
//! cui [`crate::streaming`] decide la visibilità degli eventi.
//!
//! N3 (AD-059) aggiunge le azioni concesse, che non sono decisioni su una
//! richiesta dell'agente — oggi il solo `startSession` — e
//! [`Authorizer::authorize_start`]: un avvio di sessione è sempre di classe
//! `high`, con conferma esplicita, richiede l'azione nel grant e la copertura
//! di `hub` oppure `project:<projectId>`, e non passa da
//! [`Authorizer::admit`] perché non c'è una richiesta da classificare. Come
//! [`Authorization`], anche [`StartAuthorization`] si ottiene soltanto
//! dall'authorizer e il dispatcher la pretende per firma.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::{Duration, Instant};

use totum_contract::ids::{CommandId, ProductId, ProjectId, RequestId, SessionId};
use totum_contract::surface_b::{
    ActionDigest, ControllerAction, RequestDescriptor, RequestKind, RiskBasis, RiskClass,
    StructuredAction,
};

use crate::streaming::Destination;

/// Classe di un avvio di sessione: sempre `high`, per costruzione (AD-059).
pub const START_RISK: RiskClass = RiskClass::High;

/// Finestra delle discrepanze di classe: dieci minuti (AD-019).
pub const DISCREPANCY_WINDOW: Duration = Duration::from_secs(10 * 60);

/// Discrepanze nella finestra che sospendono le decisioni remote (AD-019).
pub const DISCREPANCY_THRESHOLD: usize = 3;

/// Esito della classificazione di una richiesta: classe effettiva, base e
/// conferma richiesta. `has_discrepancy` segnala una classe riportata
/// inferiore a quella della policy; la voce nei log redatti la scrive il
/// chiamante, che conosce il journal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Classification {
    risk: RiskClass,
    basis: RiskBasis,
    reported: Option<RiskClass>,
    discrepancy: bool,
}

impl Classification {
    /// Classe effettiva applicata dall'hub.
    pub fn risk(&self) -> RiskClass {
        self.risk
    }

    /// Provenienza della classe effettiva.
    pub fn basis(&self) -> RiskBasis {
        self.basis
    }

    /// Classe riportata dall'adapter, quando ne riporta una utilizzabile.
    pub fn reported(&self) -> Option<RiskClass> {
        self.reported
    }

    /// Vero se `high` richiede la conferma esplicita del controller.
    pub fn requires_confirmation(&self) -> bool {
        self.risk == RiskClass::High
    }

    /// Vero se la classe riportata era inferiore a quella della policy.
    pub fn has_discrepancy(&self) -> bool {
        self.discrepancy
    }
}

/// Policy in memoria: classe per azione e minimo per tipo di richiesta.
///
/// Un'azione sconosciuta e un minimo non configurato valgono `high`, così una
/// policy incompleta resta prudente invece di abbassare il rischio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    action_classes: BTreeMap<String, RiskClass>,
    approval_minimum: RiskClass,
    input_minimum: RiskClass,
}

impl Default for Policy {
    fn default() -> Self {
        Self::conservative()
    }
}

impl Policy {
    /// Policy senza azioni note e con entrambi i minimi a `high`.
    pub fn conservative() -> Self {
        Self {
            action_classes: BTreeMap::new(),
            approval_minimum: RiskClass::High,
            input_minimum: RiskClass::High,
        }
    }

    /// Assegna una classe all'azione identificata dal digest.
    pub fn with_action_class(mut self, digest: &ActionDigest, class: RiskClass) -> Self {
        self.action_classes
            .insert(digest.as_str().to_owned(), class);
        self
    }

    /// Fissa il minimo per il tipo di richiesta.
    pub fn with_minimum(mut self, kind: RequestKind, class: RiskClass) -> Self {
        match kind {
            RequestKind::Approval => self.approval_minimum = class,
            RequestKind::Input => self.input_minimum = class,
        }
        self
    }

    /// Classe che la policy assegna all'azione; sconosciuta vale `high`.
    pub fn action_class(&self, action: &StructuredAction) -> RiskClass {
        self.action_classes
            .get(action.digest.as_str())
            .copied()
            .unwrap_or(RiskClass::High)
    }

    /// Minimo della policy per il tipo di richiesta.
    pub fn minimum(&self, kind: RequestKind) -> RiskClass {
        match kind {
            RequestKind::Approval => self.approval_minimum,
            RequestKind::Input => self.input_minimum,
        }
    }

    /// Classifica senza verificare la provenienza: la sola policy e la classe
    /// riportata. L'ammissione passa da [`Authorizer::admit`].
    pub fn classify(
        &self,
        kind: RequestKind,
        action: &StructuredAction,
        reported: Option<RiskClass>,
    ) -> Classification {
        let floor = self.action_class(action).max(self.minimum(kind));
        let (risk, basis) = match reported {
            None => (RiskClass::High.max(floor), RiskBasis::Absent),
            Some(reported) if reported < floor => (floor, RiskBasis::Policy),
            Some(reported) => (reported, RiskBasis::Reported),
        };
        Classification {
            risk,
            basis,
            reported,
            discrepancy: reported.is_some_and(|reported| reported < floor),
        }
    }
}

/// Provenienza del messaggio che ha aperto la richiesta. Senza provenienza
/// verificata la richiesta non è decidibile da remoto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provenance {
    Verified,
    Unverified(ProvenanceFault),
}

impl Provenance {
    /// Vero soltanto per la provenienza verificata.
    pub fn is_verified(self) -> bool {
        matches!(self, Self::Verified)
    }
}

/// Motivo per cui la provenienza non è verificata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProvenanceFault {
    /// Il mittente del canale locale non è stato verificato.
    PeerUnverified,
    /// La sessione dichiarata non è nota al registro.
    UnknownSession,
    /// La superficie dichiarata non è quella attesa.
    UnknownSurface,
    /// Il ruolo del mittente non è quello dell'adapter.
    WrongRole,
}

impl fmt::Display for ProvenanceFault {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::PeerUnverified => "mittente del canale non verificato",
            Self::UnknownSession => "sessione sconosciuta",
            Self::UnknownSurface => "superficie sconosciuta",
            Self::WrongRole => "ruolo del mittente inadeguato",
        })
    }
}

/// Dati della richiesta come l'hub la presenta all'authorizer. La classe
/// effettiva e la base non fanno parte della bozza: le decide la policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestDraft {
    pub request_id: RequestId,
    pub session_id: SessionId,
    /// Progetto della sessione, che l'hub legge dal catalogo: con la sessione
    /// forma l'ambito che i grant devono coprire. Manca a una sessione che il
    /// catalogo non conosce.
    pub project: Option<ProjectId>,
    pub session_revision: u64,
    pub kind: RequestKind,
    pub action: StructuredAction,
    pub explanation: Option<String>,
    pub expires_at_unix_ms: Option<u64>,
    pub reported_risk: Option<RiskClass>,
}

/// Richiesta ammessa dall'authorizer, con la classificazione effettiva. Si
/// ottiene soltanto da [`Authorizer::admit`] e non si costruisce altrove.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Admission {
    adapter: String,
    request: RequestDescriptor,
    classification: Classification,
    project: Option<ProjectId>,
}

impl Admission {
    /// Identità logica dell'adapter che ha aperto la richiesta.
    pub fn adapter(&self) -> &str {
        &self.adapter
    }

    /// Descrizione destinata al controller, con la classe decisa dall'hub.
    pub fn request(&self) -> &RequestDescriptor {
        &self.request
    }

    /// Classificazione effettiva, con base e discrepanza.
    pub fn classification(&self) -> &Classification {
        &self.classification
    }

    /// Progetto della sessione della richiesta, se l'hub lo conosceva al
    /// momento dell'ammissione.
    pub fn project(&self) -> Option<&ProjectId> {
        self.project.as_ref()
    }
}

/// Grant di un controller: destinazioni coperte, tipi di richiesta ammessi e
/// classe massima decidibile. Un grant vuoto non consente nulla.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    controller_id: String,
    destinations: BTreeSet<Destination>,
    kinds: BTreeSet<RequestKind>,
    /// Azioni concesse che non sono decisioni su una richiesta dell'agente
    /// (N3, AD-059). Un insieme vuoto non consente nulla.
    actions: BTreeSet<ControllerAction>,
    max_class: RiskClass,
}

impl Grant {
    /// Grant senza destinazioni, senza tipi consentiti e senza azioni.
    pub fn new(controller_id: impl Into<String>, max_class: RiskClass) -> Self {
        Self {
            controller_id: controller_id.into(),
            destinations: BTreeSet::new(),
            kinds: BTreeSet::new(),
            actions: BTreeSet::new(),
            max_class,
        }
    }

    /// Copre una destinazione: `hub`, `project:<p>` oppure `session:<s>`.
    pub fn with_destination(mut self, destination: Destination) -> Self {
        self.destinations.insert(destination);
        self
    }

    /// Copre le richieste della sessione indicata: come una destinazione
    /// `session:<s>`.
    pub fn with_session(mut self, session: SessionId) -> Self {
        self.destinations.insert(Destination::session(session));
        self
    }

    /// Consente il tipo di richiesta indicato.
    pub fn with_kind(mut self, kind: RequestKind) -> Self {
        self.kinds.insert(kind);
        self
    }

    /// Concede l'azione indicata, che non è una decisione su una richiesta
    /// (N3, AD-059).
    pub fn with_action(mut self, action: ControllerAction) -> Self {
        self.actions.insert(action);
        self
    }

    /// Identificativo opaco del controller titolare del grant.
    pub fn controller_id(&self) -> &str {
        &self.controller_id
    }

    /// Classe massima che il grant consente di decidere.
    pub fn max_class(&self) -> RiskClass {
        self.max_class
    }

    /// Azioni concesse, in ordine.
    pub fn actions(&self) -> &BTreeSet<ControllerAction> {
        &self.actions
    }

    /// Vero se il grant concede l'azione indicata (N3, AD-059). Un insieme
    /// vuoto non concede nulla.
    pub fn permits(&self, action: ControllerAction) -> bool {
        self.actions.contains(&action)
    }

    /// Vero se il grant copre un progetto dell'elenco locale, con la regola
    /// gerarchica di AD-031: contiene `hub` oppure `project:<p>`. È la
    /// copertura che un avvio di sessione richiede (N3): la sessione non
    /// esiste ancora, dunque `session:<s>` non può coprirla.
    pub fn covers_project(&self, project: &ProjectId) -> bool {
        self.destinations.contains(&Destination::Hub)
            || self
                .destinations
                .contains(&Destination::Project(project.clone()))
    }

    /// Vero se il grant copre una sessione, con la regola gerarchica di
    /// AD-031: contiene `hub`, oppure `session:<s>`, oppure `project:<p>` e
    /// la sessione appartiene a `<p>`. Una sessione senza progetto — il
    /// catalogo non la conosce — non è coperta da `project:<p>` e resta
    /// coperta da `hub` e da `session:<s>`. L'hub lo verifica prima di ogni
    /// altra informazione su richiesta o comando (M2.2).
    pub fn covers_session(&self, session_id: &SessionId, project: Option<&ProjectId>) -> bool {
        self.destinations.contains(&Destination::Hub)
            || self
                .destinations
                .contains(&Destination::Session(session_id.clone()))
            || project.is_some_and(|project| {
                self.destinations
                    .contains(&Destination::Project(project.clone()))
            })
    }
}

/// Autorizzazione di una decisione. Si ottiene soltanto da
/// [`Authorizer::authorize`]: la dispatch di D8-P4 la pretende come token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Authorization {
    controller_id: String,
    request_id: RequestId,
    session_id: SessionId,
    digest: ActionDigest,
    risk: RiskClass,
}

impl Authorization {
    /// Controller che ha ottenuto l'autorizzazione.
    pub fn controller_id(&self) -> &str {
        &self.controller_id
    }

    /// Richiesta decisa.
    pub fn request_id(&self) -> &RequestId {
        &self.request_id
    }

    /// Sessione della richiesta.
    pub fn session_id(&self) -> &SessionId {
        &self.session_id
    }

    /// Impronta dell'azione approvata o rifiutata.
    pub fn action_digest(&self) -> &ActionDigest {
        &self.digest
    }

    /// Classe effettiva al momento dell'autorizzazione.
    pub fn risk(&self) -> RiskClass {
        self.risk
    }
}

/// Avvio di una sessione come l'hub lo presenta all'authorizer (N3,
/// AD-059): il comando, l'agente, il progetto dell'elenco e il digest del
/// prompt. Il prompt non entra nell'autorizzazione: nel token e nel journal
/// resta il suo digest SHA-256, mai il testo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartDraft {
    pub command_id: CommandId,
    pub product_id: ProductId,
    pub project_id: ProjectId,
    pub prompt_digest: ActionDigest,
}

/// Autorizzazione di un avvio di sessione (N3, AD-059). Si ottiene
/// soltanto da [`Authorizer::authorize_start`]: il dispatcher la pretende
/// per firma, come [`Authorization`] per le decisioni, e verifica che
/// corrisponda al comando consegnato.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartAuthorization {
    controller_id: String,
    command_id: CommandId,
    product_id: ProductId,
    project_id: ProjectId,
    prompt_digest: ActionDigest,
}

impl StartAuthorization {
    /// Controller che ha ottenuto l'autorizzazione.
    pub fn controller_id(&self) -> &str {
        &self.controller_id
    }

    /// Comando dell'avvio.
    pub fn command_id(&self) -> &CommandId {
        &self.command_id
    }

    /// Agente da avviare.
    pub fn product_id(&self) -> &ProductId {
        &self.product_id
    }

    /// Progetto dell'elenco in cui avviare.
    pub fn project_id(&self) -> &ProjectId {
        &self.project_id
    }

    /// Digest del primo prompt: è tutto dell'avvio che si journala.
    pub fn prompt_digest(&self) -> &ActionDigest {
        &self.prompt_digest
    }
}

/// Motivo della sospensione delle decisioni remote di un adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuspensionReason {
    /// Provenienza non verificata: sospensione immediata (AD-019).
    ProvenanceViolation,
    /// Tre discrepanze di classe nella finestra (AD-019).
    ClassDiscrepancies,
}

impl fmt::Display for SuspensionReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::ProvenanceViolation => "violazione di provenienza",
            Self::ClassDiscrepancies => "discrepanze di classe",
        })
    }
}

/// Sospensione attiva, con il motivo e l'istante in cui è iniziata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Suspension {
    reason: SuspensionReason,
    since: Instant,
}

impl Suspension {
    /// Motivo della sospensione.
    pub fn reason(&self) -> SuspensionReason {
        self.reason
    }

    /// Istante della sospensione, secondo il clock iniettato.
    pub fn since(&self) -> Instant {
        self.since
    }
}

/// Rifiuto dell'authorizer. Non è un errore applicativo del protocollo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthzError {
    /// La richiesta non ha provenienza verificata e non è decidibile.
    UnverifiedProvenance(ProvenanceFault),
    /// Le decisioni remote dell'adapter sono sospese.
    Suspended { reason: SuspensionReason },
    /// Il grant non copre la sessione della richiesta.
    SessionNotGranted,
    /// Il grant non copre il progetto dell'elenco in cui avviare una sessione
    /// (N3, AD-059).
    ProjectNotGranted,
    /// Il grant non concede l'azione: un avvio non è una decisione su una
    /// richiesta e vive nell'insieme `actions` (N3, AD-059).
    ActionNotGranted,
    /// Il grant non copre il tipo di richiesta.
    KindNotGranted(RequestKind),
    /// La classe effettiva supera quella massima del grant.
    ClassAboveGrant { risk: RiskClass, granted: RiskClass },
    /// La classe effettiva è `high` e il controller non ha confermato.
    ConfirmationRequired,
}

impl fmt::Display for AuthzError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnverifiedProvenance(fault) => {
                write!(formatter, "provenienza non verificata: {fault}")
            }
            Self::Suspended { reason } => {
                write!(formatter, "decisioni remote sospese: {reason}")
            }
            Self::SessionNotGranted => formatter.write_str("sessione non coperta dal grant"),
            Self::ProjectNotGranted => formatter.write_str("progetto non coperto dal grant"),
            Self::ActionNotGranted => formatter.write_str("azione non concessa"),
            Self::KindNotGranted(kind) => write!(formatter, "richiesta non consentita: {kind:?}"),
            Self::ClassAboveGrant { risk, granted } => {
                write!(
                    formatter,
                    "classe {risk:?} oltre il massimo del grant {granted:?}"
                )
            }
            Self::ConfirmationRequired => {
                formatter.write_str("la classe high richiede la conferma esplicita")
            }
        }
    }
}

impl std::error::Error for AuthzError {}

#[derive(Clone, Debug, Default)]
struct AdapterState {
    suspension: Option<Suspension>,
    discrepancies: Vec<Instant>,
}

/// Policy e stato di sospensione per adapter. Il clock è iniettato: ogni
/// metodo che misura tempo riceve l'istante corrente, così le soglie sono
/// verificabili senza attese reali.
#[derive(Clone, Debug, Default)]
pub struct Authorizer {
    policy: Policy,
    adapters: BTreeMap<String, AdapterState>,
}

impl Authorizer {
    /// Costruisce l'authorizer con la policy indicata.
    pub fn new(policy: Policy) -> Self {
        Self {
            policy,
            adapters: BTreeMap::new(),
        }
    }

    /// Policy applicata.
    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    /// Sospensione attiva per l'adapter, se presente.
    pub fn suspension(&self, adapter: &str) -> Option<Suspension> {
        self.adapters
            .get(adapter)
            .and_then(|state| state.suspension)
    }

    /// Riattiva le decisioni remote dell'adapter. È il percorso
    /// dell'amministrazione locale: il modulo non offre un modo remoto e la
    /// chiamata azzera anche la finestra delle discrepanze.
    pub fn reactivate_locally(&mut self, adapter: &str) -> bool {
        match self.adapters.get_mut(adapter) {
            Some(state) if state.suspension.is_some() => {
                state.suspension = None;
                state.discrepancies.clear();
                true
            }
            _ => false,
        }
    }

    /// Ricostituisce l'ammissione di una richiesta già aperta e journalata,
    /// quando l'hub non ha più l'ammissione in memoria (M2.2: dopo la
    /// riapertura, finché l'adapter non ripresenta la richiesta). La
    /// classificazione è quella conservata nella descrizione: non si ricalcola
    /// con la policy corrente e una discrepanza già registrata all'apertura non
    /// viene contata una seconda volta. `project` è il progetto della sessione
    /// che l'hub legge dal catalogo, come all'apertura.
    pub fn readmit(
        &self,
        adapter: &str,
        request: RequestDescriptor,
        project: Option<ProjectId>,
    ) -> Admission {
        let classification = Classification {
            risk: request.risk,
            basis: request.risk_basis,
            reported: request.reported_risk,
            discrepancy: false,
        };
        Admission {
            adapter: adapter.to_owned(),
            request,
            classification,
            project,
        }
    }

    /// Sospende subito le decisioni remote di un adapter per una violazione
    /// di provenienza che non passa da [`Self::admit`], perché non apre una
    /// richiesta: per esempio una chiusura dichiarata dall'adapter per una
    /// sessione che non gli appartiene (AD-019). Come per [`Self::admit`], le
    /// sessioni restano osservabili e la riattivazione è soltanto locale.
    pub fn suspend_for_provenance(&mut self, adapter: &str, now: Instant) {
        self.suspend(adapter, SuspensionReason::ProvenanceViolation, now);
    }

    /// Ammette una richiesta riportata dall'adapter. Una provenienza non
    /// verificata sospende subito le decisioni remote e nessuna ammissione
    /// viene prodotta. Una discrepanza di classe viene registrata nella
    /// finestra e, alla soglia, sospende le decisioni senza chiudere
    /// l'osservazione.
    pub fn admit(
        &mut self,
        adapter: &str,
        provenance: Provenance,
        draft: RequestDraft,
        now: Instant,
    ) -> Result<Admission, AuthzError> {
        if let Provenance::Unverified(fault) = provenance {
            self.suspend(adapter, SuspensionReason::ProvenanceViolation, now);
            return Err(AuthzError::UnverifiedProvenance(fault));
        }

        let classification = self
            .policy
            .classify(draft.kind, &draft.action, draft.reported_risk);
        if classification.has_discrepancy() && self.record_discrepancy(adapter, now) {
            self.suspend(adapter, SuspensionReason::ClassDiscrepancies, now);
        }

        let request = RequestDescriptor {
            request_id: draft.request_id,
            session_id: draft.session_id,
            session_revision: draft.session_revision,
            kind: draft.kind,
            action: draft.action,
            explanation: draft.explanation,
            expires_at_unix_ms: draft.expires_at_unix_ms,
            risk: classification.risk,
            risk_basis: classification.basis,
            reported_risk: classification.reported,
        };
        Ok(Admission {
            adapter: adapter.to_owned(),
            request,
            classification,
            project: draft.project,
        })
    }

    /// Autorizza una decisione su una richiesta ammessa. Rifiuta quando
    /// l'adapter è sospeso, quando il grant non copre la sessione — con la
    /// regola gerarchica di [`Grant::covers_session`], sul progetto che
    /// l'ammissione conserva —, il tipo o la classe, e quando una classe `high`
    /// arriva senza conferma esplicita.
    pub fn authorize(
        &self,
        admission: &Admission,
        grant: &Grant,
        confirmed: bool,
    ) -> Result<Authorization, AuthzError> {
        if let Some(suspension) = self.suspension(admission.adapter()) {
            return Err(AuthzError::Suspended {
                reason: suspension.reason,
            });
        }
        let request = admission.request();
        if !grant.covers_session(&request.session_id, admission.project.as_ref()) {
            return Err(AuthzError::SessionNotGranted);
        }
        if !grant.kinds.contains(&request.kind) {
            return Err(AuthzError::KindNotGranted(request.kind));
        }
        let risk = admission.classification.risk;
        if risk > grant.max_class {
            return Err(AuthzError::ClassAboveGrant {
                risk,
                granted: grant.max_class,
            });
        }
        if risk == RiskClass::High && !confirmed {
            return Err(AuthzError::ConfirmationRequired);
        }
        Ok(Authorization {
            controller_id: grant.controller_id.clone(),
            request_id: request.request_id.clone(),
            session_id: request.session_id.clone(),
            digest: request.action.digest.clone(),
            risk,
        })
    }

    /// Autorizza un avvio di sessione (N3, AD-059). Rifiuta quando
    /// l'adapter è sospeso, quando il grant non copre il progetto — `hub`
    /// oppure `project:<p>`, mai `session:<s>` —, non concede l'azione, non
    /// raggiunge la classe `high` che un avvio ha sempre, o quando la
    /// conferma esplicita manca. Non passa da [`Self::admit`]: non c'è una
    /// richiesta dell'agente da classificare, e i tipi `kinds` non c'entrano.
    pub fn authorize_start(
        &self,
        adapter: &str,
        grant: &Grant,
        draft: &StartDraft,
        confirmed: bool,
    ) -> Result<StartAuthorization, AuthzError> {
        if let Some(suspension) = self.suspension(adapter) {
            return Err(AuthzError::Suspended {
                reason: suspension.reason,
            });
        }
        if !grant.covers_project(&draft.project_id) {
            return Err(AuthzError::ProjectNotGranted);
        }
        if !grant.permits(ControllerAction::StartSession) {
            return Err(AuthzError::ActionNotGranted);
        }
        if START_RISK > grant.max_class {
            return Err(AuthzError::ClassAboveGrant {
                risk: START_RISK,
                granted: grant.max_class,
            });
        }
        if !confirmed {
            return Err(AuthzError::ConfirmationRequired);
        }
        Ok(StartAuthorization {
            controller_id: grant.controller_id.clone(),
            command_id: draft.command_id.clone(),
            product_id: draft.product_id.clone(),
            project_id: draft.project_id.clone(),
            prompt_digest: draft.prompt_digest.clone(),
        })
    }

    fn suspend(&mut self, adapter: &str, reason: SuspensionReason, now: Instant) {
        let state = self.adapters.entry(adapter.to_owned()).or_default();
        if state.suspension.is_none() {
            state.suspension = Some(Suspension { reason, since: now });
        }
    }

    fn record_discrepancy(&mut self, adapter: &str, now: Instant) -> bool {
        let state = self.adapters.entry(adapter.to_owned()).or_default();
        state
            .discrepancies
            .retain(|entry| now.duration_since(*entry) <= DISCREPANCY_WINDOW);
        state.discrepancies.push(now);
        state.discrepancies.len() >= DISCREPANCY_THRESHOLD
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digest() -> ActionDigest {
        "0123456789abcdef0123456789abcdef"
            .parse()
            .expect("impronta sintetica")
    }

    fn action() -> StructuredAction {
        StructuredAction {
            description: "Run the project test suite".to_owned(),
            digest: digest(),
        }
    }

    fn draft() -> RequestDraft {
        RequestDraft {
            request_id: "request-1".parse().expect("richiesta"),
            session_id: "session-1".parse().expect("sessione"),
            project: None,
            session_revision: 1,
            kind: RequestKind::Approval,
            action: action(),
            explanation: None,
            expires_at_unix_ms: None,
            reported_risk: None,
        }
    }

    fn grant(max_class: RiskClass) -> Grant {
        Grant::new("controller-1", max_class)
            .with_session("session-1".parse().expect("sessione"))
            .with_kind(RequestKind::Approval)
    }

    fn authorizer() -> Authorizer {
        Authorizer::new(Policy::conservative())
    }

    #[test]
    fn an_absent_class_is_always_high() {
        let mut authz = authorizer();
        let admission = authz
            .admit("ref.adapter", Provenance::Verified, draft(), Instant::now())
            .expect("richiesta ammessa");
        assert_eq!(admission.classification().risk(), RiskClass::High);
        assert_eq!(admission.classification().basis(), RiskBasis::Absent);
        assert_eq!(admission.classification().reported(), None);
        assert!(admission.classification().requires_confirmation());

        assert_eq!(
            authz.authorize(&admission, &grant(RiskClass::High), false),
            Err(AuthzError::ConfirmationRequired)
        );
        authz
            .authorize(&admission, &grant(RiskClass::High), true)
            .expect("la conferma esplicita sblocca high");
    }

    #[test]
    fn the_effective_class_is_the_highest_of_reported_and_policy() {
        let mut authz = Authorizer::new(
            Policy::conservative()
                .with_action_class(&digest(), RiskClass::Medium)
                .with_minimum(RequestKind::Approval, RiskClass::Low),
        );

        let mut low = draft();
        low.reported_risk = Some(RiskClass::Low);
        let admitted = authz
            .admit(
                "ref.adapter",
                Provenance::Verified,
                low.clone(),
                Instant::now(),
            )
            .expect("richiesta ammessa");
        assert_eq!(admitted.classification().risk(), RiskClass::Medium);
        assert_eq!(admitted.classification().basis(), RiskBasis::Policy);
        assert!(admitted.classification().has_discrepancy());

        let mut medium = draft();
        medium.reported_risk = Some(RiskClass::Medium);
        let admitted = authz
            .admit("ref.adapter", Provenance::Verified, medium, Instant::now())
            .expect("richiesta ammessa");
        assert_eq!(admitted.classification().risk(), RiskClass::Medium);
        assert_eq!(admitted.classification().basis(), RiskBasis::Reported);
        assert!(!admitted.classification().has_discrepancy());

        let mut high = draft();
        high.reported_risk = Some(RiskClass::High);
        let admitted = authz
            .admit("ref.adapter", Provenance::Verified, high, Instant::now())
            .expect("richiesta ammessa");
        assert_eq!(admitted.classification().risk(), RiskClass::High);
        assert_eq!(admitted.classification().basis(), RiskBasis::Reported);
    }

    #[test]
    fn the_minimum_of_the_request_kind_raises_the_class() {
        let mut authz = Authorizer::new(
            Policy::conservative()
                .with_action_class(&digest(), RiskClass::Low)
                .with_minimum(RequestKind::Approval, RiskClass::Medium),
        );
        let mut reported = draft();
        reported.reported_risk = Some(RiskClass::Low);
        let admitted = authz
            .admit(
                "ref.adapter",
                Provenance::Verified,
                reported,
                Instant::now(),
            )
            .expect("richiesta ammessa");
        assert_eq!(admitted.classification().risk(), RiskClass::Medium);
        assert_eq!(admitted.classification().basis(), RiskBasis::Policy);
    }

    #[test]
    fn a_grant_must_cover_session_kind_and_class() {
        let mut authz = authorizer();
        let admission = authz
            .admit("ref.adapter", Provenance::Verified, draft(), Instant::now())
            .expect("richiesta ammessa");

        let other_session =
            Grant::new("controller-1", RiskClass::High).with_kind(RequestKind::Approval);
        assert_eq!(
            authz.authorize(&admission, &other_session, true),
            Err(AuthzError::SessionNotGranted)
        );

        let other_kind = Grant::new("controller-1", RiskClass::High)
            .with_session("session-1".parse().expect("sessione"))
            .with_kind(RequestKind::Input);
        assert_eq!(
            authz.authorize(&admission, &other_kind, true),
            Err(AuthzError::KindNotGranted(RequestKind::Approval))
        );

        assert_eq!(
            authz.authorize(&admission, &grant(RiskClass::Medium), true),
            Err(AuthzError::ClassAboveGrant {
                risk: RiskClass::High,
                granted: RiskClass::Medium,
            })
        );

        let authorization = authz
            .authorize(&admission, &grant(RiskClass::High), true)
            .expect("grant completo");
        assert_eq!(authorization.controller_id(), "controller-1");
        assert_eq!(authorization.request_id().as_str(), "request-1");
        assert_eq!(authorization.session_id().as_str(), "session-1");
        assert_eq!(authorization.action_digest(), &digest());
        assert_eq!(authorization.risk(), RiskClass::High);
    }

    #[test]
    fn unverified_provenance_opens_no_request_and_suspends_decisions() {
        let mut authz = authorizer();
        let error = authz
            .admit(
                "ref.adapter",
                Provenance::Unverified(ProvenanceFault::PeerUnverified),
                draft(),
                Instant::now(),
            )
            .expect_err("la provenienza non verificata non ammette");
        assert_eq!(
            error,
            AuthzError::UnverifiedProvenance(ProvenanceFault::PeerUnverified)
        );
        let suspension = authz
            .suspension("ref.adapter")
            .expect("sospensione immediata");
        assert_eq!(suspension.reason(), SuspensionReason::ProvenanceViolation);

        let admission = authz
            .admit("ref.adapter", Provenance::Verified, draft(), Instant::now())
            .expect("l'osservazione continua");
        assert_eq!(
            authz.authorize(&admission, &grant(RiskClass::High), true),
            Err(AuthzError::Suspended {
                reason: SuspensionReason::ProvenanceViolation
            })
        );

        assert!(authz.reactivate_locally("ref.adapter"));
        assert!(!authz.reactivate_locally("ref.adapter"));
        authz
            .authorize(&admission, &grant(RiskClass::High), true)
            .expect("la riattivazione locale sblocca");
    }

    fn discrepant_authorizer() -> Authorizer {
        Authorizer::new(
            Policy::conservative()
                .with_action_class(&digest(), RiskClass::High)
                .with_minimum(RequestKind::Approval, RiskClass::Low),
        )
    }

    fn discrepant_draft() -> RequestDraft {
        let mut draft = draft();
        draft.reported_risk = Some(RiskClass::Low);
        draft
    }

    #[test]
    fn three_discrepancies_in_ten_minutes_suspend_decisions() {
        let mut authz = discrepant_authorizer();
        let start = Instant::now();
        let first = authz
            .admit(
                "ref.adapter",
                Provenance::Verified,
                discrepant_draft(),
                start,
            )
            .expect("prima richiesta ammessa");
        authz
            .authorize(&first, &grant(RiskClass::High), true)
            .expect("sotto soglia");

        let second = authz
            .admit(
                "ref.adapter",
                Provenance::Verified,
                discrepant_draft(),
                start + Duration::from_secs(60),
            )
            .expect("seconda richiesta ammessa");
        authz
            .authorize(&second, &grant(RiskClass::High), true)
            .expect("sotto soglia");

        let third = authz
            .admit(
                "ref.adapter",
                Provenance::Verified,
                discrepant_draft(),
                start + Duration::from_secs(120),
            )
            .expect("terza richiesta ammessa");
        let suspension = authz.suspension("ref.adapter").expect("soglia raggiunta");
        assert_eq!(suspension.reason(), SuspensionReason::ClassDiscrepancies);
        assert_eq!(
            authz.authorize(&third, &grant(RiskClass::High), true),
            Err(AuthzError::Suspended {
                reason: SuspensionReason::ClassDiscrepancies
            })
        );
    }

    #[test]
    fn discrepancies_outside_the_window_do_not_accumulate() {
        let mut authz = discrepant_authorizer();
        let start = Instant::now();
        for offset in [0u64, 11 * 60, 22 * 60] {
            authz
                .admit(
                    "ref.adapter",
                    Provenance::Verified,
                    discrepant_draft(),
                    start + Duration::from_secs(offset),
                )
                .expect("richiesta ammessa");
        }
        assert!(authz.suspension("ref.adapter").is_none());
    }

    #[test]
    fn matching_reports_are_not_discrepancies() {
        let mut authz = discrepant_authorizer();
        let mut draft = draft();
        draft.reported_risk = Some(RiskClass::High);
        let admission = authz
            .admit("ref.adapter", Provenance::Verified, draft, Instant::now())
            .expect("richiesta ammessa");
        assert!(!admission.classification().has_discrepancy());
        assert!(authz.suspension("ref.adapter").is_none());
    }

    #[test]
    fn readmitting_a_persisted_request_keeps_its_class_and_counts_no_discrepancy() {
        let mut authz = discrepant_authorizer();
        let opened = authz
            .admit(
                "ref.adapter",
                Provenance::Verified,
                discrepant_draft(),
                Instant::now(),
            )
            .expect("richiesta ammessa");
        assert_eq!(opened.classification().basis(), RiskBasis::Policy);

        // Una policy cambiata nel frattempo non riclassifica la richiesta
        // aperta, e ripresentarla non avvicina la soglia delle discrepanze.
        let changed = Authorizer::new(
            Policy::conservative()
                .with_action_class(&digest(), RiskClass::Low)
                .with_minimum(RequestKind::Approval, RiskClass::Low),
        );
        for _ in 0..DISCREPANCY_THRESHOLD {
            let restored = changed.readmit(
                "ref.adapter",
                opened.request().clone(),
                opened.project().cloned(),
            );
            assert_eq!(restored.request(), opened.request());
            assert_eq!(restored.classification().risk(), RiskClass::High);
            assert_eq!(restored.classification().basis(), RiskBasis::Policy);
            assert!(!restored.classification().has_discrepancy());
        }
        assert!(changed.suspension("ref.adapter").is_none());
    }

    #[test]
    fn a_provenance_violation_without_a_request_suspends_decisions() {
        let mut authz = authorizer();
        let admission = authz
            .admit("ref.adapter", Provenance::Verified, draft(), Instant::now())
            .expect("richiesta ammessa");
        assert!(authz.suspension("ref.adapter").is_none());

        authz.suspend_for_provenance("ref.adapter", Instant::now());
        let suspension = authz
            .suspension("ref.adapter")
            .expect("sospensione immediata");
        assert_eq!(suspension.reason(), SuspensionReason::ProvenanceViolation);
        assert_eq!(
            authz.authorize(&admission, &grant(RiskClass::High), true),
            Err(AuthzError::Suspended {
                reason: SuspensionReason::ProvenanceViolation
            })
        );
        assert!(authz.reactivate_locally("ref.adapter"));
        authz
            .authorize(&admission, &grant(RiskClass::High), true)
            .expect("la riattivazione locale sblocca");
    }

    #[test]
    fn a_grant_states_whether_it_covers_a_session() {
        let grant = grant(RiskClass::High);
        assert!(grant.covers_session(&"session-1".parse().expect("sessione"), None));
        assert!(!grant.covers_session(&"session-2".parse().expect("sessione"), None));
    }

    #[test]
    fn a_hub_grant_covers_every_session_and_a_project_grant_its_own() {
        let one: SessionId = "session-1".parse().expect("sessione");
        let other: SessionId = "session-2".parse().expect("sessione");
        let project = |id: &str| id.parse::<ProjectId>().expect("progetto");

        let hub = Grant::new("controller-1", RiskClass::High).with_destination(Destination::hub());
        assert!(hub.covers_session(&one, Some(&project("proj.one"))));
        assert!(hub.covers_session(&other, None));

        let scoped = Grant::new("controller-1", RiskClass::High)
            .with_destination(Destination::project(project("proj.one")));
        assert!(scoped.covers_session(&one, Some(&project("proj.one"))));
        assert!(!scoped.covers_session(&other, Some(&project("proj.two"))));
        // Una sessione che il catalogo non conosce non è coperta dal progetto.
        assert!(!scoped.covers_session(&one, None));
    }

    #[test]
    fn authorize_follows_the_hierarchical_coverage_of_the_grant() {
        let project = |id: &str| id.parse::<ProjectId>().expect("progetto");
        let mut authz = authorizer();
        let mut scoped = draft();
        scoped.project = Some(project("proj.one"));
        let admission = authz
            .admit("ref.adapter", Provenance::Verified, scoped, Instant::now())
            .expect("richiesta ammessa");
        assert_eq!(admission.project().map(ProjectId::as_str), Some("proj.one"));

        // Il progetto conservato nell'ammissione è quello che conta.
        let of_project = Grant::new("controller-1", RiskClass::High)
            .with_destination(Destination::project(project("proj.one")))
            .with_kind(RequestKind::Approval);
        authz
            .authorize(&admission, &of_project, true)
            .expect("the grant covers the project of the session");

        let other_project = Grant::new("controller-1", RiskClass::High)
            .with_destination(Destination::project(project("proj.two")))
            .with_kind(RequestKind::Approval);
        assert_eq!(
            authz.authorize(&admission, &other_project, true),
            Err(AuthzError::SessionNotGranted)
        );

        // Senza progetto nell'ammissione, un grant di progetto non copre.
        let plain = authz
            .admit("ref.adapter", Provenance::Verified, draft(), Instant::now())
            .expect("richiesta ammessa");
        assert_eq!(
            authz.authorize(&plain, &of_project, true),
            Err(AuthzError::SessionNotGranted)
        );
        let hub = Grant::new("controller-1", RiskClass::High)
            .with_destination(Destination::hub())
            .with_kind(RequestKind::Approval);
        authz
            .authorize(&plain, &hub, true)
            .expect("hub copre anche una sessione senza progetto");
    }

    #[test]
    fn a_policy_cannot_lower_the_reported_class() {
        let policy = Policy::conservative()
            .with_action_class(&digest(), RiskClass::Low)
            .with_minimum(RequestKind::Approval, RiskClass::Low);
        let classification =
            policy.classify(RequestKind::Approval, &action(), Some(RiskClass::High));
        assert_eq!(classification.risk(), RiskClass::High);
        assert_eq!(classification.basis(), RiskBasis::Reported);
        assert!(!classification.has_discrepancy());
    }

    fn start_draft(project: &str) -> StartDraft {
        StartDraft {
            command_id: "cmd.start-1".parse().expect("comando"),
            product_id: "gemini-cli".parse().expect("prodotto"),
            project_id: project.parse().expect("progetto"),
            prompt_digest: digest(),
        }
    }

    /// N3 (AD-059): la copertura di un progetto è `hub` oppure `project:<p>`,
    /// mai `session:<s>`, e un'azione concessa sta nel suo insieme, fuori
    /// dai `kinds`.
    #[test]
    fn a_project_is_covered_by_hub_or_by_its_own_grant_and_actions_are_their_own_set() {
        let listed: ProjectId = "prj.5e1d9c4b7a3028f6".parse().expect("progetto");
        let hub = Grant::new("controller-1", RiskClass::High).with_destination(Destination::hub());
        assert!(hub.covers_project(&listed));
        let scoped = Grant::new("controller-1", RiskClass::High)
            .with_destination(Destination::project(listed.clone()));
        assert!(scoped.covers_project(&listed));
        assert!(
            !scoped.covers_project(&"prj.0000000000000000".parse().expect("progetto")),
            "un altro progetto non è coperto"
        );
        let session_only = Grant::new("controller-1", RiskClass::High)
            .with_session("totum.session.1".parse().expect("sessione"));
        assert!(
            !session_only.covers_project(&listed),
            "`session:<s>` non copre un avvio, che non nomina una sessione"
        );
        assert!(session_only.covers_session(&"totum.session.1".parse().expect("sessione"), None));

        // Un insieme vuoto non concede nulla; l'azione è indipendente dai tipi.
        let mut grant = Grant::new("controller-1", RiskClass::High);
        assert!(!grant.permits(ControllerAction::StartSession));
        grant = grant.with_kind(RequestKind::Approval);
        assert!(!grant.permits(ControllerAction::StartSession));
        grant = grant.with_action(ControllerAction::StartSession);
        assert!(grant.permits(ControllerAction::StartSession));
        assert_eq!(grant.actions().len(), 1);
        assert!(grant.kinds.contains(&RequestKind::Approval));
    }

    /// N3 (AD-059): un avvio richiede il progetto, l'azione, la classe `high`
    /// e la conferma esplicita, e un adapter sospeso non riceve avvii.
    #[test]
    fn a_start_needs_the_project_the_action_the_top_class_and_the_confirmation() {
        let mut authz = authorizer();
        let full = Grant::new("controller-1", RiskClass::High)
            .with_destination(Destination::hub())
            .with_action(ControllerAction::StartSession);
        let draft = start_draft("prj.5e1d9c4b7a3028f6");

        // Il progetto precede ogni altra informazione.
        let elsewhere = Grant::new("controller-1", RiskClass::High)
            .with_destination(Destination::project(
                "prj.0000000000000000".parse().expect("progetto"),
            ))
            .with_action(ControllerAction::StartSession);
        assert_eq!(
            authz.authorize_start("ref.adapter", &elsewhere, &draft, true),
            Err(AuthzError::ProjectNotGranted)
        );
        // Poi l'azione.
        let actionless =
            Grant::new("controller-1", RiskClass::High).with_destination(Destination::hub());
        assert_eq!(
            authz.authorize_start("ref.adapter", &actionless, &draft, true),
            Err(AuthzError::ActionNotGranted)
        );
        // Poi la classe: sempre `high`, qualunque sia il minimo della policy.
        let low = Grant::new("controller-1", RiskClass::Low)
            .with_destination(Destination::hub())
            .with_action(ControllerAction::StartSession);
        assert_eq!(
            authz.authorize_start("ref.adapter", &low, &draft, true),
            Err(AuthzError::ClassAboveGrant {
                risk: RiskClass::High,
                granted: RiskClass::Low
            })
        );
        // Poi la conferma esplicita.
        assert_eq!(
            authz.authorize_start("ref.adapter", &full, &draft, false),
            Err(AuthzError::ConfirmationRequired)
        );

        // Autorizzato: il token porta il controller e l'avvio, mai il prompt.
        let token = authz
            .authorize_start("ref.adapter", &full, &draft, true)
            .expect("avvio autorizzato");
        assert_eq!(token.controller_id(), "controller-1");
        assert_eq!(token.command_id(), &draft.command_id);
        assert_eq!(token.product_id(), &draft.product_id);
        assert_eq!(token.project_id(), &draft.project_id);
        assert_eq!(token.prompt_digest(), &draft.prompt_digest);

        // Un adapter sospeso non riceve avvii, nemmeno conferiti.
        authz.suspend_for_provenance("ref.adapter", Instant::now());
        assert!(matches!(
            authz.authorize_start("ref.adapter", &full, &draft, true),
            Err(AuthzError::Suspended {
                reason: SuspensionReason::ProvenanceViolation
            })
        ));
        // Un altro adapter non è toccato dalla sospensione.
        authz
            .authorize_start("ref.other", &full, &draft, true)
            .expect("la sospensione è per adapter");
    }
}
