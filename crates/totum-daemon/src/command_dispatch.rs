//! Dispatch dei comandi del controller verso l'host dell'adapter (D8-P4).
//!
//! Il modulo collega la superficie B all'host D6: un [`CommandSubmit`] ammesso
//! da `authz` viene registrato, consegnato come operazione della superficie C e
//! seguito fino alla ricevuta. Nessun comando raggiunge l'adapter senza un
//! [`Authorization`] che corrisponda a sessione, richiesta e impronta.
//!
//! Regole dell'incremento:
//!
//! - ogni comando è deduplicato per identificativo e appartiene al controller
//!   che l'ha registrato: lo stesso comando ripresentato dallo stesso
//!   controller dopo una riconnessione produce la ricevuta corrente senza una
//!   seconda dispatch, mentre un identificativo già noto con un payload diverso
//!   o presentato da un altro controller è un
//!   [`DispatchError::IdempotencyConflict`], mai la ricevuta altrui;
//! - `accepted` dice che l'hub ha autorizzato e registrato il comando, non che
//!   l'adapter l'abbia eseguito; `dispatched` segue l'accettazione
//!   dell'operazione; `succeeded`, `failed` e `outcomeUnknown` portano l'esito
//!   del runtime, e un esito incerto resta distinto da un errore certo;
//! - un comando che arriva dopo la scadenza riceve la ricevuta `expired` con
//!   `requestExpired` e nessuna operazione raggiunge l'adapter;
//! - la riconciliazione all'avvio, [`Commands::reconcile`], porta `accepted` a
//!   `cancelled` e `dispatched` senza esito a `outcomeUnknown`: nessun esito
//!   viene inventato;
//! - ogni transizione è un evento versionato persistito nel journal condiviso
//!   con il dominio `commands`, e [`replay`] ricostruisce lo stesso stato;
//! - [`dispatch_to`] è la variante che consegna l'operazione a una sessione
//!   scelta dal chiamante: l'hub di M2.2 la usa per raggiungere, con
//!   l'identificativo del runtime, la sessione che il comando indica con
//!   l'identificativo Totum.
//!
//! L'avvio di una sessione (N3, AD-059) riusa tutto questo — identificativi,
//! ricevute, consultazione, idempotenza, riconciliazione e dominio del
//! journal — senza nominare una sessione, che all'avvio non esiste ancora:
//!
//! - la parte deduplicabile di un avvio è [`StartSubmission`]: agente,
//!   progetto dell'elenco, scadenza e **digest SHA-256** del primo prompt, mai
//!   il testo; [`Submission`] la affianca alla sottomissione di una decisione
//!   nello stesso documento, con lo stesso schema, perché un journal scritto
//!   prima si rilegge senza migrazione;
//! - [`start`] registra il comando `accepted`, poi invia il `sessionStart`
//!   all'adapter con il `cwd` scelto dall'hub e attende al più i due secondi
//!   di sempre `operationAccepted` oppure `operationRejected` — `dispatched`
//!   oppure `rejected`, journalati — e **non attende l'esito**, che arriva
//!   più tardi e chiude il comando con [`CommandEvent::StartResolved`];
//! - un avvio in corso alla perdita dell'adapter, o consegnato e non concluso
//!   al riavvio, è `outcomeUnknown`, senza inventare esiti: valgono le regole
//!   di riconciliazione di sempre.
//!
//! Il comando `stop` non ha un percorso di autorizzazione in questo
//! incremento: non esiste una richiesta su cui `authz` produca un token, e il
//! dispatcher lo rifiuta. Il modulo non apre canali, non conosce controller e
//! non è collegato al binario residente.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use totum_contract::error::{ErrorCode, ProtocolError};
use totum_contract::ids::{CommandId, OperationId, ProductId, ProjectId, SessionId};
use totum_contract::surface_b::{
    ActionDigest, CommandBody, CommandLookupOutcome, CommandLookupResult, CommandReceipt,
    CommandState, CommandSubmit, StartSession,
};
use totum_contract::surface_c::{
    OperationBody, OperationOutcome, SessionStart, SessionStartOutcome, UnknownOutcomeReason,
};

use crate::adapter_host::{AdapterHost, HostError, OperationResolution};
use crate::authz::{Authorization, StartAuthorization};
use crate::controller_registry::hex_lower;
use crate::journal::{Journal, JournalError, Position};

/// Dominio del documento nel journal condiviso.
pub const DOMAIN: &str = "commands";

/// Stesso limite dei record del journal.
pub const MAX_EVENT_BYTES: usize = 64 * 1024;

const SCHEMA_VERSION: u32 = 1;
const REPLAY_PAGE: usize = 16;

/// Digest SHA-256 del prompt di un avvio, in esadecimali minuscolo: è la
/// sola parte del prompt che si journala (N3, AD-059). Il testo va
/// all'adapter e non ha altro posto dove essere conservato.
pub fn prompt_digest(prompt: &str) -> ActionDigest {
    let digest = Sha256::digest(prompt.as_bytes());
    ActionDigest::new(hex_lower(&digest[..])).expect("il digest SHA-256 è un'impronta valida")
}

/// Parte deduplicabile di una decisione: ciò che l'hub ha registrato e
/// confronta quando lo stesso identificativo viene ripresentato.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionSubmission {
    pub session_id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_unix_ms: Option<u64>,
    pub command: CommandBody,
    /// Controller che ha registrato il comando: alla ripresentazione dello
    /// stesso identificativo restituisce la ricevuta soltanto a lui, a ogni
    /// altro controller un conflitto di idempotenza. Il campo manca nei
    /// documenti scritti prima che esistesse: si rileggono, ma un comando
    /// riletto senza proprietario non appartiene a nessuno e non restituisce
    /// la ricevuta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller_id: Option<String>,
}

impl DecisionSubmission {
    fn from_submit(submit: CommandSubmit) -> Self {
        Self {
            session_id: submit.session_id,
            expires_at_unix_ms: submit.expires_at_unix_ms,
            command: submit.command,
            controller_id: None,
        }
    }

    /// La stessa sottomissione a nome del controller indicato.
    fn of(mut self, controller_id: &str) -> Self {
        self.controller_id = Some(controller_id.to_owned());
        self
    }

    /// Vero se il token dell'authorizer corrisponde al comando: la decisione
    /// approvata è la stessa che il controller sta consegnando.
    fn matches(&self, authorization: &Authorization) -> bool {
        let (request_id, digest) = match &self.command {
            CommandBody::Approve {
                request_id,
                action_digest,
                ..
            }
            | CommandBody::Reject {
                request_id,
                action_digest,
                ..
            }
            | CommandBody::Reply {
                request_id,
                action_digest,
                ..
            } => (request_id, action_digest),
            CommandBody::Stop => return false,
        };
        self.session_id == *authorization.session_id()
            && *request_id == *authorization.request_id()
            && digest == authorization.action_digest()
    }
}

/// Parte deduplicabile di un avvio di sessione (N3, AD-059): l'agente, il
/// progetto dell'elenco, la scadenza e il **digest** del primo prompt — mai il
/// testo. Il payload confrontato è esattamente questo: lo stesso `commandId`
/// con lo stesso digest, lo stesso agente e lo stesso progetto è lo stesso
/// avvio. `controller_id` segue la regola della decisione.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartSubmission {
    pub product_id: ProductId,
    pub project_id: ProjectId,
    pub prompt_digest: ActionDigest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_unix_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller_id: Option<String>,
}

impl StartSubmission {
    fn from_start(start: &StartSession) -> Self {
        Self {
            product_id: start.product_id.clone(),
            project_id: start.project_id.clone(),
            prompt_digest: prompt_digest(&start.prompt),
            expires_at_unix_ms: start.expires_at_unix_ms,
            controller_id: None,
        }
    }

    /// La stessa sottomissione a nome del controller indicato.
    fn of(mut self, controller_id: &str) -> Self {
        self.controller_id = Some(controller_id.to_owned());
        self
    }
}

/// Parte deduplicabile di un comando: una decisione su una richiesta oppure
/// l'avvio di una sessione (N3, AD-059). Gli avvii condividono con i comandi
/// lo spazio degli identificatori, quindi un identificativo già noto
/// appartiene a uno dei due e l'altro è un conflitto.
///
/// Sul filo del journal le due forme si distinguono dai campi obbligati —
/// una decisione porta `sessionId` e `command`, un avvio `productId`,
/// `projectId` e `promptDigest` — e il documento di una decisione resta byte
/// per byte quello di prima: `SCHEMA_VERSION` non cambia e un journal scritto
/// prima si rilegge senza migrazione. Un journal con un avvio non si rilegge
/// con un daemon precedente, e non esiste downgrade.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Submission {
    Decision(DecisionSubmission),
    Start(StartSubmission),
}

impl Submission {
    fn from_submit(submit: CommandSubmit) -> Self {
        Self::Decision(DecisionSubmission::from_submit(submit))
    }

    fn from_start(start: &StartSession) -> Self {
        Self::Start(StartSubmission::from_start(start))
    }

    /// La stessa sottomissione a nome del controller indicato: è quella che il
    /// dispatcher journala e che confronta alla ripresentazione.
    fn of(self, controller_id: &str) -> Self {
        match self {
            Self::Decision(submission) => Self::Decision(submission.of(controller_id)),
            Self::Start(submission) => Self::Start(submission.of(controller_id)),
        }
    }

