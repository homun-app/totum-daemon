//! Envelope comune, superfici e tipi di messaggio.

use crate::error::DecodeError;
use crate::ids::{CorrelationId, MessageId};
use crate::version::{ADAPTER_SUPPORTED_RANGE, ADMIN_SUPPORTED_RANGE, ProtocolRange, Version};

/// Superficie tecnica del contratto. Non è il prodotto né la superficie
/// tecnica dell'adapter: quelle sono identificatori nel payload della
/// superficie C.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ApiSurface {
    /// Superficie A, amministrazione locale.
    Admin,
    /// Superficie B, controllo operativo da controller associati.
    Controller,
    /// Superficie C, contratto adapter–hub.
    Adapter,
}

impl ApiSurface {
    /// Nome wire della superficie.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Controller => "controller",
            Self::Adapter => "adapter",
        }
    }

    /// Interpreta il nome wire della superficie.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "admin" => Some(Self::Admin),
            "controller" => Some(Self::Controller),
            "adapter" => Some(Self::Adapter),
            _ => None,
        }
    }

    /// Intervallo di versioni supportate da questo crate per la superficie.
    /// Le superfici A e B condividono la versione di lavoro del protocollo.
    pub const fn supported_range(self) -> ProtocolRange {
        match self {
            Self::Admin | Self::Controller => ADMIN_SUPPORTED_RANGE,
            Self::Adapter => ADAPTER_SUPPORTED_RANGE,
        }
    }
}

/// Tipo di messaggio. I nomi coincidono con il campo `type` dell'envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MessageType {
    GetStatus,
    StatusReport,
    GetHubIdentity,
    HubIdentityReport,
    OpenPairing,
    PairingOpened,
    PairingStatus,
    PairingStatusReport,
    PairingConfirm,
    PairingDecision,
    PairingError,
    /// Annullamento della finestra di pairing corrente dal computer (AD-070);
    /// la risposta è il rapporto della finestra dopo l'annullamento.
    CancelPairing,
    ListControllers,
    ControllerList,
    RevokeController,
    ControllerRevoked,
    ControllerError,
    /// Cambio dei grant di un telefono con il daemon acceso e il suo esito
    /// (AD-071); il rifiuto riusa `controllerError`.
    SetControllerGrants,
    ControllerGrantsSet,
    /// Nuovo nome di un telefono con il daemon acceso e il suo esito
    /// (AD-071); il rifiuto riusa `controllerError`.
    RenameController,
    ControllerRenamed,
    /// Elenco locale, aggiunta e rimozione dei progetti consentiti con il
    /// daemon acceso (N7, AD-059), con il rifiuto tipizzato. L'elenco ha un
    /// nome proprio — `listLocalProjects`, non il `listProjects` del
    /// controller — perché è un altro documento: porta i percorsi.
    ListLocalProjects,
    LocalProjectList,
    AddProject,
    ProjectAdded,
    RemoveProject,
    ProjectRemoved,
    ProjectError,
    /// Arresto ordinato richiesto dal canale amministrativo (D15). Ha lo
    /// stesso nome wire del `shutdown` della superficie C, ma appartiene a
    /// un'altra superficie: la superficie dichiarata decide quale dei due è.
    AdminShutdown,
    ShutdownAccepted,
    /// Lettura del log del daemon residente (D16) e le sue due risposte,
    /// l'elenco dei record oppure il rifiuto tipizzato.
    ReadLog,
    LogRecords,
    LogError,
    AdapterHello,
    HubHello,
    Discover,
    DiscoveryResult,
    Attach,
    Detach,
    SessionEvent,
    RequestRaised,
    RequestResolved,
    DiscoveryHint,
    Operation,
    OperationAccepted,
    OperationRejected,
    OperationResult,
    /// Avvio di una nuova sessione, hub → adapter, e l'esito comunicato più
    /// tardi dall'adapter (N1, AD-059). L'accettazione e il rifiuto immediato
    /// riusano `operationAccepted` e `operationRejected`.
    SessionStart,
    SessionStartResult,
    Health,
    Ping,
    Pong,
    Shutdown,
    Error,
    SessionUpdate,
    RequestUpdate,
    CommandSubmit,
    CommandReceipt,
    CommandLookup,
    CommandLookupResult,
    StreamOpen,
    StreamSnapshot,
    StreamResumed,
    ResyncRequired,
    StreamDelivery,
    Heartbeat,
    /// Avvio di una nuova sessione dal controller e consultazione
    /// dell'elenco dei progetti (N1, AD-059): `startSession` condivide con i
    /// comandi lo spazio degli identificatori, `listProjects` non ha campi e
    /// `projectList` è la sua risposta.
    StartSession,
    ListProjects,
    ProjectList,
}

