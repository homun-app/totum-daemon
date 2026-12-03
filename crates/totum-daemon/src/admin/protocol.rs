//! Richiesta e interpretazione della risposta `getStatus`, comuni a tutti i
//! trasporti. Il documento e la correlazione sono quelli del contratto: un
//! esito diverso è un errore, mai uno stato raggiungibile presunto.

use std::process;
use std::time::{SystemTime, UNIX_EPOCH};

use totum_contract::{
    ADMIN_SURFACE_VERSION, AdminMessage, ApiSurface, Body, CorrelationId, DecodeError, Envelope,
    GetStatus, Message, MessageId, MessageType, StatusReport, decode,
};

use super::error::AdminError;

/// Richiesta `getStatus` con un identificatore opaco e la correlazione attesa.
pub(super) fn request() -> Result<Message, AdminError> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let message_id =
        MessageId::new(format!("status.{}.{stamp}", process::id())).map_err(|error| {
            AdminError::UnexpectedResponse {
                detail: error.to_string(),
            }
        })?;
    Ok(Message {
        envelope: Envelope::new(
            ApiSurface::Admin,
            ADMIN_SURFACE_VERSION,
            message_id,
            MessageType::GetStatus,
        ),
        body: Body::Admin(AdminMessage::GetStatus(GetStatus {})),
    })
}

/// Decodifica la risposta e ne verifica tipo e correlazione.
pub(super) fn interpret(document: &[u8], request: &Envelope) -> Result<StatusReport, AdminError> {
    let response = decode(document).map_err(|error| match error {
        DecodeError::IncompatibleVersion { found, supported } => AdminError::IncompatibleVersion {
            detail: format!("versione {found}, intervallo supportato {supported}"),
        },
        other => AdminError::Protocol(other),
    })?;
    if response.message_type() != MessageType::StatusReport {
        return Err(AdminError::UnexpectedResponse {
            detail: format!(
                "tipo {}, atteso statusReport",
                response.message_type().wire_name()
            ),
        });
    }
    let expected = CorrelationId::new(request.message_id.as_str()).map_err(|error| {
        AdminError::UnexpectedResponse {
            detail: error.to_string(),
        }
    })?;
    if response.envelope.correlation_id.as_ref() != Some(&expected) {
        return Err(AdminError::CorrelationMismatch);
    }
    match response.body {
        Body::Admin(AdminMessage::StatusReport(report)) => Ok(report),
        _ => Err(AdminError::UnexpectedResponse {
            detail: "corpo diverso da statusReport".to_owned(),
        }),
    }
}
