//! Ciclo di vita delle richieste e persistenza nel journal (D8-P3).
//!
//! Il modulo tiene lo stato delle richieste approvate o risposte dai
//! controller e lo scrive nel journal di D4 come documento versionato. Ogni
//! transizione passa da un evento: la prima decisione valida vince, una
//! decisione successiva riceve lo stato corrente, una revisione diversa o
//! un'impronta diversa sono rifiutate e non esiste doppia esecuzione. Un
//! esito comunicato dal runtime chiude la richiesta anche senza una decisione
//! remota, perché la decisione umana presa localmente vince.
//!
//! Il journal è condiviso con gli eventi del registry D7: ogni documento porta
//! il proprio dominio e il replay applica soltanto quelli del dominio
//! `requests`, ignorando gli altri. Il binario residente non espone queste
//! operazioni e il modulo non parla il protocollo. Dal M2.2 è l'hub
//! ([`crate::hub`]) a guidare le transizioni a partire dai messaggi
//! dell'adapter; l'esito comunicato dal runtime è il tipo del contratto.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use totum_contract::ids::{RequestId, SessionId};
use totum_contract::surface_b::{ActionDigest, RequestDescriptor, RequestKind, RequestState};
use totum_contract::surface_c::RequestResolution;

use crate::journal::{Journal, JournalError, Position};

/// Dominio del documento nel journal condiviso.
pub const DOMAIN: &str = "requests";

/// Stesso limite dei record del journal.
pub const MAX_EVENT_BYTES: usize = 64 * 1024;

const SCHEMA_VERSION: u32 = 1;
const REPLAY_PAGE: usize = 16;

/// Chiave di una richiesta: sessione Totum e identificativo del runtime.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestKey {
    pub session_id: SessionId,
    pub request_id: RequestId,
}

impl RequestKey {
    pub fn new(session_id: SessionId, request_id: RequestId) -> Self {
        Self {
            session_id,
            request_id,
        }
    }
}

/// Decisione registrata per una richiesta, senza identità né grant: quelli
/// sono stati verificati prima dall'authorizer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Decision {
    Approve {
        digest: ActionDigest,
    },
    Reject {
        digest: ActionDigest,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Reply {
        digest: ActionDigest,
        text: String,
    },
}

impl Decision {
    /// Impronta dell'azione su cui verte la decisione.
    pub fn digest(&self) -> &ActionDigest {
        match self {
            Self::Approve { digest } | Self::Reject { digest, .. } | Self::Reply { digest, .. } => {
                digest
            }
        }
    }

    /// Tipo di richiesta che la decisione soddisfa.
    pub fn kind(&self) -> RequestKind {
        match self {
            Self::Approve { .. } | Self::Reject { .. } => RequestKind::Approval,
            Self::Reply { .. } => RequestKind::Input,
        }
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
pub enum RequestEvent {
    Opened {
        descriptor: RequestDescriptor,
    },
    Decided {
        session_id: SessionId,
        request_id: RequestId,
        revision: u64,
        decision: Decision,
    },
    DeliveryFailed {
        session_id: SessionId,
        request_id: RequestId,
        revision: u64,
    },
    Applied {
        session_id: SessionId,
        request_id: RequestId,
    },
    OutcomeUnknown {
        session_id: SessionId,
        request_id: RequestId,
    },
    ResolvedByRuntime {
        session_id: SessionId,
        request_id: RequestId,
        /// Esito comunicato dal runtime: il tipo del contratto, con gli stessi
        /// valori wire che D8 scriveva nel journal.
        resolution: RequestResolution,
    },
    Expired {
        session_id: SessionId,
        request_id: RequestId,
    },
}

impl RequestEvent {
    /// Chiave della richiesta a cui la transizione si riferisce.
    pub fn key(&self) -> RequestKey {
        let (session_id, request_id) = match self {
            Self::Opened { descriptor } => {
                (descriptor.session_id.clone(), descriptor.request_id.clone())
            }
            Self::Decided {
                session_id,
                request_id,
                ..
            }
            | Self::DeliveryFailed {
                session_id,
                request_id,
                ..
            }
            | Self::Applied {
                session_id,
                request_id,
            }
            | Self::OutcomeUnknown {
                session_id,
                request_id,
            }
            | Self::ResolvedByRuntime {
                session_id,
                request_id,
                ..
            }
            | Self::Expired {
                session_id,
                request_id,
            } => (session_id.clone(), request_id.clone()),
        };
        RequestKey::new(session_id, request_id)
    }

    fn name(&self) -> &'static str {
        match self {
            Self::Opened { .. } => "opened",
            Self::Decided { .. } => "decided",
            Self::DeliveryFailed { .. } => "deliveryFailed",
            Self::Applied { .. } => "applied",
            Self::OutcomeUnknown { .. } => "outcomeUnknown",
            Self::ResolvedByRuntime { .. } => "resolvedByRuntime",
            Self::Expired { .. } => "expired",
        }
    }
}

/// Stato corrente di una richiesta nel ciclo di vita dell'hub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestRecord {
    descriptor: RequestDescriptor,
    state: RequestState,
    revision: u64,
    decision: Option<Decision>,
}