    /// Controller che ha registrato il comando, se il documento lo porta.
    pub fn controller_id(&self) -> Option<&str> {
        match self {
            Self::Decision(submission) => submission.controller_id.as_deref(),
            Self::Start(submission) => submission.controller_id.as_deref(),
        }
    }

    /// Vero per l'avvio di una sessione (N3, AD-059), falso per una decisione.
    pub fn is_start(&self) -> bool {
        matches!(self, Self::Start(_))
    }

    fn expires_at_unix_ms(&self) -> Option<u64> {
        match self {
            Self::Decision(submission) => submission.expires_at_unix_ms,
            Self::Start(submission) => submission.expires_at_unix_ms,
        }
    }

    /// Vero se il token dell'authorizer corrisponde al comando consegnato.
    fn matches(&self, authorization: &Authorization) -> bool {
        match self {
            Self::Decision(submission) => submission.matches(authorization),
            Self::Start(_) => false,
        }
    }

    /// Vero se il token dell'autorizzazione di avvio corrisponde all'avvio
    /// consegnato (N3, AD-059).
    fn matches_start(&self, authorization: &StartAuthorization) -> bool {
        let Self::Start(submission) = self else {
            return false;
        };
        submission.controller_id.as_deref() == Some(authorization.controller_id())
            && submission.product_id == *authorization.product_id()
            && submission.project_id == *authorization.project_id()
            && submission.prompt_digest == *authorization.prompt_digest()
    }
}

/// Evento persistito nel journal. Ogni transizione ha il proprio evento e il
/// replay applica gli eventi nell'ordine di sequenza.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CommandEvent {
    Accepted {
        command_id: CommandId,
        submission: Submission,
    },
    Rejected {
        command_id: CommandId,
        error: ProtocolError,
    },
    Dispatched {
        command_id: CommandId,
        operation_id: OperationId,
    },
    Succeeded {
        command_id: CommandId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
    Failed {
        command_id: CommandId,
        error: ProtocolError,
    },
    OutcomeUnknown {
        command_id: CommandId,
        reason: UnknownOutcomeReason,
    },
    Cancelled {
        command_id: CommandId,
    },
    Expired {
        command_id: CommandId,
        submission: Submission,
    },
    /// L'esito di un avvio di sessione, comunicato più tardi dall'adapter
    /// (N3, AD-059), chiude il comando e conserva l'identificatore Totum della
    /// sessione nata quando l'adapter l'ha dichiarata.
    StartResolved {
        command_id: CommandId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
        outcome: SessionStartOutcome,
    },
}

impl CommandEvent {
    pub fn command_id(&self) -> &CommandId {
        match self {
            Self::Accepted { command_id, .. }
            | Self::Rejected { command_id, .. }
            | Self::Dispatched { command_id, .. }
            | Self::Succeeded { command_id, .. }
            | Self::Failed { command_id, .. }
            | Self::OutcomeUnknown { command_id, .. }
            | Self::Cancelled { command_id }
            | Self::Expired { command_id, .. }
            | Self::StartResolved { command_id, .. } => command_id,
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Self::Accepted { .. } => "accepted",
            Self::Rejected { .. } => "rejected",
            Self::Dispatched { .. } => "dispatched",
            Self::Succeeded { .. } => "succeeded",
            Self::Failed { .. } => "failed",
            Self::OutcomeUnknown { .. } => "outcomeUnknown",
            Self::Cancelled { .. } => "cancelled",
            Self::Expired { .. } => "expired",
            Self::StartResolved { .. } => "startResolved",
        }
    }
}

/// Esito della registrazione di un comando: la ricevuta da mostrare, gli
/// eventi da journalare e se la registrazione era una ripetizione.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceiveOutcome {
    pub receipt: CommandReceipt,
    pub events: Vec<CommandEvent>,
    pub idempotent: bool,
}

/// Rifiuto del dispatch. Non è un errore applicativo del protocollo.
#[derive(Debug)]
pub enum DispatchError {
    /// Il comando non è noto.
    UnknownCommand,
    /// Il comando è già registrato in modo incoerente nel journal.
    DuplicateCommand,
    /// Lo stesso identificativo è già noto con un payload diverso, oppure è
    /// stato registrato da un altro controller.
    IdempotencyConflict,
    /// Il comando `stop` non ha un percorso di autorizzazione in questo
    /// incremento.
    UnsupportedStop,
    /// Il token dell'authorizer non corrisponde al comando consegnato.
    AuthorizationMismatch,
    /// L'identificativo dell'operazione derivato dal comando non è valido.
    InvalidOperationId {
        command_id: CommandId,
    },
    /// Transizione non ammessa dallo stato corrente.
    InvalidTransition {
        state: CommandState,
        event: &'static str,
    },
    Encode(String),
    Decode(String),
    TooLarge {
        found: usize,
        limit: usize,
    },
    UnsupportedSchema {
        found: u32,
    },
    Journal(JournalError),
    Host(HostError),
}

impl std::fmt::Display for DispatchError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownCommand => formatter.write_str("comando sconosciuto"),
            Self::DuplicateCommand => formatter.write_str("comando già registrato"),
            Self::IdempotencyConflict => formatter
                .write_str("lo stesso identificativo ha un payload o un controller diversi"),
            Self::UnsupportedStop => {
                formatter.write_str("il comando `stop` non è autorizzabile in questo incremento")
            }
            Self::AuthorizationMismatch => {
                formatter.write_str("il token di autorizzazione non corrisponde al comando")
            }
            Self::InvalidOperationId { command_id } => {
                write!(
                    formatter,
                    "l'identificativo di operazione per `{command_id}` non è valido"
                )
            }
            Self::InvalidTransition { state, event } => {
                write!(formatter, "transizione `{event}` non ammessa da {state:?}")
            }
            Self::Encode(reason) => write!(formatter, "codifica non riuscita: {reason}"),
            Self::Decode(reason) => write!(formatter, "evento non decodificabile: {reason}"),
            Self::TooLarge { found, limit } => {
                write!(
                    formatter,
                    "evento di {found} byte oltre il limite di {limit}"
                )
            }
            Self::UnsupportedSchema { found } => {
                write!(formatter, "schema dell'evento `{found}` non riconosciuto")
            }
            Self::Journal(error) => write!(formatter, "journal: {error}"),
            Self::Host(error) => write!(formatter, "host: {error}"),
        }
    }
}

impl std::error::Error for DispatchError {}

impl From<JournalError> for DispatchError {
    fn from(error: JournalError) -> Self {
        Self::Journal(error)
    }
}

impl From<HostError> for DispatchError {
    fn from(error: HostError) -> Self {
        Self::Host(error)
    }
}

/// Esito della decodifica di un record: un evento del dominio `commands`
/// oppure un documento di un altro dominio, da ignorare.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decoded {
    Event(CommandEvent),
    Foreign,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Document {
    domain: String,
    schema_version: u32,
    event: CommandEvent,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HeaderProbe {
    #[serde(default = "default_domain")]
    domain: String,
    #[serde(default = "default_schema_version")]
    schema_version: u32,
}

fn default_domain() -> String {
    crate::event_normalizer::DOMAIN.to_owned()
}

fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandRecord {
    submission: Submission,
    state: CommandState,
    operation_id: Option<OperationId>,
    outcome: Option<OperationOutcome>,
    error: Option<ProtocolError>,
    /// Identificatore Totum della sessione nata da un avvio (N3, AD-059):
    /// compare soltanto negli stati finali `succeeded`, `failed` e
    /// `outcomeUnknown`, quando l'adapter l'ha dichiarata.
    session_id: Option<SessionId>,
}

impl CommandRecord {
    /// Stato corrente del comando.
    pub fn state(&self) -> CommandState {
        self.state
    }

    /// Parte deduplicabile registrata.
    pub fn submission(&self) -> &Submission {
        &self.submission
    }

    /// Identificativo dell'operazione con cui il comando è stato consegnato
    /// all'adapter, dallo stato `dispatched` in poi.
    pub fn operation_id(&self) -> Option<&OperationId> {
        self.operation_id.as_ref()
    }

    fn receipt(&self, command_id: &CommandId) -> CommandReceipt {
        let resolved = matches!(
            self.state,
            CommandState::Succeeded | CommandState::Failed | CommandState::OutcomeUnknown
        );
        CommandReceipt {
            command_id: command_id.clone(),
            state: self.state,
            outcome: self.outcome.clone(),
            error: self.error.clone(),
            // La sessione nata da un avvio (N3) si nomina soltanto in uno
            // stato finale: in ogni altro stato è un errore sul campo.
            session_id: self.session_id.clone().filter(|_| resolved),
        }
    }
}

/// Comandi noti all'hub, per identificativo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Commands {
    records: BTreeMap<CommandId, CommandRecord>,
}

impl Commands {
    pub fn new() -> Self {
        Self::default()
    }

    /// Comando per identificativo, se noto.
    pub fn get(&self, command_id: &CommandId) -> Option<&CommandRecord> {
        self.records.get(command_id)
    }

    /// Tutti i comandi noti, in ordine di identificativo.
    pub fn iter(&self) -> impl Iterator<Item = (&CommandId, &CommandRecord)> {
        self.records.iter()
    }

