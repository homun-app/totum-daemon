//! Vista del daemon verso la webview (DA2): ciò che il processo Rust mostra
//! dell'hub, in tipi serializzabili in `camelCase` e indipendenti dal
//! contratto di lavoro.
//!
//! Da AD-070 una voce dell'elenco può essere `pending` — il telefono è
//! associato ma non si è ancora presentato — e da AD-072 la vista `running`
//! porta l'identificativo di build del daemon, che l'applicazione confronta
//! con quello del `totum-daemon` del proprio pacchetto.
//!
//! Le viste nascono dai documenti della superficie A — [`DaemonView`] da uno
//! `statusReport`, [`ControllerListView`] da un `controllerList` e, da N7,
//! [`LocalProjectsView`] da un `localProjectList` — e portano soltanto ciò che
//! il daemon espone: niente è inventato e un campo che il rapporto non ha resta
//! assente (`null`), invece di diventare uno zero o uno stato presunto.
//!
//! [`reconcile`] decide se un'osservazione sostituisce la vista corrente: è
//! la funzione pura con cui il thread di osservazione emette soltanto sui
//! cambiamenti e lascia a un comando in corso — avvio o arresto — la propria
//! fase transitiva.

use serde::Serialize;
use totum_contract::surface_a::{
    AdapterSummary, ChannelSummary, ControllerGrantsSet, ControllerList, ControllerRenamed,
    ControllerView, ControllerViewState, HubSummary, LocalProjectList, ProjectAdded,
    ProjectRemoved, SessionCounts, StatusReport,
};
use totum_contract::surface_b::ControllerAction;
use totum_contract::surface_c::SessionState;
use totum_contract::{IdentityState, RequestKind, RiskClass};

/// Categoria di un errore: è ciò che la webview traduce in un'etichetta,
/// mentre il messaggio resta un dettaglio tecnico.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorKind {
    /// La radice di stato dell'account non esiste: il daemon non è mai stato
    /// avviato su questo account.
    StateAbsent,
    /// Il processo che risponde appartiene a un altro account oppure non è il
    /// daemon atteso.
    ForeignServer,
    /// La risposta non è un documento valido del contratto.
    InvalidResponse,
    /// Lo scambio non si è concluso entro il limite.
    Timeout,
    /// Connessione o trasporto locale falliti.
    Transport,
    /// La radice di stato o l'endpoint non sono utilizzabili o verificabili.
    Platform,
    /// Il canale amministrativo non ha un client su questa piattaforma.
    Unsupported,
    /// Nessun daemon risponde a una richiesta che ne richiede uno in
    /// esecuzione.
    NotRunning,
    /// Il binario del daemon manca.
    BinaryMissing,
    /// Il processo del daemon non è stato creato.
    SpawnFailed,
    /// Il daemon è terminato prima di diventare pronto.
    ExitedBeforeReady,
    /// Il daemon non ha risposto entro la scadenza dell'avvio.
    NotReady,
    /// Il daemon risponde ancora dopo la richiesta di arresto e la scadenza.
    StillRunning,
    /// Nessun controller con l'identificativo dato.
    UnknownController,
    /// Il controller non si administra con il daemon acceso.
    UnsupportedController,
    /// Il processo non serve la richiesta.
    Unavailable,
    /// Il daemon ha rifiutato una richiesta della finestra di pairing: il
    /// motivo viaggia accanto all'errore.
    Pairing,
    /// L'applicazione gira con privilegi elevati: la modifica è rifiutata,
    /// come dalla CLI.
    Elevated,
    /// Identità e registro non sono mai stati inizializzati: il daemon va
    /// avviato una volta prima di cambiare il suo stato.
    NotInitialized,
    /// Un altro programma detiene il lock della radice di stato.
    StateLocked,
    /// La configurazione dell'ascolto del canale non è leggibile né scrivibile.
    ChannelConfig,
    /// La modifica è stata scritta, ma il daemon non è ripartito.
    RestartFailed,
    /// L'azzeramento dell'identità è stato rifiutato o è fallito.
    ResetFailed,
    /// Un binario dell'adapter di un agente manca (DA4b).
    AgentBinaryMissing,
    /// Lo strumento dell'agente non è installato su questo computer (DA4b).
    AgentNotFound,
    /// L'agente non ha un adapter su questo sistema (DA4b).
    AgentUnsupported,
    /// Il percorso del socket degli hook è troppo lungo per il sistema (DA4b).
    HookSocketPath,
    /// `adapters.json` non è leggibile o la voce non è stata accettata (DA4b).
    AdaptersConfig,
    /// `projects.json` non è leggibile, oppure la cartella o la voce non è
    /// stata accettata (N6): il dettaglio è il testo della libreria, che
    /// resta sul computer dell'utente come i percorsi dell'elenco.
    ProjectsConfig,
    /// La cartella locale del plugin di Claude Code non si è composta (DA4b).
    Marketplace,
    /// Un comando `claude plugin` non ha dato l'esito atteso (DA4b).
    PluginCommand,
    /// L'avvio al login (DA5) non è stato letto o cambiato.
    Autostart,
    /// Qualcos'altro occupa il posto della registrazione di avvio di Totum
    /// (DA5): non viene sovrascritto né rimosso.
    AutostartForeign,
    /// Il log del daemon non si può leggere (DA6): è indipendente dal motivo,
    /// perché i motivi del daemon portano percorsi.
    LogUnavailable,
    /// Il registro dei controller non è leggibile né modificabile a daemon
    /// fermo (DA6): conta i telefoni e li revoca la disinstallazione.
    Registry,
    /// Un passo della disinstallazione non è riuscito su un file
    /// dell'applicazione (DA6): il dettaglio lo dice.
    Uninstall,
    /// L'agente di avvio del daemon non è nel pacchetto (DA7e): Totum va
    /// installato di nuovo.
    AgentMissing,
    /// L'utente ha spento Totum fra gli elementi di accesso di sistema e il
    /// servizio non registra l'agente (DA7e).
    AutostartApproval,
    /// La firma del pacchetto non è valida per il servizio di accesso (DA7e).
    AgentSignature,
    /// Un cambiamento dei permessi li avrebbe ampliati senza la conferma
    /// esplicita (AD-071): l'applicazione conferma sempre dal foglio, quindi
    /// qui c'è un disguido.
    ConfirmationRequired,
    /// Al posto del collegamento a `totum` c'è qualche cosa d'altro, che
    /// Totum non tocca: il dettaglio è il percorso.
    CliToolOccupied,
    /// Un guasto interno o una risposta inattesa.
    Internal,
}

