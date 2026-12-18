//! Lettura delle cornici con le distinzioni che servono all'adapter.
//!
//! La cornice è quella del contratto (`totum_contract::frame`): quattro byte
//! big-endian di lunghezza, poi il documento. Qui si aggiungono soltanto
//! tre cose che il codec condivide deliberatamente con chi lo usa:
//! distinguere la fine pulita di stdin da una cornice troncata; leggere dal
//! socket degli hook con una scadenza complessiva e un limite di corpo più
//! stretto di quello del contratto; leggere senza scadenza, con lo stesso
//! limite di corpo, come fa l'hook con la cornice di decisione. In ogni caso
//! la lunghezza dichiarata si verifica prima di allocare il corpo.

use std::io::{ErrorKind, Read};
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::{Duration, Instant};

use totum_contract::MAX_MESSAGE_BYTES;
use totum_contract::frame::{FrameError, HEADER_BYTES};

/// Esito della lettura di una cornice dal flusso dell'hub.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum HubFrame {
    /// Documento completo.
    Document(Vec<u8>),
    /// Fine di stdin allineata al confine di una cornice: arresto pulito.
    EndOfStream,
}

/// Legge una cornice dall'hub. Una fine a metà cornice è `Truncated`, come
/// una cornice vuota o oltre il limite del contratto.
pub(crate) fn read_hub_frame(reader: &mut impl Read) -> Result<HubFrame, FrameError> {
    let mut header = [0u8; HEADER_BYTES];
    // Il primo byte distingue la fine pulita da una cornice troncata.
    loop {
        match reader.read(&mut header[..1]) {
            Ok(0) => return Ok(HubFrame::EndOfStream),
            Ok(_) => break,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(FrameError::Io(error)),
        }
    }
    read_exact(reader, &mut header[1..])?;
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
    let mut document = vec![0u8; length];
    read_exact(reader, &mut document)?;
    Ok(HubFrame::Document(document))
}

/// Legge dal socket degli hook una cornice con scadenza complessiva `deadline`
/// e corpo al massimo `limit` byte; `None` se va scartata.
///
/// La lettura è non bloccante, con attese di 2 ms fino alla scadenza: su macOS
/// `SO_RCVTIMEO` fallisce appena l'altro estremo ha chiuso, e l'hook chiude
/// subito dopo aver scritto. La scadenza vale per l'intera cornice, non per
/// ogni singola lettura: un mittente che invia un byte alla volta non può
/// tenere occupata la connessione oltre il limite.
pub(crate) fn read_hook_frame(
    stream: &mut UnixStream,
    deadline: Instant,
    limit: usize,
) -> Option<Vec<u8>> {
    stream.set_nonblocking(true).ok()?;
    let mut header = [0u8; HEADER_BYTES];
    read_before(stream, &mut header, deadline)?;
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 || length > limit {
        return None;
    }
    let mut body = vec![0u8; length];
    read_before(stream, &mut body, deadline)?;
    Some(body)
}

/// Legge dal socket una cornice **senza scadenza**, con il corpo al massimo
/// `limit` byte; `None` se va scartata.
///
/// È la lettura della decisione nell'hook (M5), che attende senza scadenza
/// propria: la scadenza è dell'adapter, che chiude la connessione. Per lo
/// stesso motivo la lunghezza dichiarata si verifica **prima** di allocare il
/// corpo: una cornice oltre `limit` non è una risposta valida, e non si
/// attende un corpo che non si ha intenzione di leggere. Una fine del flusso
/// o un errore a metà cornice la fa scartare.
pub(crate) fn read_bounded_frame(stream: &mut impl Read, limit: usize) -> Option<Vec<u8>> {
    let mut header = [0u8; HEADER_BYTES];
    stream.read_exact(&mut header).ok()?;
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 || length > limit {
        return None;
    }
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body).ok()?;
    Some(body)
}

/// Intervallo fra un tentativo di lettura e l'altro quando non c'è nulla.
const READ_POLL: Duration = Duration::from_millis(2);

/// Riempie `buffer` da un socket non bloccante entro `deadline`; `None` alla
/// scadenza, alla fine del flusso o per un errore di lettura.
fn read_before(stream: &mut UnixStream, buffer: &mut [u8], deadline: Instant) -> Option<()> {
    let mut filled = 0;
    while filled < buffer.len() {
        match stream.read(&mut buffer[filled..]) {
            Ok(0) => return None,
            Ok(read) => filled += read,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                // Niente da leggere: breve attesa, mai oltre la scadenza.
                let remaining = deadline.checked_duration_since(Instant::now())?;
                thread::sleep(READ_POLL.min(remaining));
            }
            Err(_) => return None,
        }
    }
    Some(())
}