    /// Numero di comandi noti, chiusi compresi.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Vero se non c'è alcun comando.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Stato corrente di un comando: è la consultazione dopo una
    /// riconnessione avvenuta fra invio e ack.
    pub fn lookup(&self, command_id: &CommandId) -> CommandLookupResult {
        let result = match self.records.get(command_id) {
            Some(record) => CommandLookupOutcome::Found {
                receipt: record.receipt(command_id),
            },
            None => CommandLookupOutcome::NotFound,
        };
        CommandLookupResult {
            command_id: command_id.clone(),
            result,
        }
    }

    /// Come [`Self::lookup`], ristretta al controller che ha registrato il
    /// comando (M3.2): la ricevuta di un comando appartiene a chi lo ha
    /// inviato, e per ogni altro controller — o per un comando letto da un
    /// documento scritto prima che il proprietario fosse registrato — l'esito
    /// è `NotFound`, lo stesso di un comando mai esistito.
    pub fn lookup_for(&self, controller: &str, command_id: &CommandId) -> CommandLookupResult {
        let owned = self
            .records
            .get(command_id)
            .filter(|record| record.submission.controller_id() == Some(controller));
        let result = match owned {
            Some(record) => CommandLookupOutcome::Found {
                receipt: record.receipt(command_id),
            },
            None => CommandLookupOutcome::NotFound,
        };
        CommandLookupResult {
            command_id: command_id.clone(),
            result,
        }
    }

    /// Cerca un comando già registrato con lo stesso identificativo, dallo
    /// stesso controller e con lo stesso payload, senza autorizzare nulla: ne
    /// restituisce la ricevuta, perché una ripetizione non produce una seconda
    /// dispatch. Lo stesso identificativo con un payload diverso, oppure
    /// presentato da un altro controller, è un conflitto di idempotenza: la
    /// ricevuta di un comando non si mostra mai a chi non l'ha registrato.
    /// `None` se l'identificativo non è noto.
    pub fn registered(
        &self,
        submit: &CommandSubmit,
        controller: &str,
    ) -> Result<Option<CommandReceipt>, DispatchError> {
        match self.records.get(&submit.command_id) {
            None => Ok(None),
            Some(record)
                if record.submission == Submission::from_submit(submit.clone()).of(controller) =>
            {
                Ok(Some(record.receipt(&submit.command_id)))
            }
            Some(_) => Err(DispatchError::IdempotencyConflict),
        }
    }

    /// Come [`Self::registered`] per l'avvio di una sessione (N3, AD-059): lo
    /// stesso `commandId` con lo stesso payload — agente, progetto, scadenza e
    /// digest del prompt — dallo stesso controller restituisce la ricevuta
    /// corrente; un payload diverso, oppure lo stesso identificativo già
    /// usato da una decisione o da un altro controller, è un conflitto.
    pub fn registered_start(
        &self,
        start: &StartSession,
        controller: &str,
    ) -> Result<Option<CommandReceipt>, DispatchError> {
        match self.records.get(&start.command_id) {
            None => Ok(None),
            Some(record) if record.submission == Submission::from_start(start).of(controller) => {
                Ok(Some(record.receipt(&start.command_id)))
            }
            Some(_) => Err(DispatchError::IdempotencyConflict),
        }
    }

    /// Registra un comando autorizzato. Lo stesso comando ripresentato con lo
    /// stesso payload dallo stesso controller restituisce la ricevuta corrente
    /// senza una transizione; un payload diverso o un altro controller è un
    /// conflitto. Un comando scaduto all'arrivo chiude subito con `expired` e
    /// `requestExpired`.
    pub fn receive(
        &mut self,
        authorization: &Authorization,
        submit: CommandSubmit,
        now_unix_ms: u64,
    ) -> Result<ReceiveOutcome, DispatchError> {
        let command_id = submit.command_id.clone();
        let submission = Submission::from_submit(submit).of(authorization.controller_id());
        self.register(
            command_id,
            submission,
            |submission| submission.matches(authorization),
            now_unix_ms,
        )
    }

    /// Come [`Self::receive`] per l'avvio di una sessione autorizzata (N3,
    /// AD-059): lo stesso avvio ripresentato dallo stesso controller
    /// restituisce la ricevuta corrente senza una transizione; un payload
    /// diverso è un conflitto. Un avvio scaduto all'arrivo chiude subito con
    /// `expired` e `requestExpired`, senza operazione.
    pub fn receive_start(
        &mut self,
        authorization: &StartAuthorization,
        start: StartSession,
        now_unix_ms: u64,
    ) -> Result<ReceiveOutcome, DispatchError> {
        if authorization.command_id() != &start.command_id {
            return Err(DispatchError::AuthorizationMismatch);
        }
        let command_id = start.command_id.clone();
        let submission = Submission::from_start(&start).of(authorization.controller_id());
        self.register(
            command_id,
            submission,
            |submission| submission.matches_start(authorization),
            now_unix_ms,
        )
    }

    /// Punto unico di registrazione: deduplicazione, verifica del token,
    /// `stop` senza autorizzazione e scadenza all'arrivo.
    fn register(
        &mut self,
        command_id: CommandId,
        submission: Submission,
        matches: impl Fn(&Submission) -> bool,
        now_unix_ms: u64,
    ) -> Result<ReceiveOutcome, DispatchError> {
        if let Some(record) = self.records.get(&command_id) {
            if record.submission != submission {
                return Err(DispatchError::IdempotencyConflict);
            }
            if !matches(&submission) {
                return Err(DispatchError::AuthorizationMismatch);
            }
            return Ok(ReceiveOutcome {
                receipt: record.receipt(&command_id),
                events: Vec::new(),
                idempotent: true,
            });
        }

        if matches!(
            submission,
            Submission::Decision(DecisionSubmission {
                command: CommandBody::Stop,
                ..
            })
        ) {
            return Err(DispatchError::UnsupportedStop);
        }
        if !matches(&submission) {
            return Err(DispatchError::AuthorizationMismatch);
        }

        let event = if submission
            .expires_at_unix_ms()
            .is_some_and(|expires| expires <= now_unix_ms)
        {
            CommandEvent::Expired {
                command_id: command_id.clone(),
                submission,
            }
        } else {
            CommandEvent::Accepted {
                command_id: command_id.clone(),
                submission,
            }
        };
        self.apply(&event)?;
        let receipt = self
            .records
            .get(&command_id)
            .expect("comando appena registrato")
            .receipt(&command_id);
        Ok(ReceiveOutcome {
            receipt,
            events: vec![event],
            idempotent: false,
        })
    }

    /// Registra il rifiuto dell'host: nessuna operazione è stata consegnata.
    pub fn mark_rejected(
        &mut self,
        command_id: &CommandId,
        error: ProtocolError,
    ) -> Result<CommandEvent, DispatchError> {
        let event = CommandEvent::Rejected {
            command_id: command_id.clone(),
            error,
        };
        self.apply(&event)?;
        Ok(event)
    }

    /// Registra la consegna dell'operazione all'adapter.
    pub fn mark_dispatched(
        &mut self,
        command_id: &CommandId,
        operation_id: OperationId,
    ) -> Result<CommandEvent, DispatchError> {
        let event = CommandEvent::Dispatched {
            command_id: command_id.clone(),
            operation_id,
        };
        self.apply(&event)?;
        Ok(event)
    }

    /// Registra l'esito confermato dal runtime.
    pub fn mark_succeeded(
        &mut self,
        command_id: &CommandId,
        summary: Option<String>,
    ) -> Result<CommandEvent, DispatchError> {
        let event = CommandEvent::Succeeded {
            command_id: command_id.clone(),
            summary,
        };
        self.apply(&event)?;
        Ok(event)
    }

    /// Registra il fallimento certo comunicato dal runtime.
    pub fn mark_failed(
        &mut self,
        command_id: &CommandId,
        error: ProtocolError,
    ) -> Result<CommandEvent, DispatchError> {
        let event = CommandEvent::Failed {
            command_id: command_id.clone(),
            error,
        };
        self.apply(&event)?;
        Ok(event)
    }

    /// Registra un esito che l'hub non può stabilire; non è un fallimento.
    pub fn mark_outcome_unknown(
        &mut self,
        command_id: &CommandId,
        reason: UnknownOutcomeReason,
    ) -> Result<CommandEvent, DispatchError> {
        let event = CommandEvent::OutcomeUnknown {
            command_id: command_id.clone(),
            reason,
        };
        self.apply(&event)?;
        Ok(event)
    }

    /// Annulla un comando accettato ma non ancora consegnato.
    pub fn cancel(&mut self, command_id: &CommandId) -> Result<CommandEvent, DispatchError> {
        let event = CommandEvent::Cancelled {
            command_id: command_id.clone(),
        };
        self.apply(&event)?;
        Ok(event)
    }

    /// Registra l'esito di un avvio comunicato più tardi dall'adapter (N3,
    /// AD-059): `started` porta l'identificatore Totum della sessione nata,
    /// `failed` e `outcomeUnknown` lo portano soltanto se l'agente aveva
    /// creato la sessione.
    pub fn mark_start_resolved(
        &mut self,
        command_id: &CommandId,
        session_id: Option<SessionId>,
        outcome: SessionStartOutcome,
    ) -> Result<CommandEvent, DispatchError> {
        let event = CommandEvent::StartResolved {
            command_id: command_id.clone(),
            session_id,
            outcome,
        };
        self.apply(&event)?;
        Ok(event)
    }

