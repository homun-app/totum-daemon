//! Stato riportato dal daemon e risposta a `getStatus`.
//!
//! È indipendente dal trasporto: macOS e Linux lo servono sul socket, Windows
//! sulla named pipe, con lo stesso documento e la stessa correlazione.

use totum_contract::{
    ADMIN_SURFACE_VERSION, AdminMessage, Body, CorrelationId, Envelope, IdentityState, Message,
    MessageType, StatusReport,
};

use crate::identity;

use super::error::AdminError;

/// Versione del daemon e stato dell'identità riportati ai client.
#[derive(Clone, Debug)]
pub struct Status {
    hub_version: &'static str,
    identity: IdentityState,
}

impl Status {
    /// Stato reale del processo, senza impronte inventate.
    pub fn new(identity: &identity::Identity) -> Self {
        let identity = match identity.state() {
            identity::State::NotInitialized => IdentityState::NotInitialized,
        };
        Self {
            hub_version: env!("CARGO_PKG_VERSION"),
            identity,
        }
    }

    /// Versione del daemon riportata.
    pub fn hub_version(&self) -> &'static str {
        self.hub_version
    }

    /// Risposta a `getStatus`, con la correlazione della richiesta.
    pub(super) fn report(&self, request: &Envelope) -> Result<Message, AdminError> {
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
            })),
        })
    }
}
