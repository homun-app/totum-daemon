//! Framing dei canali locali su socket di dominio Unix: 4 byte big-endian
//! senza segno per la lunghezza, poi il documento JSON UTF-8 del contratto.
//!
//! La lunghezza è validata **prima** dell'allocazione: zero e valori oltre
//! [`totum_contract::MAX_MESSAGE_BYTES`] sono rifiutati senza leggere il corpo.
//! Lettura e scrittura usano una scadenza assoluta: ogni attesa è limitata al
//! tempo residuo, quindi un mittente lento byte per byte non allunga lo
//! scambio.
//!
//! Il canale del controller (M3.2) legge in due tempi, perché una connessione
//! di `watch` resta muta per ore: il primo byte di un frame si attende senza
//! scadenza — o entro la pazienza del client — e soltanto da lì parte la
//! scadenza di [`EXCHANGE_TIMEOUT`] entro cui il frame iniziato deve
//! completarsi. Il frame iniziato si completa in due passi — il prefisso e poi
//! il corpo, con [`read_header_after`] e [`read_body_after`] — perché chi
//! serve la connessione verifica l'account del peer quando il prefisso è
//! arrivato e il corpo non è ancora allocato; su Windows lo stesso ordine è
//! imposto dall'impersonazione della pipe (M3.3).

use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use totum_contract::frame::{FrameError, HEADER_BYTES, declared_length, length_header};

use super::{AdminError, EXCHANGE_TIMEOUT};

const EINVAL: i32 = 22;

pub(crate) use super::Lead;

/// Legge un frame completo entro la scadenza.
pub(crate) fn read_document(
    stream: &mut UnixStream,
    deadline: Instant,
) -> Result<Vec<u8>, AdminError> {
    let mut header = [0u8; HEADER_BYTES];
    read_exact(stream, &mut header, deadline)?;
    let length = declared_length(header).map_err(map_frame_error)?;
    read_body_after(stream, length, deadline)
}

/// Attende il primo byte del frame successivo.
///
/// Senza `patience` l'attesa non ha scadenza, perché una connessione di
/// `watch` resta muta per ore: la scadenza dei socket in lettura, impostata
/// dalla lettura del frame precedente, viene rimossa. Con una `patienza`
/// l'attesa è al più quella: [`Lead::Silent`] non chiude la connessione e non
/// consuma nulla. Nessun corpo viene allocato prima del prefisso.
pub(crate) fn await_first_byte(
    stream: &mut UnixStream,
    patience: Option<Duration>,
) -> Result<Lead, AdminError> {
    let timeout = patience.filter(|patience| !patience.is_zero());
    stream
        .set_read_timeout(timeout)
        .or_else(disconnected_timeout)
        .map_err(transport)?;
    let mut byte = [0u8; 1];
    loop {
        match stream.read(&mut byte) {
            Ok(0) => return Ok(Lead::Closed),
            Ok(_) => return Ok(Lead::Byte(byte[0])),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if is_timeout(&error) => return Ok(Lead::Silent),
            Err(error) => return Err(transport(error)),
        }
    }
}

/// Completa il prefisso di cui il primo byte è già arrivato e restituisce la
/// lunghezza dichiarata, già validata: zero e valori oltre il limite del
/// contratto sono rifiutati prima di allocare il corpo. Il corpo si legge poi
/// con [`read_body_after`]; fra i due passi chi serve la connessione può fare
/// ciò che richiede un messaggio già incominciato, come verificare l'account
/// del client.
pub(crate) fn read_header_after(
    stream: &mut UnixStream,
    first: u8,
    deadline: Instant,
) -> Result<usize, AdminError> {
    let mut header = [0u8; HEADER_BYTES];
    header[0] = first;
    read_exact(stream, &mut header[1..], deadline)?;
    declared_length(header).map_err(map_frame_error)
}

/// Legge il corpo della lunghezza già validata da [`read_header_after`].
pub(crate) fn read_body_after(
    stream: &mut UnixStream,
    length: usize,
    deadline: Instant,
) -> Result<Vec<u8>, AdminError> {
    let mut document = vec![0u8; length];
    read_exact(stream, &mut document, deadline)?;
    Ok(document)
}

/// Scrive un frame completo entro la scadenza.
pub(crate) fn write_document(
    stream: &mut UnixStream,
    document: &[u8],
    deadline: Instant,
) -> Result<(), AdminError> {
    let header = length_header(document.len()).map_err(map_frame_error)?;
    let mut frame = Vec::with_capacity(HEADER_BYTES + document.len());
    frame.extend_from_slice(&header);
    frame.extend_from_slice(document);
    write_all(stream, &frame, deadline)
}

fn read_exact(
    stream: &mut UnixStream,
    buffer: &mut [u8],
    deadline: Instant,
) -> Result<(), AdminError> {
    let mut filled = 0;
    while filled < buffer.len() {
        stream
            .set_read_timeout(Some(remaining(deadline)?))
            .or_else(disconnected_timeout)
            .map_err(transport)?;
        match stream.read(&mut buffer[filled..]) {
            Ok(0) => return Err(AdminError::TruncatedFrame),
            Ok(read) => filled += read,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if is_timeout(&error) => return Err(timeout()),
            Err(error) => {
                return Err(AdminError::Transport {
                    detail: error.to_string(),
                });
            }
        }
    }
    Ok(())
}

fn write_all(stream: &mut UnixStream, buffer: &[u8], deadline: Instant) -> Result<(), AdminError> {
    let mut written = 0;
    while written < buffer.len() {
        stream
            .set_write_timeout(Some(remaining(deadline)?))
            .or_else(disconnected_timeout)
            .map_err(transport)?;
        match stream.write(&buffer[written..]) {
            Ok(0) => {
                return Err(AdminError::Transport {
                    detail: "scrittura nulla sulla connessione".to_owned(),
                });
            }
            Ok(count) => written += count,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if is_timeout(&error) => return Err(timeout()),
            Err(error) => {
                return Err(AdminError::Transport {
                    detail: error.to_string(),
                });
            }
        }
    }
    Ok(())
}

fn remaining(deadline: Instant) -> Result<Duration, AdminError> {
    let now = Instant::now();
    if now >= deadline {
        return Err(timeout());
    }
    Ok(deadline - now)
}

/// macOS rifiuta `SO_RCVTIMEO`/`SO_SNDTIMEO` con `EINVAL` su un socket AF_UNIX
/// già disconnesso: la lettura successiva ottiene EOF e la scrittura un errore
/// di peer, entrambi immediati. Ogni altro errore resta un guasto del trasporto.
fn disconnected_timeout(error: io::Error) -> io::Result<()> {
    if error.raw_os_error() == Some(EINVAL) {
        return Ok(());
    }
    Err(error)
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

fn transport(error: io::Error) -> AdminError {
    AdminError::Transport {
        detail: error.to_string(),
    }
}

fn timeout() -> AdminError {
    AdminError::Timeout {
        limit: EXCHANGE_TIMEOUT,
    }
}

fn is_timeout(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}