/// Stato del daemon come lo mostra l'applicazione.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum DaemonView {
    /// Nessun daemon risponde: radice o endpoint assenti, connessione
    /// rifiutata.
    Stopped,
    /// Un avvio è in corso.
    Starting,
    /// Un arresto è in corso.
    Stopping,
    /// Il daemon risponde con un rapporto valido.
    Running {
        hub_version: String,
        identity: IdentityView,
        /// `None` per un rapporto senza riepilogo dell'hub.
        hub: Option<HubView>,
        /// `None` per un rapporto che non dichiara il canale.
        channel: Option<ChannelView>,
        /// Identificativo di build del daemon (AD-072): l'impronta del suo
        /// eseguibile; `None` per un rapporto che non lo dichiara.
        build_id: Option<String>,
    },
    /// L'endpoint c'è ma non dà uno stato chiaro, oppure la radice manca.
    Error { kind: ErrorKind, message: String },
}

/// Identità dell'hub: presente con la sua impronta, oppure non inizializzata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum IdentityView {
    NotInitialized,
    Present { fingerprint: String },
}

/// Canale TLS del controller nel daemon residente.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ChannelView {
    Off,
    Listening { port: u16 },
}

/// Riepilogo dell'hub residente.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HubView {
    pub state: HubState,
    pub adapters: Vec<AdapterView>,
    pub sessions: SessionCountsView,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum HubState {
    Running,
    /// Una scrittura sul journal è fallita: gli adapter non sono più
    /// supervisionati finché l'hub non riparte.
    Faulted,
}

/// Adapter configurato, come appare nella supervisione dell'hub.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterView {
    pub name: String,
    pub state: AdapterState,
    /// Avvii dell'host: avanza a ogni avvio, zero prima del primo.
    pub generation: u64,
    pub consecutive_failures: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AdapterState {
    /// Nessun tentativo ancora concluso.
    Starting,
    Ready,
    /// In attesa del prossimo tentativo, dopo un fallimento o una perdita.
    Backoff,
}

/// Sessioni del catalogo: concluse e, fra quelle in corso, divise per stato.
/// Gli stati con conteggio zero non compaiono.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionCountsView {
    pub total: u64,
    pub ended: u64,
    pub by_state: Vec<SessionStateCountView>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStateCountView {
    pub state: SessionState,
    pub count: u64,
}

impl From<&StatusReport> for DaemonView {
    fn from(report: &StatusReport) -> Self {
        Self::Running {
            hub_version: report.hub_version.clone(),
            identity: IdentityView::from(&report.identity),
            hub: report.hub.as_ref().map(HubView::from),
            channel: report.channel.map(ChannelView::from),
            build_id: report.build_id.clone(),
        }
    }
}

impl From<&IdentityState> for IdentityView {
    fn from(identity: &IdentityState) -> Self {
        match identity {
            IdentityState::NotInitialized => Self::NotInitialized,
            IdentityState::Present { fingerprint } => Self::Present {
                fingerprint: fingerprint.as_str().to_owned(),
            },
        }
    }
}

impl From<ChannelSummary> for ChannelView {
    fn from(channel: ChannelSummary) -> Self {
        match channel {
            ChannelSummary::Off => Self::Off,
            ChannelSummary::Listening { port } => Self::Listening { port },
        }
    }
}

impl From<&HubSummary> for HubView {
    fn from(hub: &HubSummary) -> Self {
        Self {
            state: match hub.state {
                totum_contract::surface_a::HubSummaryState::Running => HubState::Running,
                totum_contract::surface_a::HubSummaryState::Faulted => HubState::Faulted,
            },
            adapters: hub.adapters.iter().map(AdapterView::from).collect(),
            sessions: SessionCountsView::from(&hub.sessions),
        }
    }
}

