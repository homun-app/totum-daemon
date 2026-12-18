//! Stato riportato dal daemon e risposta a `getStatus`.
//!
//! È indipendente dal trasporto: macOS e Linux lo servono sul socket, Windows
//! sulla named pipe, con lo stesso documento e la stessa correlazione.
//!
//! Dal M2.3 lo stato include il riepilogo dell'hub residente, letto da una
//! [`SummaryCell`] condivisa con il thread dell'hub (AD-030). La lettura è una
//! copia dal lock tenuto per un istante: `getStatus` non attende mai il thread
//! dell'hub e il lock non è mai tenuto durante un'operazione di I/O.
//!
//! Dal D16 (AD-058) il rapporto porta anche lo stato del log: aperto, oppure
//! non aperto perché l'apertura è fallita. Lo decide il processo, che lo
//! collega al canale all'avvio: un rapporto di un processo senza log non
//! dichiara nulla.

use totum_contract::surface_a::{ChannelSummary, LogSummary};
use totum_contract::{
    ADMIN_SURFACE_VERSION, AdminMessage, Body, CorrelationId, Envelope, Fingerprint, IdentityState,
    Message, MessageType, StatusReport,
};

use crate::identity;
use crate::resident::SummaryCell;

use super::error::AdminError;

/// Versione del daemon e stato dell'identità riportati ai client.
#[derive(Clone, Debug)]
pub struct Status {
    hub_version: &'static str,
    identity: IdentityState,
    /// Riepilogo dell'hub residente: la sola memoria condivisa fra il thread
    /// dell'hub e questo canale. L'istanza è clonata in ogni thread di servizio
    /// e tutte leggono la stessa cella.
    summary: SummaryCell,
}

impl Status {
    /// Stato reale del processo, senza impronte inventate e senza riepilogo
    /// dell'hub finché il thread dell'hub non ne pubblica uno.
    pub fn new(identity: &identity::Identity) -> Self {
        let identity = match identity.state() {
            identity::State::NotInitialized => IdentityState::NotInitialized,
            identity::State::Initialized { fingerprint } => IdentityState::Present {
                fingerprint: Fingerprint::new(identity::fingerprint_hex(&fingerprint))
                    .expect("l'impronta locale è di 16 caratteri esadecimali"),
            },
        };
        Self {
            hub_version: env!("CARGO_PKG_VERSION"),
            identity,
            summary: SummaryCell::new(),
        }
    }

    /// Versione del daemon riportata.
    pub fn hub_version(&self) -> &'static str {
        self.hub_version
    }

    /// Cella del riepilogo dell'hub: è quella che il thread dell'hub aggiorna
    /// e che ogni `getStatus` legge.
    pub fn summary(&self) -> SummaryCell {
        self.summary.clone()
    }

    /// Risposta a `getStatus`, con la correlazione della richiesta. Il
    /// riepilogo è copiato dalla cella prima di costruire il documento: il lock
    /// della cella è rilasciato quando la copia è fatta e non si estende alla
    /// codifica, che avviene nel chiamante. `channel` e `log` sono `None` per
    /// un processo che non li dichiara.
    pub(super) fn report(
        &self,
        request: &Envelope,
        channel: Option<ChannelSummary>,
        log: Option<LogSummary>,
    ) -> Result<Message, AdminError> {
        let hub = self.summary.current();
        let correlation = CorrelationId::new(request.message_id.as_str()).map_err(|error| {
            AdminError::UnexpectedResponse {
                detail: error.to_string(),
            }
        })?;
        let mut envelope = Envelope::new(
            request.surface,
            ADMIN_SURFACE_VERSION,
            request.message_id.clone(),
            MessageType::StatusReport,
        );
        envelope.correlation_id = Some(correlation);
        Ok(Message {
            envelope,
            body: Body::Admin(AdminMessage::StatusReport(StatusReport {
                hub_version: self.hub_version.to_owned(),
                identity: self.identity.clone(),
                hub,
                channel,
                log,
            })),
        })
    }
}
