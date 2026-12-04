//! Contratti wire di lavoro per le superfici A (amministrazione locale),
//! B (controllo operativo da controller associati) e C (adapter–hub) del
//! daemon Totum.
//!
//! Questo crate è deliberatamente minimo e non è un protocollo stabile:
//! contiene envelope, versioni e negoziazione, i messaggi delle superfici A,
//! B e C, gli errori strutturati, la codifica JSON e le regole di validazione.
//! Non contiene trasporti, socket, listener, hub, registry, journal,
//! autorizzazione operativa, pairing, crittografia o adapter. Il modulo
//! `frame` fornisce soltanto la cornice di lunghezza condivisa dai canali
//! locali, senza timeout, processi o scadenze proprie.
//!
//! I tipi della superficie B non sono un canale: in questa revisione sono
//! documenti di lavoro per i gestori del daemon e per il controller simulato
//! dei test. Dal M2.2 l'hub li pubblica come contenuto degli eventi del flusso
//! (`sessionUpdate` e `requestUpdate`); il trasporto arriva con M3. La classe
//! di rischio effettiva delle richieste è decisa dall'hub secondo AD-019 e
//! viaggia con la richiesta insieme alla sua base.
//!
//! Dal M2.3 (AD-030) lo `statusReport` della superficie A porta il riepilogo
//! facoltativo dell'hub residente (`HubSummary`): stato, adapter supervisionati
//! e conteggio delle sessioni, senza contenuto di dominio.
//!
//! La codifica scelta per i contratti di lavoro A/B/C è JSON UTF-8, un
//! documento per messaggio. La scelta non fissa la codifica del futuro
//! protocollo mobile né quella del relay.

#![forbid(unsafe_code)]

pub mod envelope;
pub mod error;
pub mod frame;
pub mod ids;
pub mod limits;
pub mod message;
pub mod surface_a;
pub mod surface_b;
pub mod surface_c;
pub mod version;
pub mod wire;

pub use envelope::{ApiSurface, Envelope, MessageType};
pub use error::{DecodeError, EncodeError, ErrorCode, ProtocolError, ValidationError};
pub use ids::{
    AdapterInstanceId, CapabilityId, CommandId, ConversationId, CorrelationId, DiscoveryId,
    ExecutionId, InvalidValue, MessageId, OperationId, ProductId, ProjectId, RequestId,
    RuntimeInstanceId, SessionId, TechnicalSurfaceId,
};
pub use limits::MAX_MESSAGE_BYTES;
pub use message::{AdapterMessage, AdminMessage, Body, ControllerMessage, Message};
pub use surface_a::{
    AdapterSummary, AdapterSummaryState, Fingerprint, GetHubIdentity, GetStatus, HubIdentityReport,
    HubSummary, HubSummaryState, IdentityState, SessionCounts, SessionStateCount, StatusReport,
};
pub use surface_b::{
    ActionDigest, CommandBody, CommandLookup, CommandLookupOutcome, CommandLookupResult,
    CommandReceipt, CommandState, CommandSubmit, RequestDescriptor, RequestKind, RequestState,
    RequestUpdate, RiskBasis, RiskClass, SessionUpdate, SessionView, StructuredAction,
};
pub use surface_c::{
    AdapterHello, Attach, CompletionReason, ConversationRef, Detach, Discover, DiscoveryResult,
    ErrorMessage, ExecutionRef, Health, HealthState, HubHello, KNOWN_CAPABILITIES, Operation,
    OperationAccepted, OperationBody, OperationOutcome, OperationRejected, OperationResult, Ping,
    Pong, ProjectDescriptor, RequestRaised, RequestResolution, RequestResolved, RuntimeInstance,
    RuntimeState, SessionDescriptor, SessionEvent, SessionEventKind, SessionMode, SessionState,
    Shutdown, ShutdownReason, UnavailableCapability, UnavailableCapabilityReason,
    UnknownOutcomeReason, negotiate_adapter_handshake,
};
pub use version::{
    ADAPTER_SUPPORTED_RANGE, ADAPTER_SURFACE_VERSION, ADMIN_SUPPORTED_RANGE, ADMIN_SURFACE_VERSION,
    NegotiationError, ProtocolRange, Version, negotiate,
};
pub use wire::{decode, encode};