impl From<&AdapterSummary> for AdapterView {
    fn from(adapter: &AdapterSummary) -> Self {
        Self {
            name: adapter.name.clone(),
            state: match adapter.state {
                totum_contract::surface_a::AdapterSummaryState::Starting => AdapterState::Starting,
                totum_contract::surface_a::AdapterSummaryState::Ready => AdapterState::Ready,
                totum_contract::surface_a::AdapterSummaryState::Backoff => AdapterState::Backoff,
            },
            generation: adapter.generation,
            consecutive_failures: adapter.consecutive_failures,
        }
    }
}

impl From<&SessionCounts> for SessionCountsView {
    fn from(sessions: &SessionCounts) -> Self {
        Self {
            total: sessions.total,
            ended: sessions.ended,
            by_state: sessions
                .by_state
                .iter()
                .map(|entry| SessionStateCountView {
                    state: entry.state,
                    count: entry.count,
                })
                .collect(),
        }
    }
}

/// Elenco dei controller del registro (D14), come lo mostra l'applicazione.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControllerListView {
    pub grant_revision: u64,
    pub controllers: Vec<ControllerEntry>,
    /// Il registro contiene voci non elencate.
    pub truncated: bool,
}

/// Voce dell'elenco.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControllerEntry {
    pub controller_id: String,
    pub name: String,
    /// `active`, `pending` — associato, in attesa del primo contatto del
    /// telefono (AD-070) — oppure `revoked`.
    pub state: ControllerState,
    /// Quando una voce `pending` viene revocata se il telefono non si
    /// presenta, in millisecondi dall'epoca Unix; `None` negli altri stati.
    pub pending_expires_at_ms: Option<u64>,
    /// Classe massima che il controller può decidere.
    pub max_class: RiskClass,
    /// Destinazioni visibili: `hub`, `project:<id>` oppure `session:<id>`.
    pub destinations: Vec<String>,
    /// Numero totale delle destinazioni: supera la lunghezza di `destinations`
    /// quando l'elenco è stato accorciato.
    pub destination_count: u64,
    /// Tipi di richiesta che il controller può decidere.
    pub kinds: Vec<RequestKind>,
    /// Azioni concesse al controller fuori da una richiesta dell'agente
    /// (N2): oggi il solo `startSession`.
    pub actions: Vec<ControllerAction>,
    /// Impronta della chiave, in 16 esadecimali; assente per le voci senza
    /// chiave.
    pub fingerprint: Option<String>,
    /// Prima consegna sul canale, in millisecondi dall'epoca Unix.
    pub first_contact_ms: Option<u64>,
    /// La voce è il controller di prova locale, che non è un telefono e non
    /// si revoca con il daemon acceso.
    pub local_test: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ControllerState {
    Active,
    /// Associato, in attesa del primo contatto del telefono (AD-070): non
    /// conta come attivo e scade da solo.
    Pending,
    Revoked,
}

impl ControllerEntry {
    /// La scelta del controllo dei permessi che corrisponde ai grant di
    /// questa voce, e se i grant sono diversi da quelli che la scelta
    /// produrrebbe — concessi dalla riga di comando, che il controllo non
    /// sa rappresentare (AD-071).
    pub fn permission_choice(&self) -> (crate::permissions::PermissionChoice, bool) {
        use crate::permissions::PermissionChoice;

        let grants = self.grants();
        let see_and_answer = grants
            .destinations
            .iter()
            .any(|destination| destination == "hub")
            && grants.kinds.contains(&RequestKind::Approval)
            && grants.kinds.contains(&RequestKind::Input);
        let start_sessions = !grants.actions.is_empty();
        let choice = if see_and_answer {
            PermissionChoice {
                see_and_answer: true,
                start_sessions,
            }
        } else {
            PermissionChoice::NONE
        };
        let custom = grants.max_class != choice.grants().max_class
            || grants.destinations != choice.grants().destinations
            || grants.kinds != choice.grants().kinds
            || grants.actions != choice.grants().actions;
        (choice, custom)
    }

    /// I grant di questa voce nel formato del contratto: l'intero insieme con
    /// cui la voce nasce o viene riscritta.
    pub fn grants(&self) -> totum_contract::GrantSet {
        totum_contract::GrantSet {
            max_class: self.max_class,
            destinations: self.destinations.clone(),
            kinds: self.kinds.clone(),
            actions: self.actions.clone(),
        }
    }
}

impl ControllerListView {
    /// Converte l'elenco del contratto; `local_test` dice se una voce con
    /// quell'identificativo è il controller di prova locale.
    pub fn from_list(list: &ControllerList, local_test: impl Fn(&str) -> bool) -> Self {
        Self {
            grant_revision: list.grant_revision,
            controllers: list
                .controllers
                .iter()
                .map(|controller| ControllerEntry::from_view(controller, &local_test))
                .collect(),
            truncated: list.truncated,
        }
    }
}

impl ControllerEntry {
    fn from_view(controller: &ControllerView, local_test: &impl Fn(&str) -> bool) -> Self {
        Self {
            controller_id: controller.controller_id.clone(),
            name: controller.name.clone(),
            state: match controller.state {
                ControllerViewState::Active => ControllerState::Active,
                ControllerViewState::Pending => ControllerState::Pending,
                ControllerViewState::Revoked => ControllerState::Revoked,
            },
            pending_expires_at_ms: controller.pending_expires_at_ms,
            max_class: controller.max_class,
            destinations: controller.destinations.clone(),
            destination_count: controller.destination_count,
            kinds: controller.kinds.clone(),
            actions: controller.actions.clone(),
            fingerprint: controller.fingerprint.clone(),
            first_contact_ms: controller.first_contact_ms,
            local_test: local_test(&controller.controller_id),
        }
    }
}

