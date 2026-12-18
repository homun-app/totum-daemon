//! Superficie B: controllo operativo da controller associati.
//!
//! Il controller riceve le richieste dell'hub, invia decisioni e input e segue
//! lo stato dei propri comandi. Il contratto non trasporta una classe di
//! rischio dichiarata dal controller: la classe effettiva la decide l'hub
//! secondo AD-019 e viaggia con la richiesta insieme alla provenienza della
//! classificazione.
//!
//! Distinzioni rappresentate:
//!
//! - richiesta (`RequestId`) e revisione della sessione che l'ha prodotta;
//! - revisione corrente della richiesta (`requestUpdate.revision`), che il
//!   controller rimanda in `requestRevision`: cresce quando una consegna
//!   fallisce, così un nuovo tentativo non presenta una revisione vecchia;
//! - classe effettiva e base della classificazione, così la UI non presenta
//!   come dichiarato dal runtime un rischio dedotto dalla policy dell'hub;
//! - decisione legata all'azione: il digest lega la decisione alla specifica
//!   azione approvata o rifiutata, non soltanto al testo mostrato;
//! - comando (`CommandId`), distinto dall'operazione della superficie C: è
//!   l'unità deduplicabile e tracciabile del controller;
//! - accettazione e stato del comando, distinti dall'esito che arriva dal
//!   runtime; l'esito incerto resta distinto da un errore certo;
//! - messaggi che controllano lo stream (M3.1): apertura, snapshot a parti,
//!   ripresa, richiesta di risincronizzazione, consegna e battito. Il
//!   contratto ne fissa il formato; l'hub li produce dall'endpoint di M3.2.
//! - avvio di una sessione dal controller (N1, AD-059): un comando senza una
//!   sessione che all'avvio non esiste ancora, la richiesta dell'elenco dei
//!   progetti con la sua risposta, l'identificatore della sessione nata nella
//!   ricevuta e l'azione concessa che l'autorizzazione richiede.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize};

use crate::error::{DecodeError, ProtocolError, ValidationError};
use crate::ids::{
    CapabilityId, CommandId, InvalidValue, ProductId, ProjectId, RequestId, SessionId,
};
use crate::limits;
use crate::message::Message;
use crate::surface_c::{
    CompletionReason, ConversationRef, ExecutionRef, OperationOutcome, SessionMode, SessionState,
    UnavailableCapability, validate_capabilities, validate_unavailable_capabilities,
};
use crate::wire::PayloadReader;

/// Classe di rischio effettiva secondo AD-019. L'ordine delle classi è
/// `low` < `medium` < `high`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RiskClass {
    Low,
    Medium,
    High,
}

/// Base della classificazione effettiva: da dove viene la classe mostrata.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RiskBasis {
    /// La classe effettiva coincide con quella riportata dall'adapter.
    Reported,
    /// La policy dell'hub ha alzato la classe oltre quella riportata, per
    /// l'azione descritta o per il minimo del tipo di operazione.
    Policy,
    /// Nessuna classe utilizzabile è stata riportata: vale `high` con
    /// conferma esplicita, presentata come rischio non verificato.
    Absent,
}