    /// Vero se il controller ha un avvio in corso (N3, AD-059): un comando
    /// `dispatched`, consegnato all'adapter e non ancora concluso. Un comando
    /// `accepted` la cui consegna non ha avuto risposta non è un avvio in
    /// corso: l'adapter non ha accettato nulla.
    pub fn start_in_course(&self, controller: &str) -> bool {
        self.records.values().any(|record| {
            record.submission.is_start()
                && record.submission.controller_id() == Some(controller)
                && record.state == CommandState::Dispatched
        })
    }

    /// Riconciliazione all'avvio: un comando `accepted` non confermato passa a
    /// `cancelled`, un comando `dispatched` senza esito passa a
    /// `outcomeUnknown` perché il processo che lo eseguiva non c'è più.
    /// Restituisce gli eventi da journalare.
    pub fn reconcile(&mut self) -> Result<Vec<CommandEvent>, DispatchError> {
        let events: Vec<CommandEvent> = self
            .records
            .iter()
            .filter_map(|(command_id, record)| match record.state {
                CommandState::Accepted => Some(CommandEvent::Cancelled {
                    command_id: command_id.clone(),
                }),
                CommandState::Dispatched => Some(CommandEvent::OutcomeUnknown {
                    command_id: command_id.clone(),
                    reason: UnknownOutcomeReason::ConnectionLost,
                }),
                _ => None,
            })
            .collect();
        for event in &events {
            self.apply(event)?;
        }
        Ok(events)
    }

    /// Punto unico di mutazione: applica un evento o lo rifiuta. Il replay usa
    /// la stessa funzione.
    pub fn apply(&mut self, event: &CommandEvent) -> Result<(), DispatchError> {
        match event {
            CommandEvent::Accepted {
                submission,
                command_id,
            } => {
                if self.records.contains_key(command_id) {
                    return Err(DispatchError::DuplicateCommand);
                }
                self.records.insert(
                    command_id.clone(),
                    CommandRecord {
                        submission: submission.clone(),
                        state: CommandState::Accepted,
                        operation_id: None,
                        outcome: None,
                        error: None,
                        session_id: None,
                    },
                );
                Ok(())
            }
            CommandEvent::Expired {
                command_id,
                submission,
            } => {
                if self.records.contains_key(command_id) {
                    return Err(DispatchError::DuplicateCommand);
                }
                self.records.insert(
                    command_id.clone(),
                    CommandRecord {
                        submission: submission.clone(),
                        state: CommandState::Expired,
                        operation_id: None,
                        outcome: None,
                        error: Some(ProtocolError::new(ErrorCode::RequestExpired, false)),
                        session_id: None,
                    },
                );
                Ok(())
            }
            CommandEvent::Rejected { command_id, error } => {
                let record = self
                    .records
                    .get_mut(command_id)
                    .ok_or(DispatchError::UnknownCommand)?;
                if record.state != CommandState::Accepted {
                    return Err(DispatchError::InvalidTransition {
                        state: record.state,
                        event: event.name(),
                    });
                }
                record.state = CommandState::Rejected;
                record.error = Some(error.clone());
                Ok(())
            }
            CommandEvent::Dispatched {
                command_id,
                operation_id,
            } => {
                let record = self
                    .records
                    .get_mut(command_id)
                    .ok_or(DispatchError::UnknownCommand)?;
                if record.state != CommandState::Accepted {
                    return Err(DispatchError::InvalidTransition {
                        state: record.state,
                        event: event.name(),
                    });
                }
                record.state = CommandState::Dispatched;
                record.operation_id = Some(operation_id.clone());
                Ok(())
            }
            CommandEvent::Succeeded {
                command_id,
                summary,
            } => {
                let record = self
                    .records
                    .get_mut(command_id)
                    .ok_or(DispatchError::UnknownCommand)?;
                if record.state != CommandState::Dispatched {
                    return Err(DispatchError::InvalidTransition {
                        state: record.state,
                        event: event.name(),
                    });
                }
                record.state = CommandState::Succeeded;
                record.outcome = Some(OperationOutcome::Succeeded {
                    summary: summary.clone(),
                });
                Ok(())
            }
            CommandEvent::Failed { command_id, error } => {
                let record = self
                    .records
                    .get_mut(command_id)
                    .ok_or(DispatchError::UnknownCommand)?;
                if record.state != CommandState::Dispatched {
                    return Err(DispatchError::InvalidTransition {
                        state: record.state,
                        event: event.name(),
                    });
                }
                record.state = CommandState::Failed;
                record.outcome = Some(OperationOutcome::Failed {
                    error: error.clone(),
                });
                Ok(())
            }
            CommandEvent::OutcomeUnknown { command_id, reason } => {
                let record = self
                    .records
                    .get_mut(command_id)
                    .ok_or(DispatchError::UnknownCommand)?;
                if record.state != CommandState::Dispatched {
                    return Err(DispatchError::InvalidTransition {
                        state: record.state,
                        event: event.name(),
                    });
                }
                record.state = CommandState::OutcomeUnknown;
                record.outcome = Some(OperationOutcome::OutcomeUnknown { reason: *reason });
                Ok(())
            }
            CommandEvent::Cancelled { command_id } => {
                let record = self
                    .records
                    .get_mut(command_id)
                    .ok_or(DispatchError::UnknownCommand)?;
                if record.state != CommandState::Accepted {
                    return Err(DispatchError::InvalidTransition {
                        state: record.state,
                        event: event.name(),
                    });
                }
                record.state = CommandState::Cancelled;
                Ok(())
            }
            CommandEvent::StartResolved {
                command_id,
                session_id,
                outcome,
            } => {
                let record = self
                    .records
                    .get_mut(command_id)
                    .ok_or(DispatchError::UnknownCommand)?;
                if record.state != CommandState::Dispatched {
                    return Err(DispatchError::InvalidTransition {
                        state: record.state,
                        event: event.name(),
                    });
                }
                let (state, outcome) = match outcome {
                    SessionStartOutcome::Started => (
                        CommandState::Succeeded,
                        OperationOutcome::Succeeded { summary: None },
                    ),
                    SessionStartOutcome::Failed { error } => (
                        CommandState::Failed,
                        OperationOutcome::Failed {
                            error: error.clone(),
                        },
                    ),
                    SessionStartOutcome::OutcomeUnknown { reason } => (
                        CommandState::OutcomeUnknown,
                        OperationOutcome::OutcomeUnknown { reason: *reason },
                    ),
                };
                record.state = state;
                record.outcome = Some(outcome);
                record.session_id = session_id.clone();
                Ok(())
            }
        }
    }
}

/// Codifica un evento per il journal.
pub fn encode(event: &CommandEvent) -> Result<Vec<u8>, DispatchError> {
    let payload = serde_json::to_vec(&Document {
        domain: DOMAIN.to_owned(),
        schema_version: SCHEMA_VERSION,
        event: event.clone(),
    })
    .map_err(|error| DispatchError::Encode(error.to_string()))?;
    if payload.len() > MAX_EVENT_BYTES {
        return Err(DispatchError::TooLarge {
            found: payload.len(),
            limit: MAX_EVENT_BYTES,
        });
    }
    Ok(payload)
}

/// Decodifica un record del journal. Un documento di un altro dominio produce
/// [`Decoded::Foreign`].
pub fn decode(payload: &[u8]) -> Result<Decoded, DispatchError> {
    if payload.len() > MAX_EVENT_BYTES {
        return Err(DispatchError::TooLarge {
            found: payload.len(),
            limit: MAX_EVENT_BYTES,
        });
    }
    let probe: HeaderProbe = serde_json::from_slice(payload)
        .map_err(|error| DispatchError::Decode(error.to_string()))?;
    if probe.domain != DOMAIN {
        return Ok(Decoded::Foreign);
    }
    if probe.schema_version != SCHEMA_VERSION {
        return Err(DispatchError::UnsupportedSchema {
            found: probe.schema_version,
        });
    }
    let document: Document = serde_json::from_slice(payload)
        .map_err(|error| DispatchError::Decode(error.to_string()))?;
    Ok(Decoded::Event(document.event))
}

/// Scrive l'evento nel journal e restituisce la sequenza assegnata.
pub fn append(journal: &mut Journal, event: &CommandEvent) -> Result<u64, DispatchError> {
    let payload = encode(event)?;
    let range = journal.append(&[payload.as_slice()])?;
    Ok(*range.start())
}

/// Ricostruisce lo stato dei comandi leggendo il journal dalla posizione più
/// bassa conservata. I documenti di altri domini vengono ignorati; un evento
/// del proprio dominio non applicabile interrompe il replay senza inventare
/// stato.
pub fn replay(journal: &Journal, commands: &mut Commands) -> Result<(), DispatchError> {
    let stats = journal.statistics()?;
    let mut position = Position::new(stats.epoch, stats.floor);
    let mut high_water = stats.high_water;
    while position.seq < high_water {
        let page = journal.read_from(position, REPLAY_PAGE)?;
        if page.events.is_empty() {
            break;
        }
        for event in &page.events {
            if let Decoded::Event(event) = decode(&event.payload)? {
                commands.apply(&event)?;
            }
            position.seq = event.sequence;
        }
        high_water = page.high_water;
    }
    Ok(())
}

