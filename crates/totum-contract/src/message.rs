//! Messaggi tipizzati delle superfici A, B e C e dispatcher per tipo.

use serde::{Serialize, Serializer};
use serde_json::Value;

use crate::envelope::{ApiSurface, Correlation, Envelope, MessageType};
use crate::error::{DecodeError, EncodeError, ValidationError};
use crate::surface_a::{
    AddProject, AdminShutdown, CancelPairing, ControllerError, ControllerGrantsSet, ControllerList,
    ControllerRenamed, ControllerRevoked, GetHubIdentity, GetStatus, HubIdentityReport,
    ListControllers, ListLocalProjects, LocalProjectList, LogError, LogRecords, OpenPairing,
    PairingConfirm, PairingDecision, PairingError, PairingOpened, PairingStatus,
    PairingStatusReport, ProjectAdded, ProjectError, ProjectRemoved, ReadLog, RemoveProject,
    RenameController, RevokeController, SetControllerGrants, ShutdownAccepted, StatusReport,
};
use crate::surface_b::{
    CommandLookup, CommandLookupResult, CommandReceipt, CommandSubmit, Heartbeat, ListProjects,
    ProjectList, RequestUpdate, ResyncRequired, SessionUpdate, StartSession, StreamDelivery,
    StreamOpen, StreamResumed, StreamSnapshot,
};
use crate::surface_c::{
    AdapterHello, Attach, Detach, Discover, DiscoveryHint, DiscoveryResult, ErrorMessage, Health,
    HubHello, Operation, OperationAccepted, OperationRejected, OperationResult, Ping, Pong,
    RequestRaised, RequestResolved, SessionEvent, SessionStart, SessionStartResult, Shutdown,
};
use crate::wire::PayloadReader;

/// Corpo tipizzato di un messaggio della superficie A.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdminMessage {
    GetStatus(GetStatus),
    StatusReport(StatusReport),
    GetHubIdentity(GetHubIdentity),
    HubIdentityReport(HubIdentityReport),
    OpenPairing(OpenPairing),
    PairingOpened(PairingOpened),
    PairingStatus(PairingStatus),
    PairingStatusReport(PairingStatusReport),
    PairingConfirm(PairingConfirm),
    PairingDecision(PairingDecision),
    PairingError(PairingError),
    /// Annullamento della finestra corrente (AD-070): risponde
    /// `pairingStatusReport`.
    CancelPairing(CancelPairing),
    ListControllers(ListControllers),
    ControllerList(ControllerList),
    RevokeController(RevokeController),
    ControllerRevoked(ControllerRevoked),
    ControllerError(ControllerError),
    /// Cambio dei grant e del nome di un telefono con il daemon acceso
    /// (AD-071): `setControllerGrants` risponde `controllerGrantsSet`,
    /// `renameController` risponde `controllerRenamed` e il rifiuto di
    /// entrambi è `controllerError`.
    SetControllerGrants(SetControllerGrants),
    ControllerGrantsSet(ControllerGrantsSet),
    RenameController(RenameController),
    ControllerRenamed(ControllerRenamed),
    /// Elenco locale, aggiunta e rimozione dei progetti consentiti con il
    /// daemon acceso (N7, AD-059): `listLocalProjects` risponde
    /// `localProjectList` — con i percorsi, che restano sul computer — e il
    /// rifiuto è `projectError`.
    ListLocalProjects(ListLocalProjects),
    LocalProjectList(LocalProjectList),
    AddProject(AddProject),
    ProjectAdded(ProjectAdded),
    RemoveProject(RemoveProject),
    ProjectRemoved(ProjectRemoved),
    ProjectError(ProjectError),
    /// Arresto ordinato del daemon residente (D15).
    AdminShutdown(AdminShutdown),
    ShutdownAccepted(ShutdownAccepted),
    /// Lettura del log del daemon residente (D16): l'elenco dei record oppure
    /// il rifiuto `logError`.
    ReadLog(ReadLog),
    LogRecords(LogRecords),
    LogError(LogError),
}

