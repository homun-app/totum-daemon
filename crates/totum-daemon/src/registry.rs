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
//! Dal M2.3 (AD-030) una sessione porta due contatori distinti: la revisione
//! Totum, che avanza di uno a ogni cambio applicato qualunque ne sia l'origine
//! ed è quella che il controller vede crescere, e la revisione d'origine, che è
//! la revisione dell'adapter nella generazione corrente e serve soltanto a
//! scartare i duplicati e rifiutare le regressioni. La perdita di un adapter
//! (`RegistryEvent::AdapterLost`) porta le sue sessioni non concluse a
//! `unknown` con una revisione Totum nuova e azzera la revisione d'origine:
//! la generazione che riparte ricomincia dalle proprie revisioni senza che il
//! catalogo le giudichi regressive.
//!
//! Sempre dal M2.3 una discovery produce un evento da journalare soltanto se
//! cambia il catalogo: il daemon residente la ripete a intervalli e una
//! discovery identica alla precedente non scriverebbe che una copia. Il replay
//! resta identico, perché applicare lo snapshot che non ha cambiato nulla non
//! cambierebbe nulla nemmeno al replay.
//!
//! Un avvio di sessione dal controller (N3, AD-059) apprende la sessione
//! nata dal descrittore del suo risultato, con il quarto evento del dominio,
//! `RegistryEvent::SessionDeclared`: [`Registry::declare_session`] crea la
//! sessione — e con lei progetto e runtime, se mancano — senza toccare le
//! altre; se una discovery l'ha già dichiarata non cambia nulla e non si
//! scrive. Anche questo evento viaggia nello stesso documento e con lo stesso
//! schema, e il replay applica la stessa transizione.
//!
//! Non invia comandi, non legge file e non conosce policy o grant.