/// Vista di una sessione del catalogo destinata al controller (M2.2, C3).
///
/// `sessionId` è l'identificatore Totum della sessione; `conversation` ed
/// `execution` sono i riferimenti opachi al runtime, con i tipi della
/// discovery (AD-038): le due esecuzioni di una conversazione condividono
/// `conversationId` e differiscono per `executionId`, che l'adapter compone
/// dai dati del processo. I riferimenti mancano soltanto nei documenti
/// journalati prima di C3: l'hub li scrive per ogni vista nuova. Transcript e
/// prompt non entrano nel contratto. `revision` è la revisione Totum del
/// catalogo, `capabilities` sono le capability effettive e
/// `unavailableCapabilities` seguono le stesse regole della sessione
/// dichiarata nella discovery (AD-027): nessun duplicato, nessuna voce anche
/// efficace, motivi chiusi e lista vuota non scritta. `ended` compare
/// soltanto per una sessione conclusa.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    pub session_id: SessionId,
    pub product_id: ProductId,
    pub project_id: ProjectId,
    /// Revisione Totum del catalogo. `0` è lo stato che la discovery ha
    /// appena creato, prima di ogni evento della sessione: una sessione
    /// scoperta e ferma è comunque visibile al controller.
    pub revision: u64,
    pub mode: SessionMode,
    pub state: SessionState,
    /// Riferimento opaco alla conversazione persistita nel runtime. È
    /// facoltativo soltanto per leggere i documenti journalati prima di C3:
    /// l'hub lo scrive per ogni vista nuova.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<ConversationRef>,
    /// Riferimento opaco all'esecuzione viva. Per un adapter che lo compone
    /// dai dati del processo contiene anche il PID, senza un campo dedicato;
    /// il contratto non ne impone la forma. Facoltativo con la stessa regola
    /// di `conversation`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<ExecutionRef>,
    /// Capability effettive del catalogo, anche nessuna.
    pub capabilities: Vec<CapabilityId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unavailable_capabilities: Vec<UnavailableCapability>,
    /// Motivo di conclusione di una sessione conclusa.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<CompletionReason>,
}

impl SessionView {
    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        validate_capabilities("capabilities", &self.capabilities)?;
        validate_unavailable_capabilities(&self.capabilities, &self.unavailable_capabilities)
    }
}

/// Vista della sessione verso il controller.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUpdate {
    pub session: SessionView,
}

impl SessionUpdate {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            session: reader.take("session")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        self.session.validate()
    }
}

/// Impronta dell'azione strutturata richiesta dal runtime.
///
/// Formato di lavoro: da 16 a 128 caratteri esadecimali, lunghezza pari. Non
/// fissa l'algoritmo: il digest è opaco per il contratto e serve soltanto a
/// legare una decisione alla specifica azione.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct ActionDigest(String);

impl ActionDigest {
    /// Crea l'impronta se rispetta il formato di lavoro.
    pub fn new(value: impl Into<String>) -> Result<Self, InvalidValue> {
        let value = value.into();
        if value.len() < limits::MIN_DIGEST_CHARS {
            return Err(InvalidValue {
                field: "ActionDigest",
                reason: "must contain at least 16 hexadecimal characters",
            });
        }
        if value.len() > limits::MAX_DIGEST_BYTES {
            return Err(InvalidValue {
                field: "ActionDigest",
                reason: "is longer than the working limit",
            });
        }
        if value.len() % 2 != 0 {
            return Err(InvalidValue {
                field: "ActionDigest",
                reason: "must contain an even number of hexadecimal characters",
            });
        }
        if !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(InvalidValue {
                field: "ActionDigest",
                reason: "contains characters outside [0-9a-fA-F]",
            });
        }
        Ok(Self(value))
    }

    /// Restituisce l'impronta come stringa.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ActionDigest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for ActionDigest {
    type Err = InvalidValue;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

impl<'de> Deserialize<'de> for ActionDigest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

/// Azione strutturata per cui il runtime chiede una decisione. La descrizione
/// è ciò che la UI mostra; il digest lega la decisione a questa azione.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StructuredAction {
    pub description: String,
    pub digest: ActionDigest,
}

impl StructuredAction {
    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        limits::validate_short_text("action.description", &self.description)
    }
}

/// Tipo di richiesta: approvazione di un'azione oppure input per il runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RequestKind {
    Approval,
    Input,
}

