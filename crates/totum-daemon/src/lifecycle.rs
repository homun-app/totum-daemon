//! Ciclo di vita di un adapter con registry e journal (D7).
//!
//! L'host D6 resta l'unico proprietario del processo e del canale. Questo
//! modulo collega le sue operazioni al catalogo: avvio, discovery, eventi,
//! salute e arresto, con ogni transizione persistita nel journal tramite il
//! normalizzatore. Non invia comandi, non applica policy e non conosce grant.
//! Dal M2.2 l'hub ([`crate::hub`]) riusa questo coordinatore per ogni adapter
//! configurato. Il coordinatore non conosce la perdita dell'adapter (M2.3):
//! quando un'operazione fallisce è l'hub a fermare il processo e a journalare
//! `AdapterLost` nel catalogo.

use std::time::Duration;

use totum_contract::ids::{CapabilityId, DiscoveryId, SessionId};
use totum_contract::surface_c::Health;

use crate::adapter_host::{AdapterHost, HostError, HostState};
use crate::event_normalizer::{self, NormalizerError};
use crate::journal::Journal;
use crate::registry::{AdapterIdentity, Registry, RegistryError};

#[derive(Debug)]
pub enum LifecycleError {
    Host(HostError),
    Registry(RegistryError),
    Normalizer(NormalizerError),
    NotStarted,
    InvalidDiscoveryId,
}

impl std::fmt::Display for LifecycleError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Host(error) => write!(formatter, "host: {error}"),
            Self::Registry(error) => write!(formatter, "registry: {error}"),
            Self::Normalizer(error) => write!(formatter, "normalizer: {error}"),
            Self::NotStarted => write!(formatter, "adapter non avviato"),
            Self::InvalidDiscoveryId => write!(formatter, "identificativo di discovery non valido"),
        }
    }
}

impl std::error::Error for LifecycleError {}

impl From<HostError> for LifecycleError {
    fn from(error: HostError) -> Self {
        Self::Host(error)
    }
}

impl From<RegistryError> for LifecycleError {
    fn from(error: RegistryError) -> Self {
        Self::Registry(error)
    }
}