impl AdminMessage {
    /// Tipo di messaggio corrispondente al corpo.
    pub fn message_type(&self) -> MessageType {
        match self {
            Self::GetStatus(_) => MessageType::GetStatus,
            Self::StatusReport(_) => MessageType::StatusReport,
            Self::GetHubIdentity(_) => MessageType::GetHubIdentity,
            Self::HubIdentityReport(_) => MessageType::HubIdentityReport,
            Self::OpenPairing(_) => MessageType::OpenPairing,
            Self::PairingOpened(_) => MessageType::PairingOpened,
            Self::PairingStatus(_) => MessageType::PairingStatus,
            Self::PairingStatusReport(_) => MessageType::PairingStatusReport,
            Self::PairingConfirm(_) => MessageType::PairingConfirm,
            Self::PairingDecision(_) => MessageType::PairingDecision,
            Self::PairingError(_) => MessageType::PairingError,
            Self::CancelPairing(_) => MessageType::CancelPairing,
            Self::ListControllers(_) => MessageType::ListControllers,
            Self::ControllerList(_) => MessageType::ControllerList,
            Self::RevokeController(_) => MessageType::RevokeController,
            Self::ControllerRevoked(_) => MessageType::ControllerRevoked,
            Self::ControllerError(_) => MessageType::ControllerError,
            Self::SetControllerGrants(_) => MessageType::SetControllerGrants,
            Self::ControllerGrantsSet(_) => MessageType::ControllerGrantsSet,
            Self::RenameController(_) => MessageType::RenameController,
            Self::ControllerRenamed(_) => MessageType::ControllerRenamed,
            Self::ListLocalProjects(_) => MessageType::ListLocalProjects,
            Self::LocalProjectList(_) => MessageType::LocalProjectList,
            Self::AddProject(_) => MessageType::AddProject,
            Self::ProjectAdded(_) => MessageType::ProjectAdded,
            Self::RemoveProject(_) => MessageType::RemoveProject,
            Self::ProjectRemoved(_) => MessageType::ProjectRemoved,
            Self::ProjectError(_) => MessageType::ProjectError,
            Self::AdminShutdown(_) => MessageType::AdminShutdown,
            Self::ShutdownAccepted(_) => MessageType::ShutdownAccepted,
            Self::ReadLog(_) => MessageType::ReadLog,
            Self::LogRecords(_) => MessageType::LogRecords,
            Self::LogError(_) => MessageType::LogError,
        }
    }