/// Azione concessa a un controller che non è una decisione su una richiesta
/// dell'agente (N1, AD-059). Oggi il solo valore è `startSession`.
///
/// Un'azione vive nell'insieme `actions` dei grant, distinto dai `kinds` delle
/// richieste: un avvio non è una richiesta `approval` o `input` e non passa
/// dall'ammissione di una richiesta. Un insieme vuoto non consente nulla, ed
/// è quello con cui nasce un controller appena associato. Il contratto ne
/// fissa il nome; la concessione, l'ampiezione con conferma esplicita e la
/// registrazione nel registro appartengono all'amministrazione locale.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ControllerAction {
    /// Avviare una nuova sessione di un agente in un progetto dell'elenco
    /// locale. È sempre di classe `high`: richiede la conferma esplicita.
    StartSession,
}

impl ControllerAction {
    /// Nome con cui l'azione viaggia sul filo.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::StartSession => "startSession",
        }
    }
}

/// Stato di una richiesta nel ciclo di vita dell'hub.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RequestState {
    /// In attesa di una decisione: è l'unico stato decidibile.
    Pending,
    /// Decisione registrata e autorizzata, non ancora applicata.
    Decided,
    /// Esito confermato o osservato dall'adapter.
    Applied,
    /// La decisione non è stata consegnata al runtime: la richiesta torna
    /// decidibile con una revisione nuova.
    DeliveryFailed,
    /// L'hub non può stabilire l'esito: non è un fallimento.
    OutcomeUnknown,
    /// Scadenza raggiunta prima di una decisione.
    Expired,
}

impl RequestState {
    /// Nome con cui lo stato viaggia sul filo.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Decided => "decided",
            Self::Applied => "applied",
            Self::DeliveryFailed => "deliveryFailed",
            Self::OutcomeUnknown => "outcomeUnknown",
            Self::Expired => "expired",
        }
    }
}

/// Richiesta dell'hub mostrata al controller.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestDescriptor {
    pub request_id: RequestId,
    pub session_id: SessionId,
    /// Revisione della sessione che ha prodotto la richiesta.
    pub session_revision: u64,
    pub kind: RequestKind,
    pub action: StructuredAction,
    /// Perché il runtime chiede: un dettaglio redatto, non un comando.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_unix_ms: Option<u64>,
    /// Classe effettiva decisa dall'hub con la propria policy.
    pub risk: RiskClass,
    /// Base della classificazione effettiva.
    pub risk_basis: RiskBasis,
    /// Classe riportata dall'adapter, quando ne riporta una.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_risk: Option<RiskClass>,
}

impl RequestDescriptor {
    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        if self.session_revision == 0 {
            return Err(ValidationError::invalid(
                "sessionRevision",
                "must be greater than zero",
            ));
        }
        self.action.validate()?;
        if let Some(explanation) = &self.explanation {
            limits::validate_detail("explanation", explanation)?;
        }
        if let Some(expires_at) = self.expires_at_unix_ms
            && expires_at == 0
        {
            return Err(ValidationError::invalid(
                "expiresAtUnixMs",
                "must be greater than zero",
            ));
        }
        match (self.risk_basis, self.reported_risk) {
            (RiskBasis::Absent, Some(_)) => Err(ValidationError::invalid(
                "reportedRisk",
                "must be absent when no class is reported",
            )),
            (RiskBasis::Absent, None) if self.risk != RiskClass::High => Err(
                ValidationError::invalid("risk", "must be high when no class is reported"),
            ),
            (RiskBasis::Reported, None) => Err(ValidationError::invalid(
                "reportedRisk",
                "is required when the effective class is the reported one",
            )),
            (RiskBasis::Reported, Some(reported)) if reported != self.risk => Err(
                ValidationError::invalid("risk", "must equal the reported class"),
            ),
            (RiskBasis::Policy, None) => Err(ValidationError::invalid(
                "reportedRisk",
                "is required to justify a policy classification",
            )),
            (RiskBasis::Policy, Some(reported)) if self.risk <= reported => Err(
                ValidationError::invalid("risk", "must be higher than the reported class"),
            ),
            _ => Ok(()),
        }
    }
}