impl RequestRecord {
    /// Descrizione destinata al controller, con la classificazione dell'hub.
    pub fn descriptor(&self) -> &RequestDescriptor {
        &self.descriptor
    }

    /// Stato corrente.
    pub fn state(&self) -> RequestState {
        self.state
    }

    /// Revisione corrente della richiesta: cresce quando una consegna fallisce.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Ultima decisione registrata, finché la richiesta non si chiude.
    pub fn decision(&self) -> Option<&Decision> {
        self.decision.as_ref()
    }

    /// Vero se la richiesta attende ancora una decisione: è l'unico caso in
    /// cui una decisione remota può essere registrata.
    pub fn is_decidable(&self) -> bool {
        matches!(
            self.state,
            RequestState::Pending | RequestState::DeliveryFailed
        )
    }

    /// La richiesta non è più decidibile e la riconciliazione non la chiude
    /// una seconda volta: solo un esito incerto può ancora diventare
    /// `applied`, quando l'adapter ne osserva l'effetto (C2).
    pub fn is_concluded(&self) -> bool {
        matches!(
            self.state,
            RequestState::Applied | RequestState::OutcomeUnknown | RequestState::Expired
        )
    }
}

/// Rifiuto del ciclo di vita. Non è un errore applicativo del protocollo.
#[derive(Debug)]
pub enum RequestError {
    /// La richiesta non è nota.
    UnknownRequest,
    /// La richiesta è già decisa, chiusa o scaduta; lo stato corrente è quello
    /// da mostrare.
    AlreadyResolved {
        state: RequestState,
    },
    /// La revisione indicata non è quella corrente.
    StaleRevision {
        expected: u64,
        found: u64,
    },
    /// L'impronta non è quella dell'azione della richiesta.
    DigestMismatch,
    /// La decisione non corrisponde al tipo di richiesta.
    KindMismatch {
        expected: RequestKind,
        found: RequestKind,
    },
    /// La richiesta esiste già.
    DuplicateRequest,
    /// La revisione non può crescere oltre il massimo.
    RevisionOverflow,
    /// Transizione non ammessa dallo stato corrente.
    InvalidTransition {
        state: RequestState,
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
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownRequest => formatter.write_str("richiesta sconosciuta"),
            Self::AlreadyResolved { state } => {
                write!(formatter, "richiesta già risolta nello stato {state:?}")
            }
            Self::StaleRevision { expected, found } => {
                write!(
                    formatter,
                    "revisione {found} diversa da quella corrente {expected}"
                )
            }
            Self::DigestMismatch => {
                formatter.write_str("impronta diversa da quella della richiesta")
            }
            Self::KindMismatch { expected, found } => {
                write!(
                    formatter,
                    "decisione di tipo {found:?} per una richiesta {expected:?}"
                )
            }
            Self::DuplicateRequest => formatter.write_str("richiesta già aperta"),
            Self::RevisionOverflow => formatter.write_str("revisione oltre il massimo"),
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
        }
    }
}

impl std::error::Error for RequestError {}

impl From<JournalError> for RequestError {
    fn from(error: JournalError) -> Self {
        Self::Journal(error)
    }
}

/// Esito della decodifica di un record: un evento del dominio `requests`
/// oppure un documento di un altro dominio, da ignorare.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decoded {
    Event(RequestEvent),
    Foreign,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Document {
    domain: String,
    schema_version: u32,
    event: RequestEvent,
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

/// Codifica un evento per il journal.
pub fn encode(event: &RequestEvent) -> Result<Vec<u8>, RequestError> {
    let payload = serde_json::to_vec(&Document {
        domain: DOMAIN.to_owned(),
        schema_version: SCHEMA_VERSION,
        event: event.clone(),
    })
    .map_err(|error| RequestError::Encode(error.to_string()))?;
    if payload.len() > MAX_EVENT_BYTES {
        return Err(RequestError::TooLarge {
            found: payload.len(),
            limit: MAX_EVENT_BYTES,
        });
    }
    Ok(payload)
}

/// Decodifica un record del journal. Un documento di un altro dominio, o
/// senza dominio (gli eventi del registry), produce [`Decoded::Foreign`].
pub fn decode(payload: &[u8]) -> Result<Decoded, RequestError> {
    if payload.len() > MAX_EVENT_BYTES {
        return Err(RequestError::TooLarge {
            found: payload.len(),
            limit: MAX_EVENT_BYTES,
        });
    }
    let probe: HeaderProbe =
        serde_json::from_slice(payload).map_err(|error| RequestError::Decode(error.to_string()))?;
    if probe.domain != DOMAIN {
        return Ok(Decoded::Foreign);
    }
    if probe.schema_version != SCHEMA_VERSION {
        return Err(RequestError::UnsupportedSchema {
            found: probe.schema_version,
        });
    }
    let document: Document =
        serde_json::from_slice(payload).map_err(|error| RequestError::Decode(error.to_string()))?;
    Ok(Decoded::Event(document.event))
}

/// Scrive l'evento nel journal e restituisce la sequenza assegnata.
pub fn append(journal: &mut Journal, event: &RequestEvent) -> Result<u64, RequestError> {
    let payload = encode(event)?;
    let range = journal.append(&[payload.as_slice()])?;
    Ok(*range.start())
}

/// Ricostruisce lo stato delle richieste leggendo il journal dalla posizione
/// più bassa conservata. I documenti di altri domini vengono ignorati; un
/// evento del proprio dominio non applicabile interrompe il replay senza
/// inventare stato.
pub fn replay(journal: &Journal, requests: &mut Requests) -> Result<(), RequestError> {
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
                requests.apply(&event)?;
            }
            position.seq = event.sequence;
        }
        high_water = page.high_water;
    }
    Ok(())
}

