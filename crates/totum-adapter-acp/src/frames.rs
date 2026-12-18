//! Lettura delle cornici dal socket degli hook.
//!
//! La cornice è quella del contratto (`totum_contract::frame`): quattro byte
//! big-endian di lunghezza, poi il documento. Il codec condivide
//! deliberatamente con chi lo usa la lettura **con scadenza** da un socket:
//! l'adapter serve le connessioni una alla volta e una connessione muta non
//! deve tenere occupato il ciclo. La lunghezza dichiarata si verifica prima di
//! allocare il corpo e la scadenza vale per l'intera cornice, non per ogni
//! singola lettura: un mittente che invia un byte alla volta non può tenere
//! occupata la connessione oltre il limite.

use std::io::{ErrorKind, Read};
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::{Duration, Instant};

use totum_contract::frame::HEADER_BYTES;

/// Legge dal socket degli hook una cornice con scadenza complessiva `deadline`
/// e corpo al massimo `limit` byte; `None` se va scartata.
///
/// La lettura è non bloccante, con attese brevi fino alla scadenza: su macOS
/// `SO_RCVTIMEO` fallisce appena l'altro estremo ha chiuso, e l'hook chiude
/// subito dopo aver scritto. Una fine del flusso a metà cornice, una cornice
/// vuota o oltre il limite e un errore di lettura la fanno scartare.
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn framed(document: &[u8]) -> Vec<u8> {
        let mut bytes = (document.len() as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(document);
        bytes
    }

    #[test]
    fn hook_frames_respect_the_deadline_and_the_limit() {
        let (mut sender, mut receiver) = UnixStream::pair().expect("pair");
        let deadline = Instant::now() + Duration::from_secs(2);
        // Il mittente scrive dopo un atteso e chiude subito: la lettura riesce
        // lo stesso, anche se l'altro estremo è già chiuso.
        let writer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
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
    fn a_truncated_frame_is_discarded_like_an_empty_one() {
        // Lunghezza nulla, oltre il limite e cornice troncata si scartano; al
        // limite esatto passa.
        let (mut sender, mut receiver) = UnixStream::pair().expect("pair");
        sender
            .write_all(&0u32.to_be_bytes())
            .expect("cornice vuota");
        assert!(
            read_hook_frame(&mut receiver, Instant::now() + Duration::from_secs(2), 64).is_none()
        );
        let (mut sender, mut receiver) = UnixStream::pair().expect("pair");
        sender
            .write_all(&65u32.to_be_bytes())
            .expect("lunghezza oltre il limite");
        assert!(
            read_hook_frame(&mut receiver, Instant::now() + Duration::from_secs(2), 64).is_none()
        );
        let (mut sender, mut receiver) = UnixStream::pair().expect("pair");
        sender
            .write_all(&framed(b"abc")[..4 + 1])
            .expect("cornice troncata");
        drop(sender);
        assert!(
            read_hook_frame(&mut receiver, Instant::now() + Duration::from_secs(2), 64).is_none()
        );
        let (mut sender, mut receiver) = UnixStream::pair().expect("pair");
        sender
            .write_all(&framed(&[b'x'; 64]))
            .expect("cornice al limite");
        assert_eq!(
            read_hook_frame(&mut receiver, Instant::now() + Duration::from_secs(2), 64).as_deref(),
            Some(&[b'x'; 64][..])
        );
        // Il prefisso si legge dal contratto: quattro byte big-endian.
        let mut stream = Cursor::new(framed(b"one"));
        let mut header = [0u8; HEADER_BYTES];
        stream.read_exact(&mut header).expect("prefisso");
        assert_eq!(header, [0, 0, 0, 3]);
    }
}
