//! Superficie C: contratto adapter–hub.
//!
//! La superficie non trasporta identità né grant dei controller e un messaggio
//! `operation` è un'azione strutturata, non un comando shell generico.
//!
//! Distinzioni rappresentate:
//!
//! - prodotto (`ProductId`) e superficie tecnica (`TechnicalSurfaceId`);
//! - istanza runtime (`RuntimeInstanceId`), conversazione persistita
//!   (`ConversationId`) ed esecuzione viva (`ExecutionId`);
//! - capability dichiarata dall'adapter e capability riconosciuta dall'hub;
//!   l'autorizzazione dell'hub non viaggia su questa superficie;
//! - capability dichiarata per una sessione e capability dichiarata assente
//!   con un motivo: il motivo spiega l'assenza e non concede mai la capability;
//! - stato `unknown` e stato `offline`: il primo dice che l'adapter non può
//!   stabilire lo stato, il secondo che la sessione non è più dichiarata;
//! - accettazione di un'operazione (`operationAccepted`) e suo esito
//!   (`operationResult`);
//! - errore certo (`OperationOutcome::Failed`) ed esito incerto
//!   (`OperationOutcome::OutcomeUnknown`);
//! - richiesta del runtime (`requestRaised`), la cui classe di rischio
//!   riportata può essere assente o sconosciuta a questa revisione, e sua
//!   chiusura decisa dal runtime (`requestResolved`): lo stato `approval` o
//!   `input` di un evento non porta l'azione né la sua impronta;
//! - avviso di discovery (`discoveryHint`, M5.1), con cui l'adapter dichiara
//!   che le capability o l'elenco di alcune sessioni sono cambiati: chiede
//!   all'hub una discovery presto e non concede nulla, perché le capability
//!   restano quelle che la successiva discovery dichiara;
//! - avvio di una nuova sessione (`sessionStart`, N1, AD-059): un'operazione
//!   senza una sessione, perché la crea, che porta il solo percorso della
//!   superficie — `cwd`, dall'hub all'adapter — e il suo esito successivo
//!   (`sessionStartResult`), con il descrittore completo della sessione nata.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{DecodeError, ProtocolError, ValidationError};
use crate::ids::{
    AdapterInstanceId, CapabilityId, ConversationId, DiscoveryId, ExecutionId, OperationId,
    ProductId, ProjectId, RequestId, RuntimeInstanceId, SessionId, TechnicalSurfaceId,
};
use crate::limits;
use crate::surface_b::{RequestKind, RiskClass, StructuredAction};
use crate::version::{ProtocolRange, Version};
use crate::wire::PayloadReader;

/// Capability riconosciute da questa revisione dei contratti di lavoro.
pub const KNOWN_CAPABILITIES: &[&str] = &[
    "discoverSessions",
    "readStatus",
    "readTimeline",
    "readFiles",
    "readDiff",
    "receiveApproval",
    "decideApproval",
    "receiveInput",
    "reply",
    "startTask",
    "pause",
    "resume",
    "stop",
    "retry",
];

impl CapabilityId {
    /// Vero se la capability è riconosciuta da questa revisione. Una
    /// capability non riconosciuta resta dichiarata ma non è negoziata.
    pub fn is_known(&self) -> bool {
        KNOWN_CAPABILITIES.contains(&self.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RuntimeState {
    Available,
    Degraded,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionMode {
    Observed,
    Prepared,
    Managed,
    Ended,
}

/// Gli otto stati visivi di una sessione. Lo stato è indipendente dal marchio
/// dell'agente e non è codificato dal solo colore.
///
/// `unknown` e `offline` sono distinti (AD-027): il primo dice che l'adapter
/// non può stabilire lo stato e non lo inventa, il secondo è la riconciliazione
/// del catalogo per una sessione che la discovery non dichiara più.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionState {
    Approval,
    Error,
    Input,
    Working,
    Completed,
    Paused,
    Offline,
    /// L'adapter non può stabilire lo stato e non sceglie uno degli altri.
    Unknown,
}

impl SessionState {
    /// Nome con cui lo stato viaggia sul filo: è anche l'ordine con cui il
    /// riepilogo dell'hub elenca gli stati (M2.3).
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Approval => "approval",
            Self::Error => "error",
            Self::Input => "input",
            Self::Working => "working",
            Self::Completed => "completed",
            Self::Paused => "paused",
            Self::Offline => "offline",
            Self::Unknown => "unknown",
        }
    }
}

#[cfg(test)]
mod session_state_tests {
    use super::SessionState;

