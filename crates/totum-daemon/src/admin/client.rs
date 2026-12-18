//! Client del canale amministrativo: scoperta in sola lettura, verifica
//! dell'account del server, una richiesta — `getStatus`, della finestra di
//! pairing, dei controller, del log o `shutdown` — e una risposta.
//!
//! La scoperta non crea directory o file, non apre `state.lock` e non ripara
//! protezioni: usa la stessa verifica della radice del daemon in variante non
//! mutante. Una radice assente è una diagnosi di daemon non in esecuzione, non
//! un invito a crearla.

use std::io;
use std::io::ErrorKind;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Instant;

use totum_contract::{AdminMessage, Message, StatusReport};

use crate::platform;

use super::error::AdminError;
use super::protocol::{
    interpret, interpret_pairing, interpret_shutdown, request, request_with, shutdown_request,
};
use super::{EXCHANGE_TIMEOUT, EndpointKind, SOCKET_FILE};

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
    let document = round_trip(&mut stream, &request)?;
    interpret(&document, &request.envelope)
}

/// Invia una richiesta della finestra di pairing al daemon in esecuzione e
/// restituisce la risposta tipizzata.
///
/// La scoperta e la connessione sono quelle di `getStatus`: l'account del
/// server è verificato prima di inviare la richiesta e la correlazione della
/// risposta è obbligatoria. Un `pairingError` è una risposta valida e viene
/// restituito al chiamante.
pub fn pairing_exchange(body: AdminMessage) -> Result<AdminMessage, AdminError> {
    let endpoint = status_endpoint()?;
    pairing_exchange_at(&endpoint, body)
}

/// Invia una richiesta sui controller (D14) — `listControllers` o
/// `revokeController` — al daemon in esecuzione e restituisce la risposta
/// tipizzata. Scoperta, verifica del server e correlazione sono quelle della
/// finestra di pairing; un `controllerError` è una risposta valida.
pub fn admin_exchange(body: AdminMessage) -> Result<AdminMessage, AdminError> {
    pairing_exchange(body)
}

/// Invia una richiesta di lettura del log (D16), `readLog`, al daemon in
/// esecuzione e restituisce la risposta tipizzata. Scoperta, verifica del
/// server e correlazione sono quelle della finestra di pairing; un
/// `logError` è una risposta valida e viene restituito al chiamante.
pub fn log_exchange(body: AdminMessage) -> Result<AdminMessage, AdminError> {
    pairing_exchange(body)
}

/// Chiede al daemon in esecuzione l'arresto ordinato (D15) e attende la
/// risposta `shutdownAccepted`.
///
/// Scoperta, verifica dell'account del server e correlazione sono quelle di
/// `getStatus`. `Ok(())` significa soltanto che la richiesta è stata accettata:
/// l'arresto procede nel daemon e l'endpoint smette di rispondere subito dopo.
pub fn request_shutdown(endpoint: &Path) -> Result<(), AdminError> {
    let mut stream =
        UnixStream::connect(endpoint).map_err(|error| connect_error(endpoint, &error))?;
    require_server_account(platform::peer_uid(&stream), platform::euid())?;

    let request = shutdown_request()?;
    let document = round_trip(&mut stream, &request)?;
    interpret_shutdown(&document, &request.envelope)
}

fn pairing_exchange_at(endpoint: &Path, body: AdminMessage) -> Result<AdminMessage, AdminError> {
    let mut stream =
        UnixStream::connect(endpoint).map_err(|error| connect_error(endpoint, &error))?;
    require_server_account(platform::peer_uid(&stream), platform::euid())?;

    let request = request_with(body)?;
    let document = round_trip(&mut stream, &request)?;
    interpret_pairing(&document, &request.envelope)
}

/// Scrive la richiesta e legge la risposta entro il limite complessivo dello
/// scambio, dalla connessione alla chiusura.
fn round_trip(stream: &mut UnixStream, request: &Message) -> Result<Vec<u8>, AdminError> {
    let text = totum_contract::encode(request).map_err(AdminError::Encode)?;
    let deadline = Instant::now() + EXCHANGE_TIMEOUT;
    super::frame::write_document(stream, text.as_bytes(), deadline)?;
    super::frame::read_document(stream, deadline)
}

fn connect_error(endpoint: &Path, error: &io::Error) -> AdminError {
    match error.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => AdminError::EndpointAbsent {
            kind: EndpointKind::Admin,
            endpoint: endpoint.to_path_buf(),
        },
        _ => AdminError::Connect {
            endpoint: endpoint.to_path_buf(),
            detail: error.to_string(),
        },
    }
}

/// Confronta l'account del server con quello del client.
pub(crate) fn require_server_account(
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
