//! Normalizzazione e persistenza degli eventi di dominio (D7).
//!
//! Ogni evento del registry viene scritto nel journal come documento JSON
//! versionato di al massimo 64 KiB, con lo stesso limite dei record del
//! journal. Il documento porta il dominio `registry`: il journal è condiviso
//! con altri domini (D8 usa `requests`) e il replay applica soltanto i
//! documenti propri. Il replay applica gli stessi eventi nell'ordine di
//! sequenza e ricostruisce il catalogo; un evento duplicato è già un no-op nel
//! registry.
//!
//! Le capability assenti di una sessione (M1) viaggiano nello snapshot come
//! `unavailableCapabilities`, senza cambiare `SCHEMA_VERSION`: è un'aggiunta
//! retrocompatibile in lettura. Un documento scritto prima di M1 non ha il
//! campo e si legge con una lista vuota; la lista vuota non viene scritta.
//!
//! Dal M2.3 (AD-030) una discovery che non cambia il catalogo non viene
//! scritta: il daemon residente la ripete a intervalli e il journal conserva
//! soltanto gli snapshot che hanno cambiato qualcosa. Il replay non cambia,
//! perché applicare uno snapshot che non ha cambiato nulla non cambiava nulla.
//!
//! La perdita di un adapter (M2.3) è il terzo evento del dominio,
//! `RegistryEvent::AdapterLost`, nello stesso documento e con lo stesso
//! schema: il replay la riapplica e un journal scritto prima di M2.3 si rilegge
//! senza migrazione.

use serde::{Deserialize, Serialize};

use crate::journal::{Journal, JournalError, Position};
use crate::registry::{Registry, RegistryError, RegistryEvent};

/// Dominio del documento nel journal condiviso.
pub const DOMAIN: &str = "registry";

/// Stesso limite dei record del journal.
pub const MAX_EVENT_BYTES: usize = 64 * 1024;
const SCHEMA_VERSION: u32 = 1;
const REPLAY_PAGE: usize = 16;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Document {
    #[serde(default = "default_domain")]
    domain: String,
    schema_version: u32,
    event: RegistryEvent,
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
    // I documenti scritti prima del dominio appartengono al registry.
    DOMAIN.to_owned()
}

fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}

/// Esito della decodifica di un record: un evento del dominio `registry`
/// oppure un documento di un altro dominio, da ignorare.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decoded {
    Event(RegistryEvent),
    Foreign,
}

#[derive(Debug)]
pub enum NormalizerError {
    Encode(String),
    Decode(String),
    TooLarge { found: usize, limit: usize },
    UnsupportedSchema { found: u32 },
    Journal(JournalError),
    Registry(RegistryError),
}

impl std::fmt::Display for NormalizerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Encode(reason) => {
                write!(formatter, "codifica dell'evento non riuscita: {reason}")
            }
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
            Self::Registry(error) => write!(formatter, "registry: {error}"),
        }
    }
}

impl std::error::Error for NormalizerError {}

impl From<JournalError> for NormalizerError {
    fn from(error: JournalError) -> Self {
        Self::Journal(error)
    }
}

impl From<RegistryError> for NormalizerError {
    fn from(error: RegistryError) -> Self {
        Self::Registry(error)
    }
}

pub fn encode(event: &RegistryEvent) -> Result<Vec<u8>, NormalizerError> {
    let payload = serde_json::to_vec(&Document {
        domain: DOMAIN.to_owned(),
        schema_version: SCHEMA_VERSION,
        event: event.clone(),
    })
    .map_err(|error| NormalizerError::Encode(error.to_string()))?;
    if payload.len() > MAX_EVENT_BYTES {
        return Err(NormalizerError::TooLarge {
            found: payload.len(),
            limit: MAX_EVENT_BYTES,
        });
    }
    Ok(payload)
}

pub fn decode(payload: &[u8]) -> Result<Decoded, NormalizerError> {
    if payload.len() > MAX_EVENT_BYTES {
        return Err(NormalizerError::TooLarge {
            found: payload.len(),
            limit: MAX_EVENT_BYTES,
        });
    }
    let probe: HeaderProbe = serde_json::from_slice(payload)
        .map_err(|error| NormalizerError::Decode(error.to_string()))?;
    if probe.domain != DOMAIN {
        return Ok(Decoded::Foreign);
    }
    if probe.schema_version != SCHEMA_VERSION {
        return Err(NormalizerError::UnsupportedSchema {
            found: probe.schema_version,
        });
    }
    let document: Document = serde_json::from_slice(payload)
        .map_err(|error| NormalizerError::Decode(error.to_string()))?;
    Ok(Decoded::Event(document.event))
}