/// Consegna un comando autorizzato all'adapter e ne segue l'esito.
///
/// La registrazione e l'eventuale scadenza vengono journalate prima di ogni
/// operazione; un comando già registrato non produce una seconda dispatch. Un
/// errore dell'host in attesa dell'esito lascia il comando `dispatched`: la
/// riconciliazione all'avvio lo chiuderà come `outcomeUnknown`.
pub fn dispatch(
    commands: &mut Commands,
    journal: &mut Journal,
    host: &mut AdapterHost,
    authorization: &Authorization,
    submit: CommandSubmit,
    now_unix_ms: u64,
) -> Result<CommandReceipt, DispatchError> {
    let session = submit.session_id.clone();
    dispatch_to(
        commands,
        journal,
        host,
        authorization,
        submit,
        now_unix_ms,
        &session,
    )
}

/// Come [`dispatch`], ma l'operazione raggiunge la sessione indicata invece di
/// quella del comando. L'hub di M2.2 lo usa quando il comando parla di una
/// sessione Totum: l'adapter conosce soltanto l'identificativo del runtime, che
/// il catalogo associa alla sessione Totum. Registrazione, deduplicazione,
/// scadenza ed esiti seguono [`dispatch`].
pub fn dispatch_to(
    commands: &mut Commands,
    journal: &mut Journal,
    host: &mut AdapterHost,
    authorization: &Authorization,
    submit: CommandSubmit,
    now_unix_ms: u64,
    runtime_session: &SessionId,
) -> Result<CommandReceipt, DispatchError> {
    let outcome = commands.receive(authorization, submit, now_unix_ms)?;
    for event in &outcome.events {
        append(journal, event)?;
    }
    let command_id = outcome.receipt.command_id.clone();
    if outcome.idempotent || outcome.receipt.state != CommandState::Accepted {
        return Ok(outcome.receipt);
    }

    let record = commands.get(&command_id).expect("comando appena accettato");
    // Un token di decisione corrisponde soltanto a una decisione: un avvio
    // passa da [`start`], mai da qui.
    let Submission::Decision(submission) = &record.submission else {
        return Err(DispatchError::AuthorizationMismatch);
    };
    let operation = operation_body(&submission.command).ok_or(DispatchError::UnsupportedStop)?;
    let operation_id = OperationId::new(format!("totum.op.{command_id}")).map_err(|_| {
        DispatchError::InvalidOperationId {
            command_id: command_id.clone(),
        }
    })?;

    match host.operation(runtime_session, operation_id.clone(), operation)? {
        OperationResolution::Rejected(error) => {
            let event = commands.mark_rejected(&command_id, error)?;
            append(journal, &event)?;
        }
        OperationResolution::Accepted => {
            let event = commands.mark_dispatched(&command_id, operation_id.clone())?;
            append(journal, &event)?;
            match host.operation_result(&operation_id) {
                Ok(OperationOutcome::Succeeded { summary }) => {
                    let event = commands.mark_succeeded(&command_id, summary)?;
                    append(journal, &event)?;
                }
                Ok(OperationOutcome::Failed { error }) => {
                    let event = commands.mark_failed(&command_id, error)?;
                    append(journal, &event)?;
                }
                Ok(OperationOutcome::OutcomeUnknown { reason }) => {
                    let event = commands.mark_outcome_unknown(&command_id, reason)?;
                    append(journal, &event)?;
                }
                Err(HostError::OutcomeUnknown { .. }) => {
                    let event = commands
                        .mark_outcome_unknown(&command_id, UnknownOutcomeReason::ConnectionLost)?;
                    append(journal, &event)?;
                }
                Err(error) => return Err(DispatchError::Host(error)),
            }
        }
    }

    Ok(commands
        .get(&command_id)
        .expect("comando registrato")
        .receipt(&command_id))
}

/// Consegna all'adapter un avvio di sessione autorizzato (N3, AD-059).
///
/// La registrazione — `accepted`, oppure `expired` se la scadenza è già
/// passata — è journalata prima dell'operazione, come per le decisioni, e un
/// comando già registrato non produce una seconda consegna. Poi l'host
/// invia il `sessionStart` con il `cwd` risolto dall'hub e attende al più i
/// due secondi di sempre `operationAccepted` oppure `operationRejected`:
/// `dispatched` oppure `rejected`, journalati. L'esito non si attende: arriva
/// più tardi come `sessionStartResult` e chiude il comando altrove. Un errore
/// dell'host in questa attesa lascia il comando `accepted`: la
/// riconciliazione all'avvio lo chiuderà come `cancelled`.
pub fn start(
    commands: &mut Commands,
    journal: &mut Journal,
    host: &mut AdapterHost,
    authorization: &StartAuthorization,
    start: StartSession,
    cwd: &str,
    now_unix_ms: u64,
) -> Result<CommandReceipt, DispatchError> {
    let outcome = commands.receive_start(authorization, start.clone(), now_unix_ms)?;
    for event in &outcome.events {
        append(journal, event)?;
    }
    let command_id = outcome.receipt.command_id.clone();
    if outcome.idempotent || outcome.receipt.state != CommandState::Accepted {
        return Ok(outcome.receipt);
    }

    let operation_id = OperationId::new(format!("totum.op.{command_id}")).map_err(|_| {
        DispatchError::InvalidOperationId {
            command_id: command_id.clone(),
        }
    })?;
    let session_start = SessionStart {
        operation_id: operation_id.clone(),
        project_id: start.project_id,
        cwd: cwd.to_owned(),
        prompt: start.prompt,
        expires_at_unix_ms: start.expires_at_unix_ms,
    };
    match host.session_start(session_start)? {
        OperationResolution::Rejected(error) => {
            let event = commands.mark_rejected(&command_id, error)?;
            append(journal, &event)?;
        }
        OperationResolution::Accepted => {
            let event = commands.mark_dispatched(&command_id, operation_id)?;
            append(journal, &event)?;
        }
    }

    Ok(commands
        .get(&command_id)
        .expect("comando registrato")
        .receipt(&command_id))
}