/// Aggiornamento di una richiesta verso il controller.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestUpdate {
    pub request: RequestDescriptor,
    pub state: RequestState,
    /// Revisione corrente della richiesta nel ciclo di vita dell'hub: è il
    /// valore che il controller rimanda in `requestRevision` del comando.
    /// Parte dalla `sessionRevision` del descrittore e cresce di uno a ogni
    /// consegna fallita; non è mai zero.
    pub revision: u64,
}

impl RequestUpdate {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            request: reader.take("request")?,
            state: reader.take("state")?,
            revision: reader.take("revision")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        if self.revision == 0 {
            return Err(ValidationError::invalid(
                "revision",
                "must be greater than zero",
            ));
        }
        self.request.validate()
    }
}

/// Decisione o input del controller. Il digest lega il comando alla richiesta
/// vista; `confirmed` dichiara la conferma esplicita che una classe `high`
/// richiede sempre.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CommandBody {
    Approve {
        request_id: RequestId,
        request_revision: u64,
        action_digest: ActionDigest,
        confirmed: bool,
    },
    Reject {
        request_id: RequestId,
        request_revision: u64,
        action_digest: ActionDigest,
        confirmed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Reply {
        request_id: RequestId,
        request_revision: u64,
        action_digest: ActionDigest,
        confirmed: bool,
        text: String,
    },
    Stop,
}

impl CommandBody {
    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        match self {
            Self::Approve {
                request_revision, ..
            }
            | Self::Reject {
                request_revision, ..
            }
            | Self::Reply {
                request_revision, ..
            } => {
                if *request_revision == 0 {
                    return Err(ValidationError::invalid(
                        "command.requestRevision",
                        "must be greater than zero",
                    ));
                }
            }
            Self::Stop => {}
        }
        match self {
            Self::Reject {
                reason: Some(reason),
                ..
            } => limits::validate_short_text("command.reason", reason)?,
            Self::Reply { text, .. } => limits::validate_reply_text("command.text", text)?,
            _ => {}
        }
        Ok(())
    }
}

/// Comando del controller all'hub.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandSubmit {
    pub command_id: CommandId,
    pub session_id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_unix_ms: Option<u64>,
    pub command: CommandBody,
}

impl CommandSubmit {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            command_id: reader.take("commandId")?,
            session_id: reader.take("sessionId")?,
            expires_at_unix_ms: reader.take_optional("expiresAtUnixMs")?,
            command: reader.take("command")?,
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
        self.command.validate()
    }
}

/// Stato di un comando. L'ack non è un esito: `accepted` dice che l'hub ha
/// autorizzato e registrato il comando, non che il runtime l'abbia eseguito.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CommandState {
    /// Stato locale del client: comando creato, nessun ack ancora ricevuto.
    Submitted,
    /// L'hub ha autorizzato e registrato il comando.
    Accepted,
    /// L'hub ha rifiutato il comando: nessun effetto.
    Rejected,
    /// Operazione consegnata all'adapter.
    Dispatched,
    /// Esito confermato dal runtime o osservato dall'adapter.
    Succeeded,
    /// Il runtime ha fallito o rifiutato l'operazione.
    Failed,
    /// L'hub non può stabilire l'esito.
    OutcomeUnknown,
    /// Annullato prima dell'invio, o annullamento confermato.
    Cancelled,
    /// Scaduto prima dell'esecuzione.
    Expired,
}

impl CommandState {
    /// Nome con cui lo stato viaggia sul filo.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Submitted => "submitted",
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
            Self::Dispatched => "dispatched",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::OutcomeUnknown => "outcomeUnknown",
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
        }
    }
}

/// Stato del comando comunicato dall'hub.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandReceipt {
    pub command_id: CommandId,
    pub state: CommandState,
    /// Esito certo o incerto, presente soltanto negli stati finali
    /// `succeeded`, `failed` e `outcomeUnknown`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<OperationOutcome>,
    /// Motivo del rifiuto o della scadenza.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ProtocolError>,
    /// Identificatore **Totum** della sessione nata da un avvio (N1,
    /// AD-059). Si scrive soltanto negli stati finali `succeeded`, `failed` e
    /// `outcomeUnknown`, quando l'adapter ha dichiarato la sessione: in ogni
    /// altro stato è un errore sul campo. Le ricevute di una decisione non lo
    /// portano.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
}

