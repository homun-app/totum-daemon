//! Catalogo con revisioni per adapter, runtime, progetti e sessioni (D7).
//!
//! Il registry non parla il protocollo: riceve discovery ed eventi già
//! decodificati dall'host D6, assegna identificativi Totum stabili e calcola le
//! capacità efficaci come intersezione dei tre livelli dichiarati. Conserva
//! inoltre lo stato `unknown` e le capability assenti con il motivo come le
//! dichiara l'adapter: le seconde non entrano mai nel calcolo delle capacità
//! efficaci. Gli eventi restituiti sono documenti serializzabili destinati al
//! journal; il replay ricostruisce lo stesso catalogo nello stesso ordine.
//!
//! Non invia comandi, non legge file e non conosce policy o grant.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use totum_contract::ids::{CapabilityId, SessionId};
use totum_contract::surface_c::{
    CompletionReason, DiscoveryResult, RuntimeState, SessionEvent, SessionEventKind, SessionMode,
    SessionState, UnavailableCapability,
};

/// Identificativo Totum opaco di una sessione, stabile fra riavvii finché la
/// mappatura resta nel journal.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TotumSessionId(String);

impl TotumSessionId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for TotumSessionId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Identità logica di un adapter, presa dall'hello D6.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterIdentity {
    pub adapter_instance_id: String,
    pub product_id: String,
    pub technical_surface_id: String,
    pub adapter_version: String,
}

/// Istanza runtime installata, distinta per adapter e identificativo del
/// fornitore.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeRecord {
    pub adapter_instance_id: String,
    pub runtime_id: String,
    pub product_id: String,
    pub technical_surface_id: String,
    pub runtime_version: String,
    pub state: RuntimeState,
    pub capabilities: Vec<CapabilityId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRecord {
    pub adapter_instance_id: String,
    pub project_id: String,
    pub label: Option<String>,
}

/// Sessione del catalogo con la mappatura verso il fornitore.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRecord {
    pub id: TotumSessionId,
    pub adapter_instance_id: String,
    pub runtime_id: String,
    pub provider_session_id: String,
    pub project_id: String,
    pub conversation_id: String,
    pub execution_id: String,
    pub mode: SessionMode,
    pub state: SessionState,
    pub ended: Option<CompletionReason>,
    /// Revisione della sessione: avanza una sola volta per evento applicato.
    pub revision: u64,
    /// Intersezione di adapter, runtime e sessione.
    pub capabilities: Vec<CapabilityId>,
    /// Capability assenti con il motivo, come le ha dichiarate l'ultima
    /// discovery che ha dichiarato la sessione: una discovery successiva
    /// sostituisce la lista e non la unisce. Spiegano l'assenza e non
    /// concedono nulla: nessuna voce di questa lista entra in `capabilities`.
    /// Nel JSON il campo è `unavailableCapabilities` e manca quando la lista
    /// è vuota.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unavailable_capabilities: Vec<UnavailableCapability>,
}

impl SessionRecord {
    pub fn is_ended(&self) -> bool {
        self.ended.is_some()
    }
}

/// Snapshot serializzabile dell'istanza runtime, indipendente dal tipo wire.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeSnapshot {
    pub runtime_id: String,
    pub product_id: String,
    pub technical_surface_id: String,
    pub runtime_version: String,
    pub state: RuntimeState,
    pub declared_capabilities: Vec<CapabilityId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSnapshot {
    pub project_id: String,
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSnapshot {
    pub session_id: String,
    pub project_id: String,
    pub runtime_id: String,
    pub mode: SessionMode,
    pub state: SessionState,
    pub conversation_id: String,
    pub execution_id: String,
    pub declared_capabilities: Vec<CapabilityId>,
    /// Capability assenti con il motivo, come nella sessione dichiarata. Un
    /// documento scritto prima di M1 non ha il campo: si legge come lista
    /// vuota, senza cambiare `SCHEMA_VERSION`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unavailable_capabilities: Vec<UnavailableCapability>,
}

/// Evento di dominio destinato al journal. Il replay applica la stessa
/// transizione: la discovery è uno snapshot riconciliato, l'evento di sessione
/// una differenza con revisione.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RegistryEvent {
    Discovery {
        adapter: AdapterIdentity,
        adapter_capabilities: Vec<CapabilityId>,
        runtimes: Vec<RuntimeSnapshot>,
        projects: Vec<ProjectSnapshot>,
        sessions: Vec<SessionSnapshot>,
    },
    Session {
        adapter_instance_id: String,
        provider_session_id: String,
        revision: u64,
        change: SessionChange,
    },
}