    #[test]
    fn the_wire_names_are_the_serialized_ones() {
        // I nomi sono scritti a mano per ordinare il riepilogo dell'hub senza
        // serializzare: devono coincidere con quelli della decodifica.
        for state in [
            SessionState::Approval,
            SessionState::Error,
            SessionState::Input,
            SessionState::Working,
            SessionState::Completed,
            SessionState::Paused,
            SessionState::Offline,
            SessionState::Unknown,
        ] {
            assert_eq!(
                serde_json::to_value(state).expect("stato serializzabile"),
                serde_json::json!(state.wire_name())
            );
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CompletionReason {
    Completed,
    Cancelled,
    Failed,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HealthState {
    Healthy,
    Degraded,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShutdownReason {
    Requested,
    Restarting,
    Fatal,
}

/// Messaggio di handshake dell'adapter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterHello {
    pub adapter_instance_id: AdapterInstanceId,
    pub product_id: ProductId,
    pub technical_surface_id: TechnicalSurfaceId,
    pub adapter_version: String,
    pub supported_protocol: ProtocolRange,
    pub declared_capabilities: Vec<CapabilityId>,
}

impl AdapterHello {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            adapter_instance_id: reader.take("adapterInstanceId")?,
            product_id: reader.take("productId")?,
            technical_surface_id: reader.take("technicalSurfaceId")?,
            adapter_version: reader.take("adapterVersion")?,
            supported_protocol: reader.take("supportedProtocol")?,
            declared_capabilities: reader.take("declaredCapabilities")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        limits::validate_version_label("adapterVersion", &self.adapter_version)?;
        if !self.supported_protocol.is_valid() {
            return Err(ValidationError::invalid(
                "supportedProtocol",
                "must cover one major version with min <= max",
            ));
        }
        validate_capabilities("declaredCapabilities", &self.declared_capabilities)
    }

    /// Verifica che `hubHello` rispetti l'intervallo dell'adapter e selezioni
    /// la versione più alta in comune. Una versione maggiore diversa, o una
    /// selezione non negoziabile, produce `protocolIncompatible`. Una
    /// capability riconosciuta deve essere stata dichiarata e appartenere a
    /// questa revisione; il riconoscimento non è un'autorizzazione.
    pub fn verify_hub_hello(&self, hub: &HubHello) -> Result<(), ProtocolError> {
        self.validate()?;
        hub.validate()?;
        if !self.supported_protocol.is_valid() || !hub.hub_supported.is_valid() {
            return Err(ProtocolError::invalid_payload(
                "protocol ranges must cover one major version",
            ));
        }
        let expected = self
            .supported_protocol
            .negotiate(hub.hub_supported)
            .map_err(ProtocolError::from)?;
        if hub.selected_version != expected {
            return Err(ProtocolError::protocol_incompatible(format!(
                "hub selected {} but the highest common version is {}",
                hub.selected_version, expected
            )));
        }
        if !self.supported_protocol.contains(hub.selected_version)
            || !hub.hub_supported.contains(hub.selected_version)
        {
            return Err(ProtocolError::protocol_incompatible(
                "hub selected a version outside a supported range",
            ));
        }
        for capability in &hub.recognized_capabilities {
            if !self.declared_capabilities.contains(capability) {
                return Err(ProtocolError::invalid_payload(
                    "hub recognized a capability the adapter did not declare",
                ));
            }
        }
        Ok(())
    }
}

/// Risposta di handshake dell'hub.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HubHello {
    pub selected_version: Version,
    pub hub_supported: ProtocolRange,
    /// Capability riconosciute per questa connessione: solo quelle note a
    /// questa revisione, dichiarate dall'adapter. Non sono un grant:
    /// l'autorizzazione dell'hub non viaggia sulla superficie C.
    pub recognized_capabilities: Vec<CapabilityId>,
}

impl HubHello {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            selected_version: reader.take("selectedVersion")?,
            hub_supported: reader.take("hubSupported")?,
            recognized_capabilities: reader.take("recognizedCapabilities")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        if !self.hub_supported.is_valid() {
            return Err(ValidationError::invalid(
                "hubSupported",
                "must cover one major version with min <= max",
            ));
        }
        if !self.hub_supported.contains(self.selected_version) {
            return Err(ValidationError::invalid(
                "selectedVersion",
                "must fall inside hubSupported",
            ));
        }
        validate_capabilities("recognizedCapabilities", &self.recognized_capabilities)?;
        for capability in &self.recognized_capabilities {
            if !capability.is_known() {
                return Err(ValidationError::invalid(
                    "recognizedCapabilities",
                    "must contain only capabilities recognized by this revision",
                ));
            }
        }
        Ok(())
    }
}

/// Negozia l'handshake lato hub e restituisce `hubHello`.
pub fn negotiate_adapter_handshake(
    hello: &AdapterHello,
    hub_supported: ProtocolRange,
) -> Result<HubHello, ProtocolError> {
    hello.validate()?;
    let selected_version = hub_supported
        .negotiate(hello.supported_protocol)
        .map_err(ProtocolError::from)?;
    let recognized_capabilities = hello
        .declared_capabilities
        .iter()
        .filter(|capability| capability.is_known())
        .cloned()
        .collect();
    let hub_hello = HubHello {
        selected_version,
        hub_supported,
        recognized_capabilities,
    };
    hub_hello.validate()?;
    Ok(hub_hello)
}

/// Richiesta di discovery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Discover {
    pub discovery_id: DiscoveryId,
}

impl Discover {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            discovery_id: reader.take("discoveryId")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Istanza runtime dichiarata dall'adapter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeInstance {
    pub runtime_id: RuntimeInstanceId,
    pub product_id: ProductId,
    pub technical_surface_id: TechnicalSurfaceId,
    pub runtime_version: String,
    pub state: RuntimeState,
    /// Capacità dell'istanza installata. Un adapter che omette il campo
    /// dichiara le stesse capacità dell'adapter.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declared_capabilities: Vec<CapabilityId>,
}

/// Progetto nel perimetro dichiarato.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDescriptor {
    pub project_id: ProjectId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Riferimento alla conversazione persistita nel fornitore.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationRef {
    pub conversation_id: ConversationId,
}

/// Riferimento all'esecuzione viva. Due esecuzioni della stessa conversazione
/// sono due sessioni.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionRef {
    pub execution_id: ExecutionId,
}