    pub(crate) fn decode_payload(
        message_type: MessageType,
        reader: &mut PayloadReader,
    ) -> Result<Self, DecodeError> {
        match message_type {
            MessageType::GetStatus => Ok(Self::GetStatus(GetStatus::from_payload(reader)?)),
            MessageType::StatusReport => {
                Ok(Self::StatusReport(StatusReport::from_payload(reader)?))
            }
            MessageType::GetHubIdentity => {
                Ok(Self::GetHubIdentity(GetHubIdentity::from_payload(reader)?))
            }
            MessageType::HubIdentityReport => Ok(Self::HubIdentityReport(
                HubIdentityReport::from_payload(reader)?,
            )),
            MessageType::OpenPairing => Ok(Self::OpenPairing(OpenPairing::from_payload(reader)?)),
            MessageType::PairingOpened => {
                Ok(Self::PairingOpened(PairingOpened::from_payload(reader)?))
            }
            MessageType::PairingStatus => {
                Ok(Self::PairingStatus(PairingStatus::from_payload(reader)?))
            }
            MessageType::PairingStatusReport => Ok(Self::PairingStatusReport(
                PairingStatusReport::from_payload(reader)?,
            )),
            MessageType::PairingConfirm => {
                Ok(Self::PairingConfirm(PairingConfirm::from_payload(reader)?))
            }
            MessageType::PairingDecision => Ok(Self::PairingDecision(
                PairingDecision::from_payload(reader)?,
            )),
            MessageType::PairingError => {
                Ok(Self::PairingError(PairingError::from_payload(reader)?))
            }
            MessageType::CancelPairing => {
                Ok(Self::CancelPairing(CancelPairing::from_payload(reader)?))
            }
            MessageType::SetControllerGrants => Ok(Self::SetControllerGrants(
                SetControllerGrants::from_payload(reader)?,
            )),
            MessageType::ControllerGrantsSet => Ok(Self::ControllerGrantsSet(
                ControllerGrantsSet::from_payload(reader)?,
            )),
            MessageType::RenameController => Ok(Self::RenameController(
                RenameController::from_payload(reader)?,
            )),
            MessageType::ControllerRenamed => Ok(Self::ControllerRenamed(
                ControllerRenamed::from_payload(reader)?,
            )),
            MessageType::ListControllers => Ok(Self::ListControllers(
                ListControllers::from_payload(reader)?,
            )),
            MessageType::ControllerList => {
                Ok(Self::ControllerList(ControllerList::from_payload(reader)?))
            }
            MessageType::RevokeController => Ok(Self::RevokeController(
                RevokeController::from_payload(reader)?,
            )),
            MessageType::ControllerRevoked => Ok(Self::ControllerRevoked(
                ControllerRevoked::from_payload(reader)?,
            )),
            MessageType::ControllerError => Ok(Self::ControllerError(
                ControllerError::from_payload(reader)?,
            )),
            MessageType::ListLocalProjects => Ok(Self::ListLocalProjects(
                ListLocalProjects::from_payload(reader)?,
            )),
            MessageType::LocalProjectList => Ok(Self::LocalProjectList(
                LocalProjectList::from_payload(reader)?,
            )),
            MessageType::AddProject => Ok(Self::AddProject(AddProject::from_payload(reader)?)),
            MessageType::ProjectAdded => {
                Ok(Self::ProjectAdded(ProjectAdded::from_payload(reader)?))
            }
            MessageType::RemoveProject => {
                Ok(Self::RemoveProject(RemoveProject::from_payload(reader)?))
            }
            MessageType::ProjectRemoved => {
                Ok(Self::ProjectRemoved(ProjectRemoved::from_payload(reader)?))
            }
            MessageType::ProjectError => {
                Ok(Self::ProjectError(ProjectError::from_payload(reader)?))
            }
            MessageType::AdminShutdown => {
                Ok(Self::AdminShutdown(AdminShutdown::from_payload(reader)?))
            }
            MessageType::ShutdownAccepted => Ok(Self::ShutdownAccepted(
                ShutdownAccepted::from_payload(reader)?,
            )),
            MessageType::ReadLog => Ok(Self::ReadLog(ReadLog::from_payload(reader)?)),
            MessageType::LogRecords => Ok(Self::LogRecords(LogRecords::from_payload(reader)?)),
            MessageType::LogError => Ok(Self::LogError(LogError::from_payload(reader)?)),
            other => Err(DecodeError::UnknownMessageType {
                surface: ApiSurface::Admin,
                message_type: other.wire_name().to_string(),
            }),
        }
    }

    /// Applica le regole di contenuto del corpo.
    pub fn validate(&self) -> Result<(), ValidationError> {
        match self {
            Self::GetStatus(body) => body.validate(),
            Self::StatusReport(body) => body.validate(),
            Self::GetHubIdentity(body) => body.validate(),
            Self::HubIdentityReport(body) => body.validate(),
            Self::OpenPairing(body) => body.validate(),
            Self::PairingOpened(body) => body.validate(),
            Self::PairingStatus(body) => body.validate(),
            Self::PairingStatusReport(body) => body.validate(),
            Self::PairingConfirm(body) => body.validate(),
            Self::PairingDecision(body) => body.validate(),
            Self::PairingError(body) => body.validate(),
            Self::CancelPairing(body) => body.validate(),
            Self::SetControllerGrants(body) => body.validate(),
            Self::ControllerGrantsSet(body) => body.validate(),
            Self::RenameController(body) => body.validate(),
            Self::ControllerRenamed(body) => body.validate(),
            Self::ListControllers(body) => body.validate(),
            Self::ControllerList(body) => body.validate(),
            Self::RevokeController(body) => body.validate(),
            Self::ControllerRevoked(body) => body.validate(),
            Self::ControllerError(body) => body.validate(),
            Self::ListLocalProjects(body) => body.validate(),
            Self::LocalProjectList(body) => body.validate(),
            Self::AddProject(body) => body.validate(),
            Self::ProjectAdded(body) => body.validate(),
            Self::RemoveProject(body) => body.validate(),
            Self::ProjectRemoved(body) => body.validate(),
            Self::ProjectError(body) => body.validate(),
            Self::AdminShutdown(body) => body.validate(),
            Self::ShutdownAccepted(body) => body.validate(),
            Self::ReadLog(body) => body.validate(),
            Self::LogRecords(body) => body.validate(),
            Self::LogError(body) => body.validate(),
        }
    }