impl MessageType {
    /// Nome wire del tipo di messaggio.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::GetStatus => "getStatus",
            Self::StatusReport => "statusReport",
            Self::GetHubIdentity => "getHubIdentity",
            Self::HubIdentityReport => "hubIdentityReport",
            Self::OpenPairing => "openPairing",
            Self::PairingOpened => "pairingOpened",
            Self::PairingStatus => "pairingStatus",
            Self::PairingStatusReport => "pairingStatusReport",
            Self::PairingConfirm => "pairingConfirm",
            Self::PairingDecision => "pairingDecision",
            Self::PairingError => "pairingError",
            Self::CancelPairing => "cancelPairing",
            Self::ListControllers => "listControllers",
            Self::ControllerList => "controllerList",
            Self::RevokeController => "revokeController",
            Self::ControllerRevoked => "controllerRevoked",
            Self::ControllerError => "controllerError",
            Self::SetControllerGrants => "setControllerGrants",
            Self::ControllerGrantsSet => "controllerGrantsSet",
            Self::RenameController => "renameController",
            Self::ControllerRenamed => "controllerRenamed",
            Self::ListLocalProjects => "listLocalProjects",
            Self::LocalProjectList => "localProjectList",
            Self::AddProject => "addProject",
            Self::ProjectAdded => "projectAdded",
            Self::RemoveProject => "removeProject",
            Self::ProjectRemoved => "projectRemoved",
            Self::ProjectError => "projectError",
            Self::AdminShutdown => "shutdown",
            Self::ShutdownAccepted => "shutdownAccepted",
            Self::ReadLog => "readLog",
            Self::LogRecords => "logRecords",
            Self::LogError => "logError",
            Self::AdapterHello => "adapterHello",
            Self::HubHello => "hubHello",
            Self::Discover => "discover",
            Self::DiscoveryResult => "discoveryResult",
            Self::Attach => "attach",
            Self::Detach => "detach",
            Self::SessionEvent => "sessionEvent",
            Self::RequestRaised => "requestRaised",
            Self::RequestResolved => "requestResolved",
            Self::DiscoveryHint => "discoveryHint",
            Self::Operation => "operation",
            Self::OperationAccepted => "operationAccepted",
            Self::OperationRejected => "operationRejected",
            Self::OperationResult => "operationResult",
            Self::SessionStart => "sessionStart",
            Self::SessionStartResult => "sessionStartResult",
            Self::Health => "health",
            Self::Ping => "ping",
            Self::Pong => "pong",
            Self::Shutdown => "shutdown",
            Self::Error => "error",
            Self::SessionUpdate => "sessionUpdate",
            Self::RequestUpdate => "requestUpdate",
            Self::CommandSubmit => "commandSubmit",
            Self::CommandReceipt => "commandReceipt",
            Self::CommandLookup => "commandLookup",
            Self::CommandLookupResult => "commandLookupResult",
            Self::StreamOpen => "streamOpen",
            Self::StreamSnapshot => "streamSnapshot",
            Self::StreamResumed => "streamResumed",
            Self::ResyncRequired => "resyncRequired",
            Self::StreamDelivery => "streamDelivery",
            Self::Heartbeat => "heartbeat",
            Self::StartSession => "startSession",
            Self::ListProjects => "listProjects",
            Self::ProjectList => "projectList",
        }
    }

    /// Superficie a cui appartiene il tipo.
    pub const fn surface(self) -> ApiSurface {
        match self {
            Self::GetStatus
            | Self::StatusReport
            | Self::GetHubIdentity
            | Self::HubIdentityReport
            | Self::OpenPairing
            | Self::PairingOpened
            | Self::PairingStatus
            | Self::PairingStatusReport
            | Self::PairingConfirm
            | Self::PairingDecision
            | Self::PairingError
            | Self::CancelPairing
            | Self::ListControllers
            | Self::ControllerList
            | Self::RevokeController
            | Self::ControllerRevoked
            | Self::ControllerError
            | Self::SetControllerGrants
            | Self::ControllerGrantsSet
            | Self::RenameController
            | Self::ControllerRenamed
            | Self::ListLocalProjects
            | Self::LocalProjectList
            | Self::AddProject
            | Self::ProjectAdded
            | Self::RemoveProject
            | Self::ProjectRemoved
            | Self::ProjectError
            | Self::AdminShutdown
            | Self::ShutdownAccepted
            | Self::ReadLog
            | Self::LogRecords
            | Self::LogError => ApiSurface::Admin,
            Self::SessionUpdate
            | Self::RequestUpdate
            | Self::CommandSubmit
            | Self::CommandReceipt
            | Self::CommandLookup
            | Self::CommandLookupResult
            | Self::StreamOpen
            | Self::StreamSnapshot
            | Self::StreamResumed
            | Self::ResyncRequired
            | Self::StreamDelivery
            | Self::Heartbeat
            | Self::StartSession
            | Self::ListProjects
            | Self::ProjectList => ApiSurface::Controller,
            _ => ApiSurface::Adapter,
        }
    }

    /// Interpreta il tipo sulla superficie dichiarata. Lo stesso nome su
    /// un'altra superficie non è un tipo noto.
    pub fn parse(surface: ApiSurface, value: &str) -> Option<Self> {
        let message_type = match value {
            "getStatus" => Self::GetStatus,
            "statusReport" => Self::StatusReport,
            "getHubIdentity" => Self::GetHubIdentity,
            "hubIdentityReport" => Self::HubIdentityReport,
            "openPairing" => Self::OpenPairing,
            "pairingOpened" => Self::PairingOpened,
            "pairingStatus" => Self::PairingStatus,
            "pairingStatusReport" => Self::PairingStatusReport,
            "pairingConfirm" => Self::PairingConfirm,
            "pairingDecision" => Self::PairingDecision,
            "pairingError" => Self::PairingError,
            "cancelPairing" => Self::CancelPairing,
            "listControllers" => Self::ListControllers,
            "controllerList" => Self::ControllerList,
            "revokeController" => Self::RevokeController,
            "controllerRevoked" => Self::ControllerRevoked,
            "controllerError" => Self::ControllerError,
            "setControllerGrants" => Self::SetControllerGrants,
            "controllerGrantsSet" => Self::ControllerGrantsSet,
            "renameController" => Self::RenameController,
            "controllerRenamed" => Self::ControllerRenamed,
            "listLocalProjects" => Self::ListLocalProjects,
            "localProjectList" => Self::LocalProjectList,
            "addProject" => Self::AddProject,
            "projectAdded" => Self::ProjectAdded,
            "removeProject" => Self::RemoveProject,
            "projectRemoved" => Self::ProjectRemoved,
            "projectError" => Self::ProjectError,
            // `shutdown` nomina due messaggi su due superfici diverse: quello
            // della superficie A chiede l'arresto del daemon, quello della
            // superficie C l'arresto dell'adapter. Sulla superficie del
            // controller non è un tipo noto.
            "shutdown" => match surface {
                ApiSurface::Admin => Self::AdminShutdown,
                ApiSurface::Adapter => Self::Shutdown,
                ApiSurface::Controller => return None,
            },
            "shutdownAccepted" => Self::ShutdownAccepted,
            "readLog" => Self::ReadLog,
            "logRecords" => Self::LogRecords,
            "logError" => Self::LogError,
            "adapterHello" => Self::AdapterHello,
            "hubHello" => Self::HubHello,
            "discover" => Self::Discover,
            "discoveryResult" => Self::DiscoveryResult,
            "attach" => Self::Attach,
            "detach" => Self::Detach,
            "sessionEvent" => Self::SessionEvent,
            "requestRaised" => Self::RequestRaised,
            "requestResolved" => Self::RequestResolved,
            "discoveryHint" => Self::DiscoveryHint,
            "operation" => Self::Operation,
            "operationAccepted" => Self::OperationAccepted,
            "operationRejected" => Self::OperationRejected,
            "operationResult" => Self::OperationResult,
            "sessionStart" => Self::SessionStart,
            "sessionStartResult" => Self::SessionStartResult,
            "health" => Self::Health,
            "ping" => Self::Ping,
            "pong" => Self::Pong,
            "error" => Self::Error,
            "sessionUpdate" => Self::SessionUpdate,
            "requestUpdate" => Self::RequestUpdate,
            "commandSubmit" => Self::CommandSubmit,
            "commandReceipt" => Self::CommandReceipt,
            "commandLookup" => Self::CommandLookup,
            "commandLookupResult" => Self::CommandLookupResult,
            "streamOpen" => Self::StreamOpen,
            "streamSnapshot" => Self::StreamSnapshot,
            "streamResumed" => Self::StreamResumed,
            "resyncRequired" => Self::ResyncRequired,
            "streamDelivery" => Self::StreamDelivery,
            "heartbeat" => Self::Heartbeat,
            "startSession" => Self::StartSession,
            "listProjects" => Self::ListProjects,
            "projectList" => Self::ProjectList,
            _ => return None,
        };
        if message_type.surface() == surface {
            Some(message_type)
        } else {
            None
        }
    }

    /// Regola di correlazione del tipo di messaggio.
    pub const fn correlation(self) -> Correlation {
        match self {
            Self::StatusReport
            | Self::HubIdentityReport
            | Self::PairingOpened
            | Self::PairingStatusReport
            | Self::PairingDecision
            | Self::PairingError
            | Self::ControllerList
            | Self::ControllerRevoked
            | Self::ControllerError
            // `controllerGrantsSet` e `controllerRenamed` rispondono a
            // `setControllerGrants` e `renameController` (AD-071).
            | Self::ControllerGrantsSet
            | Self::ControllerRenamed
            // Le risposte sui progetti consentiti (N7).
            | Self::LocalProjectList
            | Self::ProjectAdded
            | Self::ProjectRemoved
            | Self::ProjectError
            | Self::ShutdownAccepted
            | Self::LogRecords
            | Self::LogError
            | Self::StreamSnapshot
            | Self::StreamResumed
            // `projectList` risponde a `listProjects` (N1).
            | Self::ProjectList => Correlation::Required,
            // `resyncRequired` risponde a uno `streamOpen` oppure arriva, senza
            // richiesta, a uno stream aperto quando i grant cambiano.
            Self::ResyncRequired => Correlation::Optional,
            _ => Correlation::Forbidden,
        }
    }

    /// Vero se la risposta deve portare l'identificatore del messaggio a cui
    /// risponde. Le risposte della superficie C si correlano con gli
    /// identificatori di discovery e di operazione.
    pub const fn requires_correlation(self) -> bool {
        matches!(self.correlation(), Correlation::Required)
    }

    /// Vero se il messaggio è un documento che lo stream incorpora (M3.1):
    /// l'unico tipo, con l'envelope, che uno `streamSnapshot` elenca in
    /// `events` e che uno `streamDelivery` porta in `message`. Un messaggio
    /// di stream incorporato in un altro non esiste.
    pub const fn is_stream_document(self) -> bool {
        matches!(self, Self::SessionUpdate | Self::RequestUpdate)
    }
}