/// Esito di una revoca.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControllerRevokedView {
    pub controller_id: String,
    /// Falso quando la voce era già revocata.
    pub changed: bool,
    pub grant_revision: u64,
}

/// Esito di un cambiamento a caldo (AD-071): i permessi di un telefono, con
/// [`crate::daemon::set_permissions`], o il suo nome, con
/// [`crate::daemon::rename`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControllerChangedView {
    pub controller_id: String,
    /// Falso quando i permessi o il nome erano già quelli: nulla è stato
    /// scritto.
    pub changed: bool,
    pub grant_revision: u64,
}

impl From<&ControllerGrantsSet> for ControllerChangedView {
    fn from(applied: &ControllerGrantsSet) -> Self {
        Self {
            controller_id: applied.controller_id.clone(),
            changed: applied.changed,
            grant_revision: applied.grant_revision,
        }
    }
}

impl From<&ControllerRenamed> for ControllerChangedView {
    fn from(renamed: &ControllerRenamed) -> Self {
        Self {
            controller_id: renamed.controller_id.clone(),
            changed: renamed.changed,
            grant_revision: renamed.grant_revision,
        }
    }
}

/// Elenco locale dei progetti consentiti, come lo dà il daemon in esecuzione
/// (N7, AD-059): l'identificativo, l'etichetta che il telefono vede e il
/// percorso, che resta nell'applicazione. È ciò che `totum projects` stampa.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalProjectsView {
    /// Quante modifiche sono state applicate all'elenco; zero finché non
    /// esiste.
    pub revision: u64,
    pub projects: Vec<LocalProjectView>,
    /// L'elenco conteneva voci che non sono state elencate.
    pub truncated: bool,
}

/// Una cartella dell'elenco locale.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalProjectView {
    pub project_id: String,
    pub label: String,
    /// Il percorso canonico, che resta sul computer dell'utente.
    pub path: String,
}

impl From<&LocalProjectList> for LocalProjectsView {
    fn from(list: &LocalProjectList) -> Self {
        Self {
            revision: list.revision,
            projects: list
                .projects
                .iter()
                .map(|project| LocalProjectView {
                    project_id: project.project_id.clone(),
                    label: project.label.clone(),
                    path: project.path.clone(),
                })
                .collect(),
            truncated: list.truncated,
        }
    }
}

/// Esito di un'aggiunta o di una rimozione con il daemon acceso (N7): la
/// modifica ha effetto subito — l'ha applicata il thread dell'hub — e
/// `changed` è falso se non c'era nulla da fare.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectChangedView {
    pub project_id: String,
    /// Falso quando la cartella era già in elenco, o non c'era: nulla è stato
    /// scritto.
    pub changed: bool,
    /// Revisione dell'elenco dopo la richiesta.
    pub revision: u64,
}

impl From<&ProjectAdded> for ProjectChangedView {
    fn from(added: &ProjectAdded) -> Self {
        Self {
            project_id: added.project_id.clone(),
            changed: added.changed,
            revision: added.revision,
        }
    }
}

impl From<&ProjectRemoved> for ProjectChangedView {
    fn from(removed: &ProjectRemoved) -> Self {
        Self {
            project_id: removed.project_id.clone(),
            changed: removed.changed,
            revision: removed.revision,
        }
    }
}

/// Quante sessioni aspettano una decisione dell'utente: approvazioni e
/// domande. È ciò che accende l'attesa nell'icona della barra.
pub fn waiting(sessions: &SessionCountsView) -> u64 {
    sessions
        .by_state
        .iter()
        .filter(|entry| matches!(entry.state, SessionState::Approval | SessionState::Input))
        .map(|entry| entry.count)
        .sum()
}

/// Nome breve della fase di una vista, per i registri e le prove.
pub fn phase(view: &DaemonView) -> &'static str {
    match view {
        DaemonView::Stopped => "stopped",
        DaemonView::Starting => "starting",
        DaemonView::Stopping => "stopping",
        DaemonView::Running { .. } => "running",
        DaemonView::Error { .. } => "error",
    }
}

/// Decide se un'osservazione sostituisce la vista corrente.
///
/// Una fase transitiva appartiene al comando che l'ha aperta e dura fino al
/// suo esito: durante un avvio soltanto la vista `running` lo completa — un
/// daemon che ancora non c'è è la situazione attesa, non un cambiamento — e
/// durante un arresto soltanto `stopped`, perché un endpoint che smette di
/// servire può chiudere una connessione a metà senza che sia un errore da
/// mostrare. Fuori dalle transizioni conta la sola differenza fra le due viste:
/// `None` significa che nulla è cambiato e nulla va emesso.
pub fn reconcile(current: &DaemonView, observed: &DaemonView) -> Option<DaemonView> {
    let completes = match current {
        DaemonView::Starting => matches!(observed, DaemonView::Running { .. }),
        DaemonView::Stopping => matches!(observed, DaemonView::Stopped),
        _ => current != observed,
    };
    completes.then(|| observed.clone())
}

