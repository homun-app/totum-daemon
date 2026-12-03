//! Client del canale amministrativo: scoperta in sola lettura, verifica
//! dell'account del server, una richiesta `getStatus` e una risposta.
//!
//! La scoperta non crea directory o file, non apre `state.lock` e non ripara
//! protezioni: usa la stessa verifica della radice del daemon in variante non
//! mutante. Una radice assente è una diagnosi di daemon non in esecuzione, non
//! un invito a crearla.

use std::io;
use std::io::ErrorKind;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use totum_contract::{
    ADMIN_SURFACE_VERSION, AdminMessage, ApiSurface, Body, CorrelationId, DecodeError, Envelope,
    GetStatus, Message, MessageId, MessageType, StatusReport, decode, encode,
};

use crate::platform;

use super::error::AdminError;
use super::{EXCHANGE_TIMEOUT, SOCKET_FILE};

/// Percorso dell'endpoint amministrativo, ricavato senza scrivere nulla.
///
/// Richiede che la radice per account esista e rispetti già la politica del
/// daemon. Una radice assente produce [`AdminError::StateAbsent`] e resta
/// assente.
pub fn status_endpoint() -> Result<PathBuf, AdminError> {
    let nominal = platform::state_root().map_err(AdminError::Platform)?;
    match platform::open_root_readonly(&nominal).map_err(AdminError::Platform)? {
        Some(root) => Ok(root.path().join(SOCKET_FILE)),
        None => Err(AdminError::StateAbsent { root: nominal }),
    }
}

/// Interroga il daemon e restituisce il suo stato.
///
/// L'account del server viene verificato con le credenziali del peer prima di
/// inviare la richiesta. La risposta deve essere un `statusReport` della
/// superficie A, con la versione supportata e la correlazione della richiesta:
/// un esito diverso è un errore, mai uno stato raggiungibile presunto.
pub fn query_status(endpoint: &Path) -> Result<StatusReport, AdminError> {
    let mut stream =
        UnixStream::connect(endpoint).map_err(|error| connect_error(endpoint, &error))?;
    require_server_account(platform::peer_uid(&stream), platform::euid())?;

    let request = request()?;
    let text = encode(&request).map_err(AdminError::Encode)?;
    let deadline = Instant::now() + EXCHANGE_TIMEOUT;
    super::frame::write_document(&mut stream, text.as_bytes(), deadline)?;
    let document = super::frame::read_document(&mut stream, deadline)?;
    interpret(&document, &request.envelope)
}

fn request() -> Result<Message, AdminError> {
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

fn interpret(document: &[u8], request: &Envelope) -> Result<StatusReport, AdminError> {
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

fn connect_error(endpoint: &Path, error: &io::Error) -> AdminError {
    match error.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => AdminError::EndpointAbsent {
            endpoint: endpoint.to_path_buf(),
        },
        _ => AdminError::Connect {
            endpoint: endpoint.to_path_buf(),
            detail: error.to_string(),
        },
    }
}

/// Confronta l'account del server con quello del client.
pub(super) fn require_server_account(
    peer: io::Result<u32>,
    expected: u32,
) -> Result<(), AdminError> {
    match peer {
        Ok(uid) if uid == expected => Ok(()),
        Ok(uid) => Err(AdminError::ForeignServer {
            expected,
            actual: uid,
        }),
        Err(error) => Err(AdminError::PeerUnavailable {
            detail: error.to_string(),
        }),
    }
}