/// Motivo per cui una capability manca in una sessione. L'insieme è chiuso:
/// un valore diverso è un errore di decodifica, così l'app può tradurlo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UnavailableCapabilityReason {
    /// La sessione non è nata tramite Totum: il runtime non permette la
    /// capability su di essa.
    SessionNotPrepared,
    /// La versione installata del runtime non offre la funzione.
    RuntimeVersionUnsupported,
    /// La funzione esiste in anteprima ma non è attiva o non risponde.
    PreviewNotEnabled,
    /// L'adapter non implementa ancora la capability.
    NotImplemented,
}

/// Capability assente in una sessione, con il motivo dell'assenza. Il motivo
/// spiega l'assenza e non concede mai la capability: un'abilitazione non si
/// deduce mai da questa voce.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnavailableCapability {
    pub capability: CapabilityId,
    pub reason: UnavailableCapabilityReason,
}

/// Sessione dichiarata nella discovery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDescriptor {
    pub session_id: SessionId,
    pub project_id: ProjectId,
    pub runtime_id: RuntimeInstanceId,
    pub mode: SessionMode,
    pub state: SessionState,
    pub conversation: ConversationRef,
    pub execution: ExecutionRef,
    pub declared_capabilities: Vec<CapabilityId>,
    /// Capability che mancano in questa sessione, con il motivo. Assente o
    /// vuota significa «nessun motivo dichiarato»; la lista vuota non viene
    /// scritta. Una capability può essere sconosciuta a questa revisione: un
    /// adapter più recente può spiegare l'assenza di una capability che
    /// l'hub non conosce ancora.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unavailable_capabilities: Vec<UnavailableCapability>,
}