#[cfg(test)]
mod tests {
    use totum_contract::surface_a::{
        AdapterSummary, ChannelSummary, ControllerList, ControllerView, HubSummary,
        HubSummaryState, SessionCounts, SessionStateCount, StatusReport,
    };
    use totum_contract::{IdentityState, RequestKind, RiskClass};

    use super::{
        AdapterState, ChannelView, ControllerChangedView, ControllerEntry, ControllerListView,
        ControllerState, DaemonView, ErrorKind, HubState, IdentityView, phase, reconcile,
    };
    use totum_contract::surface_b::ControllerAction;

    const BUILD_ID: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    fn identity() -> IdentityState {
        IdentityState::Present {
            fingerprint: totum_contract::Fingerprint::new("0011223344556677").expect("impronta"),
        }
    }

    fn running_report() -> StatusReport {
        StatusReport {
            hub_version: "0.1.0".to_owned(),
            identity: identity(),
            hub: Some(HubSummary {
                state: HubSummaryState::Running,
                adapters: vec![AdapterSummary {
                    name: "reference".to_owned(),
                    state: totum_contract::surface_a::AdapterSummaryState::Ready,
                    generation: 2,
                    consecutive_failures: 0,
                }],
                sessions: SessionCounts {
                    total: 6,
                    ended: 1,
                    // In ordine di nome sul filo, come li elenca l'hub.
                    by_state: vec![
                        SessionStateCount {
                            state: totum_contract::surface_c::SessionState::Approval,
                            count: 1,
                        },
                        SessionStateCount {
                            state: totum_contract::surface_c::SessionState::Input,
                            count: 1,
                        },
                        SessionStateCount {
                            state: totum_contract::surface_c::SessionState::Working,
                            count: 3,
                        },
                    ],
                },
            }),
            channel: Some(ChannelSummary::Listening { port: 7777 }),
            log: None,
            build_id: Some(BUILD_ID.to_owned()),
        }
    }

    fn controller(id: &str, name: &str, state: ControllerState) -> ControllerView {
        let mut view = controller_full(id, name);
        view.state = match state {
            ControllerState::Active => totum_contract::surface_a::ControllerViewState::Active,
            ControllerState::Revoked => totum_contract::surface_a::ControllerViewState::Revoked,
            ControllerState::Pending => totum_contract::surface_a::ControllerViewState::Pending,
        };
        view
    }

    fn controller_full(id: &str, name: &str) -> ControllerView {
        ControllerView {
            controller_id: id.to_owned(),
            name: name.to_owned(),
            state: totum_contract::surface_a::ControllerViewState::Active,
            revision: 3,
            max_class: RiskClass::Medium,
            destinations: vec!["hub".to_owned()],
            destination_count: 1,
            kinds: vec![RequestKind::Approval, RequestKind::Input],
            fingerprint: Some("a41c9e0733d2f810".to_owned()),
            first_contact_ms: Some(1_765_800_000_000),
            pending_expires_at_ms: None,
            actions: Vec::new(),
        }
    }

    /// Una voce in attesa del telefono (AD-070).
    fn pending_full(id: &str, name: &str) -> ControllerView {
        let mut view = controller_full(id, name);
        view.state = totum_contract::surface_a::ControllerViewState::Pending;
        view.first_contact_ms = None;
        view.pending_expires_at_ms = Some(1_765_900_000_000);
        view
    }

    #[test]
    fn a_status_report_becomes_a_running_view_with_what_it_declares() {
        let view = DaemonView::from(&running_report());
        let DaemonView::Running {
            hub_version,
            identity,
            hub,
            channel,
            build_id,
        } = &view
        else {
            panic!("un rapporto valido è un daemon in esecuzione: {view:?}");
        };
        assert_eq!(build_id.as_deref(), Some(BUILD_ID));
        assert_eq!(hub_version, "0.1.0");
        assert_eq!(
            identity,
            &IdentityView::Present {
                fingerprint: "0011223344556677".to_owned()
            }
        );
        let hub = hub.as_ref().expect("il rapporto dichiara l'hub");
        assert_eq!(hub.state, HubState::Running);
        assert_eq!(hub.adapters.len(), 1);
        assert_eq!(hub.adapters[0].name, "reference");
        assert_eq!(hub.adapters[0].state, AdapterState::Ready);
        assert_eq!(hub.adapters[0].generation, 2);
        assert_eq!(hub.adapters[0].consecutive_failures, 0);
        assert_eq!(hub.sessions.total, 6);
        assert_eq!(hub.sessions.ended, 1);
        assert_eq!(hub.sessions.by_state.len(), 3);
        assert_eq!(
            hub.sessions.by_state[0],
            super::SessionStateCountView {
                state: totum_contract::surface_c::SessionState::Approval,
                count: 1,
            }
        );
        assert_eq!(
            hub.sessions.by_state[2],
            super::SessionStateCountView {
                state: totum_contract::surface_c::SessionState::Working,
                count: 3,
            },
            "l'ordine del rapporto è conservato"
        );
        assert_eq!(channel, &Some(ChannelView::Listening { port: 7777 }));
    }