fn operation_body(command: &CommandBody) -> Option<OperationBody> {
    match command {
        CommandBody::Approve {
            request_id,
            request_revision,
            ..
        } => Some(OperationBody::Approve {
            request_id: request_id.clone(),
            request_revision: *request_revision,
        }),
        CommandBody::Reject {
            request_id,
            request_revision,
            reason,
            ..
        } => Some(OperationBody::Reject {
            request_id: request_id.clone(),
            request_revision: *request_revision,
            reason: reason.clone(),
        }),
        CommandBody::Reply {
            request_id, text, ..
        } => Some(OperationBody::Reply {
            request_id: request_id.clone(),
            text: text.clone(),
        }),
        CommandBody::Stop => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    use totum_contract::ids::RequestId;
    use totum_contract::surface_b::{ActionDigest, RequestKind, RiskClass, StructuredAction};

    use crate::authz::{Authorizer, Grant, Policy, Provenance, RequestDraft, StartDraft};
    use crate::streaming::Destination;
    use totum_contract::surface_b::ControllerAction;

    fn digest() -> ActionDigest {
        "0123456789abcdef0123456789abcdef"
            .parse()
            .expect("impronta sintetica")
    }

    fn session() -> SessionId {
        "session-1".parse().expect("sessione")
    }

    fn command_id(value: &str) -> CommandId {
        value.parse().expect("comando")
    }

    fn authorization() -> Authorization {
        authorization_of("controller-1")
    }

    /// Token di autorizzazione ottenuto con il grant del controller indicato.
    fn authorization_of(controller: &str) -> Authorization {
        let mut authz = Authorizer::new(
            Policy::conservative().with_minimum(RequestKind::Approval, RiskClass::Low),
        );
        let admission = authz
            .admit(
                "ref.adapter",
                Provenance::Verified,
                RequestDraft {
                    request_id: "request-1".parse().expect("richiesta"),
                    session_id: session(),
                    project: None,
                    session_revision: 1,
                    kind: RequestKind::Approval,
                    action: StructuredAction {
                        description: "Run the project test suite".to_owned(),
                        digest: digest(),
                    },
                    explanation: None,
                    expires_at_unix_ms: None,
                    reported_risk: Some(RiskClass::Low),
                },
                Instant::now(),
            )
            .expect("richiesta ammessa");
        let grant = Grant::new(controller, RiskClass::High)
            .with_session(session())
            .with_kind(RequestKind::Approval);
        authz
            .authorize(&admission, &grant, true)
            .expect("decisione autorizzata")
    }

    fn submit(value: &str, expires_at_unix_ms: Option<u64>) -> CommandSubmit {
        CommandSubmit {
            command_id: command_id(value),
            session_id: session(),
            expires_at_unix_ms,
            command: CommandBody::Approve {
                request_id: "request-1".parse::<RequestId>().expect("richiesta"),
                request_revision: 1,
                action_digest: digest(),
                confirmed: true,
            },
        }
    }

    fn accepted(commands: &mut Commands, value: &str) -> CommandReceipt {
        commands
            .receive(&authorization(), submit(value, None), 1_000)
            .expect("comando accettato")
            .receipt
    }

    #[test]
    fn a_command_walks_from_accepted_to_succeeded() {
        let mut commands = Commands::new();
        let receipt = accepted(&mut commands, "cmd.one");
        assert_eq!(receipt.state, CommandState::Accepted);
        assert!(receipt.outcome.is_none());
        assert!(receipt.error.is_none());

        commands
            .mark_dispatched(
                &command_id("cmd.one"),
                "totum.op.cmd.one".parse().expect("operazione"),
            )
            .expect("consegnato");
        commands
            .mark_succeeded(&command_id("cmd.one"), Some("done".to_owned()))
            .expect("esito");

        let lookup = commands.lookup(&command_id("cmd.one"));
        match lookup.result {
            CommandLookupOutcome::Found { receipt } => {
                assert_eq!(receipt.state, CommandState::Succeeded);
                assert!(matches!(
                    receipt.outcome,
                    Some(OperationOutcome::Succeeded { .. })
                ));
            }
            CommandLookupOutcome::NotFound => panic!("comando registrato"),
        }
    }

    #[test]
    fn the_same_submission_returns_the_receipt_without_a_second_transition() {
        let mut commands = Commands::new();
        accepted(&mut commands, "cmd.one");
        let outcome = commands
            .receive(&authorization(), submit("cmd.one", None), 2_000)
            .expect("ripetizione ammessa");
        assert!(outcome.idempotent);
        assert!(outcome.events.is_empty());
        assert_eq!(outcome.receipt.state, CommandState::Accepted);
        assert_eq!(commands.len(), 1);
    }

    #[test]
    fn the_same_identifier_with_a_different_payload_conflicts() {
        let mut commands = Commands::new();
        accepted(&mut commands, "cmd.one");
        let mut other = submit("cmd.one", None);
        other.command = CommandBody::Reply {
            request_id: "request-1".parse().expect("richiesta"),
            request_revision: 1,
            action_digest: digest(),
            confirmed: true,
            text: "yes".to_owned(),
        };
        assert!(matches!(
            commands.receive(&authorization(), other, 2_000),
            Err(DispatchError::IdempotencyConflict)
        ));
    }

    #[test]
    fn a_registered_command_is_found_by_identifier_and_payload_without_a_token() {
        let mut commands = Commands::new();
        assert_eq!(
            commands
                .registered(&submit("cmd.one", None), "controller-1")
                .expect("non registrato"),
            None
        );
        let receipt = accepted(&mut commands, "cmd.one");
        commands
            .mark_dispatched(
                &command_id("cmd.one"),
                "totum.op.cmd.one".parse().expect("operazione"),
            )
            .expect("consegnato");
        commands
            .mark_succeeded(&command_id("cmd.one"), None)
            .expect("esito");
        let current = commands
            .registered(&submit("cmd.one", None), "controller-1")
            .expect("già registrato")
            .expect("ricevuta corrente");
        assert_eq!(current.state, CommandState::Succeeded);
        assert_ne!(
            current, receipt,
            "la ricevuta è quella corrente, non quella dell'accettazione"
        );

        let mut other = submit("cmd.one", None);
        other.expires_at_unix_ms = Some(5);
        assert!(matches!(
            commands.registered(&other, "controller-1"),
            Err(DispatchError::IdempotencyConflict)
        ));
    }

    #[test]
    fn a_registered_command_belongs_to_the_controller_that_submitted_it() {
        let mut commands = Commands::new();
        let receipt = accepted(&mut commands, "cmd.one");
        assert_eq!(receipt.state, CommandState::Accepted);

        // Il titolare ritrova la ricevuta, anche senza un token.
        assert_eq!(
            commands
                .registered(&submit("cmd.one", None), "controller-1")
                .expect("già registrato")
                .expect("ricevuta del titolare"),
            receipt
        );
        // Un altro controller, con lo stesso identificativo e lo stesso
        // payload, riceve un conflitto: mai la ricevuta altrui.
        assert!(matches!(
            commands.registered(&submit("cmd.one", None), "controller-2"),
            Err(DispatchError::IdempotencyConflict)
        ));
        // Lo stesso nel percorso col token: nessuna seconda registrazione.
        assert!(matches!(
            commands.receive(
                &authorization_of("controller-2"),
                submit("cmd.one", None),
                2_000
            ),
            Err(DispatchError::IdempotencyConflict)
        ));
        assert_eq!(commands.len(), 1);
        match commands.lookup(&command_id("cmd.one")).result {
            CommandLookupOutcome::Found { receipt: found } => assert_eq!(found, receipt),
            CommandLookupOutcome::NotFound => panic!("il comando del titolare resta registrato"),
        }
        // La ripetizione del titolare resta idempotente.
        let repeated = commands
            .receive(&authorization(), submit("cmd.one", None), 2_000)
            .expect("ripetizione ammessa");
        assert!(repeated.idempotent);
        assert!(repeated.events.is_empty());
    }

    #[test]
    fn a_lookup_for_a_controller_answers_only_for_its_own_commands() {
        // M3.2: l'endpoint della superficie B consulta a nome di un controller.
        let mut commands = Commands::new();
        let receipt = accepted(&mut commands, "cmd.one");
        match commands
            .lookup_for("controller-1", &command_id("cmd.one"))
            .result
        {
            CommandLookupOutcome::Found { receipt: found } => assert_eq!(found, receipt),
            CommandLookupOutcome::NotFound => panic!("il titolare ritrova il suo comando"),
        }
        // Per ogni altro controller la ricevuta è quella di un comando mai
        // esistito: come un identificativo ignoto.
        for controller in ["controller-2", "controller-10", ""] {
            assert!(
                matches!(
                    commands
                        .lookup_for(controller, &command_id("cmd.one"))
                        .result,
                    CommandLookupOutcome::NotFound
                ),
                "la ricevuta non va a {controller:?}"
            );
        }
        assert!(matches!(
            commands
                .lookup_for("controller-1", &command_id("cmd.none"))
                .result,
            CommandLookupOutcome::NotFound
        ));
        // La consultazione senza chiamante resta quella di prima.
        assert!(matches!(
            commands.lookup(&command_id("cmd.one")).result,
            CommandLookupOutcome::Found { .. }
        ));
    }

    #[test]
    fn a_document_written_before_the_controller_was_recorded_is_read_and_belongs_to_nobody() {
        // Documento così come lo scriveva la seconda tornata di M2.2: la
        // sottomissione non porta il controller.
        let legacy = br#"{"domain":"commands","schemaVersion":1,"event":{"kind":"accepted","commandId":"cmd.one","submission":{"sessionId":"session-1","command":{"kind":"approve","requestId":"request-1","requestRevision":1,"actionDigest":"0123456789abcdef0123456789abcdef","confirmed":true}}}}"#;
        let Decoded::Event(CommandEvent::Accepted {
            command_id: id,
            submission,
        }) = decode(legacy).expect("documento leggibile all'indietro")
        else {
            panic!("atteso un evento di accettazione");
        };
        assert_eq!(id, command_id("cmd.one"));
        assert_eq!(submission.controller_id(), None);
        assert!(!submission.is_start(), "una decisione non è un avvio");
        // Riscritto senza controller, il campo continua a non scriversi: il
        // documento resta byte per byte quello di prima.
        let event = CommandEvent::Accepted {
            command_id: id.clone(),
            submission: submission.clone(),
        };
        assert_eq!(
            encode(&event).expect("codifica").as_slice(),
            legacy.as_slice()
        );

        // Il controller si scrive soltanto quando c'è, come `controllerId`, e
        // torna letto alla decodifica.
        let current = CommandEvent::Accepted {
            command_id: id.clone(),
            submission: submission.clone().of("controller-1"),
        };
        let encoded = encode(&current).expect("codifica");
        let document = String::from_utf8(encoded.clone()).expect("documento UTF-8");
        assert!(
            document.contains(r#""controllerId":"controller-1""#),
            "{document}"
        );
        assert_eq!(
            decode(&encoded).expect("decodifica"),
            Decoded::Event(current)
        );

        // Un comando riletto dal documento di prima non ha proprietario: la
        // ricevuta non va a nessuno, nemmeno a chi la ripresenta identica.
        let mut commands = Commands::new();
        commands
            .apply(&event)
            .expect("replay del documento di prima");
        for controller in ["controller-1", "controller-2"] {
            assert!(
                matches!(
                    commands.registered(&submit("cmd.one", None), controller),
                    Err(DispatchError::IdempotencyConflict)
                ),
                "un comando senza proprietario non risponde a {controller}"
            );
        }
        assert!(matches!(
            commands.receive(&authorization(), submit("cmd.one", None), 2_000),
            Err(DispatchError::IdempotencyConflict)
        ));
        assert_eq!(commands.len(), 1);
        for controller in ["controller-1", "controller-2"] {
            assert!(
                matches!(
                    commands
                        .lookup_for(controller, &command_id("cmd.one"))
                        .result,
                    CommandLookupOutcome::NotFound
                ),
                "la consultazione di un comando senza proprietario non risponde a {controller}"
            );
        }
    }

    #[test]
    fn a_command_that_arrives_after_its_deadline_is_expired() {
        let mut commands = Commands::new();
        let outcome = commands
            .receive(&authorization(), submit("cmd.one", Some(500)), 1_000)
            .expect("scadenza registrata");
        assert_eq!(outcome.receipt.state, CommandState::Expired);
        assert_eq!(
            outcome.receipt.error.as_ref().map(|error| error.code),
            Some(ErrorCode::RequestExpired)
        );
        assert!(outcome.receipt.outcome.is_none());
        assert_eq!(outcome.events[0].name(), "expired");
    }

    #[test]
    fn a_token_for_another_request_is_refused() {
        let mut commands = Commands::new();
        let mut other = submit("cmd.one", None);
        other.command = CommandBody::Approve {
            request_id: "request-2".parse().expect("richiesta"),
            request_revision: 1,
            action_digest: digest(),
            confirmed: true,
        };
        assert!(matches!(
            commands.receive(&authorization(), other, 1_000),
            Err(DispatchError::AuthorizationMismatch)
        ));
        assert!(commands.is_empty());
    }

    #[test]
    fn stop_has_no_authorization_path() {
        let mut commands = Commands::new();
        let submit = CommandSubmit {
            command_id: command_id("cmd.stop"),
            session_id: session(),
            expires_at_unix_ms: None,
            command: CommandBody::Stop,
        };
        assert!(matches!(
            commands.receive(&authorization(), submit, 1_000),
            Err(DispatchError::UnsupportedStop)
        ));
    }

    #[test]
    fn an_outcome_cannot_precede_the_dispatch() {
        let mut commands = Commands::new();
        accepted(&mut commands, "cmd.one");
        assert!(matches!(
            commands.mark_succeeded(&command_id("cmd.one"), None),
            Err(DispatchError::InvalidTransition {
                state: CommandState::Accepted,
                event: "succeeded"
            })
        ));
        assert!(matches!(
            commands.cancel(&command_id("cmd.one")),
            Ok(CommandEvent::Cancelled { .. })
        ));
        assert!(matches!(
            commands
                .mark_outcome_unknown(&command_id("cmd.one"), UnknownOutcomeReason::ConnectionLost),
            Err(DispatchError::InvalidTransition {
                state: CommandState::Cancelled,
                event: "outcomeUnknown"
            })
        ));
    }

    #[test]
    fn reconciliation_cancels_accepted_and_marks_dispatched_unknown() {
        let mut commands = Commands::new();
        accepted(&mut commands, "cmd.one");
        accepted(&mut commands, "cmd.two");
        commands
            .mark_dispatched(
                &command_id("cmd.two"),
                "totum.op.cmd.two".parse().expect("operazione"),
            )
            .expect("consegnato");

        let events = commands.reconcile().expect("riconciliazione");
        assert_eq!(events.len(), 2);
        assert_eq!(
            commands.get(&command_id("cmd.one")).map(|r| r.state),
            Some(CommandState::Cancelled)
        );
        let second = commands.get(&command_id("cmd.two")).expect("noto");
        assert_eq!(second.state, CommandState::OutcomeUnknown);
        assert_eq!(
            second.outcome,
            Some(OperationOutcome::OutcomeUnknown {
                reason: UnknownOutcomeReason::ConnectionLost
            })
        );

        assert!(commands.reconcile().expect("seconda passata").is_empty());
    }

    #[test]
    fn replay_rebuilds_the_same_state() {
        let mut live = Commands::new();
        let mut journaled = vec![
            live.receive(&authorization(), submit("cmd.one", None), 1_000)
                .expect("accettato")
                .events
                .remove(0),
        ];
        journaled.push(
            live.mark_dispatched(
                &command_id("cmd.one"),
                "totum.op.cmd.one".parse().expect("operazione"),
            )
            .expect("consegnato"),
        );
        journaled.push(
            live.mark_succeeded(&command_id("cmd.one"), Some("done".to_owned()))
                .expect("esito"),
        );
        journaled.extend(
            live.receive(&authorization(), submit("cmd.two", Some(10)), 20)
                .expect("scaduto")
                .events,
        );

        let mut replayed = Commands::new();
        for event in &journaled {
            let payload = encode(event).expect("codifica");
            match decode(&payload).expect("decodifica") {
                Decoded::Event(event) => replayed.apply(&event).expect("replay"),
                Decoded::Foreign => panic!("un evento proprio è stato ignorato"),
            }
        }
        assert_eq!(replayed, live);
    }

    #[test]
    fn events_round_trip_with_a_domain_and_a_bounded_size() {
        let event = CommandEvent::Cancelled {
            command_id: command_id("cmd.one"),
        };
        let encoded = encode(&event).expect("codifica");
        assert!(encoded.len() <= MAX_EVENT_BYTES);
        assert_eq!(decode(&encoded).expect("decodifica"), Decoded::Event(event));

        let registry = br#"{"domain":"registry","schemaVersion":1,"event":{"kind":"session"}}"#;
        assert_eq!(
            decode(registry).expect("documento estraneo"),
            Decoded::Foreign
        );
        let requests = br#"{"domain":"requests","schemaVersion":1,"event":{"kind":"opened"}}"#;
        assert_eq!(
            decode(requests).expect("documento estraneo"),
            Decoded::Foreign
        );
    }

    #[test]
    fn a_future_schema_is_refused() {
        let payload = br#"{"domain":"commands","schemaVersion":2,"event":null}"#;
        assert!(matches!(
            decode(payload),
            Err(DispatchError::UnsupportedSchema { found: 2 })
        ));
    }

    #[test]
    fn an_oversized_payload_is_refused_before_parsing() {
        let payload = vec![b'{'; MAX_EVENT_BYTES + 1];
        assert!(matches!(
            decode(&payload),
            Err(DispatchError::TooLarge { .. })
        ));
    }

    // --- avvio di una sessione (N3, AD-059) ---------------------------------

    fn start_of(value: &str, prompt: &str) -> StartSession {
        StartSession {
            command_id: command_id(value),
            product_id: "gemini-cli".parse().expect("prodotto"),
            project_id: "prj.5e1d9c4b7a3028f6".parse().expect("progetto"),
            prompt: prompt.to_owned(),
            confirmed: true,
            expires_at_unix_ms: None,
        }
    }

    /// Token di autorizzazione di un avvio, ottenuto dall'authorizer con il
    /// grant del controller indicato: vale per `start_of(value, prompt)`.
    fn start_token(controller: &str, value: &str, prompt: &str) -> StartAuthorization {
        let authz = Authorizer::new(Policy::conservative());
        let grant = Grant::new(controller, RiskClass::High)
            .with_destination(Destination::hub())
            .with_action(ControllerAction::StartSession);
        authz
            .authorize_start(
                "ref.adapter",
                &grant,
                &StartDraft {
                    command_id: command_id(value),
                    product_id: "gemini-cli".parse().expect("prodotto"),
                    project_id: "prj.5e1d9c4b7a3028f6".parse().expect("progetto"),
                    prompt_digest: prompt_digest(prompt),
                },
                true,
            )
            .expect("avvio autorizzato")
    }

    fn found(commands: &Commands, value: &str) -> CommandReceipt {
        match commands.lookup(&command_id(value)).result {
            CommandLookupOutcome::Found { receipt } => receipt,
            CommandLookupOutcome::NotFound => panic!("command {value} must be registered"),
        }
    }

    fn delivered(commands: &mut Commands, value: &str) {
        commands
            .mark_dispatched(
                &command_id(value),
                format!("totum.op.{value}").parse().expect("operazione"),
            )
            .expect("consegnato");
    }

    #[test]
    fn a_start_walks_from_accepted_to_dispatched_to_resolved_with_its_session() {
        let mut commands = Commands::new();
        let receipt = commands
            .receive_start(
                &start_token("controller-1", "cmd.start-1", "Spiega cosa cambia"),
                start_of("cmd.start-1", "Spiega cosa cambia"),
                1_000,
            )
            .expect("avvio accettato")
            .receipt;
        assert_eq!(receipt.state, CommandState::Accepted);
        assert!(receipt.session_id.is_none());

        delivered(&mut commands, "cmd.start-1");
        // Prima dell'esito la ricevuta non nomina alcuna sessione, e
        // l'avvio è in corso per il suo controller e soltanto per lui.
        let dispatched = found(&commands, "cmd.start-1");
        assert_eq!(dispatched.state, CommandState::Dispatched);
        assert!(dispatched.session_id.is_none());
        assert!(commands.start_in_course("controller-1"));
        assert!(!commands.start_in_course("controller-2"));

        let session: SessionId = "totum.session.7".parse().expect("sessione");
        commands
            .mark_start_resolved(
                &command_id("cmd.start-1"),
                Some(session.clone()),
                SessionStartOutcome::Started,
            )
            .expect("esito");
        let receipt = found(&commands, "cmd.start-1");
        assert_eq!(receipt.state, CommandState::Succeeded);
        assert_eq!(
            receipt.outcome,
            Some(OperationOutcome::Succeeded { summary: None })
        );
        assert_eq!(receipt.session_id.as_ref(), Some(&session));
        // Il comando concluso non è più un avvio in corso.
        assert!(!commands.start_in_course("controller-1"));

        // Un esito non può precedere la consegna, né seguire un altro esito.
        commands
            .receive_start(
                &start_token("controller-2", "cmd.start-2", "Altro"),
                start_of("cmd.start-2", "Altro"),
                1_000,
            )
            .expect("secondo avvio");
        assert!(matches!(
            commands.mark_start_resolved(
                &command_id("cmd.start-2"),
                None,
                SessionStartOutcome::Failed {
                    error: ProtocolError::new(ErrorCode::AdapterFailure, false)
                }
            ),
            Err(DispatchError::InvalidTransition {
                state: CommandState::Accepted,
                event: "startResolved"
            })
        ));
        delivered(&mut commands, "cmd.start-2");
        commands
            .mark_start_resolved(
                &command_id("cmd.start-2"),
                None,
                SessionStartOutcome::Failed {
                    error: ProtocolError::new(ErrorCode::AdapterFailure, false),
                },
            )
            .expect("esito");
        assert!(matches!(
            commands.mark_start_resolved(
                &command_id("cmd.start-2"),
                None,
                SessionStartOutcome::Started
            ),
            Err(DispatchError::InvalidTransition {
                state: CommandState::Failed,
                event: "startResolved"
            })
        ));
    }

    #[test]
    fn a_failed_and_an_uncertain_start_close_the_command_with_the_declared_session() {
        for (value, outcome, state) in [
            (
                "cmd.start-failed",
                SessionStartOutcome::Failed {
                    error: ProtocolError::new(ErrorCode::AdapterFailure, false),
                },
                CommandState::Failed,
            ),
            (
                "cmd.start-uncertain",
                SessionStartOutcome::OutcomeUnknown {
                    reason: UnknownOutcomeReason::RuntimeUnobservable,
                },
                CommandState::OutcomeUnknown,
            ),
        ] {
            let mut commands = Commands::new();
            commands
                .receive_start(
                    &start_token("controller-1", value, "Spiega"),
                    start_of(value, "Spiega"),
                    1_000,
                )
                .expect("avvio accettato");
            delivered(&mut commands, value);
            assert!(commands.start_in_course("controller-1"));
            assert!(!commands.start_in_course("controller-2"));
            // La sessione che l'agente aveva creato si nomina anche con un
            // esito non riuscito.
            let session: SessionId = "totum.session.9".parse().expect("sessione");
            commands
                .mark_start_resolved(&command_id(value), Some(session.clone()), outcome)
                .expect("esito");
            let receipt = found(&commands, value);
            assert_eq!(receipt.state, state);
            assert!(receipt.outcome.is_some());
            assert_eq!(receipt.session_id.as_ref(), Some(&session));
            assert!(!commands.start_in_course("controller-1"));
        }
    }

    #[test]
    fn only_the_same_start_is_idempotent_and_ids_are_shared_with_decisions() {
        let mut commands = Commands::new();
        let token = start_token("controller-1", "cmd.start-1", "Spiega cosa cambia");
        let first = commands
            .receive_start(&token, start_of("cmd.start-1", "Spiega cosa cambia"), 1_000)
            .expect("avvio accettato")
            .receipt;
        // Lo stesso prompt: stesso digest, stessa sottomissione.
        let again = commands
            .receive_start(&token, start_of("cmd.start-1", "Spiega cosa cambia"), 2_000)
            .expect("ripetizione ammessa");
        assert!(again.idempotent);
        assert!(again.events.is_empty());
        assert_eq!(again.receipt, first);
        assert_eq!(commands.len(), 1);
        // Un prompt diverso è un payload diverso: conflitto.
        assert!(matches!(
            commands.receive_start(&token, start_of("cmd.start-1", "Un altro prompt"), 2_000),
            Err(DispatchError::IdempotencyConflict)
        ));
        // Un altro controller: conflitto, mai la ricevuta altrui.
        assert!(matches!(
            commands.receive_start(
                &start_token("controller-2", "cmd.start-1", "Spiega cosa cambia"),
                start_of("cmd.start-1", "Spiega cosa cambia"),
                2_000
            ),
            Err(DispatchError::IdempotencyConflict)
        ));
        assert!(matches!(
            commands
                .lookup_for("controller-2", &command_id("cmd.start-1"))
                .result,
            CommandLookupOutcome::NotFound
        ));
        // Il token di un altro comando non registra nulla.
        assert!(matches!(
            commands.receive_start(&token, start_of("cmd.start-9", "Spiega cosa cambia"), 2_000),
            Err(DispatchError::AuthorizationMismatch)
        ));
        assert_eq!(commands.len(), 1);

        // Gli identificatori sono condivisi con le decisioni: un avvio con
        // l'identificativo di un comando registrato è un conflitto, in entrambe
        // le direzioni, mentre ogni ripetizione legittima resta idempotente.
        accepted(&mut commands, "cmd.decision");
        assert!(matches!(
            commands.registered_start(&start_of("cmd.decision", "Spiega"), "controller-1"),
            Err(DispatchError::IdempotencyConflict)
        ));
        let mut decision = submit("cmd.start-1", None);
        decision.session_id = session();
        assert!(matches!(
            commands.registered(&decision, "controller-1"),
            Err(DispatchError::IdempotencyConflict)
        ));
        assert!(
            commands
                .registered(&submit("cmd.decision", None), "controller-1")
                .is_ok_and(|found| found.is_some())
        );
        assert!(
            commands
                .registered_start(
                    &start_of("cmd.start-1", "Spiega cosa cambia"),
                    "controller-1"
                )
                .is_ok_and(|found| found.is_some())
        );
        assert_eq!(commands.len(), 2);
    }

    #[test]
    fn an_expired_start_is_registered_without_an_operation() {
        let mut commands = Commands::new();
        let token = start_token("controller-1", "cmd.start-1", "Spiega");
        let mut start = start_of("cmd.start-1", "Spiega");
        start.expires_at_unix_ms = Some(500);
        let outcome = commands
            .receive_start(&token, start, 1_000)
            .expect("scadenza registrata");
        assert_eq!(outcome.receipt.state, CommandState::Expired);
        assert_eq!(
            outcome.receipt.error.as_ref().map(|error| error.code),
            Some(ErrorCode::RequestExpired)
        );
        assert!(outcome.receipt.session_id.is_none());
        assert_eq!(outcome.events[0].name(), "expired");
    }

    #[test]
    fn a_start_replays_and_the_decision_document_does_not_change() {
        let mut live = Commands::new();
        let token = start_token("controller-1", "cmd.start-1", "Spiega cosa cambia");
        let mut journaled = vec![
            live.receive_start(&token, start_of("cmd.start-1", "Spiega cosa cambia"), 1_000)
                .expect("accettato")
                .events
                .remove(0),
        ];
        journaled.push(
            live.mark_dispatched(
                &command_id("cmd.start-1"),
                "totum.op.cmd.start-1".parse().expect("operazione"),
            )
            .expect("consegnato"),
        );
        journaled.push(
            live.mark_start_resolved(
                &command_id("cmd.start-1"),
                Some("totum.session.7".parse().expect("sessione")),
                SessionStartOutcome::Started,
            )
            .expect("esito"),
        );
        // Un secondo avvio, concluso come incerto senza sessione.
        journaled.extend(
            live.receive_start(
                &start_token("controller-2", "cmd.start-2", "Altro"),
                start_of("cmd.start-2", "Altro"),
                1_000,
            )
            .expect("accettato")
            .events,
        );
        journaled.push(
            live.mark_dispatched(
                &command_id("cmd.start-2"),
                "totum.op.cmd.start-2".parse().expect("operazione"),
            )
            .expect("consegnato"),
        );
        journaled.push(
            live.mark_start_resolved(
                &command_id("cmd.start-2"),
                None,
                SessionStartOutcome::OutcomeUnknown {
                    reason: UnknownOutcomeReason::RuntimeUnobservable,
                },
            )
            .expect("incerto"),
        );

        let mut replayed = Commands::new();
        let mut texts = Vec::new();
        for event in &journaled {
            let payload = encode(event).expect("codifica");
            texts.push(String::from_utf8(payload.clone()).expect("documento UTF-8"));
            match decode(&payload).expect("decodifica") {
                Decoded::Event(event) => replayed.apply(&event).expect("replay"),
                Decoded::Foreign => panic!("un evento proprio è stato ignorato"),
            }
        }
        assert_eq!(replayed, live);
        // Nel journal non c'è il prompt: resta il suo digest.
        let digest = prompt_digest("Spiega cosa cambia");
        let document: serde_json::Value = serde_json::from_str(&texts[0]).expect("documento JSON");
        assert_eq!(
            document["event"]["submission"]["promptDigest"],
            json_digest(&digest)
        );
        assert_eq!(document["event"]["submission"]["productId"], "gemini-cli");
        assert!(document["event"]["submission"].get("prompt").is_none());
        for text in &texts {
            assert!(
                !text.contains("Spiega") && !text.contains("Altro"),
                "{text}"
            );
        }
        let resolved: serde_json::Value = serde_json::from_str(&texts[2]).expect("documento JSON");
        assert_eq!(resolved["event"]["kind"], "startResolved");
        assert_eq!(resolved["event"]["sessionId"], "totum.session.7");
        assert_eq!(resolved["event"]["outcome"]["outcome"], "started");
        let uncertain: serde_json::Value = serde_json::from_str(&texts[5]).expect("documento JSON");
        assert!(uncertain["event"].get("sessionId").is_none());
        assert_eq!(
            uncertain["event"]["outcome"]["reason"],
            "runtimeUnobservable"
        );

        // La riconciliazione chiude ciò che era rimasto in corso.
        let mut pending = Commands::new();
        pending
            .receive_start(
                &start_token("controller-1", "cmd.start-3", "Spiega"),
                start_of("cmd.start-3", "Spiega"),
                1_000,
            )
            .expect("accettato");
        delivered(&mut pending, "cmd.start-3");
        assert!(pending.start_in_course("controller-1"));
        assert_eq!(pending.reconcile().expect("riconciliazione").len(), 1);
        assert_eq!(
            pending
                .get(&command_id("cmd.start-3"))
                .map(|record| record.state()),
            Some(CommandState::OutcomeUnknown)
        );
        assert!(!pending.start_in_course("controller-1"));
    }

    /// Un'azione come la scrive `serde_json`: gli identificativi opachi
    /// viaggiano come testo.
    fn json_digest(digest: &ActionDigest) -> serde_json::Value {
        serde_json::Value::String(digest.as_str().to_owned())
    }
}