impl SessionDescriptor {
    /// Regole del descrittore che non dipendono dagli altri elenchi della
    /// discovery: le capability dichiarate e quelle assenti seguono la regola
    /// unica di AD-027. Vale anche per la sessione dichiarata da un
    /// `sessionStartResult` (N1), dove non esiste una discovery da cui
    /// verificare progetto e runtime: quell'accordo lo verifica l'hub.
    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        validate_capabilities("declaredCapabilities", &self.declared_capabilities)?;
        validate_unavailable_capabilities(
            &self.declared_capabilities,
            &self.unavailable_capabilities,
        )
    }
}

/// Risultato della discovery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryResult {
    pub discovery_id: DiscoveryId,
    pub runtimes: Vec<RuntimeInstance>,
    pub projects: Vec<ProjectDescriptor>,
    pub sessions: Vec<SessionDescriptor>,
}

impl DiscoveryResult {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            discovery_id: reader.take("discoveryId")?,
            runtimes: reader.take("runtimes")?,
            projects: reader.take("projects")?,
            sessions: reader.take("sessions")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        limits::check_len(
            "runtimes",
            self.runtimes.len(),
            limits::MAX_DISCOVERED_RUNTIMES,
        )?;
        limits::check_len(
            "projects",
            self.projects.len(),
            limits::MAX_DISCOVERED_PROJECTS,
        )?;
        limits::check_len(
            "sessions",
            self.sessions.len(),
            limits::MAX_DISCOVERED_SESSIONS,
        )?;

        let mut runtime_ids: HashSet<&str> = HashSet::new();
        for runtime in &self.runtimes {
            if !runtime_ids.insert(runtime.runtime_id.as_str()) {
                return Err(ValidationError::invalid(
                    "runtimes",
                    "contains a duplicate runtimeId",
                ));
            }
            limits::validate_version_label("runtimeVersion", &runtime.runtime_version)?;
            validate_capabilities("declaredCapabilities", &runtime.declared_capabilities)?;
        }

        let mut project_ids: HashSet<&str> = HashSet::new();
        for project in &self.projects {
            if !project_ids.insert(project.project_id.as_str()) {
                return Err(ValidationError::invalid(
                    "projects",
                    "contains a duplicate projectId",
                ));
            }
            if let Some(label) = &project.label {
                limits::validate_short_text("label", label)?;
            }
        }

        let mut session_ids: HashSet<&str> = HashSet::new();
        for session in &self.sessions {
            if !session_ids.insert(session.session_id.as_str()) {
                return Err(ValidationError::invalid(
                    "sessions",
                    "contains a duplicate sessionId",
                ));
            }
            if !project_ids.contains(session.project_id.as_str()) {
                return Err(ValidationError::invalid(
                    "sessions",
                    "a session references an unknown project",
                ));
            }
            if !runtime_ids.contains(session.runtime_id.as_str()) {
                return Err(ValidationError::invalid(
                    "sessions",
                    "a session references an unknown runtime",
                ));
            }
            session.validate()?;
        }
        Ok(())
    }
}

/// Richiesta di collegamento a una sessione.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Attach {
    pub session_id: SessionId,
}