    fn payload_value(&self) -> Result<Value, EncodeError> {
        match self {
            Self::GetStatus(body) => to_value(body),
            Self::StatusReport(body) => to_value(body),
            Self::GetHubIdentity(body) => to_value(body),
            Self::HubIdentityReport(body) => to_value(body),
            Self::OpenPairing(body) => to_value(body),
            Self::PairingOpened(body) => to_value(body),
            Self::PairingStatus(body) => to_value(body),
            Self::PairingStatusReport(body) => to_value(body),
            Self::PairingConfirm(body) => to_value(body),
            Self::PairingDecision(body) => to_value(body),
            Self::PairingError(body) => to_value(body),
            Self::CancelPairing(body) => to_value(body),
            Self::SetControllerGrants(body) => to_value(body),
            Self::ControllerGrantsSet(body) => to_value(body),
            Self::RenameController(body) => to_value(body),
            Self::ControllerRenamed(body) => to_value(body),
            Self::ListControllers(body) => to_value(body),
            Self::ControllerList(body) => to_value(body),
            Self::RevokeController(body) => to_value(body),
            Self::ControllerRevoked(body) => to_value(body),
            Self::ControllerError(body) => to_value(body),
            Self::ListLocalProjects(body) => to_value(body),
            Self::LocalProjectList(body) => to_value(body),
            Self::AddProject(body) => to_value(body),
            Self::ProjectAdded(body) => to_value(body),
            Self::RemoveProject(body) => to_value(body),
            Self::ProjectRemoved(body) => to_value(body),
            Self::ProjectError(body) => to_value(body),
            Self::AdminShutdown(body) => to_value(body),
            Self::ShutdownAccepted(body) => to_value(body),
            Self::ReadLog(body) => to_value(body),
            Self::LogRecords(body) => to_value(body),
            Self::LogError(body) => to_value(body),
        }
    }
}

/// Corpo tipizzato di un messaggio della superficie C.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdapterMessage {
    AdapterHello(AdapterHello),
    HubHello(HubHello),
    Discover(Discover),
    DiscoveryResult(DiscoveryResult),
    Attach(Attach),
    Detach(Detach),
    SessionEvent(SessionEvent),
    RequestRaised(RequestRaised),
    RequestResolved(RequestResolved),
    DiscoveryHint(DiscoveryHint),
    Operation(Operation),
    OperationAccepted(OperationAccepted),
    OperationRejected(OperationRejected),
    OperationResult(OperationResult),
    /// Avvio di una nuova sessione, hub → adapter, e l'esito comunicato più
    /// tardi dall'adapter (N1, AD-059).
    SessionStart(SessionStart),
    SessionStartResult(SessionStartResult),
    Health(Health),
    Ping(Ping),
    Pong(Pong),
    Shutdown(Shutdown),
    Error(ErrorMessage),
}

impl AdapterMessage {
    /// Tipo di messaggio corrispondente al corpo.
    pub fn message_type(&self) -> MessageType {
        match self {
            Self::AdapterHello(_) => MessageType::AdapterHello,
            Self::HubHello(_) => MessageType::HubHello,
            Self::Discover(_) => MessageType::Discover,
            Self::DiscoveryResult(_) => MessageType::DiscoveryResult,
            Self::Attach(_) => MessageType::Attach,
            Self::Detach(_) => MessageType::Detach,
            Self::SessionEvent(_) => MessageType::SessionEvent,
            Self::RequestRaised(_) => MessageType::RequestRaised,
            Self::RequestResolved(_) => MessageType::RequestResolved,
            Self::DiscoveryHint(_) => MessageType::DiscoveryHint,
            Self::Operation(_) => MessageType::Operation,
            Self::OperationAccepted(_) => MessageType::OperationAccepted,
            Self::OperationRejected(_) => MessageType::OperationRejected,
            Self::OperationResult(_) => MessageType::OperationResult,
            Self::SessionStart(_) => MessageType::SessionStart,
            Self::SessionStartResult(_) => MessageType::SessionStartResult,
            Self::Health(_) => MessageType::Health,
            Self::Ping(_) => MessageType::Ping,
            Self::Pong(_) => MessageType::Pong,
            Self::Shutdown(_) => MessageType::Shutdown,
            Self::Error(_) => MessageType::Error,
        }
    }

