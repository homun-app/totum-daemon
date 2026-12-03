//! Cornice di trasporto condivisa: quattro byte big-endian senza segno per la
//! lunghezza, poi un documento JSON del contratto.
//!
//! Il prefisso è trasporto, non envelope: non aggiunge campi al documento. La
//! lunghezza è validata **prima** dell'allocazione del corpo; zero e valori
//! oltre [`MAX_MESSAGE_BYTES`] sono rifiutati. Lo stesso codec è usato dal
//! canale amministrativo locale e dal canale dell'adapter; le scadenze e i
//! timeout restano responsabilità di chi legge o scrive.
//!
//! Questo modulo non apre socket, processi o listener e non conosce il ruolo
//! dei due estremi.

use std::fmt;
use std::io::{self, ErrorKind, Read, Write};

use crate::MAX_MESSAGE_BYTES;

/// Byte del prefisso di lunghezza.
pub const HEADER_BYTES: usize = 4;

/// Guasto della cornice di trasporto.
#[derive(Debug)]
pub enum FrameError {
    /// La lunghezza dichiarata è zero.
    Empty,
    /// La lunghezza dichiarata supera il limite del contratto.
    Oversized { found: usize, limit: usize },
    /// Il flusso è finito a metà di un frame.
    Truncated,
    /// Errore di I/O del flusso.
    Io(io::Error),
}

impl fmt::Display for FrameError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("frame with zero-length body"),
            Self::Oversized { found, limit } => write!(
                formatter,
                "frame declares {found} bytes, the working limit is {limit}"
            ),
            Self::Truncated => formatter.write_str("frame truncated before its declared end"),
            Self::Io(error) => write!(formatter, "frame transport error: {error}"),
        }
    }
}

impl std::error::Error for FrameError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for FrameError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Valida il prefisso e restituisce la lunghezza del corpo.
pub fn declared_length(header: [u8; HEADER_BYTES]) -> Result<usize, FrameError> {
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 {
        return Err(FrameError::Empty);
    }
    if length > MAX_MESSAGE_BYTES {
        return Err(FrameError::Oversized {
            found: length,
            limit: MAX_MESSAGE_BYTES,
        });
    }
    Ok(length)
}

/// Costruisce il prefisso per un corpo di `length` byte.
pub fn length_header(length: usize) -> Result<[u8; HEADER_BYTES], FrameError> {
    if length == 0 {
        return Err(FrameError::Empty);
    }
    if length > MAX_MESSAGE_BYTES {
        return Err(FrameError::Oversized {
            found: length,
            limit: MAX_MESSAGE_BYTES,
        });
    }
    let length = u32::try_from(length).map_err(|_| FrameError::Oversized {
        found: length,
        limit: MAX_MESSAGE_BYTES,
    })?;
    Ok(length.to_be_bytes())
}

/// Legge un frame completo dal flusso, senza scadenza propria.
///
/// Un lettore che deve imporre un timeout lo applica al flusso sottostante
/// oppure usa [`declared_length`] e legge il corpo da sé.
pub fn read_frame(reader: &mut impl Read) -> Result<Vec<u8>, FrameError> {
    let mut header = [0u8; HEADER_BYTES];
    read_exact(reader, &mut header)?;
    let length = declared_length(header)?;
    let mut document = vec![0u8; length];
    read_exact(reader, &mut document)?;
    Ok(document)
}

/// Scrive un frame completo e svuota il flusso.
pub fn write_frame(writer: &mut impl Write, document: &[u8]) -> Result<(), FrameError> {
    let header = length_header(document.len())?;
    writer.write_all(&header).map_err(FrameError::Io)?;
    writer.write_all(document).map_err(FrameError::Io)?;
    writer.flush().map_err(FrameError::Io)
}

fn read_exact(reader: &mut impl Read, buffer: &mut [u8]) -> Result<(), FrameError> {
    let mut filled = 0;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..]) {
            Ok(0) => return Err(FrameError::Truncated),
            Ok(read) => filled += read,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(FrameError::Io(error)),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_preserves_the_document() {
        let mut buffer = Vec::new();
        write_frame(&mut buffer, b"{\"ok\":true}").expect("frame scritto");
        assert_eq!(&buffer[..HEADER_BYTES], &(11u32).to_be_bytes());
        let mut reader = buffer.as_slice();
        assert_eq!(
            read_frame(&mut reader).expect("frame letto"),
            b"{\"ok\":true}"
        );
    }

    #[test]
    fn zero_length_is_rejected_before_allocation() {
        assert!(matches!(
            declared_length(0u32.to_be_bytes()),
            Err(FrameError::Empty)
        ));
        assert!(matches!(length_header(0), Err(FrameError::Empty)));
        assert!(matches!(
            read_frame(&mut &0u32.to_be_bytes()[..]),
            Err(FrameError::Empty)
        ));
    }

    #[test]
    fn oversized_length_is_rejected_with_the_found_value() {
        let length = (MAX_MESSAGE_BYTES + 1) as u32;
        match declared_length(length.to_be_bytes()) {
            Err(FrameError::Oversized { found, limit }) => {
                assert_eq!(found, MAX_MESSAGE_BYTES + 1);
                assert_eq!(limit, MAX_MESSAGE_BYTES);
            }
            other => panic!("atteso Oversized, trovato {other:?}"),
        }
        assert!(matches!(
            length_header(MAX_MESSAGE_BYTES + 1),
            Err(FrameError::Oversized { .. })
        ));
    }

    #[test]
    fn truncated_body_is_reported_as_truncated() {
        let mut buffer = Vec::new();
        buffer.extend_from_slice(&(10u32).to_be_bytes());
        buffer.extend_from_slice(b"short");
        assert!(matches!(
            read_frame(&mut buffer.as_slice()),
            Err(FrameError::Truncated)
        ));
    }

    #[test]
    fn a_maximum_document_round_trips() {
        let document = vec![b'x'; MAX_MESSAGE_BYTES];
        let mut buffer = Vec::new();
        write_frame(&mut buffer, &document).expect("frame massimo scritto");
        let mut reader = buffer.as_slice();
        assert_eq!(
            read_frame(&mut reader).expect("frame massimo letto").len(),
            MAX_MESSAGE_BYTES
        );
    }
}