impl Attach {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            session_id: reader.take("sessionId")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Richiesta di scollegamento da una sessione.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Detach {
    pub session_id: SessionId,
}

impl Detach {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            session_id: reader.take("sessionId")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Cambiamento di una sessione già scoperta.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SessionEventKind {
    Updated {
        state: SessionState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<SessionMode>,
    },
    Ended {
        completion: CompletionReason,
    },
}

/// Evento di sessione dell'adapter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEvent {
    pub session_id: SessionId,
    /// Revisione della sessione, distinta dall'identificatore del messaggio.
    pub revision: u64,
    pub event: SessionEventKind,
}

impl SessionEvent {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            session_id: reader.take("sessionId")?,
            revision: reader.take("revision")?,
            event: reader.take("event")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        if self.revision == 0 {
            return Err(ValidationError::invalid(
                "revision",
                "must be greater than zero",
            ));
        }
        Ok(())
    }
}

/// Richiesta del runtime segnalata dall'adapter: il runtime chiede una
/// decisione o un input mentre la sessione è collegata.
///
/// I campi sono quelli della richiesta che l'hub mostra al controller. La
/// classe effettiva e la sua base non viaggiano su questa superficie: le
/// decide la policy dell'hub (AD-019) e arrivano al controller con
/// `requestUpdate`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestRaised {
    pub session_id: SessionId,
    /// Revisione della sessione che ha prodotto la richiesta.
    pub session_revision: u64,
    pub request_id: RequestId,
    pub kind: RequestKind,
    pub action: StructuredAction,
    /// Perché il runtime chiede: un testo breve e redatto, non un comando.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_unix_ms: Option<u64>,
    /// Classe riportata dall'adapter, quando ne riporta una che questa
    /// revisione conosce. Una classe sconosciuta si decodifica come assente.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_risk: Option<RiskClass>,
}

impl RequestRaised {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            session_id: reader.take("sessionId")?,
            session_revision: reader.take("sessionRevision")?,
            request_id: reader.take("requestId")?,
            kind: reader.take("kind")?,
            action: reader.take("action")?,
            explanation: reader.take_optional("explanation")?,
            expires_at_unix_ms: reader.take_optional("expiresAtUnixMs")?,
            // Assente, `null` e classe sconosciuta coincidono: nessuna classe riportata.
            reported_risk: reader
                .take_optional_with("reportedRisk", decode_reported_risk)?
                .flatten(),
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        if self.session_revision == 0 {
            return Err(ValidationError::invalid(
                "sessionRevision",
                "must be greater than zero",
            ));
        }
        self.action.validate()?;
        if let Some(explanation) = &self.explanation {
            limits::validate_short_text("explanation", explanation)?;
        }
        if let Some(expires_at) = self.expires_at_unix_ms
            && expires_at == 0
        {
            return Err(ValidationError::invalid(
                "expiresAtUnixMs",
                "must be greater than zero",
            ));
        }
        Ok(())
    }
}

/// Legge la classe di rischio riportata dall'adapter, con i nomi wire di
/// [`RiskClass`]. Una stringa che non nomina una classe di questa revisione
/// si decodifica come assente: non è un errore e non diventa una classe
/// inventata. Un adapter più recente può riportare una classe che l'hub non
/// conosce ancora, e l'hub la tratta come assente, cioè `high` con conferma
/// esplicita (AD-019, AD-028). Un valore che non è una stringa resta un
/// errore sul campo.
fn decode_reported_risk(value: Value) -> Result<Option<RiskClass>, String> {
    match value {
        Value::String(_) => Ok(serde_json::from_value(value).ok()),
        _ => Err("must be a string naming a risk class".to_string()),
    }
}

/// Esito con cui il runtime ha chiuso una richiesta da solo. `applied` dice
/// che la decisione o l'input è stato applicato; `outcomeUnknown` dichiara
/// che il runtime non può stabilirlo, non che la richiesta non è stata
/// soddisfatta.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RequestResolution {
    Applied,
    OutcomeUnknown,
}

/// Richiesta chiusa dal runtime, per esempio perché l'utente ha deciso nel
/// terminale: non attende più una decisione remota.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestResolved {
    pub session_id: SessionId,
    pub request_id: RequestId,
    pub resolution: RequestResolution,
}