/// `read_exact` del contratto, senza scadenza: la fine del flusso a metà è
/// `Truncated`.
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
    use std::io::{Cursor, Write};
    use std::time::Duration;

    fn framed(document: &[u8]) -> Vec<u8> {
        let mut bytes = (document.len() as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(document);
        bytes
    }

    #[test]
    fn hub_frames_and_a_clean_end_are_told_apart() {
        let mut stream = framed(b"one");
        stream.extend(framed(b"two"));
        let mut input = Cursor::new(stream);
        for expected in ["one", "two"] {
            match read_hub_frame(&mut input) {
                Ok(HubFrame::Document(document)) => assert_eq!(document, expected.as_bytes()),
                other => panic!("cornice attesa, trovato {other:?}"),
            }
        }
        assert!(matches!(
            read_hub_frame(&mut input),
            Ok(HubFrame::EndOfStream)
        ));
        let mut empty = Cursor::new(Vec::<u8>::new());
        assert!(matches!(
            read_hub_frame(&mut empty),
            Ok(HubFrame::EndOfStream)
        ));
    }

    #[test]
    fn truncated_empty_and_oversized_hub_frames_are_errors() {
        let mut truncated = Cursor::new([0u8, 0, 0, 10, b'x']);
        assert!(matches!(
            read_hub_frame(&mut truncated),
            Err(FrameError::Truncated)
        ));
        let mut partial_header = Cursor::new([0u8, 0]);
        assert!(matches!(
            read_hub_frame(&mut partial_header),
            Err(FrameError::Truncated)
        ));
        let mut empty_frame = Cursor::new([0u8, 0, 0, 0]);
        assert!(matches!(
            read_hub_frame(&mut empty_frame),
            Err(FrameError::Empty)
        ));
        let mut oversized = Cursor::new(((MAX_MESSAGE_BYTES + 1) as u32).to_be_bytes());
        assert!(matches!(
            read_hub_frame(&mut oversized),
            Err(FrameError::Oversized { .. })
        ));
    }

    #[test]
    fn hook_frames_respect_the_deadline_and_the_limit() {
        let (mut sender, mut receiver) = UnixStream::pair().expect("pair");
        let deadline = Instant::now() + Duration::from_secs(2);
        // Il mittente scrive dopo un atteso e chiude subito: la lettura riesce
        // lo stesso, anche se l'altro estremo è già chiuso.
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            sender.write_all(&framed(b"{\"v\":1}")).expect("scrittura");
            drop(sender);
        });
        let body = read_hook_frame(&mut receiver, deadline, 1024).expect("cornice");
        assert_eq!(body, b"{\"v\":1}");
        writer.join().expect("thread");
        // Scadenza già trascorsa.
        assert!(read_hook_frame(&mut receiver, Instant::now(), 1024).is_none());
        // Corpo oltre il limite.
        let (mut sender, mut receiver) = UnixStream::pair().expect("pair");
        sender.write_all(&framed(&[b'x'; 65])).expect("scrittura");
        assert!(
            read_hook_frame(&mut receiver, Instant::now() + Duration::from_secs(2), 64).is_none()
        );
        drop(sender);
        // Un mittente che scrive e chiude prima della lettura: i byte restano.
        let (mut sender, mut receiver) = UnixStream::pair().expect("pair");
        sender.write_all(&framed(b"late")).expect("scrittura");
        drop(sender);
        let body = read_hook_frame(&mut receiver, Instant::now() + Duration::from_secs(2), 64)
            .expect("cornice già consegnata");
        assert_eq!(body, b"late");
        // Un mittente che non scrive: la scadenza complessiva scatta.
        let (_silent, mut receiver) = UnixStream::pair().expect("pair");
        let started = Instant::now();
        assert!(read_hook_frame(&mut receiver, started + Duration::from_millis(100), 64).is_none());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn bounded_frames_check_the_declared_length_before_the_body() {
        // Dal memoria: oltre il limite, vuota e troncata si scartano; al
        // limite esatto passa.
        let mut oversized = Cursor::new(framed(&[b'x'; 65]));
        assert!(read_bounded_frame(&mut oversized, 64).is_none());
        let mut empty = Cursor::new(0u32.to_be_bytes());
        assert!(read_bounded_frame(&mut empty, 64).is_none());
        let mut truncated = Cursor::new(framed(b"short")[..4 + 2].to_vec());
        assert!(read_bounded_frame(&mut truncated, 64).is_none());
        let mut exact = Cursor::new(framed(&[b'x'; 64]));
        assert_eq!(
            read_bounded_frame(&mut exact, 64).as_deref(),
            Some(&[b'x'; 64][..])
        );

        // Dal socket, senza scadenza: un mittente che dichiara oltre il
        // limite e non scrive il corpo non viene atteso. La lettura non ha
        // una scadenza propria: è la lunghezza a fermarla, subito.
        let (mut sender, mut receiver) = UnixStream::pair().expect("pair");
        for length in [65u32, 64 * 1024, u32::MAX, 0] {
            sender.write_all(&length.to_be_bytes()).expect("prefisso");
            let started = Instant::now();
            assert!(
                read_bounded_frame(&mut receiver, 64).is_none(),
                "lunghezza {length}"
            );
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "lunghezza {length}: {:?}",
                started.elapsed()
            );
        }
        // Entro il limite il corpo si attende, anche se arriva a pezzi e in
        // ritardo.
        sender.write_all(&64u32.to_be_bytes()).expect("prefisso");
        let writer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            sender.write_all(&[b'y'; 30]).expect("pezzo");
            sender.write_all(&[b'y'; 34]).expect("pezzo");
        });
        let body = read_bounded_frame(&mut receiver, 64).expect("cornice");
        writer.join().expect("thread");
        assert_eq!(body, vec![b'y'; 64]);
        // Il mittente chiude a metà cornice: si scarta.
        let (mut sender, mut receiver) = UnixStream::pair().expect("pair");
        sender
            .write_all(&framed(b"abc")[..4 + 1])
            .expect("cornice troncata");
        drop(sender);
        assert!(read_bounded_frame(&mut receiver, 64).is_none());
    }
}