/// Insieme delle richieste note, per sessione e identificativo del runtime.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Requests {
    records: BTreeMap<RequestKey, RequestRecord>,
}

impl Requests {
    pub fn new() -> Self {
        Self::default()
    }

    /// Richiesta per chiave, se nota.
    pub fn get(&self, key: &RequestKey) -> Option<&RequestRecord> {
        self.records.get(key)
    }

    /// Tutte le richieste note, in ordine di chiave.
    pub fn iter(&self) -> impl Iterator<Item = (&RequestKey, &RequestRecord)> {
        self.records.iter()
    }

    /// Numero di richieste note, chiuse comprese.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Vero se non c'è alcuna richiesta.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Apre una richiesta ammessa dall'authorizer. Una chiave già presente è
    /// un rifiuto: non esistono due aperture della stessa richiesta.
    pub fn open(&mut self, descriptor: RequestDescriptor) -> Result<RequestEvent, RequestError> {
        let event = RequestEvent::Opened { descriptor };
        self.apply(&event)?;
        Ok(event)
    }

    /// Registra la prima decisione valida. Restituisce l'evento da journalare.
    pub fn decide(
        &mut self,
        key: &RequestKey,
        revision: u64,
        decision: Decision,
    ) -> Result<RequestEvent, RequestError> {
        let event = RequestEvent::Decided {
            session_id: key.session_id.clone(),
            request_id: key.request_id.clone(),
            revision,
            decision,
        };
        self.apply(&event)?;
        Ok(event)
    }

    /// Registra che la decisione non è stata consegnata al runtime. La
    /// richiesta torna decibile con una revisione nuova.
    pub fn mark_delivery_failed(&mut self, key: &RequestKey) -> Result<RequestEvent, RequestError> {
        let record = self.records.get(key).ok_or(RequestError::UnknownRequest)?;
        if record.state != RequestState::Decided {
            return Err(RequestError::InvalidTransition {
                state: record.state,
                event: "deliveryFailed",
            });
        }
        let revision = record
            .revision
            .checked_add(1)
            .ok_or(RequestError::RevisionOverflow)?;
        let event = RequestEvent::DeliveryFailed {
            session_id: key.session_id.clone(),
            request_id: key.request_id.clone(),
            revision,
        };
        self.apply(&event)?;
        Ok(event)
    }

    /// Registra l'esito confermato o osservato dall'adapter.
    pub fn mark_applied(&mut self, key: &RequestKey) -> Result<RequestEvent, RequestError> {
        let event = RequestEvent::Applied {
            session_id: key.session_id.clone(),
            request_id: key.request_id.clone(),
        };
        self.apply(&event)?;
        Ok(event)
    }

    /// Registra che l'hub non può stabilire l'esito; non è un fallimento.
    pub fn mark_outcome_unknown(&mut self, key: &RequestKey) -> Result<RequestEvent, RequestError> {
        let event = RequestEvent::OutcomeUnknown {
            session_id: key.session_id.clone(),
            request_id: key.request_id.clone(),
        };
        self.apply(&event)?;
        Ok(event)
    }

    /// Chiude una richiesta con l'esito comunicato dal runtime. La decisione
    /// presa localmente vince anche su una richiesta ancora pendente.
    ///
    /// Una richiesta già chiusa con esito incerto passa ad `applied` quando il
    /// runtime mostra l'effetto che l'hub non aveva potuto osservare; ogni
    /// altra chiusura, e un esito incerto ribadito tale, sono rifiutati.
    pub fn resolve_by_runtime(
        &mut self,
        key: &RequestKey,
        resolution: RequestResolution,
    ) -> Result<RequestEvent, RequestError> {
        let event = RequestEvent::ResolvedByRuntime {
            session_id: key.session_id.clone(),
            request_id: key.request_id.clone(),
            resolution,
        };
        self.apply(&event)?;
        Ok(event)
    }