impl RequestResolved {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            session_id: reader.take("sessionId")?,
            request_id: reader.take("requestId")?,
            resolution: reader.take("resolution")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Avviso di discovery dell'adapter (M5.1, AD-034): le capability o l'elenco
/// di alcune sessioni sono cambiati dopo l'ultima discovery, e l'hub può
/// rifarla presto.
///
/// `session_ids` nomina gli identificativi **del runtime** delle sessioni
/// cambiate ed è informativo: l'hub rifà la discovery dell'intero adapter e
/// non verifica gli identificativi — una sessione nuova è proprio uno dei casi
/// in cui l'adapter manda l'avviso. L'avviso non concede capability, non si
/// journala e non si pubblica: abbrevia soltanto l'attesa della discovery, e
/// la verifica di provenienza delle richieste resta quella di sempre.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryHint {
    pub session_ids: Vec<SessionId>,
}

impl DiscoveryHint {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            session_ids: reader.take("sessionIds")?,
        })
    }

    /// Regole di `sessionIds`: da uno a [`limits::MAX_HINTED_SESSIONS`]
    /// identificativi, senza ripetizioni. Ogni rifiuto è riportato sul campo
    /// `sessionIds`: una lista assente è `MissingField`, vuota o con un
    /// elemento non valido o ripetuto è `InvalidField`, oltre il limite è
    /// `LimitExceeded`.
    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        const FIELD: &str = "sessionIds";
        limits::check_len(FIELD, self.session_ids.len(), limits::MAX_HINTED_SESSIONS)?;
        if self.session_ids.is_empty() {
            return Err(ValidationError::invalid(FIELD, "must not be empty"));
        }
        let mut seen: HashSet<&str> = HashSet::new();
        for session_id in &self.session_ids {
            if !seen.insert(session_id.as_str()) {
                return Err(ValidationError::invalid(
                    FIELD,
                    "contains a duplicate sessionId",
                ));
            }
        }
        Ok(())
    }
}

/// Azione strutturata richiesta dall'hub. Non è un comando shell.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum OperationBody {
    Approve {
        request_id: RequestId,
        request_revision: u64,
    },
    Reject {
        request_id: RequestId,
        request_revision: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Reply {
        request_id: RequestId,
        text: String,
    },
    Stop,
}

impl OperationBody {
    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        match self {
            Self::Approve {
                request_revision, ..
            }
            | Self::Reject {
                request_revision, ..
            } => {
                if *request_revision == 0 {
                    return Err(ValidationError::invalid(
                        "operation.requestRevision",
                        "must be greater than zero",
                    ));
                }
            }
            Self::Reply { text, .. } => {
                limits::validate_reply_text("operation.text", text)?;
            }
            Self::Stop => {}
        }
        if let Self::Reject {
            reason: Some(reason),
            ..
        } = self
        {
            limits::validate_short_text("operation.reason", reason)?;
        }
        Ok(())
    }
}

/// Operazione dell'hub verso l'adapter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Operation {
    pub operation_id: OperationId,
    pub session_id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_unix_ms: Option<u64>,
    pub operation: OperationBody,
}

impl Operation {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            operation_id: reader.take("operationId")?,
            session_id: reader.take("sessionId")?,
            expires_at_unix_ms: reader.take_optional("expiresAtUnixMs")?,
            operation: reader.take("operation")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        if let Some(expires_at) = self.expires_at_unix_ms
            && expires_at == 0
        {
            return Err(ValidationError::invalid(
                "expiresAtUnixMs",
                "must be greater than zero",
            ));
        }
        self.operation.validate()
    }
}

/// Accettazione dell'operazione da parte dell'adapter: non è il suo esito.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationAccepted {
    pub operation_id: OperationId,
}

impl OperationAccepted {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            operation_id: reader.take("operationId")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Rifiuto immediato dell'operazione, prima di raggiungere il runtime.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationRejected {
    pub operation_id: OperationId,
    pub error: ProtocolError,
}