    pub(crate) fn decode_payload(
        message_type: MessageType,
        reader: &mut PayloadReader,
    ) -> Result<Self, DecodeError> {
        match message_type {
            MessageType::AdapterHello => {
                Ok(Self::AdapterHello(AdapterHello::from_payload(reader)?))
            }
            MessageType::HubHello => Ok(Self::HubHello(HubHello::from_payload(reader)?)),
            MessageType::Discover => Ok(Self::Discover(Discover::from_payload(reader)?)),
            MessageType::DiscoveryResult => Ok(Self::DiscoveryResult(
                DiscoveryResult::from_payload(reader)?,
            )),
            MessageType::Attach => Ok(Self::Attach(Attach::from_payload(reader)?)),
            MessageType::Detach => Ok(Self::Detach(Detach::from_payload(reader)?)),
            MessageType::SessionEvent => {
                Ok(Self::SessionEvent(SessionEvent::from_payload(reader)?))
            }
            MessageType::RequestRaised => {
                Ok(Self::RequestRaised(RequestRaised::from_payload(reader)?))
            }
            MessageType::RequestResolved => Ok(Self::RequestResolved(
                RequestResolved::from_payload(reader)?,
            )),
            MessageType::DiscoveryHint => {
                Ok(Self::DiscoveryHint(DiscoveryHint::from_payload(reader)?))
            }
            MessageType::Operation => Ok(Self::Operation(Operation::from_payload(reader)?)),
            MessageType::OperationAccepted => Ok(Self::OperationAccepted(
                OperationAccepted::from_payload(reader)?,
            )),
            MessageType::OperationRejected => Ok(Self::OperationRejected(
                OperationRejected::from_payload(reader)?,
            )),
            MessageType::OperationResult => Ok(Self::OperationResult(
                OperationResult::from_payload(reader)?,
            )),
            MessageType::SessionStart => {
                Ok(Self::SessionStart(SessionStart::from_payload(reader)?))
            }
            MessageType::SessionStartResult => Ok(Self::SessionStartResult(
                SessionStartResult::from_payload(reader)?,
            )),
            MessageType::Health => Ok(Self::Health(Health::from_payload(reader)?)),
            MessageType::Ping => Ok(Self::Ping(Ping::from_payload(reader)?)),
            MessageType::Pong => Ok(Self::Pong(Pong::from_payload(reader)?)),
            MessageType::Shutdown => Ok(Self::Shutdown(Shutdown::from_payload(reader)?)),
            MessageType::Error => Ok(Self::Error(ErrorMessage::from_payload(reader)?)),
            other => Err(DecodeError::UnknownMessageType {
                surface: ApiSurface::Adapter,
                message_type: other.wire_name().to_string(),
            }),
        }
    }

    /// Applica le regole di contenuto del corpo.
    pub fn validate(&self) -> Result<(), ValidationError> {
        match self {
            Self::AdapterHello(body) => body.validate(),
            Self::HubHello(body) => body.validate(),
            Self::Discover(body) => body.validate(),
            Self::DiscoveryResult(body) => body.validate(),
            Self::Attach(body) => body.validate(),
            Self::Detach(body) => body.validate(),
            Self::SessionEvent(body) => body.validate(),
            Self::RequestRaised(body) => body.validate(),
            Self::RequestResolved(body) => body.validate(),
            Self::DiscoveryHint(body) => body.validate(),
            Self::Operation(body) => body.validate(),
            Self::OperationAccepted(body) => body.validate(),
            Self::OperationRejected(body) => body.validate(),
            Self::OperationResult(body) => body.validate(),
            Self::SessionStart(body) => body.validate(),
            Self::SessionStartResult(body) => body.validate(),
            Self::Health(body) => body.validate(),
            Self::Ping(body) => body.validate(),
            Self::Pong(body) => body.validate(),
            Self::Shutdown(body) => body.validate(),
            Self::Error(body) => body.validate(),
        }
    }

