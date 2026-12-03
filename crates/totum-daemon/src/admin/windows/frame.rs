//! Framing della pipe: lo stesso prefisso di 4 byte big-endian e documento
//! JSON del canale Unix. Il server legge prima il solo prefisso, perché
//! l'impersonazione richiede un messaggio già letto e il corpo non va allocato
//! prima della verifica dell'account.

use std::time::Instant;

use totum_contract::frame::{FrameError, HEADER_BYTES, declared_length, length_header};

use super::AdminError;
use super::pipe::Pipe;

/// Legge e valida il solo prefisso di lunghezza.
pub(super) fn read_header(pipe: &Pipe, deadline: Instant) -> Result<usize, AdminError> {
    let mut header = [0u8; HEADER_BYTES];
    pipe.read_exact(&mut header, deadline)?;
    declared_length(header).map_err(map_frame_error)
}

/// Legge il corpo della lunghezza già validata.
pub(super) fn read_body(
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

/// Scrive un frame completo.
pub(super) fn write_document(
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
