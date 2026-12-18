//! Socket locale degli hook di Gemini CLI: apertura protetta e ciclo di
//! accettazione.
//!
//! Il socket vive al percorso dato con `--hook-socket`. La directory che lo
//! contiene deve esistere, essere dell'account corrente ed escludere gruppo e
//! altri (0700); il file del socket ha modalità 0600. Un file già presente si
//! sostituisce solo se è un socket.
//!
//! Ogni connessione porta una cornice, letta con scadenza di 1 s e corpo al
//! massimo di 16 KiB. Un altro account viene chiuso senza leggere
//! (`native::peer_uid`). Una cornice non valida si scarta senza chiudere
//! l'adapter: a differenza del socket degli hook di Claude Code, qui non c'è
//! alcuna connessione tenuta aperta, perché ogni segnale è asincrono e
//! l'adapter non risponde mai.
//!
//! Le connessioni si servono una alla volta, nell'ordine in cui arrivano: i
//! segnali non portano un numero di sequenza e il loro ordine è l'unico ordine
//! disponibile. Una connessione lenta occupa al massimo la sua scadenza; le
//! altre restano in coda nel backlog del listener.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crate::frames;
use crate::hook::{self, SignalFrame};
use crate::native;

/// Scadenza di lettura di una connessione degli hook.
const READ_BUDGET: Duration = Duration::from_secs(1);

/// Attesa dopo un errore di accettazione, raddoppiata fino a un massimo.
const BACKOFF: Duration = Duration::from_millis(10);
const MAX_BACKOFF: Duration = Duration::from_millis(500);

/// Il file del socket creato da questo processo, rimosso all'uscita.
///
/// La rimozione avviene soltanto se il percorso indica ancora **quel** socket
/// (stesso dispositivo e stesso inode): un socket che nel frattempo è stato
/// sostituito da un'altra istanza resta al suo posto.
#[derive(Debug)]
pub(crate) struct SocketGuard {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl Drop for SocketGuard {
    fn drop(&mut self) {
        let still_ours = fs::symlink_metadata(&self.path).is_ok_and(|metadata| {
            metadata.file_type().is_socket()
                && metadata.dev() == self.device
                && metadata.ino() == self.inode
        });
        if still_ours {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Verifica la directory, sostituisce un socket precedente, apre e protegge.
pub(crate) fn bind(path: &Path) -> Result<(SocketGuard, UnixListener), String> {
    check_directory(path)?;
    replace_previous(path)?;
    let listener = UnixListener::bind(path)
        .map_err(|error| format!("apertura del socket degli hook fallita: {error}"))?;
    // Senza protezione verificata il socket non è dimostrabilmente nostro di
    // Totum: si rimuove e l'avvio fallisce.
    let (device, inode) = protect(path).inspect_err(|_| {
        let _ = fs::remove_file(path);
    })?;
    Ok((
        SocketGuard {
            path: path.to_path_buf(),
            device,
            inode,
        },
        listener,
    ))
}

/// La directory del socket deve esistere, essere dell'account corrente ed
/// escludere gruppo e altri.
fn check_directory(path: &Path) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| "il percorso del socket degli hook non ha una directory".to_owned())?;
    let metadata = fs::metadata(parent)
        .map_err(|error| format!("la directory del socket degli hook non è leggibile: {error}"))?;
    if !metadata.is_dir() {
        return Err("la directory del socket degli hook non è una directory".to_owned());
    }
    if metadata.uid() != native::euid() {
        return Err("la directory del socket degli hook non è dell'account corrente".to_owned());
    }
    if metadata.mode() & 0o077 != 0 {
        return Err(
            "la directory del socket degli hook deve escludere gruppo e altri (0700)".to_owned(),
        );
    }
    Ok(())
}

/// Un oggetto già presente al percorso si sostituisce solo se è un socket.
fn replace_previous(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_socket() => fs::remove_file(path)
            .map_err(|error| format!("il socket degli hook precedente non si rimuove: {error}")),
        Ok(_) => {
            Err("al percorso del socket degli hook c'è un oggetto che non è un socket".to_owned())
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "il percorso del socket degli hook non è leggibile: {error}"
        )),
    }
}

/// Impone la modalità 0600, la verifica e restituisce l'identità della voce.
fn protect(path: &Path) -> Result<(u64, u64), String> {
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .map_err(|error| format!("protezione del socket degli hook fallita: {error}"))?;
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("il socket degli hook appena creato non è leggibile: {error}"))?;
    if !metadata.file_type().is_socket() || metadata.mode() & 0o777 != 0o600 {
        return Err("il socket degli hook non ha modalità 0600".to_owned());
    }
    Ok((metadata.dev(), metadata.ino()))
}

/// Accetta connessioni finché `on_frame` restituisce `false`.
///
/// Gestisce una connessione alla volta: verifica l'account, legge la cornice
/// entro la scadenza e la consegna decodificata. Ogni connessione si chiude
/// qui, valida o no; uno scarto chiude soltanto la connessione, mai
/// l'adapter.
pub(crate) fn serve(listener: UnixListener, mut on_frame: impl FnMut(SignalFrame) -> bool) {
    let expected = native::euid();
    let mut backoff = BACKOFF;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                backoff = BACKOFF;
                // Verifica dell'account: un altro UID, o una credenziale
                // illeggibile, si chiude senza leggere.
                if !matches!(native::peer_uid(&stream), Ok(uid) if uid == expected) {
                    continue;
                }
                let frame = read_signal(stream);
                if let Some(frame) = frame
                    && !on_frame(frame)
                {
                    return;
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            // Un errore di accettazione non arresta l'adapter: si riprova.
            Err(_) => {
                thread::sleep(backoff);
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
        }
    }
}