    fn payload_value(&self) -> Result<Value, EncodeError> {
        match self {
            Self::AdapterHello(body) => to_value(body),
            Self::HubHello(body) => to_value(body),
            Self::Discover(body) => to_value(body),
            Self::DiscoveryResult(body) => to_value(body),
            Self::Attach(body) => to_value(body),
            Self::Detach(body) => to_value(body),
            Self::SessionEvent(body) => to_value(body),
            Self::RequestRaised(body) => to_value(body),
            Self::RequestResolved(body) => to_value(body),
            Self::DiscoveryHint(body) => to_value(body),
            Self::Operation(body) => to_value(body),
            Self::OperationAccepted(body) => to_value(body),
            Self::OperationRejected(body) => to_value(body),
            Self::OperationResult(body) => to_value(body),
            Self::SessionStart(body) => to_value(body),
            Self::SessionStartResult(body) => to_value(body),
            Self::Health(body) => to_value(body),
            Self::Ping(body) => to_value(body),
            Self::Pong(body) => to_value(body),
            Self::Shutdown(body) => to_value(body),
            Self::Error(body) => to_value(body),
        }
    }
}

/// Corpo tipizzato di un messaggio della superficie B.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControllerMessage {
    SessionUpdate(SessionUpdate),
    RequestUpdate(RequestUpdate),
    CommandSubmit(CommandSubmit),
    CommandReceipt(CommandReceipt),
    CommandLookup(CommandLookup),
    CommandLookupResult(CommandLookupResult),
    StreamOpen(StreamOpen),
    StreamSnapshot(StreamSnapshot),
    StreamResumed(StreamResumed),
    ResyncRequired(ResyncRequired),
    StreamDelivery(StreamDelivery),
    Heartbeat(Heartbeat),
    /// Avvio di una nuova sessione e consultazione dell'elenco dei progetti
    /// (N1, AD-059).
    StartSession(StartSession),
    ListProjects(ListProjects),
    ProjectList(ProjectList),
}

impl ControllerMessage {
    /// Tipo di messaggio corrispondente al corpo.
    pub fn message_type(&self) -> MessageType {
        match self {
            Self::SessionUpdate(_) => MessageType::SessionUpdate,
            Self::RequestUpdate(_) => MessageType::RequestUpdate,
            Self::CommandSubmit(_) => MessageType::CommandSubmit,
            Self::CommandReceipt(_) => MessageType::CommandReceipt,
            Self::CommandLookup(_) => MessageType::CommandLookup,
            Self::CommandLookupResult(_) => MessageType::CommandLookupResult,
            Self::StreamOpen(_) => MessageType::StreamOpen,
            Self::StreamSnapshot(_) => MessageType::StreamSnapshot,
            Self::StreamResumed(_) => MessageType::StreamResumed,
            Self::ResyncRequired(_) => MessageType::ResyncRequired,
            Self::StreamDelivery(_) => MessageType::StreamDelivery,
            Self::Heartbeat(_) => MessageType::Heartbeat,
            Self::StartSession(_) => MessageType::StartSession,
            Self::ListProjects(_) => MessageType::ListProjects,
            Self::ProjectList(_) => MessageType::ProjectList,
        }
    }