impl From<NormalizerError> for LifecycleError {
    fn from(error: NormalizerError) -> Self {
        Self::Normalizer(error)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveryOutcome {
    pub runtimes: usize,
    pub projects: usize,
    pub sessions: usize,
    /// Sessioni dichiarate nello snapshot, con l'identificativo del runtime e
    /// nell'ordine dell'adapter. Sono le sole che l'adapter può collegare:
    /// una sessione assente dallo snapshot è `offline` nel catalogo e l'host
    /// la rifiuterebbe.
    pub session_ids: Vec<SessionId>,
    /// Posizione del record di discovery nel journal.
    pub journal_sequence: u64,
}

/// Coordinatore fra host, catalogo e journal per una singola istanza adapter.
pub struct AdapterLifecycle {
    host: AdapterHost,
    identity: Option<AdapterIdentity>,
    capabilities: Vec<CapabilityId>,
    next_discovery: u64,
}

impl AdapterLifecycle {
    pub fn new(host: AdapterHost) -> Self {
        Self {
            host,
            identity: None,
            capabilities: Vec::new(),
            next_discovery: 0,
        }
    }

    /// Avvia il processo, completa l'handshake e fissa l'identità logica.
    pub fn start(&mut self) -> Result<(), LifecycleError> {
        self.host.start()?;
        self.remember_identity()
    }

    /// Riavvia il processo con una nuova generazione e rilegge l'identità.
    pub fn restart(&mut self) -> Result<(), LifecycleError> {
        self.host.restart()?;
        self.remember_identity()
    }

    fn remember_identity(&mut self) -> Result<(), LifecycleError> {
        let hello = self.host.hello().ok_or(LifecycleError::NotStarted)?;
        self.identity = Some(AdapterIdentity {
            adapter_instance_id: hello.adapter_instance_id.to_string(),
            product_id: hello.product_id.to_string(),
            technical_surface_id: hello.technical_surface_id.to_string(),
            adapter_version: hello.adapter_version.clone(),
        });
        self.capabilities = hello.declared_capabilities.clone();
        Ok(())
    }

    pub fn identity(&self) -> Option<&AdapterIdentity> {
        self.identity.as_ref()
    }

    pub fn state(&self) -> HostState {
        self.host.state()
    }

    /// Generazione dell'host: avanza a ogni avvio, zero prima del primo.
    pub fn generation(&self) -> u64 {
        self.host.generation()
    }

    /// Esegue una discovery, riconcilia il catalogo e journala lo snapshot.
    pub fn discover(
        &mut self,
        registry: &mut Registry,
        journal: &mut Journal,
    ) -> Result<DiscoveryOutcome, LifecycleError> {
        let identity = self.identity.clone().ok_or(LifecycleError::NotStarted)?;
        self.next_discovery += 1;
        let discovery_id = DiscoveryId::new(format!("totum.discovery.{}", self.next_discovery))
            .map_err(|_| LifecycleError::InvalidDiscoveryId)?;
        let result = self.host.discover(discovery_id)?;
        let session_ids: Vec<SessionId> = result
            .sessions
            .iter()
            .map(|session| session.session_id.clone())
            .collect();
        let event = registry.apply_discovery(identity, self.capabilities.clone(), result);
        let journal_sequence = event_normalizer::append(journal, &event)?;
        // Una discovery produce sempre un evento di scoperta: gli altri rami
        // servono soltanto a esaurire il tipo.
        let (runtimes, projects, sessions) = match &event {
            crate::registry::RegistryEvent::Discovery {
                runtimes,
                projects,
                sessions,
                ..
            } => (runtimes.len(), projects.len(), sessions.len()),
            crate::registry::RegistryEvent::Session { .. }
            | crate::registry::RegistryEvent::AdapterLost { .. } => (0, 0, 0),
        };
        Ok(DiscoveryOutcome {
            runtimes,
            projects,
            sessions,
            session_ids,
            journal_sequence,
        })
    }

    /// Consegna al catalogo il prossimo evento dell'adapter, se c'è. Un
    /// duplicato non produce né una transizione né un record nel journal.
    pub fn pump_event(
        &mut self,
        timeout: Duration,
        registry: &mut Registry,
        journal: &mut Journal,
    ) -> Result<Option<()>, LifecycleError> {
        let identity = self.identity.clone().ok_or(LifecycleError::NotStarted)?;
        let event = match self.host.next_event(timeout) {
            Ok(event) => event,
            Err(HostError::Timeout { .. }) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        match registry.apply_session_event(&identity.adapter_instance_id, event)? {
            Some(applied) => {
                event_normalizer::append(journal, &applied)?;
                Ok(Some(()))
            }
            None => Ok(None),
        }
    }

    /// Ping e ultimo stato di salute ricevuto, se c'è.
    pub fn check_health(&mut self, nonce: u64) -> Result<Option<Health>, LifecycleError> {
        self.host.ping(nonce)?;
        Ok(self.host.last_health().cloned())
    }

    pub fn attach(&mut self, session: &SessionId) -> Result<(), LifecycleError> {
        self.host.attach(session)?;
        Ok(())
    }

    /// Accesso in mutazione all'host, per le operazioni che il ciclo di vita
    /// non incapsula: la consegna dei comandi di D8 e la lettura delle
    /// richieste del runtime di M2.2. L'host resta l'unico proprietario del
    /// processo e del canale; identità e catalogo non vengono aggiornati da
    /// queste chiamate.
    pub fn host_mut(&mut self) -> &mut AdapterHost {
        &mut self.host
    }

    /// Vero se la sessione è collegata nella generazione corrente.
    pub fn is_attached(&self, session: &SessionId) -> bool {
        self.host.is_attached(session)
    }

    pub fn stop(&mut self) -> Result<(), LifecycleError> {
        self.host.stop()?;
        Ok(())
    }
}