impl CommandReceipt {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            command_id: reader.take("commandId")?,
            state: reader.take("state")?,
            outcome: reader.take_optional("outcome")?,
            error: reader.take_optional("error")?,
            session_id: reader.take_optional("sessionId")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        let refused = matches!(self.state, CommandState::Rejected | CommandState::Expired);
        let resolved = matches!(
            self.state,
            CommandState::Succeeded | CommandState::Failed | CommandState::OutcomeUnknown
        );
        if refused != self.error.is_some() {
            return Err(ValidationError::invalid(
                "error",
                "is present only for a rejected or expired command",
            ));
        }
        if resolved != self.outcome.is_some() {
            return Err(ValidationError::invalid(
                "outcome",
                "is present only for a resolved command",
            ));
        }
        if self.session_id.is_some() && !resolved {
            return Err(ValidationError::invalid(
                "sessionId",
                "is present only for a resolved command",
            ));
        }
        if let Some(error) = &self.error {
            error.validate()?;
        }
        if let Some(outcome) = &self.outcome {
            outcome.validate()?;
            let agrees = matches!(
                (self.state, outcome),
                (CommandState::Succeeded, OperationOutcome::Succeeded { .. })
                    | (CommandState::Failed, OperationOutcome::Failed { .. })
                    | (
                        CommandState::OutcomeUnknown,
                        OperationOutcome::OutcomeUnknown { .. }
                    )
            );
            if !agrees {
                return Err(ValidationError::invalid(
                    "outcome",
                    "does not match the command state",
                ));
            }
        }
        Ok(())
    }
}

/// Richiesta dello stato di un comando già inviato, usata dopo una
/// riconnessione avvenuta fra invio e ack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandLookup {
    pub command_id: CommandId,
}

impl CommandLookup {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            command_id: reader.take("commandId")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Esito della ricerca di un comando. `notFound` oltre la retention non
/// dimostra né l'esecuzione né la mancata esecuzione.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "result",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CommandLookupOutcome {
    Found { receipt: CommandReceipt },
    NotFound,
}

/// Risposta alla ricerca di un comando.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandLookupResult {
    pub command_id: CommandId,
    pub result: CommandLookupOutcome,
}

impl CommandLookupResult {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            command_id: reader.take("commandId")?,
            result: reader.take("result")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        if let CommandLookupOutcome::Found { receipt } = &self.result {
            receipt.validate()?;
            if receipt.command_id != self.command_id {
                return Err(ValidationError::invalid(
                    "result.commandId",
                    "does not match the looked-up command",
                ));
            }
        }
        Ok(())
    }
}

// --- Avvio di una sessione dal controller (N1) --------------------------------

/// Avvio di una nuova sessione, controller → hub (N1, AD-059).
///
/// È un comando a tutti gli effetti — condivide con `commandSubmit` lo spazio
/// degli identificativi, le ricevute, la consultazione e l'idempotenza — ma
/// non nomina una sessione, perché all'avvio non esiste ancora: nomina
/// l'agente, un progetto dell'elenco locale e il primo prompt. Il telefono non
/// sceglie mai un percorso: `projectId` è un identificativo opaco che l'hub
/// risolve da sé, e un campo `path` o simile viene ignorato. `confirmed` è la
/// conferma esplicita che un avvio, sempre di classe `high`, richiede: `false`
/// è un documento valido, e il rifiuto è una decisione dell'hub. Un campo
/// sconosciuto si ignora e non si riscrive, come nel resto della superficie.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartSession {
    pub command_id: CommandId,
    /// L'agente da avviare: lo stesso `productId` delle viste di sessione.
    pub product_id: ProductId,
    /// Un identificativo dell'elenco locale, mai un percorso.
    pub project_id: ProjectId,
    /// Il primo prompt: la stessa regola del testo di `reply` — non vuoto, al
    /// più 4096 caratteri, senza caratteri di controllo salvo a capo, ritorno
    /// e tabulazione.
    pub prompt: String,
    pub confirmed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_unix_ms: Option<u64>,
}