    /// Chiude le richieste ancora decidibili che hanno raggiunto la scadenza.
    /// Restituisce gli eventi da journalare, in ordine di chiave.
    pub fn expire(&mut self, now_unix_ms: u64) -> Vec<RequestEvent> {
        let expired: Vec<RequestKey> = self
            .records
            .iter()
            .filter(|(_, record)| {
                record.is_decidable()
                    && record
                        .descriptor
                        .expires_at_unix_ms
                        .is_some_and(|expires| expires <= now_unix_ms)
            })
            .map(|(key, _)| key.clone())
            .collect();
        let mut events = Vec::with_capacity(expired.len());
        for key in expired {
            let event = RequestEvent::Expired {
                session_id: key.session_id.clone(),
                request_id: key.request_id.clone(),
            };
            if self.apply(&event).is_ok() {
                events.push(event);
            }
        }
        events
    }

    /// Applica un evento, con i controlli di transizione. È il percorso del
    /// replay e il punto unico di mutazione.
    pub fn apply(&mut self, event: &RequestEvent) -> Result<(), RequestError> {
        let key = event.key();
        match event {
            RequestEvent::Opened { descriptor } => {
                if self.records.contains_key(&key) {
                    return Err(RequestError::DuplicateRequest);
                }
                if descriptor.session_id != key.session_id
                    || descriptor.request_id != key.request_id
                {
                    return Err(RequestError::InvalidTransition {
                        state: RequestState::Pending,
                        event: event.name(),
                    });
                }
                self.records.insert(
                    key,
                    RequestRecord {
                        descriptor: descriptor.clone(),
                        state: RequestState::Pending,
                        revision: descriptor.session_revision,
                        decision: None,
                    },
                );
                Ok(())
            }
            RequestEvent::Decided {
                revision, decision, ..
            } => {
                let record = self
                    .records
                    .get_mut(&key)
                    .ok_or(RequestError::UnknownRequest)?;
                if !record.is_decidable() {
                    return Err(RequestError::AlreadyResolved {
                        state: record.state,
                    });
                }
                if *revision != record.revision {
                    return Err(RequestError::StaleRevision {
                        expected: record.revision,
                        found: *revision,
                    });
                }
                if decision.digest() != &record.descriptor.action.digest {
                    return Err(RequestError::DigestMismatch);
                }
                if decision.kind() != record.descriptor.kind {
                    return Err(RequestError::KindMismatch {
                        expected: record.descriptor.kind,
                        found: decision.kind(),
                    });
                }
                record.state = RequestState::Decided;
                record.decision = Some(decision.clone());
                Ok(())
            }
            RequestEvent::DeliveryFailed { revision, .. } => {
                let record = self
                    .records
                    .get_mut(&key)
                    .ok_or(RequestError::UnknownRequest)?;
                if record.state != RequestState::Decided {
                    return Err(RequestError::InvalidTransition {
                        state: record.state,
                        event: event.name(),
                    });
                }
                let expected = record
                    .revision
                    .checked_add(1)
                    .ok_or(RequestError::RevisionOverflow)?;
                if *revision != expected {
                    return Err(RequestError::StaleRevision {
                        expected,
                        found: *revision,
                    });
                }
                record.state = RequestState::DeliveryFailed;
                record.revision = *revision;
                Ok(())
            }
            RequestEvent::Applied { .. } => {
                let record = self
                    .records
                    .get_mut(&key)
                    .ok_or(RequestError::UnknownRequest)?;
                if record.state != RequestState::Decided {
                    return Err(RequestError::InvalidTransition {
                        state: record.state,
                        event: event.name(),
                    });
                }
                record.state = RequestState::Applied;
                Ok(())
            }
            RequestEvent::OutcomeUnknown { .. } => {
                let record = self
                    .records
                    .get_mut(&key)
                    .ok_or(RequestError::UnknownRequest)?;
                // Ogni richiesta non conclusa può diventare incerta: una
                // aperta e mai decisa (C4) o una consegna fallita non hanno
                // più una strada, e la riconciliazione all'avvio lo registra.
                if !matches!(
                    record.state,
                    RequestState::Pending | RequestState::Decided | RequestState::DeliveryFailed
                ) {
                    return Err(RequestError::InvalidTransition {
                        state: record.state,
                        event: event.name(),
                    });
                }
                record.state = RequestState::OutcomeUnknown;
                Ok(())
            }
            RequestEvent::ResolvedByRuntime { resolution, .. } => {
                let record = self
                    .records
                    .get_mut(&key)
                    .ok_or(RequestError::UnknownRequest)?;
                // Un esito incerto si corregge soltanto in `applied`: il
                // runtime ha mostrato l'effetto che l'hub non aveva potuto
                // osservare. Nessun'altra chiusura si riapre, e un esito
                // incerto non si ribadisce tale.
                let observed = record.state == RequestState::OutcomeUnknown
                    && *resolution == RequestResolution::Applied;
                if !record.is_decidable() && record.state != RequestState::Decided && !observed {
                    return Err(RequestError::AlreadyResolved {
                        state: record.state,
                    });
                }
                record.state = match resolution {
                    RequestResolution::Applied => RequestState::Applied,
                    RequestResolution::OutcomeUnknown => RequestState::OutcomeUnknown,
                };
                Ok(())
            }
            RequestEvent::Expired { .. } => {
                let record = self
                    .records
                    .get_mut(&key)
                    .ok_or(RequestError::UnknownRequest)?;
                if !record.is_decidable() {
                    return Err(RequestError::InvalidTransition {
                        state: record.state,
                        event: event.name(),
                    });
                }
                record.state = RequestState::Expired;
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use totum_contract::surface_b::ActionDigest;

    fn digest(value: &str) -> ActionDigest {
        value.parse().expect("impronta sintetica")
    }

    fn key() -> RequestKey {
        RequestKey::new(
            "session-1".parse().expect("sessione"),
            "request-1".parse().expect("richiesta"),
        )
    }

    fn descriptor(kind: RequestKind, revision: u64, expires: Option<u64>) -> RequestDescriptor {
        RequestDescriptor {
            request_id: "request-1".parse().expect("richiesta"),
            session_id: "session-1".parse().expect("sessione"),
            session_revision: revision,
            kind,
            action: totum_contract::surface_b::StructuredAction {
                description: "Run the project test suite".to_owned(),
                digest: digest("0123456789abcdef0123456789abcdef"),
            },
            explanation: None,
            expires_at_unix_ms: expires,
            risk: totum_contract::surface_b::RiskClass::High,
            risk_basis: totum_contract::surface_b::RiskBasis::Absent,
            reported_risk: None,
        }
    }

    fn named(request_id: &str, expires: Option<u64>) -> RequestDescriptor {
        let mut descriptor = descriptor(RequestKind::Approval, 1, expires);
        descriptor.request_id = request_id.parse().expect("richiesta");
        descriptor
    }

    fn named_key(request_id: &str) -> RequestKey {
        RequestKey::new(
            "session-1".parse().expect("sessione"),
            request_id.parse().expect("richiesta"),
        )
    }

    fn approve() -> Decision {
        Decision::Approve {
            digest: digest("0123456789abcdef0123456789abcdef"),
        }
    }

    fn reply() -> Decision {
        Decision::Reply {
            digest: digest("0123456789abcdef0123456789abcdef"),
            text: "use the staging branch".to_owned(),
        }
    }

    #[test]
    fn a_new_request_is_pending_and_decidable() {
        let mut requests = Requests::new();
        requests
            .open(descriptor(RequestKind::Approval, 3, None))
            .expect("apertura");
        let record = requests.get(&key()).expect("richiesta nota");
        assert_eq!(record.state(), RequestState::Pending);
        assert_eq!(record.revision(), 3);
        assert_eq!(record.decision(), None);
        assert_eq!(requests.len(), 1);
    }

    #[test]
    fn the_first_valid_decision_wins() {
        let mut requests = Requests::new();
        requests
            .open(descriptor(RequestKind::Approval, 1, None))
            .expect("apertura");
        requests.decide(&key(), 1, approve()).expect("decisione");
        let record = requests.get(&key()).expect("richiesta nota");
        assert_eq!(record.state(), RequestState::Decided);
        assert_eq!(record.decision(), Some(&approve()));

        assert!(matches!(
            requests.decide(&key(), 1, approve()),
            Err(RequestError::AlreadyResolved {
                state: RequestState::Decided
            })
        ));
    }

    #[test]
    fn a_different_digest_is_refused_without_a_transition() {
        let mut requests = Requests::new();
        requests
            .open(descriptor(RequestKind::Approval, 1, None))
            .expect("apertura");
        let other = Decision::Approve {
            digest: digest("fedcba9876543210fedcba9876543210"),
        };
        assert!(matches!(
            requests.decide(&key(), 1, other),
            Err(RequestError::DigestMismatch)
        ));
        assert_eq!(
            requests.get(&key()).expect("richiesta nota").state(),
            RequestState::Pending
        );
    }

    #[test]
    fn a_stale_revision_is_refused() {
        let mut requests = Requests::new();
        requests
            .open(descriptor(RequestKind::Approval, 3, None))
            .expect("apertura");
        assert!(matches!(
            requests.decide(&key(), 2, approve()),
            Err(RequestError::StaleRevision {
                expected: 3,
                found: 2
            })
        ));
    }

    #[test]
    fn the_decision_kind_must_match_the_request_kind() {
        let mut requests = Requests::new();
        requests
            .open(descriptor(RequestKind::Approval, 1, None))
            .expect("apertura");
        assert!(matches!(
            requests.decide(&key(), 1, reply()),
            Err(RequestError::KindMismatch {
                expected: RequestKind::Approval,
                found: RequestKind::Input
            })
        ));
    }

    #[test]
    fn an_input_reply_decides_the_request() {
        let mut requests = Requests::new();
        requests
            .open(descriptor(RequestKind::Input, 1, None))
            .expect("apertura");
        requests.decide(&key(), 1, reply()).expect("risposta");
        assert_eq!(
            requests.get(&key()).expect("richiesta nota").decision(),
            Some(&reply())
        );
    }

    #[test]
    fn a_delivery_failure_reopens_with_a_new_revision() {
        let mut requests = Requests::new();
        requests
            .open(descriptor(RequestKind::Approval, 1, None))
            .expect("apertura");
        requests.decide(&key(), 1, approve()).expect("decisione");
        requests
            .mark_delivery_failed(&key())
            .expect("consegna fallita");
        let record = requests.get(&key()).expect("richiesta nota");
        assert_eq!(record.state(), RequestState::DeliveryFailed);
        assert_eq!(record.revision(), 2);

        assert!(matches!(
            requests.decide(&key(), 1, approve()),
            Err(RequestError::StaleRevision {
                expected: 2,
                found: 1
            })
        ));
        requests
            .decide(&key(), 2, approve())
            .expect("nuova decisione");
        assert_eq!(
            requests.get(&key()).expect("richiesta nota").state(),
            RequestState::Decided
        );
    }

    #[test]
    fn an_application_outcome_closes_the_request() {
        let mut requests = Requests::new();
        requests
            .open(descriptor(RequestKind::Approval, 1, None))
            .expect("apertura");
        requests.decide(&key(), 1, approve()).expect("decisione");
        requests.mark_applied(&key()).expect("applicata");
        assert_eq!(
            requests.get(&key()).expect("richiesta nota").state(),
            RequestState::Applied
        );
        assert!(matches!(
            requests.mark_applied(&key()),
            Err(RequestError::InvalidTransition {
                state: RequestState::Applied,
                event: "applied"
            })
        ));
    }

    #[test]
    fn an_uncertain_outcome_is_not_a_failure() {
        let mut requests = Requests::new();
        requests
            .open(descriptor(RequestKind::Approval, 1, None))
            .expect("apertura");
        requests.decide(&key(), 1, approve()).expect("decisione");
        requests
            .mark_outcome_unknown(&key())
            .expect("esito incerto");
        assert_eq!(
            requests.get(&key()).expect("richiesta nota").state(),
            RequestState::OutcomeUnknown
        );
    }

    #[test]
    fn the_runtime_resolution_closes_a_pending_request() {
        let mut requests = Requests::new();
        requests
            .open(descriptor(RequestKind::Approval, 1, None))
            .expect("apertura");
        requests
            .resolve_by_runtime(&key(), RequestResolution::Applied)
            .expect("esito del runtime");
        assert_eq!(
            requests.get(&key()).expect("richiesta nota").state(),
            RequestState::Applied
        );
        assert!(matches!(
            requests.resolve_by_runtime(&key(), RequestResolution::Applied),
            Err(RequestError::AlreadyResolved {
                state: RequestState::Applied
            })
        ));
    }

    #[test]
    fn an_uncertain_outcome_becomes_applied_when_the_runtime_shows_the_effect() {
        let mut requests = Requests::new();
        requests
            .open(descriptor(RequestKind::Approval, 1, None))
            .expect("apertura");
        requests.decide(&key(), 1, approve()).expect("decisione");
        requests
            .mark_outcome_unknown(&key())
            .expect("esito incerto");
        requests
            .resolve_by_runtime(&key(), RequestResolution::Applied)
            .expect("effetto osservato");
        assert_eq!(
            requests.get(&key()).expect("richiesta nota").state(),
            RequestState::Applied
        );

        // Una volta applicata non si chiude una seconda volta.
        assert!(matches!(
            requests.resolve_by_runtime(&key(), RequestResolution::OutcomeUnknown),
            Err(RequestError::AlreadyResolved {
                state: RequestState::Applied
            })
        ));
    }

    #[test]
    fn an_uncertain_outcome_is_not_repeated_and_no_other_closure_reopens() {
        let mut requests = Requests::new();
        requests
            .open(descriptor(RequestKind::Approval, 1, None))
            .expect("apertura");
        requests.decide(&key(), 1, approve()).expect("decisione");
        requests
            .mark_outcome_unknown(&key())
            .expect("esito incerto");
        assert!(matches!(
            requests.resolve_by_runtime(&key(), RequestResolution::OutcomeUnknown),
            Err(RequestError::AlreadyResolved {
                state: RequestState::OutcomeUnknown
            })
        ));

        // Una richiesta scaduta non si riapre con un esito del runtime.
        let mut expired = Requests::new();
        expired
            .open(descriptor(RequestKind::Approval, 1, Some(1_000)))
            .expect("apertura");
        expired.expire(1_000);
        assert!(matches!(
            expired.resolve_by_runtime(&key(), RequestResolution::Applied),
            Err(RequestError::AlreadyResolved {
                state: RequestState::Expired
            })
        ));
    }

    #[test]
    fn expiry_closes_only_decidable_requests() {
        let mut requests = Requests::new();
        requests
            .open(descriptor(RequestKind::Approval, 1, Some(1_000)))
            .expect("apertura");
        let other = RequestKey::new(
            "session-1".parse().expect("sessione"),
            "request-2".parse().expect("richiesta"),
        );
        let mut second = descriptor(RequestKind::Approval, 1, Some(1_000));
        second.request_id = "request-2".parse().expect("richiesta");
        requests.open(second).expect("apertura");
        requests.decide(&other, 1, approve()).expect("decisione");

        let events = requests.expire(1_000);
        assert_eq!(events.len(), 1);
        assert_eq!(
            requests.get(&key()).expect("richiesta nota").state(),
            RequestState::Expired
        );
        assert_eq!(
            requests.get(&other).expect("richiesta nota").state(),
            RequestState::Decided
        );
        assert!(matches!(
            requests.decide(&key(), 1, approve()),
            Err(RequestError::AlreadyResolved {
                state: RequestState::Expired
            })
        ));
    }

    #[test]
    fn events_round_trip_with_a_domain_and_a_bounded_size() {
        let event = RequestEvent::Opened {
            descriptor: descriptor(RequestKind::Approval, 1, None),
        };
        let encoded = encode(&event).expect("codifica");
        assert!(encoded.len() <= MAX_EVENT_BYTES);
        assert_eq!(decode(&encoded).expect("decodifica"), Decoded::Event(event));

        let registry = br#"{"domain":"registry","schemaVersion":1,"event":{"kind":"session"}}"#;
        assert_eq!(
            decode(registry).expect("documento estraneo"),
            Decoded::Foreign
        );
        let legacy = br#"{"schemaVersion":1,"event":null}"#;
        assert_eq!(
            decode(legacy).expect("documento senza dominio"),
            Decoded::Foreign
        );
    }

    #[test]
    fn a_runtime_resolution_keeps_the_wire_values_written_by_d8() {
        // Il tipo del contratto (M2.1) sostituisce quello del daemon senza
        // cambiare il journal: un documento scritto da D8 si rilegge tale e
        // quale e uno nuovo si scrive con gli stessi nomi.
        let written_by_d8 = br#"{"domain":"requests","schemaVersion":1,"event":{"kind":"resolvedByRuntime","sessionId":"session-1","requestId":"request-1","resolution":"outcomeUnknown"}}"#;
        let expected = RequestEvent::ResolvedByRuntime {
            session_id: "session-1".parse().expect("sessione"),
            request_id: "request-1".parse().expect("richiesta"),
            resolution: RequestResolution::OutcomeUnknown,
        };
        assert_eq!(
            decode(written_by_d8).expect("documento di D8"),
            Decoded::Event(expected.clone())
        );
        let encoded = encode(&expected).expect("codifica");
        let document: serde_json::Value = serde_json::from_slice(&encoded).expect("JSON");
        assert_eq!(
            document["event"]["resolution"],
            serde_json::json!("outcomeUnknown")
        );
        assert_eq!(document["schemaVersion"], serde_json::json!(1));
    }

    #[test]
    fn a_future_schema_is_refused() {
        let payload = br#"{"domain":"requests","schemaVersion":2,"event":null}"#;
        assert!(matches!(
            decode(payload),
            Err(RequestError::UnsupportedSchema { found: 2 })
        ));
    }

    #[test]
    fn an_oversized_payload_is_refused_before_parsing() {
        let payload = vec![b'{'; MAX_EVENT_BYTES + 1];
        assert!(matches!(
            decode(&payload),
            Err(RequestError::TooLarge { .. })
        ));
    }

    #[test]
    fn replay_rebuilds_the_same_state() {
        let mut live = Requests::new();
        let mut journaled = vec![
            live.open(descriptor(RequestKind::Approval, 1, Some(5_000)))
                .expect("apertura"),
            live.decide(&key(), 1, approve()).expect("decisione"),
            live.mark_delivery_failed(&key()).expect("consegna fallita"),
            live.decide(&key(), 2, approve())
                .expect("seconda decisione"),
            live.mark_applied(&key()).expect("applicata"),
        ];
        journaled.extend(live.expire(10_000));

        let other = RequestKey::new(
            "session-2".parse().expect("sessione"),
            "request-9".parse().expect("richiesta"),
        );
        let mut another = descriptor(RequestKind::Input, 1, Some(100));
        another.request_id = other.request_id.clone();
        another.session_id = other.session_id.clone();
        journaled.push(live.open(another).expect("apertura"));
        journaled.extend(live.expire(100));

        let mut replayed = Requests::new();
        for event in &journaled {
            let payload = encode(event).expect("codifica");
            match decode(&payload).expect("decodifica") {
                Decoded::Event(event) => replayed.apply(&event).expect("replay"),
                Decoded::Foreign => panic!("un evento proprio è stato ignorato"),
            }
        }
        assert_eq!(replayed, live);
    }

    fn uncertain(request_id: &str) -> RequestEvent {
        let key = named_key(request_id);
        RequestEvent::OutcomeUnknown {
            session_id: key.session_id,
            request_id: key.request_id,
        }
    }

    #[test]
    fn an_uncertain_outcome_closes_a_request_that_is_not_concluded() {
        let mut pending = Requests::new();
        pending
            .open(named("request-pending", None))
            .expect("apertura");
        pending
            .apply(&uncertain("request-pending"))
            .expect("chiusura");
        assert_eq!(
            pending
                .get(&named_key("request-pending"))
                .expect("nota")
                .state(),
            RequestState::OutcomeUnknown
        );

        let mut failed = Requests::new();
        failed
            .open(named("request-failed", None))
            .expect("apertura");
        failed
            .decide(&named_key("request-failed"), 1, approve())
            .expect("decisione");
        failed
            .mark_delivery_failed(&named_key("request-failed"))
            .expect("consegna fallita");
        failed
            .apply(&uncertain("request-failed"))
            .expect("chiusura");
        assert_eq!(
            failed
                .get(&named_key("request-failed"))
                .expect("nota")
                .state(),
            RequestState::OutcomeUnknown
        );

        // Una richiesta decisa e non ancora applicata, quella di una vita
        // precedente che nessuno ha rimesso.
        let mut decided = Requests::new();
        decided
            .open(named("request-decided", None))
            .expect("apertura");
        decided
            .decide(&named_key("request-decided"), 1, approve())
            .expect("decisione");
        decided
            .apply(&uncertain("request-decided"))
            .expect("chiusura");
        assert_eq!(
            decided
                .get(&named_key("request-decided"))
                .expect("nota")
                .state(),
            RequestState::OutcomeUnknown
        );

        // Una richiesta già conclusa non diventa incerta.
        let mut applied = Requests::new();
        applied
            .open(named("request-applied", None))
            .expect("apertura");
        applied
            .decide(&named_key("request-applied"), 1, approve())
            .expect("decisione");
        applied
            .mark_applied(&named_key("request-applied"))
            .expect("applicata");
        assert!(matches!(
            applied.apply(&uncertain("request-applied")),
            Err(RequestError::InvalidTransition {
                state: RequestState::Applied,
                ..
            })
        ));
        let mut expired = Requests::new();
        expired
            .open(named("request-expired", Some(1_000)))
            .expect("apertura");
        expired.expire(2_000);
        assert!(matches!(
            expired.apply(&uncertain("request-expired")),
            Err(RequestError::InvalidTransition {
                state: RequestState::Expired,
                ..
            })
        ));
        let mut uncertain = Requests::new();
        uncertain
            .open(named("request-uncertain", None))
            .expect("apertura");
        uncertain
            .apply(&self::uncertain("request-uncertain"))
            .expect("chiusura");
        assert!(matches!(
            uncertain.apply(&self::uncertain("request-uncertain")),
            Err(RequestError::InvalidTransition {
                state: RequestState::OutcomeUnknown,
                ..
            })
        ));
    }

    #[test]
    fn replay_rebuilds_a_restarted_uncertain_outcome() {
        let mut live = Requests::new();
        let mut journaled = vec![
            live.open(named("request-pending", None)).expect("apertura"),
            live.open(named("request-decided", None)).expect("apertura"),
        ];
        journaled.push(
            live.decide(&named_key("request-decided"), 1, approve())
                .expect("decisione"),
        );
        for request_id in ["request-pending", "request-decided"] {
            journaled.push(
                live.mark_outcome_unknown(&named_key(request_id))
                    .expect("chiusura"),
            );
        }
        assert_eq!(
            live.get(&named_key("request-pending"))
                .expect("nota")
                .state(),
            RequestState::OutcomeUnknown
        );
        assert_eq!(
            live.get(&named_key("request-decided"))
                .expect("nota")
                .state(),
            RequestState::OutcomeUnknown
        );

        let mut replayed = Requests::new();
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
    fn replay_rebuilds_an_uncertain_outcome_that_becomes_applied() {
        let mut live = Requests::new();
        let journaled = vec![
            live.open(descriptor(RequestKind::Approval, 1, None))
                .expect("apertura"),
            live.decide(&key(), 1, approve()).expect("decisione"),
            live.mark_outcome_unknown(&key()).expect("esito incerto"),
            live.resolve_by_runtime(&key(), RequestResolution::Applied)
                .expect("effetto osservato"),
        ];

        let mut replayed = Requests::new();
        for event in &journaled {
            let payload = encode(event).expect("codifica");
            match decode(&payload).expect("decodifica") {
                Decoded::Event(event) => replayed.apply(&event).expect("replay"),
                Decoded::Foreign => panic!("un evento proprio è stato ignorato"),
            }
        }
        assert_eq!(replayed, live);
        assert_eq!(
            replayed.get(&key()).expect("richiesta nota").state(),
            RequestState::Applied
        );
    }
}