    /// AD-072: l'identificativo di build viaggia com'è, e un rapporto senza
    /// resta valido senza inventarlo.
    #[test]
    fn the_build_id_travels_as_reported() {
        let json =
            serde_json::to_value(DaemonView::from(&running_report())).expect("serializzabile");
        assert_eq!(json["buildId"], BUILD_ID);
        let mut report = running_report();
        report.build_id = None;
        let DaemonView::Running { build_id, .. } = DaemonView::from(&report) else {
            panic!("un rapporto valido è un daemon in esecuzione");
        };
        assert_eq!(build_id, None);
        let json = serde_json::to_value(DaemonView::from(&report)).expect("serializzabile");
        assert_eq!(json["buildId"], serde_json::Value::Null);
    }

    #[test]
    fn what_the_report_does_not_declare_stays_absent() {
        let mut report = running_report();
        report.hub = None;
        report.channel = None;
        report.identity = IdentityState::NotInitialized;
        let DaemonView::Running {
            identity,
            hub,
            channel,
            ..
        } = DaemonView::from(&report)
        else {
            panic!("il daemon risponde anche senza riepilogo");
        };
        assert_eq!(identity, IdentityView::NotInitialized);
        assert_eq!(hub, None, "nessun riepilogo diventa `null`, non zeri");
        assert_eq!(channel, None, "nessun canale dichiarato non è `off`");
    }

    #[test]
    fn the_view_is_serialized_in_camel_case() {
        let json =
            serde_json::to_value(DaemonView::from(&running_report())).expect("serializzabile");
        assert_eq!(json["state"], "running");
        assert_eq!(json["hubVersion"], "0.1.0");
        assert_eq!(json["identity"]["state"], "present");
        assert_eq!(json["identity"]["fingerprint"], "0011223344556677");
        assert_eq!(json["hub"]["state"], "running");
        assert_eq!(json["hub"]["adapters"][0]["consecutiveFailures"], 0);
        assert_eq!(json["hub"]["adapters"][0]["generation"], 2);
        assert_eq!(json["hub"]["sessions"]["byState"][0]["state"], "approval");
        assert_eq!(json["hub"]["sessions"]["byState"][2]["state"], "working");
        assert_eq!(json["hub"]["sessions"]["byState"][2]["count"], 3);
        assert_eq!(json["channel"]["state"], "listening");
        assert_eq!(json["channel"]["port"], 7777);
        assert_eq!(
            serde_json::to_value(DaemonView::Stopped).unwrap()["state"],
            "stopped"
        );
        assert_eq!(
            serde_json::to_value(DaemonView::Error {
                kind: ErrorKind::StateAbsent,
                message: "x".to_owned()
            })
            .unwrap()["kind"],
            "stateAbsent"
        );
    }

    #[test]
    fn a_controller_list_becomes_the_view_of_the_phones() {
        let mut starter = controller_full("1f2e3d4c5b6a79881f2e3d4c5b6a7988", "Fabio's iPhone");
        starter.actions = vec![ControllerAction::StartSession];
        let list = ControllerList {
            grant_revision: 4,
            controllers: vec![
                starter,
                controller(
                    "77be0c19a2f45d61ea77be0c19a2f4",
                    "Old iPad",
                    ControllerState::Revoked,
                ),
                ControllerView {
                    controller_id: "local-test".to_owned(),
                    name: "Prova locale".to_owned(),
                    state: totum_contract::surface_a::ControllerViewState::Active,
                    revision: 1,
                    max_class: RiskClass::High,
                    destinations: vec!["hub".to_owned()],
                    destination_count: 1,
                    kinds: vec![],
                    fingerprint: None,
                    first_contact_ms: None,
                    pending_expires_at_ms: None,
                    actions: Vec::new(),
                },
                pending_full("77be0c19a2f45d61ea77be0c19a2f4", "Pixel in attesa"),
            ],
            truncated: false,
        };
        let view = ControllerListView::from_list(&list, |id| id == "local-test");
        assert_eq!(view.grant_revision, 4);
        assert!(!view.truncated);
        assert_eq!(view.controllers.len(), 4);

        let ControllerEntry {
            controller_id,
            name,
            state,
            max_class,
            destinations,
            destination_count,
            kinds,
            actions,
            fingerprint,
            first_contact_ms,
            pending_expires_at_ms,
            local_test,
        } = &view.controllers[0];
        assert_eq!(*pending_expires_at_ms, None);
        assert_eq!(controller_id, "1f2e3d4c5b6a79881f2e3d4c5b6a7988");
        assert_eq!(name, "Fabio's iPhone");
        assert_eq!(*state, ControllerState::Active);
        assert_eq!(*max_class, RiskClass::Medium);
        assert_eq!(destinations, &["hub".to_owned()]);
        assert_eq!(*destination_count, 1);
        assert_eq!(*kinds, vec![RequestKind::Approval, RequestKind::Input]);
        // L'azione concessa (N2) arriva alla webview, che la mostra fra i
        // permessi e sa se offrirla.
        assert_eq!(*actions, vec![ControllerAction::StartSession]);
        assert_eq!(fingerprint.as_deref(), Some("a41c9e0733d2f810"));
        assert_eq!(*first_contact_ms, Some(1_765_800_000_000));
        assert!(!*local_test);

        assert_eq!(view.controllers[1].state, ControllerState::Revoked);
        assert!(view.controllers[2].local_test);
        assert_eq!(view.controllers[2].fingerprint, None);
        assert_eq!(view.controllers[2].first_contact_ms, None);
        assert_eq!(view.controllers[2].kinds, Vec::<RequestKind>::new());
        assert_eq!(view.controllers[2].actions, Vec::<ControllerAction>::new());
        // AD-070: la voce in attesa porta la sua scadenza e nessun contatto.
        let waiting = &view.controllers[3];
        assert_eq!(waiting.state, ControllerState::Pending);
        assert_eq!(waiting.name, "Pixel in attesa");
        assert_eq!(waiting.pending_expires_at_ms, Some(1_765_900_000_000));
        assert_eq!(waiting.first_contact_ms, None);

        let json = serde_json::to_value(&view).expect("serializzabile");
        assert_eq!(json["grantRevision"], 4);
        assert_eq!(
            json["controllers"][0]["controllerId"],
            "1f2e3d4c5b6a79881f2e3d4c5b6a7988"
        );
        assert_eq!(json["controllers"][0]["maxClass"], "medium");
        assert_eq!(
            json["controllers"][0]["kinds"],
            serde_json::json!(["approval", "input"])
        );
        assert_eq!(
            json["controllers"][0]["actions"],
            serde_json::json!(["startSession"])
        );
        assert_eq!(
            json["controllers"][0]["firstContactMs"],
            1_765_800_000_000_u64
        );
        assert_eq!(json["controllers"][3]["state"], "pending");
        assert_eq!(
            json["controllers"][3]["pendingExpiresAtMs"],
            1_765_900_000_000_u64
        );
        assert_eq!(
            json["controllers"][0]["pendingExpiresAtMs"],
            serde_json::Value::Null
        );
        assert_eq!(json["controllers"][2]["localTest"], true);
        assert_eq!(
            json["controllers"][2]["fingerprint"],
            serde_json::Value::Null
        );
    }