/// Scrive l'evento nel journal e restituisce la sequenza assegnata.
pub fn append(journal: &mut Journal, event: &RegistryEvent) -> Result<u64, NormalizerError> {
    let payload = encode(event)?;
    let range = journal.append(&[payload.as_slice()])?;
    Ok(*range.start())
}

/// Ricostruisce il catalogo leggendo il journal dalla posizione più bassa
/// conservata. Un payload illeggibile o uno schema futuro interrompono il
/// replay senza inventare stato.
pub fn replay(journal: &Journal, registry: &mut Registry) -> Result<(), NormalizerError> {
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
                registry.apply(event)?;
            }
            position.seq = event.sequence;
        }
        high_water = page.high_water;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{AdapterIdentity, SessionChange};
    use totum_contract::ids::{
        CapabilityId, ConversationId, ExecutionId, ProjectId, RuntimeInstanceId, SessionId,
    };
    use totum_contract::surface_c::{
        ConversationRef, DiscoveryResult, ExecutionRef, ProjectDescriptor, RuntimeInstance,
        RuntimeState, SessionDescriptor, SessionEvent, SessionEventKind, SessionMode, SessionState,
    };

    fn discovery() -> DiscoveryResult {
        DiscoveryResult {
            discovery_id: "disc.one".parse().expect("discovery"),
            runtimes: vec![RuntimeInstance {
                runtime_id: "rt.alpha".parse::<RuntimeInstanceId>().expect("runtime"),
                product_id: "reference".parse().expect("prodotto"),
                technical_surface_id: "synthetic".parse().expect("superficie"),
                runtime_version: "0.1.0".to_owned(),
                state: RuntimeState::Available,
                declared_capabilities: vec![
                    "readStatus".parse::<CapabilityId>().expect("capability"),
                ],
            }],
            projects: vec![ProjectDescriptor {
                project_id: "proj.one".parse().expect("progetto"),
                label: None,
            }],
            sessions: vec![SessionDescriptor {
                session_id: "sess.one".parse::<SessionId>().expect("sessione"),
                project_id: "proj.one".parse::<ProjectId>().expect("progetto"),
                runtime_id: "rt.alpha".parse().expect("runtime"),
                mode: SessionMode::Observed,
                state: SessionState::Working,
                conversation: ConversationRef {
                    conversation_id: "conv.one".parse::<ConversationId>().expect("conversazione"),
                },
                execution: ExecutionRef {
                    execution_id: "exec.one".parse::<ExecutionId>().expect("esecuzione"),
                },
                declared_capabilities: vec!["readStatus".parse().expect("capability")],
                unavailable_capabilities: Vec::new(),
            }],
        }
    }

    fn event() -> RegistryEvent {
        RegistryEvent::Session {
            adapter_instance_id: "ref.adapter".to_owned(),
            provider_session_id: "sess.one".to_owned(),
            revision: 1,
            change: SessionChange::Ended {
                completion: totum_contract::surface_c::CompletionReason::Completed,
            },
        }
    }

    #[test]
    fn events_round_trip_with_a_schema_and_a_bounded_size() {
        let encoded = encode(&event()).expect("codifica");
        assert!(encoded.len() <= MAX_EVENT_BYTES);
        assert_eq!(
            decode(&encoded).expect("decodifica"),
            Decoded::Event(event())
        );
    }

    #[test]
    fn a_document_of_another_domain_is_ignored() {
        let payload = br#"{"domain":"requests","schemaVersion":1,"event":{"kind":"opened"}}"#;
        assert_eq!(
            decode(payload).expect("documento estraneo"),
            Decoded::Foreign
        );
    }

    #[test]
    fn a_document_without_a_domain_belongs_to_the_registry() {
        let legacy = br#"{"schemaVersion":1,"event":{"kind":"session","adapterInstanceId":"a","providerSessionId":"s","revision":1,"change":{"kind":"ended","completion":"completed"}}}"#;
        match decode(legacy) {
            Ok(Decoded::Event(_)) => {}
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn a_future_schema_is_refused() {
        let payload = br#"{"domain":"registry","schemaVersion":2,"event":{"kind":"session","adapterInstanceId":"a","providerSessionId":"s","revision":1,"change":{"kind":"ended","completion":"completed"}}}"#;
        match decode(payload) {
            Err(NormalizerError::UnsupportedSchema { found: 2 }) => {}
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn an_oversized_payload_is_refused_before_parsing() {
        let payload = vec![b'{'; MAX_EVENT_BYTES + 1];
        assert!(matches!(
            decode(&payload),
            Err(NormalizerError::TooLarge { .. })
        ));
    }

    #[test]
    fn a_loss_round_trips_in_the_same_registry_document() {
        // La perdita di un adapter (M2.3) è un evento del dominio `registry`
        // con lo stesso schema: nessuna migrazione e nessun `SCHEMA_VERSION`
        // nuovo, e il replay la riapplica allo stesso modo.
        let event = RegistryEvent::AdapterLost {
            adapter_instance_id: "ref.adapter".to_owned(),
        };
        let encoded = encode(&event).expect("codifica");
        let document: serde_json::Value = serde_json::from_slice(&encoded).expect("documento JSON");
        assert_eq!(document["domain"], serde_json::json!("registry"));
        assert_eq!(document["schemaVersion"], serde_json::json!(SCHEMA_VERSION));
        assert_eq!(
            document["event"],
            serde_json::json!({
                "kind": "adapterLost",
                "adapterInstanceId": "ref.adapter"
            })
        );
        assert_eq!(decode(&encoded).expect("decodifica"), Decoded::Event(event));
    }

    #[test]
    fn a_discovery_and_a_change_replay_to_the_same_catalog() {
        let mut live = Registry::new();
        let adapter = AdapterIdentity {
            adapter_instance_id: "ref.adapter".to_owned(),
            product_id: "reference".to_owned(),
            technical_surface_id: "synthetic".to_owned(),
            adapter_version: "0.1.0".to_owned(),
        };
        let first = live
            .apply_discovery(
                adapter,
                vec!["readStatus".parse().expect("capability")],
                discovery(),
            )
            .expect("la prima discovery crea il catalogo");
        let second = live
            .apply_session_event(
                "ref.adapter",
                SessionEvent {
                    session_id: "sess.one".parse().expect("sessione"),
                    revision: 1,
                    event: SessionEventKind::Updated {
                        state: SessionState::Input,
                        mode: None,
                    },
                },
            )
            .expect("evento")
            .expect("nuovo");

        let mut replayed = Registry::new();
        for item in [first, second] {
            match decode(&encode(&item).expect("codifica")).expect("decodifica") {
                Decoded::Event(event) => replayed.apply(event).expect("applicazione"),
                Decoded::Foreign => panic!("un evento proprio è stato ignorato"),
            }
        }
        let live_sessions: Vec<_> = live.sessions().cloned().collect();
        let replayed_sessions: Vec<_> = replayed.sessions().cloned().collect();
        assert_eq!(live_sessions, replayed_sessions);
    }

    #[test]
    fn an_empty_list_of_reasons_of_absence_is_not_written_to_the_document() {
        let mut registry = Registry::new();
        let adapter = AdapterIdentity {
            adapter_instance_id: "ref.adapter".to_owned(),
            product_id: "reference".to_owned(),
            technical_surface_id: "synthetic".to_owned(),
            adapter_version: "0.1.0".to_owned(),
        };
        let event = registry
            .apply_discovery(
                adapter,
                vec!["readStatus".parse().expect("capability")],
                discovery(),
            )
            .expect("la prima discovery crea il catalogo");
        let encoded = encode(&event).expect("codifica");
        let document: serde_json::Value = serde_json::from_slice(&encoded).expect("JSON");
        let session = &document["event"]["sessions"][0];
        assert!(
            session.get("unavailableCapabilities").is_none(),
            "una lista vuota non viene scritta: {session}"
        );
        assert_eq!(decode(&encoded).expect("decodifica"), Decoded::Event(event));
    }
}
