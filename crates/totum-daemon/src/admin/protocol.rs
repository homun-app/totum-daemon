//! Richieste e interpretazione delle risposte del canale amministrativo,
//! comuni a tutti i trasporti. Il documento e la correlazione sono quelli del
//! contratto: un esito diverso è un errore, mai uno stato raggiungibile
//! presunto.

use std::process;
use std::time::{SystemTime, UNIX_EPOCH};

use totum_contract::{
    ADMIN_SURFACE_VERSION, AdminMessage, ApiSurface, Body, CorrelationId, DecodeError, Envelope,
    GetStatus, Message, MessageId, MessageType, StatusReport, decode,
};

use super::error::AdminError;

/// Richiesta `getStatus` con un identificatore opaco e la correlazione attesa.
pub(super) fn request() -> Result<Message, AdminError> {
    request_with(AdminMessage::GetStatus(GetStatus {}))
}

/// Richiesta amministrativa con un identificatore opaco e unico per processo.
pub(super) fn request_with(body: AdminMessage) -> Result<Message, AdminError> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let message_id =
        MessageId::new(format!("admin.{}.{stamp}", process::id())).map_err(|error| {
            AdminError::UnexpectedResponse {
                detail: error.to_string(),
            }
        })?;
    Ok(Message {
        envelope: Envelope::new(
            ApiSurface::Admin,
            ADMIN_SURFACE_VERSION,
            message_id,
            body.message_type(),
        ),
        body: Body::Admin(body),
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

/// Decodifica una risposta della finestra di pairing e ne verifica la
/// correlazione.
///
/// Sono ammesse le quattro risposte del contratto, compreso `pairingError`:
/// un rifiuto tipizzato è una risposta valida, non un guasto del canale.
pub(super) fn interpret_pairing(
    document: &[u8],
    request: &Envelope,
) -> Result<AdminMessage, AdminError> {
    let response = decode(document).map_err(|error| match error {
        DecodeError::IncompatibleVersion { found, supported } => AdminError::IncompatibleVersion {
            detail: format!("versione {found}, intervallo supportato {supported}"),
        },
        other => AdminError::Protocol(other),
    })?;
    let expected = CorrelationId::new(request.message_id.as_str()).map_err(|error| {
        AdminError::UnexpectedResponse {
            detail: error.to_string(),
        }
    })?;
    if response.envelope.correlation_id.as_ref() != Some(&expected) {
        return Err(AdminError::CorrelationMismatch);
    }
    match response.body {
        Body::Admin(
            body @ (AdminMessage::PairingOpened(_)
            | AdminMessage::PairingStatusReport(_)
            | AdminMessage::PairingDecision(_)
            | AdminMessage::PairingError(_)),
        ) => Ok(body),
        _ => Err(AdminError::UnexpectedResponse {
            detail: format!(
                "tipo {}, atteso una risposta della finestra di pairing",
                response.message_type().wire_name()
            ),
        }),
    }
}