/// Regola di correlazione dell'envelope di un tipo di messaggio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Correlation {
    /// La risposta deve portare l'identificatore del messaggio a cui risponde.
    Required,
    /// Il messaggio porta la correlazione quando risponde a una richiesta e
    /// non la porta quando arriva senza richiesta.
    Optional,
    /// Il messaggio non è una risposta: la correlazione è rifiutata.
    Forbidden,
}

/// Campi comuni a ogni messaggio delle superfici A, B e C.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Envelope {
    pub surface: ApiSurface,
    pub version: Version,
    pub message_id: MessageId,
    pub message_type: MessageType,
    pub correlation_id: Option<CorrelationId>,
}

impl Envelope {
    /// Costruisce un envelope senza correlazione.
    pub fn new(
        surface: ApiSurface,
        version: Version,
        message_id: MessageId,
        message_type: MessageType,
    ) -> Self {
        Self {
            surface,
            version,
            message_id,
            message_type,
            correlation_id: None,
        }
    }

    /// Vero se la versione dell'envelope è supportata dalla superficie.
    pub const fn is_supported(&self) -> bool {
        self.version.is_valid()
            && self.version.major() == self.surface.supported_range().min().major()
    }

    /// Verifica che la versione dell'envelope sia supportata dalla superficie.
    /// Una maggiore diversa non è mai compatibile.
    pub fn check_supported(&self) -> Result<(), DecodeError> {
        if self.is_supported() {
            Ok(())
        } else {
            Err(DecodeError::IncompatibleVersion {
                found: self.version,
                supported: self.surface.supported_range(),
            })
        }
    }
}