    /// AD-071: la scelta del controllo dei permessi si legge dai grant di una
    /// voce, e i grant che nessuna scelta produce — concessi dalla riga di
    /// comando — si riconoscono.
    #[test]
    fn the_permission_choice_is_read_from_the_grants() {
        use crate::permissions::PermissionChoice;
        let list_of = |phone: ControllerView| {
            ControllerListView::from_list(
                &ControllerList {
                    grant_revision: 1,
                    controllers: vec![phone],
                    truncated: false,
                },
                |_| false,
            )
        };
        // «See and answer» con l'avvio delle sessioni: i grant predefiniti.
        let mut phone = controller_full("1f2e3d4c5b6a79881f2e3d4c5b6a7988", "Pixel");
        phone.max_class = RiskClass::High;
        phone.kinds = vec![RequestKind::Approval, RequestKind::Input];
        phone.actions = vec![ControllerAction::StartSession];
        let entry = &list_of(phone).controllers[0];
        assert_eq!(
            entry.permission_choice(),
            (PermissionChoice::DEFAULT, false),
            "i grant predefiniti sono una scelta del controllo"
        );
        assert_eq!(
            entry.permission_choice().0.grants(),
            PermissionChoice::DEFAULT.grants()
        );

        // Senza azioni è l'altra scelta del controllo.
        let mut plain = controller_full("1f2e3d4c5b6a79881f2e3d4c5b6a7988", "Pixel");
        plain.max_class = RiskClass::High;
        plain.kinds = vec![RequestKind::Approval, RequestKind::Input];
        let without = PermissionChoice {
            start_sessions: false,
            ..PermissionChoice::DEFAULT
        };
        assert_eq!(
            list_of(plain).controllers[0].permission_choice(),
            (without, false)
        );

        // Un telefono appena associato dalla console, senza nulla.
        let mut none = controller_full("1f2e3d4c5b6a79881f2e3d4c5b6a7988", "Pixel");
        none.destinations = Vec::new();
        none.kinds = Vec::new();
        none.max_class = RiskClass::High;
        assert_eq!(
            list_of(none).controllers[0].permission_choice(),
            (PermissionChoice::NONE, false)
        );

        // Classe `medium` concessa dalla riga di comando: i grant sono diversi
        // da quelli che la scelta produrrebbe, e il controllo lo dice.
        let mut custom = controller_full("1f2e3d4c5b6a79881f2e3d4c5b6a7988", "Pixel");
        custom.max_class = RiskClass::Medium;
        custom.kinds = vec![RequestKind::Approval, RequestKind::Input];
        let view = list_of(custom);
        let (choice, is_custom) = view.controllers[0].permission_choice();
        assert!(
            choice.see_and_answer && !choice.start_sessions,
            "{choice:?}"
        );
        assert!(is_custom, "una classe diversa è un grant su misura");

        // L'azione `startSession` da sola, senza destinazioni: nessuna scelta
        // del controllo la produce — senza «See and answer» non ha dove agire
        // — e il controllo lo dice.
        let mut stray = controller_full("1f2e3d4c5b6a79881f2e3d4c5b6a7988", "Pixel");
        stray.destinations = Vec::new();
        stray.kinds = Vec::new();
        stray.max_class = RiskClass::High;
        stray.actions = vec![ControllerAction::StartSession];
        let (choice, is_custom) = list_of(stray).controllers[0].permission_choice();
        assert_eq!(choice, PermissionChoice::NONE);
        assert!(
            is_custom,
            "un'azione senza destinazione è un grant su misura"
        );
    }