impl OperationRejected {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            operation_id: reader.take("operationId")?,
            error: reader.take("error")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        self.error.validate()
    }
}

/// Motivo di un esito che l'adapter non può stabilire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UnknownOutcomeReason {
    NoAcknowledgement,
    ConnectionLost,
    RuntimeUnobservable,
}

/// Esito di un'operazione. Un fallimento certo è distinto da un esito incerto.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "outcome",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum OperationOutcome {
    Succeeded {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
    Failed {
        error: ProtocolError,
    },
    OutcomeUnknown {
        reason: UnknownOutcomeReason,
    },
}

impl OperationOutcome {
    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        match self {
            Self::Succeeded { summary } => {
                if let Some(summary) = summary {
                    limits::validate_short_text("outcome.summary", summary)?;
                }
            }
            Self::Failed { error } => error.validate()?,
            Self::OutcomeUnknown { .. } => {}
        }
        Ok(())
    }
}

/// Esito dell'operazione comunicato dall'adapter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationResult {
    pub operation_id: OperationId,
    pub outcome: OperationOutcome,
}

impl OperationResult {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            operation_id: reader.take("operationId")?,
            outcome: reader.take("outcome")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        self.outcome.validate()
    }
}

/// Avvio di una nuova sessione, hub → adapter (N1, AD-059).
///
/// Porta sempre l'identificativo di un'operazione, perché all'avvio non
/// esiste ancora una sessione da nominare: l'adapter la crea e la dichiara
/// con il [`SessionStartResult`]. `operationId` è `totum.op.<commandId>`,
/// come per le decisioni. `projectId` è quello dell'elenco locale che il
/// controller ha scelto: l'adapter lo conserva nella sessione e lo riporta
/// nel descrittore. `cwd` è **il solo percorso della superficie C** e viaggia
/// soltanto dall'hub all'adapter — mai nel journal, nei log o verso il
/// controller —: lo risolve l'hub dall'elenco locale e l'adapter verifica che
/// stia sotto la propria radice osservata prima di darlo all'agente. Il
/// prompt ha la regola della superficie B; la scadenza, facoltativa, fa
/// rifiutare dall'adapter senza creare nulla quando è già passata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStart {
    pub operation_id: OperationId,
    pub project_id: ProjectId,
    pub cwd: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_unix_ms: Option<u64>,
}

impl SessionStart {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            operation_id: reader.take("operationId")?,
            project_id: reader.take("projectId")?,
            cwd: reader.take("cwd")?,
            prompt: reader.take("prompt")?,
            expires_at_unix_ms: reader.take_optional("expiresAtUnixMs")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        limits::validate_cwd("cwd", &self.cwd)?;
        limits::validate_reply_text("prompt", &self.prompt)?;
        if let Some(expires_at) = self.expires_at_unix_ms
            && expires_at == 0
        {
            return Err(ValidationError::invalid(
                "expiresAtUnixMs",
                "must be greater than zero",
            ));
        }
        Ok(())
    }
}

/// Esito di un avvio (N1, AD-059). `started` dice che la sessione è nata e il
/// primo prompt è stato preso in carico; un fallimento certo è distinto da un
/// esito incerto, con i motivi di sempre.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "outcome",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SessionStartOutcome {
    Started,
    Failed { error: ProtocolError },
    OutcomeUnknown { reason: UnknownOutcomeReason },
}

impl SessionStartOutcome {
    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        match self {
            Self::Started => Ok(()),
            Self::Failed { error } => error.validate(),
            Self::OutcomeUnknown { .. } => Ok(()),
        }
    }
}