/// Legge e decodifica la cornice di una connessione, che si chiude al
/// ritorno in ogni caso.
fn read_signal(mut stream: UnixStream) -> Option<SignalFrame> {
    let body = frames::read_hook_frame(
        &mut stream,
        Instant::now() + READ_BUDGET,
        hook::MAX_FRAME_BYTES,
    )?;
    SignalFrame::decode(&body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc;

    /// Contatore delle directory di prova: i test girano in parallelo nello
    /// stesso processo e l'orologio, che su macOS avanza a microsecondi, da
    /// solo non distingue due nomi.
    static DIRECTORIES: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(mode: u32) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "totum-acp-sock-{}-{}-{}",
            std::process::id(),
            DIRECTORIES.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or_default()
        ));
        fs::create_dir_all(&dir).expect("directory di prova");
        fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).expect("modalità");
        dir
    }

    fn mode_of(path: &Path) -> u32 {
        fs::symlink_metadata(path).expect("metadati").mode() & 0o777
    }

    fn framed(document: &[u8]) -> Vec<u8> {
        let mut bytes = (document.len() as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(document);
        bytes
    }

    /// Una cornice valida di prova.
    fn frame(event: &str) -> SignalFrame {
        SignalFrame::new(
            event,
            "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01",
            4242,
            "/t/root",
            None,
        )
        .expect("cornice")
    }

    #[test]
    fn bind_protects_the_socket_and_the_guard_removes_it() {
        let dir = temp_dir(0o700);
        let path = dir.join("h.sock");
        let (guard, listener) = bind(&path).expect("socket");
        assert_eq!(mode_of(&path), 0o600);
        // Un socket precedente viene sostituito.
        let (second, _another) = bind(&path).expect("socket sostituito");
        drop(guard);
        assert!(
            path.exists(),
            "la prima guardia non rimuove il socket altrui"
        );
        drop(second);
        assert!(!path.exists());
        drop(listener);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bind_refuses_an_open_directory_and_a_foreign_object() {
        let open = temp_dir(0o755);
        let error = bind(&open.join("h.sock")).expect_err("directory aperta");
        assert!(error.contains("0700"), "{error}");
        assert!(!open.join("h.sock").exists());
        let _ = fs::remove_dir_all(&open);

        let dir = temp_dir(0o700);
        let path = dir.join("h.sock");
        fs::write(&path, "keep").expect("file");
        let error = bind(&path).expect_err("file regolare");
        assert!(error.contains("socket"), "{error}");
        assert_eq!(fs::read_to_string(&path).expect("file intatto"), "keep");
        assert!(
            bind(Path::new("h.sock")).is_err(),
            "percorso senza directory"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn serve_delivers_valid_frames_in_order_and_discards_the_rest() {
        let dir = temp_dir(0o700);
        let path = dir.join("h.sock");
        let (_guard, listener) = bind(&path).expect("socket");
        let (sender, receiver) = mpsc::channel();
        let server = thread::spawn(move || {
            serve(listener, |frame| sender.send(frame).is_ok());
        });
        let send = |body: &[u8]| {
            let mut stream = UnixStream::connect(&path).expect("connessione");
            stream.write_all(&framed(body)).expect("cornice");
            drop(stream);
        };
        send(&frame("first").encode().expect("cornice"));
        // JSON non valido: scartato.
        send(b"{x}not json at all");
        send(&frame("second").encode().expect("cornice"));
        // Cornice oltre il limite: scartata senza chiudere l'adapter.
        let mut oversized = Vec::new();
        oversized.extend_from_slice(&((hook::MAX_FRAME_BYTES + 1) as u32).to_be_bytes());
        oversized.extend(std::iter::repeat_n(b'x', 64));
        UnixStream::connect(&path)
            .expect("connessione")
            .write_all(&oversized)
            .expect("cornice oltre il limite");
        // Un campo del payload che non deve mai attraversare il socket.
        send(br#"{"v":1,"event":"BeforeAgent","sessionId":"s","pid":4242,"cwd":"/t/root","prompt":"x"}"#);
        send(&frame("third").encode().expect("cornice"));
        let next = |what: &str| {
            receiver
                .recv_timeout(Duration::from_secs(5))
                .unwrap_or_else(|_| panic!("cornice {what}"))
        };
        assert_eq!(next("first").event(), "first");
        assert_eq!(next("second").event(), "second");
        assert_eq!(next("third").event(), "third");
        // Una connessione che non scrive: scade, e il listener serve ancora.
        let (_silent, _held) = (UnixStream::connect(&path).expect("connessione"), ());
        send(&frame("fourth").encode().expect("cornice"));
        assert_eq!(next("dopo la connessione muta").event(), "fourth");
        // Con il ricevitore sparito la consegna seguente chiude il ciclo.
        drop(receiver);
        send(&frame("last").encode().expect("cornice"));
        server
            .join()
            .expect("il ciclo termina quando il ricevitore sparisce");
        let _ = fs::remove_dir_all(&dir);
    }
}