impl StartSession {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            command_id: reader.take("commandId")?,
            product_id: reader.take("productId")?,
            project_id: reader.take("projectId")?,
            prompt: reader.take("prompt")?,
            confirmed: reader.take("confirmed")?,
            expires_at_unix_ms: reader.take_optional("expiresAtUnixMs")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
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

/// Richiesta dell'elenco dei progetti in cui il controller può avviare una
/// sessione (N1, AD-059). Non ha campi; un campo sconosciuto si ignora.
///
/// La risposta è [`ProjectList`], con la correlazione.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ListProjects {}

impl ListProjects {
    pub(crate) fn from_payload(_reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {})
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Voce di [`ProjectList`]: un progetto in cui il controller può avviare una
/// sessione.
///
/// `agents` elenca gli agenti che da quel progetto possono partire, in ordine
/// e distinti, anche nessuno. `label` è facoltativa: un'etichetta da mostrare
/// al posto dell'identificativo. Nessun percorso sale mai verso il
/// controller: qui stanno soltanto identificativi ed etichette.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectView {
    pub project_id: ProjectId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub agents: Vec<ProductId>,
}

impl ProjectView {
    fn validate(&self) -> Result<(), ValidationError> {
        if let Some(label) = &self.label {
            limits::validate_short_text("projects.label", label)?;
        }
        const AGENTS: &str = "projects.agents";
        limits::check_len(AGENTS, self.agents.len(), limits::MAX_PROJECT_AGENTS)?;
        let mut previous: Option<&str> = None;
        for agent in &self.agents {
            if previous.is_some_and(|id| id >= agent.as_str()) {
                return Err(ValidationError::invalid(
                    AGENTS,
                    "must list distinct agents in ascending order",
                ));
            }
            previous = Some(agent.as_str());
        }
        Ok(())
    }
}

/// Risposta a [`ListProjects`] (N1, AD-059): dove il controller può avviare
/// una sessione.
///
/// Le voci sono al più [`limits::MAX_LISTED_PROJECTS`], in ordine di
/// `projectId` e distinte; `truncated` è dichiarato dall'hub e dice che
/// qualcuna resta fuori. Un elenco vuoto è la risposta a chi non ha
/// l'azione. Nulla si journala e nessun percorso viaggia in questo messaggio.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectList {
    pub projects: Vec<ProjectView>,
    pub truncated: bool,
}

impl ProjectList {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            projects: reader.take("projects")?,
            truncated: reader.take("truncated")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        const FIELD: &str = "projects";
        limits::check_len(FIELD, self.projects.len(), limits::MAX_LISTED_PROJECTS)?;
        let mut previous: Option<&str> = None;
        for project in &self.projects {
            project.validate()?;
            if previous.is_some_and(|id| id >= project.project_id.as_str()) {
                return Err(ValidationError::invalid(
                    FIELD,
                    "must list distinct project identifiers in ascending order",
                ));
            }
            previous = Some(project.project_id.as_str());
        }
        Ok(())
    }
}

// --- Messaggi dello stream (M3.1) --------------------------------------------

/// Cursore opaco di uno stream. Il controller lo conserva e lo restituisce
/// senza interpretarlo: è una stringa da 1 a 128 byte ASCII stampabili, senza
/// spazi, che l'hub emette e verifica.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct StreamCursor(String);

impl StreamCursor {
    /// Crea il cursore se rispetta il formato di lavoro.
    pub fn new(value: impl Into<String>) -> Result<Self, InvalidValue> {
        let value = value.into();
        limits::check_cursor(&value)?;
        Ok(Self(value))
    }