/// Esito dell'avvio comunicato dall'adapter (N1, AD-059), più tardi e senza
/// che l'hub lo attenda.
///
/// `session` è un [`SessionDescriptor`] completo della sessione nata:
/// obbligatorio con `started` e facoltativo con gli altri esiti — presente,
/// dice che l'agente ha creato la sessione anche se il primo prompt non è
/// andato bene. Il descrittore è dietro un puntatore, perché un messaggio
/// contiene un corpo e il descrittore è il più grande fra i corpi dell'adapter:
/// senza, ogni messaggio dell'adapter crescerebbe di altrettanto. Il
/// messaggio non porta il percorso né il prompt dell'operazione, e un campo
/// sconosciuto si ignora e non si riscrive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStartResult {
    pub operation_id: OperationId,
    pub outcome: SessionStartOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<Box<SessionDescriptor>>,
}

impl SessionStartResult {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            operation_id: reader.take("operationId")?,
            outcome: reader.take("outcome")?,
            session: reader.take_optional("session")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        self.outcome.validate()?;
        if let Some(session) = &self.session {
            session.validate()?;
        }
        if matches!(self.outcome, SessionStartOutcome::Started) && self.session.is_none() {
            return Err(ValidationError::invalid(
                "session",
                "is required when the session has started",
            ));
        }
        Ok(())
    }
}

/// Stato di salute dichiarato dall'adapter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    pub state: HealthState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Health {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            state: reader.take("state")?,
            detail: reader.take_optional("detail")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        if let Some(detail) = &self.detail {
            limits::validate_short_text("detail", detail)?;
        }
        Ok(())
    }
}

/// Ping bidirezionale.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Ping {
    pub nonce: u64,
}

impl Ping {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            nonce: reader.take("nonce")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Risposta a un ping, con lo stesso nonce.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pong {
    pub nonce: u64,
}

impl Pong {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            nonce: reader.take("nonce")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Richiesta o notifica di arresto ordinato.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shutdown {
    pub reason: ShutdownReason,
}

impl Shutdown {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            reason: reader.take("reason")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Errore applicativo correlabile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorMessage {
    pub error: ProtocolError,
}

impl ErrorMessage {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            error: reader.take("error")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        self.error.validate()
    }
}

pub(crate) fn validate_capabilities(
    field: &str,
    capabilities: &[CapabilityId],
) -> Result<(), ValidationError> {
    limits::check_len(field, capabilities.len(), limits::MAX_DECLARED_CAPABILITIES)?;
    let mut seen: HashSet<&str> = HashSet::new();
    for capability in capabilities {
        if !seen.insert(capability.as_str()) {
            return Err(ValidationError::invalid(
                field,
                "contains a duplicate capability",
            ));
        }
    }
    Ok(())
}

/// Regole di `unavailableCapabilities`: al massimo
/// [`limits::MAX_DECLARED_CAPABILITIES`] voci, una stessa capability compare
/// una sola volta e non può essere insieme dichiarata e assente. Una
/// capability non riconosciuta da questa revisione resta ammessa; il motivo
/// non è un'abilitazione e la validazione non guarda a `KNOWN_CAPABILITIES`.
///
/// È la regola unica di AD-027: la riusa la sessione dichiarata nella
/// discovery e la vista della sessione sulla superficie B, così un elenco
/// accettato in un messaggio è accettato anche nell'altro.
pub(crate) fn validate_unavailable_capabilities(
    declared: &[CapabilityId],
    unavailable: &[UnavailableCapability],
) -> Result<(), ValidationError> {
    const FIELD: &str = "unavailableCapabilities";
    limits::check_len(FIELD, unavailable.len(), limits::MAX_DECLARED_CAPABILITIES)?;
    if unavailable.is_empty() {
        return Ok(());
    }
    let declared: HashSet<&str> = declared.iter().map(CapabilityId::as_str).collect();
    let mut seen: HashSet<&str> = HashSet::new();
    for entry in unavailable {
        let capability = entry.capability.as_str();
        if !seen.insert(capability) {
            return Err(ValidationError::invalid(
                FIELD,
                "contains a duplicate capability",
            ));
        }
        if declared.contains(capability) {
            return Err(ValidationError::invalid(
                FIELD,
                "contains a capability that the session also declares",
            ));
        }
    }
    Ok(())
}
