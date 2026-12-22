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
//! Dal M3.1 (AD-031) la superficie B ha sei messaggi che controllano lo
//! stream di un controller — apertura, snapshot a parti, ripresa, richiesta di
//! risincronizzazione, consegna e battito — con il cursore opaco
//! (`StreamCursor`). Il contratto ne fissa soltanto il formato: li produce
//! l'hub dall'endpoint di M3.2.
//!
//! Dal M5.1 (AD-034) la superficie C ha l'avviso di discovery
//! (`DiscoveryHint`), con cui l'adapter chiede all'hub di rifarne presto la
//! discovery. Il contratto ne fissa il formato; l'effetto — rifare la
//! discovery dell'adapter, al più una volta al secondo — appartiene all'hub,
//! e la verifica di provenienza delle richieste non cambia.
//!
//! Dal D16 (AD-058) la superficie A legge il log del daemon residente con
//! `readLog`/`logRecords` — tempo, livello, codice stabile e identificativi
//! opachi, mai testo libero — rifiuta con `logError` quando il log non è
//! disponibile, e lo `statusReport` porta lo stato del log.
//!
//! Dal N1 (AD-059) un controller può chiedere di avviare una sessione: sulla
//! superficie B `startSession` è un comando senza sessione — agente, progetto
//! dell'elenco locale e primo prompt — con le ricevute dei comandi, che ora
//! portano l'identificatore della sessione nata (`sessionId`), e
//! `listProjects`/`projectList` chiedono e ricevono dove si può avviare. Sulla
//! superficie C `sessionStart` porta all'adapter il solo percorso del
//! contratto, `cwd`, e `sessionStartResult` ne riporta l'esito con il
//! descrittore della sessione. `ControllerAction` nomina l'azione concessa che
//! l'autorizzazione richiede. Il contratto fissa il formato; concedere
//! l'azione, risolvere il progetto in un percorso e applicare l'esito al
//! catalogo appartiene all'hub. Le versioni restano `1.0` sulle tre superfici.
//!
//! Dal N7 (AD-059) la superficie A governa l'elenco locale dei progetti
//! consentiti con il daemon acceso: `listLocalProjects`/`localProjectList` —
//! con i percorsi, perché viaggia soltanto verso l'amministrazione locale,
//! dove il `listProjects` del controller non esiste —, `addProject`/
//! `projectAdded`, `removeProject`/`projectRemoved` e il rifiuto
//! `projectError`. Il contratto fissa il formato; scrivere l'elenco dal thread
//! dell'hub e consegnarglielo appartiene al daemon.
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

pub use envelope::{ApiSurface, Correlation, Envelope, MessageType};
pub use error::{DecodeError, EncodeError, ErrorCode, ProtocolError, ValidationError};
pub use ids::{
    AdapterInstanceId, CapabilityId, CommandId, ConversationId, CorrelationId, DiscoveryId,
    ExecutionId, InvalidValue, MessageId, OperationId, ProductId, ProjectId, RequestId,
    RuntimeInstanceId, SessionId, TechnicalSurfaceId,
};
pub use limits::MAX_MESSAGE_BYTES;
pub use message::{AdapterMessage, AdminMessage, Body, ControllerMessage, Message};
pub use surface_a::{
    AdapterSummary, AdapterSummaryState, AddProject, AdminShutdown, CancelPairing, ChannelSummary,
    ControllerError, ControllerErrorCode, ControllerGrantsSet, ControllerList, ControllerRenamed,
    ControllerRevoked, ControllerView, ControllerViewState, Fingerprint, GetHubIdentity, GetStatus,
    GrantSet, HubIdentityReport, HubSummary, HubSummaryState, IdentityState, ListControllers,
    ListLocalProjects, LocalProject, LocalProjectList, LogError, LogErrorCode, LogLevel,
    LogMinLevel, LogRecord, LogRecords, LogSummary, OpenPairing, PairingConfirm, PairingConflict,
    PairingDecision, PairingError, PairingOpened, PairingPending, PairingPhase, PairingReason,
    PairingStatus, PairingStatusReport, ProjectAdded, ProjectError, ProjectErrorCode,
    ProjectRemoved, ReadLog, RemoveProject, RenameController, RevokeController, SessionCounts,
    SessionStateCount, SetControllerGrants, ShutdownAccepted, StatusReport,
};
pub use surface_b::{
    ActionDigest, CommandBody, CommandLookup, CommandLookupOutcome, CommandLookupResult,
    CommandReceipt, CommandState, CommandSubmit, ControllerAction, Heartbeat, ListProjects,
    ProjectList, ProjectView, RequestDescriptor, RequestKind, RequestState, RequestUpdate,
    ResyncReason, ResyncRequired, RiskBasis, RiskClass, SessionUpdate, SessionView, StartSession,
    StreamCursor, StreamDelivery, StreamOpen, StreamResumed, StreamSnapshot, StructuredAction,
};
pub use surface_c::{
    AdapterHello, Attach, CompletionReason, ConversationRef, Detach, Discover, DiscoveryHint,
    DiscoveryResult, ErrorMessage, ExecutionRef, Health, HealthState, HubHello, KNOWN_CAPABILITIES,
    Operation, OperationAccepted, OperationBody, OperationOutcome, OperationRejected,
    OperationResult, Ping, Pong, ProjectDescriptor, RequestRaised, RequestResolution,
    RequestResolved, RuntimeInstance, RuntimeState, SessionDescriptor, SessionEvent,
    SessionEventKind, SessionMode, SessionStart, SessionStartOutcome, SessionStartResult,
    SessionState, Shutdown, ShutdownReason, UnavailableCapability, UnavailableCapabilityReason,
    UnknownOutcomeReason, negotiate_adapter_handshake,
};
pub use version::{
    ADAPTER_SUPPORTED_RANGE, ADAPTER_SURFACE_VERSION, ADMIN_SUPPORTED_RANGE, ADMIN_SURFACE_VERSION,
    NegotiationError, ProtocolRange, Version, negotiate,
};
pub use wire::{decode, encode};