    /// Restituisce il cursore come stringa.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for StreamCursor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for StreamCursor {
    type Err = InvalidValue;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

impl<'de> Deserialize<'de> for StreamCursor {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

/// Motivo per cui l'hub chiede un nuovo snapshot invece di riprendere lo
/// stream. Lo stesso insieme di motivi vale per la ripresa di una connessione
/// e per la chiusura di uno stream aperto.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResyncReason {
    /// Il cursore presentato non è stato emesso da questo hub, oppure lo è
    /// stato da un'altra vita dell'hub: i cursori non sopravvivono al riavvio.
    InvalidCursor,
    /// La revisione dei grant del controller è cambiata.
    GrantsChanged,
    /// Il journal è stato azzerato: l'epoch è diversa.
    EpochChanged,
    /// La posizione del cursore non è più nel journal.
    RetentionExpired,
}

impl ResyncReason {
    /// Nome con cui il motivo viaggia sul filo.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::InvalidCursor => "invalidCursor",
            Self::GrantsChanged => "grantsChanged",
            Self::EpochChanged => "epochChanged",
            Self::RetentionExpired => "retentionExpired",
        }
    }
}

/// Apertura di uno stream, client → hub. Senza `cursor` l'hub risponde con
/// uno snapshot nuovo; con il cursore di uno stream precedente tenta la
/// ripresa.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamOpen {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<StreamCursor>,
}

impl StreamOpen {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            cursor: reader.take_optional("cursor")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Parte di uno snapshot, hub → client. Uno snapshot occupa uno o più
/// messaggi con lo stesso `correlationId`: soltanto l'ultimo ha `final` vero
/// e porta il cursore della posizione dello snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamSnapshot {
    /// Documenti dello stream visibili al controller, al più
    /// [`limits::MAX_SNAPSHOT_EVENTS`], già nell'ordine del journal.
    pub events: Vec<Message>,
    /// Vero soltanto nell'ultima parte dello snapshot.
    #[serde(rename = "final")]
    pub is_final: bool,
    /// Il cursore della posizione dello snapshot: obbligatorio nell'ultima
    /// parte e vietato nelle altre.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<StreamCursor>,
}

impl StreamSnapshot {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            events: reader.take_stream_documents("events", limits::MAX_SNAPSHOT_EVENTS)?,
            is_final: reader.take("final")?,
            cursor: reader.take_optional("cursor")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        limits::check_len("events", self.events.len(), limits::MAX_SNAPSHOT_EVENTS)?;
        for event in &self.events {
            validate_stream_document("events", event)?;
        }
        match (self.is_final, &self.cursor) {
            (true, None) => Err(ValidationError::invalid(
                "cursor",
                "is required by the final part of a snapshot",
            )),
            (false, Some(_)) => Err(ValidationError::invalid(
                "cursor",
                "is present only in the final part of a snapshot",
            )),
            _ => Ok(()),
        }
    }
}

/// Ripresa accettata, hub → client: il cursore era valido e gli eventi
/// visibili successivi sono consegnati dallo stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamResumed {
    pub cursor: StreamCursor,
    pub up_to_date: bool,
}

impl StreamResumed {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            cursor: reader.take("cursor")?,
            up_to_date: reader.take("upToDate")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Richiesta di risincronizzazione, hub → client: risponde a uno `streamOpen`
/// con un cursore che non si può riprendere, oppure arriva senza correlazione
/// a uno stream aperto quando i grant del controller cambiano. Dopo non si
/// inventa nulla: serve uno snapshot nuovo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResyncRequired {
    pub reason: ResyncReason,
}

impl ResyncRequired {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            reason: reader.take("reason")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Consegna spontanea, hub → client: un documento dello stream, con il numero
/// d'ordine sulla connessione e il cursore da conservare. Il documento è
/// dietro un puntatore perché un messaggio contiene un corpo, che può essere
/// a sua volta una consegna.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamDelivery {
    /// Numero d'ordine della consegna sulla connessione, da 1 in su.
    pub seq: u64,
    pub cursor: StreamCursor,
    pub message: Box<Message>,
}