    pub(crate) fn decode_payload(
        message_type: MessageType,
        reader: &mut PayloadReader,
    ) -> Result<Self, DecodeError> {
        match message_type {
            MessageType::SessionUpdate => {
                Ok(Self::SessionUpdate(SessionUpdate::from_payload(reader)?))
            }
            MessageType::RequestUpdate => {
                Ok(Self::RequestUpdate(RequestUpdate::from_payload(reader)?))
            }
            MessageType::CommandSubmit => {
                Ok(Self::CommandSubmit(CommandSubmit::from_payload(reader)?))
            }
            MessageType::CommandReceipt => {
                Ok(Self::CommandReceipt(CommandReceipt::from_payload(reader)?))
            }
            MessageType::CommandLookup => {
                Ok(Self::CommandLookup(CommandLookup::from_payload(reader)?))
            }
            MessageType::CommandLookupResult => Ok(Self::CommandLookupResult(
                CommandLookupResult::from_payload(reader)?,
            )),
            MessageType::StreamOpen => Ok(Self::StreamOpen(StreamOpen::from_payload(reader)?)),
            MessageType::StreamSnapshot => {
                Ok(Self::StreamSnapshot(StreamSnapshot::from_payload(reader)?))
            }
            MessageType::StreamResumed => {
                Ok(Self::StreamResumed(StreamResumed::from_payload(reader)?))
            }
            MessageType::ResyncRequired => {
                Ok(Self::ResyncRequired(ResyncRequired::from_payload(reader)?))
            }
            MessageType::StreamDelivery => {
                Ok(Self::StreamDelivery(StreamDelivery::from_payload(reader)?))
            }
            MessageType::Heartbeat => Ok(Self::Heartbeat(Heartbeat::from_payload(reader)?)),
            MessageType::StartSession => {
                Ok(Self::StartSession(StartSession::from_payload(reader)?))
            }
            MessageType::ListProjects => {
                Ok(Self::ListProjects(ListProjects::from_payload(reader)?))
            }
            MessageType::ProjectList => Ok(Self::ProjectList(ProjectList::from_payload(reader)?)),
            other => Err(DecodeError::UnknownMessageType {
                surface: ApiSurface::Controller,
                message_type: other.wire_name().to_string(),
            }),
        }
    }

    /// Applica le regole di contenuto del corpo.
    pub fn validate(&self) -> Result<(), ValidationError> {
        match self {
            Self::SessionUpdate(body) => body.validate(),
            Self::RequestUpdate(body) => body.validate(),
            Self::CommandSubmit(body) => body.validate(),
            Self::CommandReceipt(body) => body.validate(),
            Self::CommandLookup(body) => body.validate(),
            Self::CommandLookupResult(body) => body.validate(),
            Self::StreamOpen(body) => body.validate(),
            Self::StreamSnapshot(body) => body.validate(),
            Self::StreamResumed(body) => body.validate(),
            Self::ResyncRequired(body) => body.validate(),
            Self::StreamDelivery(body) => body.validate(),
            Self::Heartbeat(body) => body.validate(),
            Self::StartSession(body) => body.validate(),
            Self::ListProjects(body) => body.validate(),
            Self::ProjectList(body) => body.validate(),
        }
    }

    fn payload_value(&self) -> Result<Value, EncodeError> {
        match self {
            Self::SessionUpdate(body) => to_value(body),
            Self::RequestUpdate(body) => to_value(body),
            Self::CommandSubmit(body) => to_value(body),
            Self::CommandReceipt(body) => to_value(body),
            Self::CommandLookup(body) => to_value(body),
            Self::CommandLookupResult(body) => to_value(body),
            Self::StreamOpen(body) => to_value(body),
            Self::StreamSnapshot(body) => to_value(body),
            Self::StreamResumed(body) => to_value(body),
            Self::ResyncRequired(body) => to_value(body),
            Self::StreamDelivery(body) => to_value(body),
            Self::Heartbeat(body) => to_value(body),
            Self::StartSession(body) => to_value(body),
            Self::ListProjects(body) => to_value(body),
            Self::ProjectList(body) => to_value(body),
        }
    }
}

/// Corpo di un messaggio, sulla superficie che lo contiene.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    Admin(AdminMessage),
    Controller(ControllerMessage),
    Adapter(AdapterMessage),
}

impl Body {
    /// Superficie del corpo.
    pub fn surface(&self) -> ApiSurface {
        match self {
            Self::Admin(_) => ApiSurface::Admin,
            Self::Controller(_) => ApiSurface::Controller,
            Self::Adapter(_) => ApiSurface::Adapter,
        }
    }

    /// Tipo di messaggio del corpo.
    pub fn message_type(&self) -> MessageType {
        match self {
            Self::Admin(message) => message.message_type(),
            Self::Controller(message) => message.message_type(),
            Self::Adapter(message) => message.message_type(),
        }
    }

