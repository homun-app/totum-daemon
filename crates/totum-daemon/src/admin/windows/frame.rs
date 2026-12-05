//! Framing della pipe: lo stesso prefisso di 4 byte big-endian e documento
//! JSON del canale Unix. Il server legge prima il solo prefisso, perché
//! l'impersonazione richiede un messaggio già letto e il corpo non va allocato
//! prima della verifica dell'account.
//!
//! Dal M3.3 l'endpoint del controller legge in due tempi, come il socket di
//! [`crate::admin::frame`] su Unix: il primo byte di un frame si attende senza
//! scadenza — o entro la pazienza del client — e soltanto da lì parte la
//! scadenza entro cui il frame iniziato deve completarsi. Le funzioni hanno
//! gli stessi nomi e la stessa semantica del backend Unix, così il servizio
//! delle connessioni non distingue la piattaforma.

use std::time::{Duration, Instant};

use totum_contract::frame::{FrameError, HEADER_BYTES, declared_length, length_header};

use super::AdminError;
use super::pipe::{self, Pipe};

pub(crate) use crate::admin::Lead;

/// Legge e valida il solo prefisso di lunghezza.
pub(super) fn read_header(pipe: &Pipe, deadline: Instant) -> Result<usize, AdminError> {
    let mut header = [0u8; HEADER_BYTES];
    pipe.read_exact(&mut header, deadline)?;
    declared_length(header).map_err(map_frame_error)
}

/// Legge il corpo della lunghezza già validata.
pub(crate) fn read_body(
    pipe: &Pipe,
    length: usize,
    deadline: Instant,
) -> Result<Vec<u8>, AdminError> {
    let mut document = vec![0u8; length];
    pipe.read_exact(&mut document, deadline)?;
    Ok(document)
}

/// Legge un frame completo.
pub(super) fn read_document(pipe: &Pipe, deadline: Instant) -> Result<Vec<u8>, AdminError> {
    let length = read_header(pipe, deadline)?;
    read_body(pipe, length, deadline)
}

/// Attende il primo byte del frame successivo.
///
/// Senza `patience` l'attesa non ha scadenza, perché una connessione di
/// `watch` resta muta per ore, ed è interrotta soltanto dalla chiusura
/// dell'altro capo o da [`Pipe::shutdown`]. Con una `patienza` l'attesa è al
/// più quella: [`Lead::Silent`] non chiude la connessione e non consuma nulla,
/// perché si legge un solo byte e l'operazione annullata non ne ha trasferiti.
/// Nessun corpo viene allocato prima del prefisso.
pub(crate) fn await_first_byte(
    pipe: &Pipe,
    patience: Option<Duration>,
) -> Result<Lead, AdminError> {
    let deadline = patience
        .filter(|patience| !patience.is_zero())
        .and_then(|patience| Instant::now().checked_add(patience));
    match pipe.read_lead(deadline) {
        Ok(Some(first)) => Ok(Lead::Byte(first)),
        Ok(None) if pipe.is_shutdown() => Ok(Lead::Closed),
        Ok(None) => Ok(Lead::Silent),
        Err(error) if pipe::is_closed(&error) => Ok(Lead::Closed),
        Err(error) => Err(transport(error)),
    }
}

/// Completa il prefisso di cui il primo byte è già arrivato e restituisce la
/// lunghezza dichiarata, già validata: zero e valori oltre il limite del
/// contratto sono rifiutati prima di allocare il corpo. Il corpo si legge poi
/// con [`read_body`]; fra i due passi chi serve la connessione impersona il
/// client, perché l'API esige un messaggio già letto e il corpo non deve
/// esistere prima della verifica dell'account.
pub(crate) fn read_header_after(
    pipe: &Pipe,
    first: u8,
    deadline: Instant,
) -> Result<usize, AdminError> {
    let mut header = [0u8; HEADER_BYTES];
    header[0] = first;
    pipe.read_exact(&mut header[1..], deadline)?;
    declared_length(header).map_err(map_frame_error)
}

/// Scrive un frame completo.
pub(crate) fn write_document(
    pipe: &Pipe,
    document: &[u8],
    deadline: Instant,
) -> Result<(), AdminError> {
    let header = length_header(document.len()).map_err(map_frame_error)?;
    let mut frame = Vec::with_capacity(HEADER_BYTES + document.len());
    frame.extend_from_slice(&header);
    frame.extend_from_slice(document);
    pipe.write_all(&frame, deadline)
}

fn map_frame_error(error: FrameError) -> AdminError {
    match error {
        FrameError::Empty => AdminError::EmptyFrame,
        FrameError::Oversized { found, limit } => AdminError::OversizedFrame { found, limit },
        FrameError::Truncated => AdminError::TruncatedFrame,
        FrameError::Io(error) => AdminError::Transport {
            detail: error.to_string(),
        },
    }
}

fn transport(error: std::io::Error) -> AdminError {
    AdminError::Transport {
        detail: error.to_string(),
    }
}