impl StreamDelivery {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            seq: reader.take("seq")?,
            cursor: reader.take("cursor")?,
            message: Box::new(reader.take_stream_document("message")?),
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        if self.seq == 0 {
            return Err(ValidationError::invalid("seq", "must be greater than zero"));
        }
        validate_stream_document("message", &self.message)
    }
}

/// Battito dello stream, hub → client: ripete l'ultimo cursore consegnato —
/// assente finché non è stata fatta alcuna consegna — e dichiara se restano
/// eventi visibili oltre. Non emette token nuovi e non rivela quanti eventi
/// invisibili siano passati.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Heartbeat {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<StreamCursor>,
    pub up_to_date: bool,
}

impl Heartbeat {
    pub(crate) fn from_payload(reader: &mut PayloadReader) -> Result<Self, DecodeError> {
        Ok(Self {
            cursor: reader.take_optional("cursor")?,
            up_to_date: reader.take("upToDate")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<(), ValidationError> {
        Ok(())
    }
}

/// Un documento incorporato in un messaggio di stream deve essere un
/// `sessionUpdate` oppure un `requestUpdate` valido. Un errore del documento
/// è riportato sul campo che lo contiene, così il rifiuto nomma `events` o
/// `message` e non un sottocampo che il mittente non sa posizionare.
fn validate_stream_document(field: &str, message: &Message) -> Result<(), ValidationError> {
    if !message.message_type().is_stream_document() {
        return Err(ValidationError::invalid(
            field,
            "must embed a sessionUpdate or a requestUpdate",
        ));
    }
    message.validate().map_err(|error| match error {
        ValidationError::LimitExceeded { limit, found, .. } => ValidationError::LimitExceeded {
            field: field.to_owned(),
            limit,
            found,
        },
        ValidationError::InvalidField { reason, .. } => ValidationError::InvalidField {
            field: field.to_owned(),
            reason,
        },
    })
}

#[cfg(test)]
mod wire_name_tests {
    use super::{CommandState, ControllerAction, RequestState, ResyncReason};

    #[test]
    fn the_wire_names_are_the_serialized_ones() {
        // I nomi sono scritti a mano perché la CLI li stampa senza
        // serializzare: devono coincidere con quelli della codifica.
        for state in [
            RequestState::Pending,
            RequestState::Decided,
            RequestState::Applied,
            RequestState::DeliveryFailed,
            RequestState::OutcomeUnknown,
            RequestState::Expired,
        ] {
            assert_eq!(
                serde_json::to_value(state).expect("stato serializzabile"),
                serde_json::json!(state.wire_name()),
                "{state:?}"
            );
        }
        // Il nome dell'azione concessa coincide con quello della decisione
        // che l'hub stampa senza serializzare.
        let action = ControllerAction::StartSession;
        assert_eq!(
            serde_json::to_value(action).expect("azione serializzabile"),
            serde_json::json!(action.wire_name()),
            "{action:?}"
        );
        for state in [
            CommandState::Submitted,
            CommandState::Accepted,
            CommandState::Rejected,
            CommandState::Dispatched,
            CommandState::Succeeded,
            CommandState::Failed,
            CommandState::OutcomeUnknown,
            CommandState::Cancelled,
            CommandState::Expired,
        ] {
            assert_eq!(
                serde_json::to_value(state).expect("stato serializzabile"),
                serde_json::json!(state.wire_name()),
                "{state:?}"
            );
        }
        for reason in [
            ResyncReason::InvalidCursor,
            ResyncReason::GrantsChanged,
            ResyncReason::EpochChanged,
            ResyncReason::RetentionExpired,
        ] {
            assert_eq!(
                serde_json::to_value(reason).expect("motivo serializzabile"),
                serde_json::json!(reason.wire_name()),
                "{reason:?}"
            );
        }
    }
}