    /// Applica le regole di contenuto del corpo.
    pub fn validate(&self) -> Result<(), ValidationError> {
        match self {
            Self::Admin(message) => message.validate(),
            Self::Controller(message) => message.validate(),
            Self::Adapter(message) => message.validate(),
        }
    }

    pub(crate) fn payload_value(&self) -> Result<Value, EncodeError> {
        match self {
            Self::Admin(message) => message.payload_value(),
            Self::Controller(message) => message.payload_value(),
            Self::Adapter(message) => message.payload_value(),
        }
    }
}

/// Envelope e corpo di un messaggio decodificato o da codificare.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub envelope: Envelope,
    pub body: Body,
}

impl Message {
    /// Superficie del messaggio.
    pub fn surface(&self) -> ApiSurface {
        self.body.surface()
    }

    /// Tipo del messaggio.
    pub fn message_type(&self) -> MessageType {
        self.body.message_type()
    }

    /// Verifica gli invarianti del messaggio, non soltanto del corpo:
    /// l'envelope dichiara la superficie e il tipo del corpo, la versione è
    /// supportata dalla superficie, `correlationId` compare secondo la regola
    /// del tipo — obbligatorio nelle risposte, vietato altrove, facoltativo in
    /// `resyncRequired` — e il corpo rispetta limiti e riferimenti interni.
    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.envelope.surface != self.body.surface() {
            return Err(ValidationError::invalid(
                "surface",
                "does not match the message type",
            ));
        }
        if self.envelope.message_type != self.body.message_type() {
            return Err(ValidationError::invalid(
                "type",
                "does not match the message body",
            ));
        }
        if !self.envelope.is_supported() {
            return Err(ValidationError::invalid(
                "version",
                "is not supported by the surface",
            ));
        }
        match (
            self.envelope.message_type.correlation(),
            &self.envelope.correlation_id,
        ) {
            (Correlation::Required, None) => {
                return Err(ValidationError::invalid(
                    "correlationId",
                    "is required by a response",
                ));
            }
            (Correlation::Forbidden, Some(_)) => {
                return Err(ValidationError::invalid(
                    "correlationId",
                    "is only used by responses",
                ));
            }
            _ => {}
        }
        self.body.validate()
    }

    /// Il messaggio come oggetto JSON unico: i campi dell'envelope e quelli
    /// del payload allo stesso livello, come sulla rete. È la forma che
    /// [`encode`](crate::encode) scrive e quella che un messaggio di stream
    /// incorpora in `events` o in `message`.
    pub(crate) fn to_object(&self) -> Result<Value, EncodeError> {
        let Value::Object(mut fields) = self.body.payload_value()? else {
            return Err(EncodeError::Serialization {
                reason: "message payload must be a JSON object".to_string(),
            });
        };
        let envelope = &self.envelope;
        fields.insert(
            "surface".to_string(),
            Value::String(envelope.surface.wire_name().to_string()),
        );
        fields.insert(
            "version".to_string(),
            serde_json::to_value(envelope.version).map_err(serialization_error)?,
        );
        fields.insert(
            "id".to_string(),
            serde_json::to_value(&envelope.message_id).map_err(serialization_error)?,
        );
        fields.insert(
            "type".to_string(),
            Value::String(envelope.message_type.wire_name().to_string()),
        );
        if let Some(correlation_id) = &envelope.correlation_id {
            fields.insert(
                "correlationId".to_string(),
                serde_json::to_value(correlation_id).map_err(serialization_error)?,
            );
        }
        Ok(Value::Object(fields))
    }
}

/// Un messaggio si serializza come l'oggetto unico che [`encode`] scrive:
/// serve ai messaggi di stream che ne incorporano altri.
impl Serialize for Message {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.to_object()
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }
}

fn serialization_error(error: serde_json::Error) -> EncodeError {
    EncodeError::Serialization {
        reason: error.to_string(),
    }
}

fn to_value<T: Serialize>(body: &T) -> Result<Value, EncodeError> {
    serde_json::to_value(body).map_err(|error| EncodeError::Serialization {
        reason: error.to_string(),
    })
}