use std::collections::btree_map::Entry;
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
    /// Revisione Totum della sessione: avanza di uno a ogni cambio applicato,
    /// qualunque ne sia l'origine (evento dell'adapter, discovery, perdita
    /// dell'adapter). È quella che la vista per il controller pubblica.
    pub revision: u64,
    /// Revisione d'origine: la revisione dell'adapter nella generazione
    /// corrente. Serve soltanto a scartare i duplicati e rifiutare le
    /// regressioni, e torna a zero soltanto con la perdita dell'adapter
    /// (M2.3, AD-030). Una sessione nuova nasce con entrambi i contatori a
    /// zero. Nel JSON il campo è `sourceRevision`.
    #[serde(default)]
    pub source_revision: u64,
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
/// una differenza con revisione, la perdita dell'adapter il passaggio a
/// `unknown` delle sessioni non concluse dell'istanza (M2.3).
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
    /// L'adapter è stato perso: le sue sessioni non concluse passano a
    /// `unknown` e la loro revisione d'origine si azzera.
    AdapterLost { adapter_instance_id: String },
    /// Una sessione nata da un avvio (N3, AD-059): il descrittore del
    /// risultato la crea, con l'identificativo di progetto dell'elenco che
    /// l'operazione portava. `runtime` e `project` sono presenti soltanto
    /// quando il catalogo non li aveva e l'evento li ha creati. I corpi più
    /// grandi stanno dietro un puntatore, come il descrittore del contratto:
    /// sul filo del journal non cambia nulla.
    SessionDeclared {
        adapter: AdapterIdentity,
        adapter_capabilities: Vec<CapabilityId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runtime: Option<Box<RuntimeSnapshot>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<ProjectSnapshot>,
        session: Box<SessionSnapshot>,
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

    /// Applica uno snapshot di discovery e restituisce l'evento da journalare,
    /// oppure `None` quando lo snapshot non ha cambiato il catalogo (M2.3,
    /// AD-030). Cambia il catalogo tutto ciò che l'evento porterebbe: runtime,
    /// progetti, sessioni nuove, stato, modo, capability efficaci, capability
    /// assenti e il passaggio ad `offline`, oltre all'identità dichiarata
    /// dell'adapter. Una discovery identica alla precedente non produce un
    /// evento, e il replay ricostruisce lo stesso catalogo perché applicarla
    /// non cambierebbe nulla.
    ///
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
    ) -> Option<RegistryEvent> {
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
        let changed = self.apply_snapshot(
            &adapter,
            &adapter_capabilities,
            &runtimes,
            &projects,
            &sessions,
        );
        changed.then_some(RegistryEvent::Discovery {
            adapter,
            adapter_capabilities,
            runtimes,
            projects,
            sessions,
        })
    }

    /// Applica lo snapshot al catalogo e dice se qualcosa è cambiato. Ogni
    /// scrittura è preceduta dal confronto con ciò che il catalogo già ha:
    /// ciò che non cambia non viene riscritto e non fa produrre un evento.
    fn apply_snapshot(
        &mut self,
        adapter: &AdapterIdentity,
        adapter_capabilities: &[CapabilityId],
        runtimes: &[RuntimeSnapshot],
        projects: &[ProjectSnapshot],
        sessions: &[SessionSnapshot],
    ) -> bool {
        let mut changed = false;
        if self.adapters.get(&adapter.adapter_instance_id) != Some(adapter) {
            self.adapters
                .insert(adapter.adapter_instance_id.clone(), adapter.clone());
            changed = true;
        }

        for runtime in runtimes {
            let capabilities = if runtime.declared_capabilities.is_empty() {
                adapter_capabilities.to_vec()
            } else {
                deduplicate(&runtime.declared_capabilities)
            };
            let key = (
                adapter.adapter_instance_id.clone(),
                runtime.runtime_id.clone(),
            );
            let record = RuntimeRecord {
                adapter_instance_id: adapter.adapter_instance_id.clone(),
                runtime_id: runtime.runtime_id.clone(),
                product_id: runtime.product_id.clone(),
                technical_surface_id: runtime.technical_surface_id.clone(),
                runtime_version: runtime.runtime_version.clone(),
                state: runtime.state,
                capabilities,
            };
            if self.runtimes.get(&key) != Some(&record) {
                self.runtimes.insert(key, record);
                changed = true;
            }
        }

        for project in projects {
            let key = (
                adapter.adapter_instance_id.clone(),
                project.project_id.clone(),
            );
            let record = ProjectRecord {
                adapter_instance_id: adapter.adapter_instance_id.clone(),
                project_id: project.project_id.clone(),
                label: project.label.clone(),
            };
            if self.projects.get(&key) != Some(&record) {
                self.projects.insert(key, record);
                changed = true;
            }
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
                    // Lo stato dichiarato si applica soltanto finché la
                    // generazione corrente non ha prodotto eventi per la
                    // sessione: un evento già applicato non viene sovrascritto
                    // da uno snapshot meno recente. Modo, capability efficaci
                    // e capability assenti seguono l'ultima discovery che ha
                    // dichiarato la sessione. Ogni cambio della vista è un
                    // cambio della sessione: la revisione Totum avanza una
                    // volta sola per discovery, così il controller non riceve
                    // mai due viste diverse con la stessa revisione.
                    let mut session_changed = false;
                    if record.source_revision == 0 && record.state != session.state {
                        record.state = session.state;
                        session_changed = true;
                    }
                    if record.mode != session.mode {
                        record.mode = session.mode;
                        session_changed = true;
                    }
                    if record.capabilities != capabilities {
                        record.capabilities = capabilities;
                        session_changed = true;
                    }
                    if record.unavailable_capabilities != session.unavailable_capabilities {
                        record.unavailable_capabilities = session.unavailable_capabilities.clone();
                        session_changed = true;
                    }
                    if session_changed {
                        record.revision = record.revision.saturating_add(1);
                        changed = true;
                    }
                }
            } else {
                changed = true;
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
                        source_revision: 0,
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
            // revisione Totum: capability efficaci e capability assenti restano
            // quelle dell'ultima discovery che l'ha dichiarata, e la revisione
            // d'origine non cambia.
            if !seen.contains(&key) && !record.is_ended() && record.state != SessionState::Offline {
                record.state = SessionState::Offline;
                record.revision = record.revision.saturating_add(1);
                changed = true;
            }
        }
        changed
    }

    /// Applica un evento di sessione. Una revisione uguale a quella d'origine
    /// corrente è un duplicato e non produce un nuovo evento; una revisione
    /// inferiore è un errore contestuale.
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
        // Duplicati e regressioni si giudicano sulla revisione dell'adapter
        // nella generazione corrente, non sulla revisione Totum.
        if revision < record.source_revision {
            return Err(RegistryError::RegressiveRevision {
                expected: record.source_revision,
                found: revision,
            });
        }
        if revision == record.source_revision {
            return Ok(false);
        }
        record.source_revision = revision;
        record.revision = record.revision.saturating_add(1);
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

    /// Segna la perdita di un adapter (M2.3, AD-030): ogni sessione non
    /// conclusa dell'istanza che non sia già `unknown` con revisione d'origine
    /// zero passa a `unknown`, la revisione Totum avanza di uno e la revisione
    /// d'origine torna a zero, così la generazione che riparte ricomincia dalle
    /// proprie revisioni senza essere giudicata regressiva. Modalità, capability
    /// ed esito non cambiano.
    ///
    /// Restituisce l'evento da journalare, oppure `None` quando nessuna
    /// sessione cambia: in quel caso nulla si journala e il replay, che non
    /// trova l'evento, ricostruisce lo stesso catalogo.
    pub fn adapter_lost(&mut self, adapter_instance_id: &str) -> Option<RegistryEvent> {
        if !self.apply_loss(adapter_instance_id) {
            return None;
        }
        Some(RegistryEvent::AdapterLost {
            adapter_instance_id: adapter_instance_id.to_owned(),
        })
    }

    /// Applica la perdita di un adapter; vero se almeno una sessione è cambiata.
    fn apply_loss(&mut self, adapter_instance_id: &str) -> bool {
        let mut changed = false;
        for record in self.sessions.values_mut() {
            if record.adapter_instance_id != adapter_instance_id || record.is_ended() {
                continue;
            }
            if record.state == SessionState::Unknown && record.source_revision == 0 {
                continue;
            }
            record.state = SessionState::Unknown;
            record.revision = record.revision.saturating_add(1);
            record.source_revision = 0;
            changed = true;
        }
        changed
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
                // Al replay lo snapshot è già nel journal perché aveva
                // cambiato il catalogo: qui lo applica di nuovo, nello stesso
                // ordine, e l'esito del confronto non serve.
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
            RegistryEvent::AdapterLost {
                adapter_instance_id,
            } => {
                self.apply_loss(&adapter_instance_id);
            }
            RegistryEvent::SessionDeclared {
                adapter,
                adapter_capabilities,
                runtime,
                project,
                session,
            } => {
                self.apply_declared(
                    &adapter,
                    &adapter_capabilities,
                    runtime.as_deref(),
                    project.as_ref(),
                    &session,
                );
            }
        }
        Ok(())
    }

    /// Una sessione che il catalogo apprende da un `sessionStartResult` (N3,
    /// AD-059): il descrittore del risultato la crea — con il progetto e il
    /// runtime, se mancano — senza toccare le altre sessioni dell'adapter.
    ///
    /// Restituisce l'identificativo Totum della sessione e l'evento da
    /// journalare, oppure `None` quando il catalogo conosce già quella
    /// esecuzione: in quel caso non cambia nulla e non si scrive, come per una
    /// discovery identica. Che il descrittore sia coerente con l'operazione
    /// lo ha già verificato l'hub, che solo conosce l'operazione.
    pub fn declare_session(
        &mut self,
        adapter: AdapterIdentity,
        adapter_capabilities: Vec<CapabilityId>,
        runtime: RuntimeSnapshot,
        project: ProjectSnapshot,
        session: SessionSnapshot,
    ) -> (TotumSessionId, Option<RegistryEvent>) {
        let key = ProviderKey {
            adapter_instance_id: adapter.adapter_instance_id.clone(),
            runtime_id: session.runtime_id.clone(),
            session_id: session.session_id.clone(),
            execution_id: session.execution_id.clone(),
        };
        if let Some(known) = self.by_provider.get(&key) {
            return (known.clone(), None);
        }
        let instance = adapter.adapter_instance_id.as_str();
        // Runtime e progetto entrano nell'evento soltanto se mancavano: al
        // replay l'evento li crea nello stesso ordine.
        let runtime = (!self
            .runtimes
            .contains_key(&(instance.to_owned(), runtime.runtime_id.clone())))
        .then_some(runtime);
        let project = (!self
            .projects
            .contains_key(&(instance.to_owned(), project.project_id.clone())))
        .then_some(project);
        self.apply_declared(
            &adapter,
            &adapter_capabilities,
            runtime.as_ref(),
            project.as_ref(),
            &session,
        );
        let id = self
            .by_provider
            .get(&key)
            .expect("the declared session is in the catalog")
            .clone();
        (
            id,
            Some(RegistryEvent::SessionDeclared {
                adapter,
                adapter_capabilities,
                runtime: runtime.map(Box::new),
                project,
                session: Box::new(session),
            }),
        )
    }

    /// Applica una sessione dichiarata da un risultato di avvio: runtime e
    /// progetto si creano soltanto se l'evento li porta, cioè se mancavano, e
    /// la sessione nasce alla revisione zero come una scoperta.
    fn apply_declared(
        &mut self,
        adapter: &AdapterIdentity,
        adapter_capabilities: &[CapabilityId],
        runtime: Option<&RuntimeSnapshot>,
        project: Option<&ProjectSnapshot>,
        session: &SessionSnapshot,
    ) {
        if self.adapters.get(&adapter.adapter_instance_id) != Some(adapter) {
            self.adapters
                .insert(adapter.adapter_instance_id.clone(), adapter.clone());
        }
        let instance = adapter.adapter_instance_id.as_str();
        if let Some(runtime) = runtime
            && let Entry::Vacant(entry) = self
                .runtimes
                .entry((instance.to_owned(), runtime.runtime_id.clone()))
        {
            // Un runtime che non dichiara capability proprie ha quelle
            // dell'adapter, come nella discovery.
            let capabilities = if runtime.declared_capabilities.is_empty() {
                adapter_capabilities.to_vec()
            } else {
                deduplicate(&runtime.declared_capabilities)
            };
            entry.insert(RuntimeRecord {
                adapter_instance_id: instance.to_owned(),
                runtime_id: runtime.runtime_id.clone(),
                product_id: runtime.product_id.clone(),
                technical_surface_id: runtime.technical_surface_id.clone(),
                runtime_version: runtime.runtime_version.clone(),
                state: runtime.state,
                capabilities,
            });
        }
        if let Some(project) = project
            && let Entry::Vacant(entry) = self
                .projects
                .entry((instance.to_owned(), project.project_id.clone()))
        {
            entry.insert(ProjectRecord {
                adapter_instance_id: instance.to_owned(),
                project_id: project.project_id.clone(),
                label: project.label.clone(),
            });
        }
        let key = ProviderKey {
            adapter_instance_id: instance.to_owned(),
            runtime_id: session.runtime_id.clone(),
            session_id: session.session_id.clone(),
            execution_id: session.execution_id.clone(),
        };
        if self.by_provider.contains_key(&key) {
            // Al replay l'evento esiste soltanto perché ha creato la sessione:
            // una ripetizione non crea nulla.
            return;
        }
        let runtime_capabilities = self
            .runtimes
            .get(&(instance.to_owned(), session.runtime_id.clone()))
            .map(|runtime| runtime.capabilities.as_slice())
            .unwrap_or(&[]);
        let capabilities = intersect(
            adapter_capabilities,
            runtime_capabilities,
            &session.declared_capabilities,
        );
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
                source_revision: 0,
                capabilities,
                unavailable_capabilities: session.unavailable_capabilities.clone(),
            },
        );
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
        // La sessione conclusa non passa a `offline` e non c'è altro da
        // cambiare: una discovery che lascia il catalogo com'è non produce un
        // evento da journalare (M2.3).
        assert!(
            second.is_none(),
            "una discovery che non cambia il catalogo non produce un evento"
        );
        let original: Vec<SessionRecord> = registry.sessions().cloned().collect();
        assert_eq!(original[0].state, SessionState::Working);
        assert!(original[0].is_ended());

        let mut rebuilt = Registry::new();
        rebuilt
            .replay(vec![
                first.expect("la prima discovery crea il catalogo"),
                ended,
            ])
            .expect("replay coerente");
        let replayed: Vec<SessionRecord> = rebuilt.sessions().cloned().collect();
        assert_eq!(replayed, original);
    }

    fn discovery_in_state(state: SessionState) -> DiscoveryResult {
        let mut result = discovery("ref.adapter");
        result.sessions[0].state = state;
        result
    }

    fn record(registry: &Registry) -> SessionRecord {
        registry
            .session_for_provider("ref.adapter", "sess.one")
            .expect("sessione")
            .clone()
    }

    #[test]
    fn a_lost_adapter_changes_only_the_open_sessions_of_its_instance() {
        let mut registry = Registry::new();
        registry.apply_discovery(adapter(), adapter_capabilities(), discovery("ref.adapter"));
        let mut other = adapter();
        other.adapter_instance_id = "ref.adapter.two".to_owned();
        registry.apply_discovery(other, adapter_capabilities(), discovery("ref.adapter.two"));
        assert_eq!(record(&registry).revision, 0);

        // La perdita tocca soltanto le sessioni non concluse dell'istanza persa.
        let lost = registry
            .adapter_lost("ref.adapter")
            .expect("una sessione non conclusa cambia");
        assert_eq!(
            lost,
            RegistryEvent::AdapterLost {
                adapter_instance_id: "ref.adapter".to_owned()
            }
        );
        let session = record(&registry);
        assert_eq!(session.state, SessionState::Unknown);
        assert_eq!((session.revision, session.source_revision), (1, 0));
        assert_eq!(
            registry
                .session_for_provider("ref.adapter.two", "sess.one")
                .expect("sessione dell'altra istanza")
                .state,
            SessionState::Working,
            "la perdita di un adapter non tocca le sessioni degli altri"
        );
        assert!(
            registry.adapter_lost("ref.adapter").is_none(),
            "una sessione già unknown con revisione d'origine zero non cambia"
        );
        assert!(
            registry.adapter_lost("ref.adapter.unknown").is_none(),
            "un'istanza senza sessioni non produce eventi"
        );

        // La generazione nuova ricomincia dalle proprie revisioni: la stessa
        // revisione 1 già vista non è una regressione, e la sua ripetizione è
        // un duplicato.
        registry
            .apply_session_event("ref.adapter", event(1, SessionState::Input))
            .expect("nessuna regressione")
            .expect("evento nuovo");
        let session = record(&registry);
        assert_eq!(session.state, SessionState::Input);
        assert_eq!((session.revision, session.source_revision), (2, 1));
        assert!(
            registry
                .apply_session_event("ref.adapter", event(1, SessionState::Working))
                .expect("duplicato")
                .is_none()
        );
    }

    #[test]
    fn the_loss_replays_to_the_same_catalog() {
        let mut live = Registry::new();
        let discovery = live
            .apply_discovery(adapter(), adapter_capabilities(), discovery("ref.adapter"))
            .expect("la prima discovery crea il catalogo");
        let first = live
            .apply_session_event("ref.adapter", event(3, SessionState::Input))
            .expect("evento")
            .expect("nuovo");
        let lost = live.adapter_lost("ref.adapter").expect("sessioni cambiate");

        let mut replayed = Registry::new();
        replayed
            .replay(vec![discovery, first, lost])
            .expect("replay coerente");
        let live: Vec<SessionRecord> = live.sessions().cloned().collect();
        let from_journal: Vec<SessionRecord> = replayed.sessions().cloned().collect();
        assert_eq!(from_journal, live);
        assert_eq!(live[0].state, SessionState::Unknown);
        assert_eq!((live[0].revision, live[0].source_revision), (2, 0));
    }

    #[test]
    fn a_discovery_changes_the_state_only_before_the_first_event_of_the_generation() {
        let mut registry = Registry::new();
        registry.apply_discovery(
            adapter(),
            adapter_capabilities(),
            discovery_in_state(SessionState::Working),
        );
        // Nessun evento ancora: lo stato dichiarato si applica ed è un cambio.
        registry.apply_discovery(
            adapter(),
            adapter_capabilities(),
            discovery_in_state(SessionState::Input),
        );
        let session = record(&registry);
        assert_eq!(session.state, SessionState::Input);
        assert_eq!((session.revision, session.source_revision), (1, 0));

        registry
            .apply_session_event("ref.adapter", event(1, SessionState::Paused))
            .expect("evento")
            .expect("nuovo");
        // Con un evento della generazione, lo snapshot non sovrascrive lo stato.
        registry.apply_discovery(
            adapter(),
            adapter_capabilities(),
            discovery_in_state(SessionState::Working),
        );
        let session = record(&registry);
        assert_eq!(session.state, SessionState::Paused);
        assert_eq!((session.revision, session.source_revision), (2, 1));

        // Dopo la perdita la revisione d'origine è zero: la generazione nuova
        // ridichiara lo stato e la revisione Totum cresce di nuovo.
        registry
            .adapter_lost("ref.adapter")
            .expect("sessioni cambiate");
        registry.apply_discovery(
            adapter(),
            adapter_capabilities(),
            discovery_in_state(SessionState::Working),
        );
        let session = record(&registry);
        assert_eq!(session.state, SessionState::Working);
        assert_eq!((session.revision, session.source_revision), (4, 0));
        // Uno snapshot che ridichiara lo stesso stato non fa avanzare nulla.
        registry.apply_discovery(
            adapter(),
            adapter_capabilities(),
            discovery_in_state(SessionState::Working),
        );
        assert_eq!(record(&registry).revision, 4);
    }

    #[test]
    fn an_ended_session_is_untouched_by_the_loss() {
        let mut registry = Registry::new();
        registry.apply_discovery(adapter(), adapter_capabilities(), discovery("ref.adapter"));
        registry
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
        assert!(
            registry.adapter_lost("ref.adapter").is_none(),
            "una sessione conclusa non passa a unknown"
        );
        let session = record(&registry);
        assert_eq!(session.state, SessionState::Working);
        assert!(session.is_ended());
        assert_eq!((session.revision, session.source_revision), (1, 1));
    }

    /// Applica una discovery e conserva l'evento che ha prodotto; vero se lo
    /// ha prodotto, cioè se il catalogo è cambiato.
    fn apply(
        registry: &mut Registry,
        who: AdapterIdentity,
        capabilities: Vec<CapabilityId>,
        result: DiscoveryResult,
        events: &mut Vec<RegistryEvent>,
    ) -> bool {
        match registry.apply_discovery(who, capabilities, result) {
            Some(event) => {
                events.push(event);
                true
            }
            None => false,
        }
    }

    /// Tutto ciò che il catalogo conserva: sessioni, runtime e progetti.
    fn whole_catalog(
        registry: &Registry,
    ) -> (Vec<SessionRecord>, Vec<RuntimeRecord>, Vec<ProjectRecord>) {
        (
            registry.sessions().cloned().collect(),
            registry.runtimes().cloned().collect(),
            registry.projects().cloned().collect(),
        )
    }

    #[test]
    fn a_discovery_produces_an_event_only_when_it_changes_the_catalog() {
        let mut registry = Registry::new();
        let mut events = Vec::new();
        let mut snapshot = discovery("ref.adapter");
        assert!(
            apply(
                &mut registry,
                adapter(),
                adapter_capabilities(),
                snapshot.clone(),
                &mut events
            ),
            "la prima discovery crea il catalogo"
        );
        assert!(
            !apply(
                &mut registry,
                adapter(),
                adapter_capabilities(),
                snapshot.clone(),
                &mut events
            ),
            "una discovery identica non produce un evento"
        );

        // Lo stato dichiarato, finché la generazione non ha prodotto eventi.
        snapshot.sessions[0].state = SessionState::Input;
        assert!(
            apply(
                &mut registry,
                adapter(),
                adapter_capabilities(),
                snapshot.clone(),
                &mut events
            ),
            "lo stato dichiarato cambia"
        );
        assert!(
            !apply(
                &mut registry,
                adapter(),
                adapter_capabilities(),
                snapshot.clone(),
                &mut events
            ),
            "uno stato ridichiarato non cambia più"
        );

        // Il modo.
        snapshot.sessions[0].mode = SessionMode::Prepared;
        assert!(
            apply(
                &mut registry,
                adapter(),
                adapter_capabilities(),
                snapshot.clone(),
                &mut events
            ),
            "il modo cambia"
        );

        // Le capability efficaci: l'adapter ne dichiara una in meno.
        let narrower: Vec<CapabilityId> = adapter_capabilities()
            .into_iter()
            .filter(|capability| capability.as_str() != "reply")
            .collect();
        assert!(
            apply(
                &mut registry,
                adapter(),
                narrower.clone(),
                snapshot.clone(),
                &mut events
            ),
            "le capability efficaci cambiano"
        );
        assert!(
            !apply(
                &mut registry,
                adapter(),
                narrower.clone(),
                snapshot.clone(),
                &mut events
            ),
            "le stesse capability dichiarate non cambiano più"
        );

        // Le capability assenti con il motivo.
        snapshot.sessions[0]
            .declared_capabilities
            .retain(|capability| capability.as_str() != "stop");
        snapshot.sessions[0].unavailable_capabilities = vec![UnavailableCapability {
            capability: capability("stop"),
            reason: UnavailableCapabilityReason::NotImplemented,
        }];
        assert!(
            apply(
                &mut registry,
                adapter(),
                narrower.clone(),
                snapshot.clone(),
                &mut events
            ),
            "le capability assenti cambiano"
        );

        // Una sessione nuova: la seconda esecuzione della stessa conversazione.
        let mut second = snapshot.sessions[0].clone();
        second.execution.execution_id = "exec.two".parse().expect("esecuzione");
        snapshot.sessions.push(second);
        assert!(
            apply(
                &mut registry,
                adapter(),
                narrower.clone(),
                snapshot.clone(),
                &mut events
            ),
            "una sessione nuova cambia il catalogo"
        );
        assert!(
            !apply(
                &mut registry,
                adapter(),
                narrower.clone(),
                snapshot.clone(),
                &mut events
            ),
            "le stesse sessioni non cambiano più"
        );

        // Il passaggio ad `offline` della prima esecuzione.
        snapshot.sessions.remove(0);
        assert!(
            apply(
                &mut registry,
                adapter(),
                narrower.clone(),
                snapshot.clone(),
                &mut events
            ),
            "la sessione assente dallo snapshot passa a offline"
        );
        assert!(
            !apply(
                &mut registry,
                adapter(),
                narrower.clone(),
                snapshot.clone(),
                &mut events
            ),
            "una sessione già offline non cambia più"
        );

        // Un runtime e un progetto.
        snapshot.runtimes[0].state = RuntimeState::Degraded;
        assert!(
            apply(
                &mut registry,
                adapter(),
                narrower.clone(),
                snapshot.clone(),
                &mut events
            ),
            "lo stato del runtime cambia"
        );
        snapshot.projects[0].label = Some("Rinominato".to_owned());
        assert!(
            apply(
                &mut registry,
                adapter(),
                narrower.clone(),
                snapshot.clone(),
                &mut events
            ),
            "l'etichetta del progetto cambia"
        );
        assert!(
            !apply(
                &mut registry,
                adapter(),
                narrower.clone(),
                snapshot.clone(),
                &mut events
            ),
            "né il runtime né il progetto cambiano più"
        );

        // L'identità dichiarata dell'adapter.
        let mut upgraded = adapter();
        upgraded.adapter_version = "0.2.0".to_owned();
        assert!(
            apply(
                &mut registry,
                upgraded.clone(),
                narrower.clone(),
                snapshot.clone(),
                &mut events
            ),
            "la versione dell'adapter cambia"
        );
        assert!(
            !apply(&mut registry, upgraded, narrower, snapshot, &mut events),
            "la stessa identità non cambia più"
        );

        // Gli eventi prodotti, e soltanto quelli, ricostruiscono il catalogo
        // live: le discovery che non hanno cambiato nulla non servono al
        // replay.
        let mut rebuilt = Registry::new();
        rebuilt.replay(events).expect("replay coerente");
        assert_eq!(whole_catalog(&rebuilt), whole_catalog(&registry));
    }

    #[test]
    fn a_snapshot_superseded_by_an_event_of_the_generation_is_not_a_change() {
        let mut registry = Registry::new();
        registry
            .apply_discovery(
                adapter(),
                adapter_capabilities(),
                discovery_in_state(SessionState::Working),
            )
            .expect("la prima discovery crea il catalogo");
        registry
            .apply_session_event("ref.adapter", event(1, SessionState::Paused))
            .expect("evento")
            .expect("nuovo");

        // La generazione ha già prodotto un evento: lo stato dichiarato non
        // si applica, e uno snapshot che non cambia nulla più non è un cambio
        // del catalogo né produce un evento.
        assert!(
            registry
                .apply_discovery(
                    adapter(),
                    adapter_capabilities(),
                    discovery_in_state(SessionState::Input),
                )
                .is_none(),
            "uno snapshot superato da un evento non produce un evento"
        );
        let session = record(&registry);
        assert_eq!(session.state, SessionState::Paused);
        assert_eq!((session.revision, session.source_revision), (1, 1));
    }

    #[test]
    fn a_discovery_that_changes_the_view_advances_the_totum_revision_once() {
        let mut registry = Registry::new();
        registry.apply_discovery(adapter(), adapter_capabilities(), discovery("ref.adapter"));
        let before = registry
            .session_for_provider("ref.adapter", "sess.one")
            .expect("sessione")
            .clone();

        // Modo e capability assenti cambiano insieme: una sola revisione nuova.
        let mut changed = discovery("ref.adapter");
        let declared = &mut changed.sessions[0];
        declared.mode = SessionMode::Prepared;
        declared
            .declared_capabilities
            .retain(|capability| capability.as_str() != "reply");
        let event = registry.apply_discovery(adapter(), adapter_capabilities(), changed.clone());
        assert!(event.is_some(), "a changed view is journaled");
        let after = registry
            .session_for_provider("ref.adapter", "sess.one")
            .expect("sessione")
            .clone();
        assert_ne!(after.mode, before.mode);
        assert_eq!(after.revision, before.revision + 1);

        // La stessa discovery ripetuta non cambia nulla.
        assert!(
            registry
                .apply_discovery(adapter(), adapter_capabilities(), changed)
                .is_none()
        );
        assert_eq!(
            registry
                .session_for_provider("ref.adapter", "sess.one")
                .expect("sessione")
                .revision,
            after.revision
        );
    }

    fn started_runtime() -> RuntimeSnapshot {
        RuntimeSnapshot {
            runtime_id: "rt.started".parse().expect("runtime"),
            product_id: "reference".parse().expect("prodotto"),
            technical_surface_id: "synthetic".parse().expect("superficie"),
            runtime_version: "0.1.0".to_owned(),
            state: RuntimeState::Available,
            declared_capabilities: Vec::new(),
        }
    }

    fn started_project() -> ProjectSnapshot {
        ProjectSnapshot {
            project_id: "prj.5e1d9c4b7a3028f6".parse().expect("progetto"),
            label: Some("Totum".to_owned()),
        }
    }

    fn started_session() -> SessionSnapshot {
        SessionSnapshot {
            session_id: "sess.started.1".parse().expect("sessione"),
            project_id: "prj.5e1d9c4b7a3028f6".parse().expect("progetto"),
            runtime_id: "rt.started".parse().expect("runtime"),
            mode: SessionMode::Managed,
            state: SessionState::Working,
            conversation_id: "conv.started.1".parse().expect("conversazione"),
            execution_id: "exec.started.1".parse().expect("esecuzione"),
            declared_capabilities: vec![capability("readStatus")],
            unavailable_capabilities: Vec::new(),
        }
    }

    /// N3 (AD-059): una sessione dichiarata da un avvio nasce alla revisione
    /// zero col progetto dell'operazione, crea runtime e progetto se mancano,
    /// non tocca le altre, una ripetizione non scrive nulla e il replay
    /// ricostruisce lo stesso catalogo.
    #[test]
    fn a_declared_session_is_created_with_its_runtime_and_project_and_replays() {
        let mut live = Registry::new();
        let discovery = live
            .apply_discovery(adapter(), adapter_capabilities(), discovery("ref.adapter"))
            .expect("la prima discovery crea il catalogo");
        let untouched: Vec<SessionRecord> = live.sessions().cloned().collect();

        // Runtime e progetto nuovi: entrambi entrano nell'evento.
        let (id, event) = live.declare_session(
            adapter(),
            adapter_capabilities(),
            started_runtime(),
            started_project(),
            started_session(),
        );
        let event = event.expect("una sessione nuova si journala");
        let RegistryEvent::SessionDeclared {
            runtime, project, ..
        } = &event
        else {
            panic!("attesta la dichiarazione di una sessione");
        };
        assert!(runtime.is_some() && project.is_some());
        let record = live.session(&id).expect("sessione dichiarata").clone();
        assert_eq!(record.id.as_str(), "totum.session.2");
        assert_eq!(record.project_id, "prj.5e1d9c4b7a3028f6");
        assert_eq!(record.mode, SessionMode::Managed);
        assert_eq!(record.state, SessionState::Working);
        assert_eq!((record.revision, record.source_revision), (0, 0));
        // Il runtime creato senza capability proprie ha quelle dell'adapter, e
        // le efficaci della sessione sono l'intersezione dei tre livelli.
        let runtime = live
            .runtimes()
            .find(|runtime| runtime.runtime_id == "rt.started")
            .expect("runtime creato")
            .clone();
        assert_eq!(runtime.capabilities.len(), adapter_capabilities().len());
        let effective: Vec<&str> = record
            .capabilities
            .iter()
            .map(CapabilityId::as_str)
            .collect();
        assert_eq!(effective, ["readStatus"]);
        assert!(
            live.projects()
                .any(|project| project.project_id == "prj.5e1d9c4b7a3028f6"
                    && project.label.as_deref() == Some("Totum")),
            "il progetto dell'elenco è nel catalogo, con l'etichetta dell'evento"
        );
        // Le altre sessioni non sono toccate.
        for before in untouched {
            assert_eq!(live.session(&before.id), Some(&before));
        }

        // La stessa esecuzione dichiarata di nuovo: nulla cambia, nulla si scrive.
        let (again, repeated) = live.declare_session(
            adapter(),
            adapter_capabilities(),
            started_runtime(),
            started_project(),
            started_session(),
        );
        assert_eq!(again, id);
        assert!(repeated.is_none());
        assert_eq!(live.sessions().count(), 2);

        // Il replay della discovery e della dichiarazione ricostruisce il
        // medesimo catalogo, runtime e progetto compresi.
        let mut replayed = Registry::new();
        replayed
            .replay([discovery, event])
            .expect("replay coerente");
        assert_eq!(
            live.sessions().cloned().collect::<Vec<_>>(),
            replayed.sessions().cloned().collect::<Vec<_>>()
        );
        assert_eq!(
            live.runtimes().cloned().collect::<Vec<_>>(),
            replayed.runtimes().cloned().collect::<Vec<_>>()
        );
        assert_eq!(
            live.projects().cloned().collect::<Vec<_>>(),
            replayed.projects().cloned().collect::<Vec<_>>()
        );
    }
}
