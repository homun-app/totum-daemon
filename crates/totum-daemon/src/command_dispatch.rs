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
//! Il comando `stop` non ha un percorso di autorizzazione in questo
//! incremento: non esiste una richiesta su cui `authz` produca un token, e il
//! dispatcher lo rifiuta. Il modulo non apre canali, non conosce controller e
//! non è collegato al binario residente.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use totum_contract::error::{ErrorCode, ProtocolError};
use totum_contract::ids::{CommandId, OperationId, SessionId};
use totum_contract::surface_b::{
    CommandBody, CommandLookupOutcome, CommandLookupResult, CommandReceipt, CommandState,
    CommandSubmit,
};
use totum_contract::surface_c::{OperationBody, OperationOutcome, UnknownOutcomeReason};

use crate::adapter_host::{AdapterHost, HostError, OperationResolution};
use crate::authz::Authorization;
use crate::journal::{Journal, JournalError, Position};

/// Dominio del documento nel journal condiviso.
pub const DOMAIN: &str = "commands";

/// Stesso limite dei record del journal.
pub const MAX_EVENT_BYTES: usize = 64 * 1024;

const SCHEMA_VERSION: u32 = 1;
const REPLAY_PAGE: usize = 16;

/// Parte deduplicabile di un comando: ciò che l'hub ha registrato e confronta
/// quando lo stesso identificativo viene ripresentato.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Submission {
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

impl Submission {
    fn from_submit(submit: CommandSubmit) -> Self {
        Self {
            session_id: submit.session_id,
            expires_at_unix_ms: submit.expires_at_unix_ms,
            command: submit.command,
            controller_id: None,
        }
    }

    /// La stessa sottomissione a nome del controller indicato: è quella che il
    /// dispatcher journala e che confronta alla ripresentazione.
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
            | Self::Expired { command_id, .. } => command_id,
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

    fn receipt(&self, command_id: &CommandId) -> CommandReceipt {
        CommandReceipt {
            command_id: command_id.clone(),
            state: self.state,
            outcome: self.outcome.clone(),
            error: self.error.clone(),
            // La sessione nata da un avvio (N1) arriva con N3: fino ad allora
            // nessun comando dell'hub ne dichiara una.
            session_id: None,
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
            .filter(|record| record.submission.controller_id.as_deref() == Some(controller));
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

        if let Some(record) = self.records.get(&command_id) {
            if record.submission != submission {
                return Err(DispatchError::IdempotencyConflict);
            }
            if !submission.matches(authorization) {
                return Err(DispatchError::AuthorizationMismatch);
            }
            return Ok(ReceiveOutcome {
                receipt: record.receipt(&command_id),
                events: Vec::new(),
                idempotent: true,
            });
        }

        if matches!(submission.command, CommandBody::Stop) {
            return Err(DispatchError::UnsupportedStop);
        }
        if !submission.matches(authorization) {
            return Err(DispatchError::AuthorizationMismatch);
        }

        let event = if submission
            .expires_at_unix_ms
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
    let operation =
        operation_body(&record.submission.command).ok_or(DispatchError::UnsupportedStop)?;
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

    use crate::authz::{Authorizer, Grant, Policy, Provenance, RequestDraft};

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
        assert_eq!(submission.controller_id, None);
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
            submission: submission.of("controller-1"),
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
}