    /// AD-071: l'esito di un cambiamento a caldo è lo stesso per permessi e
    /// nome.
    #[test]
    fn a_hot_change_becomes_the_same_view_for_grants_and_names() {
        use totum_contract::surface_a::{ControllerGrantsSet, ControllerRenamed};
        let applied = ControllerGrantsSet {
            controller_id: "1f2e3d4c5b6a79881f2e3d4c5b6a7988".to_owned(),
            changed: true,
            grant_revision: 5,
        };
        let view = ControllerChangedView::from(&applied);
        assert!(view.changed);
        assert_eq!(view.grant_revision, 5);
        let json = serde_json::to_value(&view).expect("serializzabile");
        assert_eq!(
            json,
            serde_json::json!({
                "controllerId": "1f2e3d4c5b6a79881f2e3d4c5b6a7988",
                "changed": true,
                "grantRevision": 5
            })
        );
        let renamed = ControllerRenamed {
            controller_id: "1f2e3d4c5b6a79881f2e3d4c5b6a7988".to_owned(),
            changed: false,
            grant_revision: 5,
        };
        let view = ControllerChangedView::from(&renamed);
        assert!(!view.changed);
        assert_eq!(view.grant_revision, 5);
    }

    #[test]
    fn a_local_project_list_becomes_the_view_with_the_paths() {
        use totum_contract::surface_a::{LocalProject, LocalProjectList, ProjectAdded};

        // N7: l'elenco del daemon porta i percorsi, che restano
        // nell'applicazione, e la revisione dell'elenco.
        let list = LocalProjectList {
            revision: 3,
            projects: vec![LocalProject {
                project_id: "prj.5e1d9c4b7a3028f6".to_owned(),
                label: "totum-daemon".to_owned(),
                path: "/Users/x/totum-daemon".to_owned(),
            }],
            truncated: false,
        };
        let view = super::LocalProjectsView::from(&list);
        assert_eq!(view.revision, 3);
        assert!(!view.truncated);
        assert_eq!(view.projects.len(), 1);
        assert_eq!(view.projects[0].label, "totum-daemon");
        assert_eq!(view.projects[0].path, "/Users/x/totum-daemon");
        let json = serde_json::to_value(&view).expect("serializzabile");
        assert_eq!(json["projects"][0]["projectId"], "prj.5e1d9c4b7a3028f6");
        assert_eq!(json["projects"][0]["path"], "/Users/x/totum-daemon");

        let added = ProjectAdded {
            project_id: "prj.0b1c2d3e4f506172".to_owned(),
            changed: true,
            revision: 4,
        };
        let json =
            serde_json::to_value(super::ProjectChangedView::from(&added)).expect("serializzabile");
        assert_eq!(
            json,
            serde_json::json!({ "projectId": "prj.0b1c2d3e4f506172", "changed": true, "revision": 4 })
        );
    }

    #[test]
    fn outside_a_transition_only_a_difference_is_a_change() {
        let running = DaemonView::from(&running_report());
        assert_eq!(reconcile(&running, &running), None);
        assert_eq!(
            reconcile(&DaemonView::Stopped, &running).as_ref(),
            Some(&running)
        );
        assert_eq!(
            reconcile(&running, &DaemonView::Stopped).as_ref(),
            Some(&DaemonView::Stopped)
        );
        let mut other = running_report();
        other.channel = Some(ChannelSummary::Off);
        let changed = DaemonView::from(&other);
        assert_eq!(reconcile(&running, &changed).as_ref(), Some(&changed));
    }

    #[test]
    fn a_starting_view_is_completed_only_by_a_running_daemon() {
        let current = DaemonView::Starting;
        let running = DaemonView::from(&running_report());
        assert_eq!(reconcile(&current, &running).as_ref(), Some(&running));
        assert_eq!(reconcile(&current, &DaemonView::Stopped), None);
        assert_eq!(
            reconcile(
                &current,
                &DaemonView::Error {
                    kind: ErrorKind::Transport,
                    message: String::new()
                }
            ),
            None
        );
        assert_eq!(reconcile(&current, &DaemonView::Starting), None);
    }

    #[test]
    fn a_stopping_view_is_completed_only_by_a_stopped_daemon() {
        let current = DaemonView::Stopping;
        assert_eq!(
            reconcile(&current, &DaemonView::Stopped).as_ref(),
            Some(&DaemonView::Stopped)
        );
        // Un endpoint che smette di servire può chiudere a metà: durante
        // l'arresto non è un errore da mostrare.
        assert_eq!(
            reconcile(
                &current,
                &DaemonView::Error {
                    kind: ErrorKind::InvalidResponse,
                    message: String::new()
                }
            ),
            None
        );
        let running = DaemonView::from(&running_report());
        assert_eq!(reconcile(&current, &running), None);
    }

    #[test]
    fn the_phase_names_the_state_of_the_view() {
        let running = DaemonView::from(&running_report());
        assert_eq!(phase(&DaemonView::Stopped), "stopped");
        assert_eq!(phase(&DaemonView::Starting), "starting");
        assert_eq!(phase(&DaemonView::Stopping), "stopping");
        assert_eq!(phase(&running), "running");
        assert_eq!(
            phase(&DaemonView::Error {
                kind: ErrorKind::Unsupported,
                message: String::new()
            }),
            "error"
        );
    }
}