/// Differenza di sessione normalizzata e serializzabile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SessionChange {
    Updated {
        state: SessionState,
        mode: Option<SessionMode>,
    },
    Ended {
        completion: CompletionReason,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegistryError {
    UnknownSession { provider_session_id: String },
    AmbiguousSession { provider_session_id: String },
    RegressiveRevision { expected: u64, found: u64 },
    UnknownRuntime { runtime_id: String },
}

impl std::fmt::Display for RegistryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownSession {
                provider_session_id,
            } => {
                write!(formatter, "sessione sconosciuta `{provider_session_id}`")
            }
            Self::AmbiguousSession {
                provider_session_id,
            } => write!(
                formatter,
                "sessione `{provider_session_id}` ambigua fra istanze dello stesso adapter"
            ),
            Self::RegressiveRevision { expected, found } => write!(
                formatter,
                "revisione regressiva: attesa almeno {expected}, trovata {found}"
            ),
            Self::UnknownRuntime { runtime_id } => {
                write!(formatter, "runtime sconosciuto `{runtime_id}`")
            }
        }
    }
}

impl std::error::Error for RegistryError {}

#[derive(Default)]
pub struct Registry {
    adapters: BTreeMap<String, AdapterIdentity>,
    runtimes: BTreeMap<(String, String), RuntimeRecord>,
    projects: BTreeMap<(String, String), ProjectRecord>,
    sessions: BTreeMap<TotumSessionId, SessionRecord>,
    by_provider: BTreeMap<ProviderKey, TotumSessionId>,
    next_session: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ProviderKey {
    adapter_instance_id: String,
    runtime_id: String,
    session_id: String,
    execution_id: String,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Applica uno snapshot di discovery e restituisce l'evento da journalare.
    /// Le capability assenti dichiarate da una sessione sostituiscono quelle
    /// della discovery precedente, senza unirle. Le sessioni note all'adapter
    /// ma assenti dallo snapshot passano a `offline`, anche se il loro stato
    /// era `unknown`, salvo quelle già concluse; non viene dedotto alcun
    /// esito.
    pub fn apply_discovery(
        &mut self,
        adapter: AdapterIdentity,
        adapter_capabilities: Vec<CapabilityId>,
        result: DiscoveryResult,
    ) -> RegistryEvent {
        let runtimes: Vec<RuntimeSnapshot> = result
            .runtimes
            .iter()
            .map(|runtime| RuntimeSnapshot {
                runtime_id: runtime.runtime_id.to_string(),
                product_id: runtime.product_id.to_string(),
                technical_surface_id: runtime.technical_surface_id.to_string(),
                runtime_version: runtime.runtime_version.clone(),
                state: runtime.state,
                declared_capabilities: runtime.declared_capabilities.clone(),
            })
            .collect();
        let projects: Vec<ProjectSnapshot> = result
            .projects
            .iter()
            .map(|project| ProjectSnapshot {
                project_id: project.project_id.to_string(),
                label: project.label.clone(),
            })
            .collect();
        let sessions: Vec<SessionSnapshot> = result
            .sessions
            .iter()
            .map(|session| SessionSnapshot {
                session_id: session.session_id.to_string(),
                project_id: session.project_id.to_string(),
                runtime_id: session.runtime_id.to_string(),
                mode: session.mode,
                state: session.state,
                conversation_id: session.conversation.conversation_id.to_string(),
                execution_id: session.execution.execution_id.to_string(),
                declared_capabilities: session.declared_capabilities.clone(),
                unavailable_capabilities: session.unavailable_capabilities.clone(),
            })
            .collect();
        self.apply_snapshot(
            &adapter,
            &adapter_capabilities,
            &runtimes,
            &projects,
            &sessions,
        );
        RegistryEvent::Discovery {
            adapter,
            adapter_capabilities,
            runtimes,
            projects,
            sessions,
        }
    }

    fn apply_snapshot(
        &mut self,
        adapter: &AdapterIdentity,
        adapter_capabilities: &[CapabilityId],
        runtimes: &[RuntimeSnapshot],
        projects: &[ProjectSnapshot],
        sessions: &[SessionSnapshot],
    ) {
        self.adapters
            .insert(adapter.adapter_instance_id.clone(), adapter.clone());

        for runtime in runtimes {
            let capabilities = if runtime.declared_capabilities.is_empty() {
                adapter_capabilities.to_vec()
            } else {
                deduplicate(&runtime.declared_capabilities)
            };
            self.runtimes.insert(
                (
                    adapter.adapter_instance_id.clone(),
                    runtime.runtime_id.clone(),
                ),
                RuntimeRecord {
                    adapter_instance_id: adapter.adapter_instance_id.clone(),
                    runtime_id: runtime.runtime_id.clone(),
                    product_id: runtime.product_id.clone(),
                    technical_surface_id: runtime.technical_surface_id.clone(),
                    runtime_version: runtime.runtime_version.clone(),
                    state: runtime.state,
                    capabilities,
                },
            );
        }

        for project in projects {
            self.projects.insert(
                (
                    adapter.adapter_instance_id.clone(),
                    project.project_id.clone(),
                ),
                ProjectRecord {
                    adapter_instance_id: adapter.adapter_instance_id.clone(),
                    project_id: project.project_id.clone(),
                    label: project.label.clone(),
                },
            );
        }

        let mut seen = BTreeSet::new();
        for session in sessions {
            let key = ProviderKey {
                adapter_instance_id: adapter.adapter_instance_id.clone(),
                runtime_id: session.runtime_id.clone(),
                session_id: session.session_id.clone(),
                execution_id: session.execution_id.clone(),
            };
            seen.insert(key.clone());
            let runtime_capabilities = self
                .runtimes
                .get(&(key.adapter_instance_id.clone(), key.runtime_id.clone()))
                .map(|runtime| runtime.capabilities.as_slice())
                .unwrap_or(&[]);
            let capabilities = intersect(
                adapter_capabilities,
                runtime_capabilities,
                &session.declared_capabilities,
            );

            if let Some(totum_id) = self.by_provider.get(&key).cloned() {
                if let Some(record) = self.sessions.get_mut(&totum_id) {
                    record.mode = session.mode;
                    record.state = if record.revision == 0 {
                        session.state
                    } else {
                        record.state
                    };
                    record.capabilities = capabilities;
                    record.unavailable_capabilities = session.unavailable_capabilities.clone();
                }
            } else {
                self.next_session += 1;
                let totum_id = TotumSessionId(format!("totum.session.{}", self.next_session));
                self.by_provider.insert(key.clone(), totum_id.clone());
                self.sessions.insert(
                    totum_id.clone(),
                    SessionRecord {
                        id: totum_id,
                        adapter_instance_id: key.adapter_instance_id.clone(),
                        runtime_id: key.runtime_id.clone(),
                        provider_session_id: key.session_id.clone(),
                        project_id: session.project_id.clone(),
                        conversation_id: session.conversation_id.clone(),
                        execution_id: key.execution_id.clone(),
                        mode: session.mode,
                        state: session.state,
                        ended: None,
                        revision: 0,
                        capabilities,
                        unavailable_capabilities: session.unavailable_capabilities.clone(),
                    },
                );
            }
        }

        for record in self.sessions.values_mut() {
            if record.adapter_instance_id != adapter.adapter_instance_id {
                continue;
            }
            let key = ProviderKey {
                adapter_instance_id: record.adapter_instance_id.clone(),
                runtime_id: record.runtime_id.clone(),
                session_id: record.provider_session_id.clone(),
                execution_id: record.execution_id.clone(),
            };
            // Una sessione assente dallo snapshot cambia soltanto stato e
            // revisione: capability efficaci e capability assenti restano
            // quelle dell'ultima discovery che l'ha dichiarata.
            if !seen.contains(&key) && !record.is_ended() && record.state != SessionState::Offline {
                record.state = SessionState::Offline;
                record.revision += 1;
            }
        }
    }

    /// Applica un evento di sessione. Una revisione uguale a quella corrente è
    /// un duplicato e non produce un nuovo evento; una revisione inferiore è un
    /// errore contestuale.
    pub fn apply_session_event(
        &mut self,
        adapter_instance_id: &str,
        event: SessionEvent,
    ) -> Result<Option<RegistryEvent>, RegistryError> {
        let change = match &event.event {
            SessionEventKind::Updated { state, mode } => SessionChange::Updated {
                state: *state,
                mode: *mode,
            },
            SessionEventKind::Ended { completion } => SessionChange::Ended {
                completion: *completion,
            },
        };
        let applied = self.apply_change(
            adapter_instance_id,
            event.session_id.as_str(),
            event.revision,
            change,
        )?;
        if !applied {
            return Ok(None);
        }
        Ok(Some(RegistryEvent::Session {
            adapter_instance_id: adapter_instance_id.to_owned(),
            provider_session_id: event.session_id.to_string(),
            revision: event.revision,
            change,
        }))
    }

    fn apply_change(
        &mut self,
        adapter_instance_id: &str,
        provider_session_id: &str,
        revision: u64,
        change: SessionChange,
    ) -> Result<bool, RegistryError> {
        let matches: Vec<TotumSessionId> = self
            .by_provider
            .iter()
            .filter(|(key, _)| {
                key.adapter_instance_id == adapter_instance_id
                    && key.session_id == provider_session_id
            })
            .map(|(_, totum_id)| totum_id.clone())
            .collect();
        let totum_id = match matches.as_slice() {
            [] => {
                return Err(RegistryError::UnknownSession {
                    provider_session_id: provider_session_id.to_owned(),
                });
            }
            [single] => single.clone(),
            _ => {
                return Err(RegistryError::AmbiguousSession {
                    provider_session_id: provider_session_id.to_owned(),
                });
            }
        };
        let record = self
            .sessions
            .get_mut(&totum_id)
            .expect("the provider map points at an existing session");
        if revision < record.revision {
            return Err(RegistryError::RegressiveRevision {
                expected: record.revision,
                found: revision,
            });
        }
        if revision == record.revision {
            return Ok(false);
        }
        record.revision = revision;
        match change {
            SessionChange::Updated { state, mode } => {
                record.state = state;
                if let Some(mode) = mode {
                    record.mode = mode;
                }
            }
            SessionChange::Ended { completion } => {
                record.ended = Some(completion);
                record.mode = SessionMode::Ended;
            }
        }
        Ok(true)
    }

    /// Applica un evento di dominio già normalizzato.
    pub fn apply(&mut self, event: RegistryEvent) -> Result<(), RegistryError> {
        match event {
            RegistryEvent::Discovery {
                adapter,
                adapter_capabilities,
                runtimes,
                projects,
                sessions,
            } => {
                self.apply_snapshot(
                    &adapter,
                    &adapter_capabilities,
                    &runtimes,
                    &projects,
                    &sessions,
                );
            }
            RegistryEvent::Session {
                adapter_instance_id,
                provider_session_id,
                revision,
                change,
            } => {
                self.apply_change(&adapter_instance_id, &provider_session_id, revision, change)?;
            }
        }
        Ok(())
    }

    /// Ricostruisce il catalogo applicando gli eventi nell'ordine del journal.
    pub fn replay<I>(&mut self, events: I) -> Result<(), RegistryError>
    where
        I: IntoIterator<Item = RegistryEvent>,
    {
        for event in events {
            self.apply(event)?;
        }
        Ok(())
    }

    pub fn session(&self, id: &TotumSessionId) -> Option<&SessionRecord> {
        self.sessions.get(id)
    }

    /// Sessione per identificatore Totum, letto con il tipo del contratto.
    pub fn session_by_id(&self, id: &SessionId) -> Option<&SessionRecord> {
        self.sessions.get(&TotumSessionId(id.as_str().to_owned()))
    }

    pub fn sessions(&self) -> impl Iterator<Item = &SessionRecord> {
        self.sessions.values()
    }

    pub fn runtimes(&self) -> impl Iterator<Item = &RuntimeRecord> {
        self.runtimes.values()
    }

    pub fn projects(&self) -> impl Iterator<Item = &ProjectRecord> {
        self.projects.values()
    }

    pub fn session_for_provider(
        &self,
        adapter_instance_id: &str,
        provider_session_id: &str,
    ) -> Option<&SessionRecord> {
        self.by_provider
            .iter()
            .filter(|(key, _)| {
                key.adapter_instance_id == adapter_instance_id
                    && key.session_id == provider_session_id
            })
            .map(|(_, totum_id)| &self.sessions[totum_id])
            .next()
    }
}

fn deduplicate(capabilities: &[CapabilityId]) -> Vec<CapabilityId> {
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    for capability in capabilities {
        if seen.insert(capability.as_str().to_owned()) {
            result.push(capability.clone());
        }
    }
    result
}

fn intersect(
    adapter: &[CapabilityId],
    runtime: &[CapabilityId],
    session: &[CapabilityId],
) -> Vec<CapabilityId> {
    let adapter: BTreeSet<&str> = adapter.iter().map(CapabilityId::as_str).collect();
    let runtime: BTreeSet<&str> = runtime.iter().map(CapabilityId::as_str).collect();
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    for capability in session {
        let name = capability.as_str();
        if adapter.contains(name) && runtime.contains(name) && seen.insert(name.to_owned()) {
            result.push(capability.clone());
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use totum_contract::ids::{
        CapabilityId, ConversationId, ExecutionId, ProjectId, RuntimeInstanceId, SessionId,
    };
    use totum_contract::surface_c::{
        ConversationRef, ExecutionRef, ProjectDescriptor, RuntimeInstance, SessionDescriptor,
        SessionEventKind, UnavailableCapability, UnavailableCapabilityReason,
    };

    fn capability(value: &str) -> CapabilityId {
        value.parse().expect("capability sintetica")
    }

    fn adapter() -> AdapterIdentity {
        AdapterIdentity {
            adapter_instance_id: "ref.adapter".to_owned(),
            product_id: "reference".to_owned(),
            technical_surface_id: "synthetic".to_owned(),
            adapter_version: "0.1.0".to_owned(),
        }
    }

    fn adapter_capabilities() -> Vec<CapabilityId> {
        vec![
            capability("discoverSessions"),
            capability("readStatus"),
            capability("reply"),
            capability("stop"),
        ]
    }

    fn discovery(adapter_instance: &str) -> DiscoveryResult {
        DiscoveryResult {
            discovery_id: "disc.one".parse().expect("discovery"),
            runtimes: vec![RuntimeInstance {
                runtime_id: "rt.alpha".parse::<RuntimeInstanceId>().expect("runtime"),
                product_id: "reference".parse().expect("prodotto"),
                technical_surface_id: "synthetic".parse().expect("superficie"),
                runtime_version: "0.1.0".to_owned(),
                state: RuntimeState::Available,
                declared_capabilities: vec![capability("readStatus"), capability("reply")],
            }],
            projects: vec![ProjectDescriptor {
                project_id: "proj.one".parse().expect("progetto"),
                label: Some(adapter_instance.to_owned()),
            }],
            sessions: vec![SessionDescriptor {
                session_id: "sess.one".parse::<SessionId>().expect("sessione"),
                project_id: "proj.one".parse::<ProjectId>().expect("progetto"),
                runtime_id: "rt.alpha".parse().expect("runtime"),
                mode: SessionMode::Observed,
                state: SessionState::Working,
                conversation: ConversationRef {
                    conversation_id: "conv.shared"
                        .parse::<ConversationId>()
                        .expect("conversazione"),
                },
                execution: ExecutionRef {
                    execution_id: "exec.one".parse::<ExecutionId>().expect("esecuzione"),
                },
                declared_capabilities: vec![
                    capability("readStatus"),
                    capability("reply"),
                    capability("stop"),
                ],
                unavailable_capabilities: Vec::new(),
            }],
        }
    }

    fn event(revision: u64, state: SessionState) -> SessionEvent {
        SessionEvent {
            session_id: "sess.one".parse().expect("sessione"),
            revision,
            event: SessionEventKind::Updated { state, mode: None },
        }
    }

    #[test]
    fn two_executions_of_the_same_conversation_stay_two_sessions() {
        let mut registry = Registry::new();
        let mut result = discovery("ref.adapter");
        let mut second = result.sessions[0].clone();
        second.execution.execution_id = "exec.two".parse().expect("esecuzione");
        result.sessions.push(second);

        registry.apply_discovery(adapter(), adapter_capabilities(), result);
        let sessions: Vec<_> = registry.sessions().collect();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].conversation_id, sessions[1].conversation_id);
        assert_ne!(sessions[0].execution_id, sessions[1].execution_id);
        assert_ne!(sessions[0].id, sessions[1].id);
    }

    #[test]
    fn a_duplicate_revision_advances_only_once() {
        let mut registry = Registry::new();
        registry.apply_discovery(adapter(), adapter_capabilities(), discovery("ref.adapter"));
        assert!(
            registry
                .apply_session_event("ref.adapter", event(1, SessionState::Input))
                .expect("primo evento")
                .is_some()
        );
        assert!(
            registry
                .apply_session_event("ref.adapter", event(1, SessionState::Input))
                .expect("duplicato")
                .is_none()
        );
        let session = registry
            .session_for_provider("ref.adapter", "sess.one")
            .expect("sessione");
        assert_eq!(session.revision, 1);
        assert_eq!(session.state, SessionState::Input);
    }

    #[test]
    fn a_regressive_revision_is_refused() {
        let mut registry = Registry::new();
        registry.apply_discovery(adapter(), adapter_capabilities(), discovery("ref.adapter"));
        registry
            .apply_session_event("ref.adapter", event(2, SessionState::Input))
            .expect("evento");
        assert!(matches!(
            registry.apply_session_event("ref.adapter", event(1, SessionState::Working)),
            Err(RegistryError::RegressiveRevision {
                expected: 2,
                found: 1
            })
        ));
    }

    #[test]
    fn two_adapters_of_the_same_product_stay_distinct() {
        let mut registry = Registry::new();
        let mut other = adapter();
        other.adapter_instance_id = "ref.adapter.two".to_owned();
        registry.apply_discovery(adapter(), adapter_capabilities(), discovery("ref.adapter"));
        registry.apply_discovery(other, adapter_capabilities(), discovery("ref.adapter.two"));
        assert_eq!(registry.sessions().count(), 2);
        assert_eq!(registry.runtimes().count(), 2);
        let one = registry
            .session_for_provider("ref.adapter", "sess.one")
            .expect("prima istanza");
        let two = registry
            .session_for_provider("ref.adapter.two", "sess.one")
            .expect("seconda istanza");
        assert_ne!(one.id, two.id);
    }

    #[test]
    fn effective_capabilities_are_the_three_level_intersection() {
        let mut registry = Registry::new();
        registry.apply_discovery(adapter(), adapter_capabilities(), discovery("ref.adapter"));
        let session = registry
            .session_for_provider("ref.adapter", "sess.one")
            .expect("sessione");
        let names: Vec<&str> = session
            .capabilities
            .iter()
            .map(CapabilityId::as_str)
            .collect();
        assert_eq!(names, vec!["readStatus", "reply"]);
    }

    #[test]
    fn a_missing_session_becomes_offline_without_an_invented_outcome() {
        let mut registry = Registry::new();
        registry.apply_discovery(adapter(), adapter_capabilities(), discovery("ref.adapter"));
        let mut empty = discovery("ref.adapter");
        empty.sessions.clear();
        registry.apply_discovery(adapter(), adapter_capabilities(), empty);
        let session = registry
            .session_for_provider("ref.adapter", "sess.one")
            .expect("sessione");
        assert_eq!(session.state, SessionState::Offline);
        assert!(!session.is_ended());
        assert_eq!(session.revision, 1);
    }

    #[test]
    fn an_offline_session_keeps_the_lists_of_the_last_declaring_discovery() {
        let mut registry = Registry::new();
        let mut result = discovery("ref.adapter");
        let declared = &mut result.sessions[0];
        declared.state = SessionState::Unknown;
        declared
            .declared_capabilities
            .retain(|capability| capability.as_str() != "reply");
        declared.unavailable_capabilities = vec![UnavailableCapability {
            capability: capability("reply"),
            reason: UnavailableCapabilityReason::SessionNotPrepared,
        }];
        registry.apply_discovery(adapter(), adapter_capabilities(), result);

        let mut empty = discovery("ref.adapter");
        empty.sessions.clear();
        registry.apply_discovery(adapter(), adapter_capabilities(), empty);

        let session = registry
            .session_for_provider("ref.adapter", "sess.one")
            .expect("sessione");
        assert_eq!(session.state, SessionState::Offline);
        assert_eq!(session.revision, 1);
        let reasons: Vec<(&str, UnavailableCapabilityReason)> = session
            .unavailable_capabilities
            .iter()
            .map(|entry| (entry.capability.as_str(), entry.reason))
            .collect();
        assert_eq!(
            reasons,
            [("reply", UnavailableCapabilityReason::SessionNotPrepared)]
        );
        // Il motivo spiega l'assenza e non concede la capability.
        let names: Vec<&str> = session
            .capabilities
            .iter()
            .map(CapabilityId::as_str)
            .collect();
        assert_eq!(names, ["readStatus"]);
    }

    #[test]
    fn replay_rebuilds_the_same_catalog_and_keeps_ended_sessions() {
        let mut registry = Registry::new();
        let first =
            registry.apply_discovery(adapter(), adapter_capabilities(), discovery("ref.adapter"));
        let ended = registry
            .apply_session_event(
                "ref.adapter",
                SessionEvent {
                    session_id: "sess.one".parse().expect("sessione"),
                    revision: 1,
                    event: SessionEventKind::Ended {
                        completion: CompletionReason::Completed,
                    },
                },
            )
            .expect("fine")
            .expect("evento nuovo");

        let mut empty = discovery("ref.adapter");
        empty.sessions.clear();
        let second = registry.apply_discovery(adapter(), adapter_capabilities(), empty);
        let original: Vec<SessionRecord> = registry.sessions().cloned().collect();
        assert_eq!(original[0].state, SessionState::Working);
        assert!(original[0].is_ended());

        let mut rebuilt = Registry::new();
        rebuilt
            .replay(vec![first, ended, second])
            .expect("replay coerente");
        let replayed: Vec<SessionRecord> = rebuilt.sessions().cloned().collect();
        assert_eq!(replayed, original);
    }
}
