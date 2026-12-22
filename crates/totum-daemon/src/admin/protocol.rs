//! Richieste e interpretazione delle risposte del canale amministrativo,
//! comuni a tutti i trasporti. Il documento e la correlazione sono quelli del
//! contratto: un esito diverso è un errore, mai uno stato raggiungibile
//! presunto.

use std::process;
use std::time::{SystemTime, UNIX_EPOCH};

use totum_contract::{
    ADMIN_SURFACE_VERSION, AdminMessage, AdminShutdown, ApiSurface, Body, CorrelationId,
    DecodeError, Envelope, GetStatus, Message, MessageId, MessageType, StatusReport, decode,
};

use super::error::AdminError;

/// Richiesta `getStatus` con un identificatore opaco e la correlazione attesa.
pub(super) fn request() -> Result<Message, AdminError> {
    request_with(AdminMessage::GetStatus(GetStatus {}))
}

/// Richiesta `shutdown` (D15): chiede l'arresto ordinato del daemon.
pub(super) fn shutdown_request() -> Result<Message, AdminError> {
    request_with(AdminMessage::AdminShutdown(AdminShutdown {}))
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

/// Decodifica una risposta, classificando l'errore di versione.
fn decode_response(document: &[u8]) -> Result<Message, AdminError> {
    decode(document).map_err(|error| match error {
        DecodeError::IncompatibleVersion { found, supported } => AdminError::IncompatibleVersion {
            detail: format!("versione {found}, intervallo supportato {supported}"),
        },
        other => AdminError::Protocol(other),
    })
}

/// Verifica che la risposta porti la correlazione della richiesta: la stessa
/// regola per ogni risposta della superficie A servita dal canale.
fn check_correlation(response: &Message, request: &Envelope) -> Result<(), AdminError> {
    let expected = CorrelationId::new(request.message_id.as_str()).map_err(|error| {
        AdminError::UnexpectedResponse {
            detail: error.to_string(),
        }
    })?;
    if response.envelope.correlation_id.as_ref() != Some(&expected) {
        return Err(AdminError::CorrelationMismatch);
    }
    Ok(())
}

/// Decodifica la risposta e ne verifica tipo e correlazione.
pub(super) fn interpret(document: &[u8], request: &Envelope) -> Result<StatusReport, AdminError> {
    let response = decode_response(document)?;
    if response.message_type() != MessageType::StatusReport {
        return Err(AdminError::UnexpectedResponse {
            detail: format!(
                "tipo {}, atteso statusReport",
                response.message_type().wire_name()
            ),
        });
    }
    check_correlation(&response, request)?;
    match response.body {
        Body::Admin(AdminMessage::StatusReport(report)) => Ok(report),
        _ => Err(AdminError::UnexpectedResponse {
            detail: "corpo diverso da statusReport".to_owned(),
        }),
    }
}

/// Decodifica la risposta a `shutdown` e ne verifica tipo e correlazione
/// (D15): l'unica risposta ammessa è `shutdownAccepted`.
pub(super) fn interpret_shutdown(document: &[u8], request: &Envelope) -> Result<(), AdminError> {
    let response = decode_response(document)?;
    if response.message_type() != MessageType::ShutdownAccepted {
        return Err(AdminError::UnexpectedResponse {
            detail: format!(
                "tipo {}, atteso shutdownAccepted",
                response.message_type().wire_name()
            ),
        });
    }
    check_correlation(&response, request)?;
    match response.body {
        Body::Admin(AdminMessage::ShutdownAccepted(_)) => Ok(()),
        _ => Err(AdminError::UnexpectedResponse {
            detail: "corpo diverso da shutdownAccepted".to_owned(),
        }),
    }
}

/// Vero per le richieste dell'amministrazione dei controller (D14 e, da
/// AD-071, il cambio dei grant e la rinomina): le loro risposte sono quelle
/// sui controller.
fn is_controller_request(request: &Envelope) -> bool {
    matches!(
        request.message_type,
        MessageType::ListControllers
            | MessageType::RevokeController
            | MessageType::SetControllerGrants
            | MessageType::RenameController
    )
}

/// Vero per le tre richieste sui progetti consentiti (N7): le loro risposte
/// sono quelle sui progetti.
fn is_project_request(request: &Envelope) -> bool {
    matches!(
        request.message_type,
        MessageType::ListLocalProjects | MessageType::AddProject | MessageType::RemoveProject
    )
}

/// Vero per le quattro richieste della finestra di pairing — `openPairing`,
/// `pairingStatus`, `pairingConfirm` e, da AD-070, `cancelPairing` —: le loro
/// risposte sono quelle della finestra.
fn is_pairing_request(request: &Envelope) -> bool {
    matches!(
        request.message_type,
        MessageType::OpenPairing
            | MessageType::PairingStatus
            | MessageType::PairingConfirm
            | MessageType::CancelPairing
    )
}

/// Vero per la richiesta di lettura del log (D16): le sue risposte sono
/// l'elenco dei record e il rifiuto tipizzato.
fn is_log_request(request: &Envelope) -> bool {
    request.message_type == MessageType::ReadLog
}

/// Decodifica una risposta della finestra di pairing, dell'amministrazione
/// dei controller (D14), dei progetti consentiti (N7) o della lettura del log
/// (D16) e ne verifica la correlazione.
///
/// Sono ammesse le risposte del contratto di quelle famiglie, comprese le
/// tipizzate come rifiuto — `pairingError`, `controllerError`,
/// `projectError` e `logError` —: un rifiuto tipizzato è una risposta valida,
/// non un guasto del canale. Ogni risposta appartiene alla propria famiglia
/// di richieste.
pub(super) fn interpret_pairing(
    document: &[u8],
    request: &Envelope,
) -> Result<AdminMessage, AdminError> {
    let response = decode_response(document)?;
    check_correlation(&response, request)?;
    match response.body {
        Body::Admin(
            body @ (AdminMessage::PairingOpened(_)
            | AdminMessage::PairingStatusReport(_)
            | AdminMessage::PairingDecision(_)
            | AdminMessage::PairingError(_)),
        ) if is_pairing_request(request) => Ok(body),
        Body::Admin(
            body @ (AdminMessage::ControllerList(_)
            | AdminMessage::ControllerRevoked(_)
            | AdminMessage::ControllerGrantsSet(_)
            | AdminMessage::ControllerRenamed(_)
            | AdminMessage::ControllerError(_)),
        ) if is_controller_request(request) => Ok(body),
        Body::Admin(
            body @ (AdminMessage::LocalProjectList(_)
            | AdminMessage::ProjectAdded(_)
            | AdminMessage::ProjectRemoved(_)
            | AdminMessage::ProjectError(_)),
        ) if is_project_request(request) => Ok(body),
        Body::Admin(body @ (AdminMessage::LogRecords(_) | AdminMessage::LogError(_)))
            if is_log_request(request) =>
        {
            Ok(body)
        }
        _ => Err(AdminError::UnexpectedResponse {
            detail: format!(
                "tipo {}, atteso una risposta a {}",
                response.message_type().wire_name(),
                request.message_type.wire_name()
            ),
        }),
    }
}
