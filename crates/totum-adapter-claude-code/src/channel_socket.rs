//! Canale locale di Claude Code Channels (M6.1): il socket su cui il
//! processo MCP dell'esecuzione parla con l'adapter.
//!
//! Il socket vive al percorso dato con `--channel-socket`. La directory che
//! lo contiene deve esistere, essere dell'account corrente ed escludere
//! gruppo e altri (0700); il file del socket ha modalità 0600. Un oggetto già
//! presente al percorso è un errore d'avvio: a differenza del socket degli
//! hook, che un adapter precedente può lasciare indietro, qui un residuo non
//! si tocca mai e si rifiuta.
//!
//! Ogni connessione inizia con una cornice `hello` (1 s, 24 KiB), porta
//! l'identificativo della conversazione Claude Code e il PID del processo MCP,
//! e resta aperta per la vita dell'esecuzione. Dopo l'hello l'adapter comanda
//! con [`ChannelConnection::deliver`]; il processo MCP risponde con al più una
//! cornice `outcome` per consegna. Una cornice non valida chiude soltanto
//! quella connessione.
//!
//! Il processo MCP è un client locale, non un verificatore: il canale prova
//! che l'altro estremo è dello stesso account (`native::peer_uid`), come il
//! socket degli hook, e non di più. Una seconda connessione per la stessa
//! conversazione è chiusa dall'adapter, che conosce lo stato delle sessioni;
//! qui restano i limiti fisici: al più [`MAX_CONNECTIONS`] connessioni
//! contemporanee, una in più si chiude subito.

use std::fs;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use totum_contract::frame::write_frame;
use totum_contract::ids::RequestId;

use crate::frames;
use crate::ids;
use crate::native;

/// Corpo massimo di una cornice del canale: il testo di una `reply` al
/// massimo (4 KiB caratteri, fino a 4 byte ciascuno) più il preambolo. Il
/// limite del contratto sulle risposte resta quello della superficie B; qui si
/// verifica solo che la cornice che lo trasporta sia leggibile.
pub(crate) const MAX_FRAME_BYTES: usize = 24 * 1024;

const _: () = assert!(MAX_FRAME_BYTES >= 4 * totum_contract::limits::MAX_REPLY_TEXT_CHARS + 1024);

/// Scadenza della cornice `hello` di una connessione nuova.
const HELLO_BUDGET: Duration = Duration::from_secs(1);

/// Scadenza della scrittura di una consegna.
const WRITE_BUDGET: Duration = Duration::from_secs(2);

/// Intervallo fra un controllo dei comandi e l'altro, senza cornici.
const READ_POLL: Duration = Duration::from_millis(5);

/// Attesa dopo un errore di accettazione, raddoppiata fino a un massimo.
const BACKOFF: Duration = Duration::from_millis(10);
const MAX_BACKOFF: Duration = Duration::from_millis(500);

/// Connessioni contemporanee ammesse; una in più si chiude subito.
const MAX_CONNECTIONS: usize = 8;

/// Esito riferito dal processo MCP per una consegna.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutcomeStatus {
    /// Il testo è stato scritto sulla sessione: l'effetto si osserva dai
    /// segnali degli hook.
    Written,
    /// Il testo non è stato scritto: la sessione non lo riceverà.
    Refused,
}

/// Un evento del canale, consegnato al ciclo principale.
pub(crate) enum ChannelEvent {
    /// Una connessione nuova per la conversazione `cc_session_id`, già
    /// oltre l'hello.
    Hello {
        cc_session_id: String,
        connection: ChannelConnection,
    },
    /// L'esito di una consegna.
    Outcome {
        request_id: RequestId,
        status: OutcomeStatus,
    },
    /// La consegna non è mai stata scritta: la connessione si è chiusa prima.
    Unwritten { request_id: RequestId },
    /// La connessione della conversazione si è chiusa.
    Closed { cc_session_id: String },
}

/// Il file del socket creato da questo processo, rimosso all'uscita.
///
/// La rimozione avviene soltanto se il percorso indica ancora **quel** socket
/// (stesso dispositivo e stesso inode): un socket sostituito da un'altra
/// istanza resta al suo posto.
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

/// Verifica la directory, rifiuta un oggetto già presente, apre e protegge.
pub(crate) fn bind(path: &Path) -> Result<(SocketGuard, UnixListener), String> {
    check_directory(path)?;
    refuse_existing(path)?;
    let listener = UnixListener::bind(path)
        .map_err(|error| format!("apertura del socket del canale fallita: {error}"))?;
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
        .ok_or_else(|| "il percorso del canale non ha una directory".to_owned())?;
    let metadata = fs::metadata(parent)
        .map_err(|error| format!("la directory del canale non è leggibile: {error}"))?;
    if !metadata.is_dir() {
        return Err("la directory del canale non è una directory".to_owned());
    }
    if metadata.uid() != native::euid() {
        return Err("la directory del canale non è dell'account corrente".to_owned());
    }
    if metadata.mode() & 0o077 != 0 {
        return Err("la directory del canale deve escludere gruppo e altri (0700)".to_owned());
    }
    Ok(())
}

/// Un oggetto già presente al percorso è un errore: non si rimuove mai.
fn refuse_existing(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(
            "al percorso del canale c'è già un oggetto: un residuo non viene rimosso".to_owned(),
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("il percorso del canale non è leggibile: {error}")),
    }
}

/// Impone la modalità 0600, la verifica e restituisce l'identità della voce.
fn protect(path: &Path) -> Result<(u64, u64), String> {
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .map_err(|error| format!("protezione del canale fallita: {error}"))?;
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("il canale appena creato non è leggibile: {error}"))?;
    if !metadata.file_type().is_socket() || metadata.mode() & 0o777 != 0o600 {
        return Err("il canale non ha modalità 0600".to_owned());
    }
    Ok((metadata.dev(), metadata.ino()))
}

/// Accetta connessioni finché `on_event` restituisce `false`.
///
/// L'hello si legge qui, con scadenza; la connessione passa poi a un thread
/// suo, che scrive le consegne e legge gli esiti. Ogni scarto chiude soltanto
/// la connessione, mai l'adapter.
pub(crate) fn serve(
    listener: UnixListener,
    on_event: impl Fn(ChannelEvent) -> bool + Clone + Send + 'static,
) {
    let expected = native::euid();
    let active = Arc::new(AtomicUsize::new(0));
    let mut backoff = BACKOFF;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                backoff = BACKOFF;
                let mut stream = stream;
                // Verifica dell'account: un altro UID, o una credenziale
                // illeggibile, si chiude senza leggere.
                if !matches!(native::peer_uid(&stream), Ok(uid) if uid == expected) {
                    continue;
                }
                // Oltre il limite la connessione si chiude subito.
                if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                    active.fetch_sub(1, Ordering::SeqCst);
                    continue;
                }
                let Some(body) = frames::read_hook_frame(
                    &mut stream,
                    Instant::now() + HELLO_BUDGET,
                    MAX_FRAME_BYTES,
                ) else {
                    active.fetch_sub(1, Ordering::SeqCst);
                    continue;
                };
                let Some(hello) = Hello::decode(&body) else {
                    active.fetch_sub(1, Ordering::SeqCst);
                    continue;
                };
                // Gli esiti della connessione non fermano chi ascolta: il
                // mittitore dell'evento chiude il canale, non l'accettazione.
                let report = {
                    let on_event = on_event.clone();
                    move |event| {
                        on_event(event);
                    }
                };
                let Some(connection) = ChannelConnection::spawn(
                    stream,
                    hello.session_id.clone(),
                    report,
                    Arc::clone(&active),
                ) else {
                    active.fetch_sub(1, Ordering::SeqCst);
                    continue;
                };
                // Da qui il contatore lo tiene il thread della connessione.
                if !on_event(ChannelEvent::Hello {
                    cc_session_id: hello.session_id,
                    connection,
                }) {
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

/// La cornice `hello` di una connessione nuova.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Hello {
    v: u32,
    frame: String,
    session_id: String,
    pid: u32,
}

impl Hello {
    fn decode(body: &[u8]) -> Option<Self> {
        let hello: Self = serde_json::from_slice(body).ok()?;
        (hello.v == 1
            && hello.frame == "hello"
            && hello.pid > 0
            && ids::is_canonical_uuid(&hello.session_id))
        .then_some(hello)
    }
}

/// La cornice `outcome` del processo MCP.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Outcome {
    v: u32,
    frame: String,
    request_id: String,
    status: String,
}

impl Outcome {
    fn decode(body: &[u8]) -> Option<(RequestId, OutcomeStatus)> {
        let outcome: Self = serde_json::from_slice(body).ok()?;
        if outcome.v != 1 || outcome.frame != "outcome" {
            return None;
        }
        let status = match outcome.status.as_str() {
            "written" => OutcomeStatus::Written,
            "refused" => OutcomeStatus::Refused,
            _ => return None,
        };
        Some((RequestId::new(outcome.request_id).ok()?, status))
    }
}

/// Il documento di una cornice `deliver`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DeliverBody<'a> {
    v: u32,
    frame: &'static str,
    request_id: &'a str,
    text: &'a str,
}

/// Comando dell'adapter al thread di una connessione.
enum Command {
    /// Scrivere una `deliver`; l'esito arriva come evento.
    Deliver {
        request_id: RequestId,
        body: Vec<u8>,
    },
    /// Chiudere la connessione senza riferire nulla.
    Close,
}

/// Una connessione di canale tenuta aperta da un thread dedicato.
///
/// Il ciclo principale non tocca mai il socket: comanda con [`Self::deliver`]
/// e legge gli esiti dal canale degli eventi. Rilasciare la connessione la
/// chiude, qualunque cosa stia facendo il thread.
#[derive(Debug)]
pub(crate) struct ChannelConnection {
    commands: Sender<Command>,
}

impl ChannelConnection {
    fn spawn(
        stream: UnixStream,
        cc_session_id: String,
        report: impl Fn(ChannelEvent) + Clone + Send + 'static,
        active: Arc<AtomicUsize>,
    ) -> Option<Self> {
        let (commands, receiver) = mpsc::channel();
        thread::Builder::new()
            .name("totum-cc-channel".to_owned())
            .spawn(move || {
                let _tracked = Tracked(active);
                // `Closed` è riferito dopo il rilascio del ricevitore: da quel
                // momento una consegna non può più essere accettata.
                let last = run(stream, receiver, cc_session_id, report.clone());
                if let Some(event) = last {
                    report(event);
                }
            })
            .ok()?;
        Some(Self { commands })
    }

    /// Affida la consegna al thread. `false` se la cornice non si può
    /// costruire (oltre il tetto) o la connessione non c'è più: in entrambi i
    /// casi il testo non parte e l'esito è `failed`.
    pub(crate) fn deliver(&self, request_id: &RequestId, text: &str) -> bool {
        let body = DeliverBody {
            v: 1,
            frame: "deliver",
            request_id: request_id.as_str(),
            text,
        };
        let Ok(document) = serde_json::to_vec(&body) else {
            return false;
        };
        if document.len() > MAX_FRAME_BYTES {
            return false;
        }
        self.commands
            .send(Command::Deliver {
                request_id: request_id.clone(),
                body: document,
            })
            .is_ok()
    }
}

impl Drop for ChannelConnection {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Close);
    }
}

/// Decrementa il contatore delle connessioni quando il thread finisce.
struct Tracked(Arc<AtomicUsize>);

impl Drop for Tracked {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Comandi e cornici di una connessione, in un ciclo solo. Restituisce la
/// chiusura da riferire quando il ricevitore dei comandi è stato rilasciato;
/// `None` se la chiusura non va riferita.
fn run(
    mut stream: UnixStream,
    commands: Receiver<Command>,
    cc_session_id: String,
    report: impl Fn(ChannelEvent),
) -> Option<ChannelEvent> {
    if stream.set_nonblocking(true).is_err() {
        return Some(ChannelEvent::Closed { cc_session_id });
    }
    let mut reading = Reading::header();
    loop {
        match commands.try_recv() {
            Ok(Command::Deliver { request_id, body }) => match write_deliver(&mut stream, &body) {
                Delivery::Written => {}
                Delivery::Unwritten => {
                    report(ChannelEvent::Unwritten {
                        request_id: request_id.clone(),
                    });
                    return Some(ChannelEvent::Closed { cc_session_id });
                }
                // La cornice potrebbe essere partita: nessun `Unwritten`, e
                // la connessione non è più affidabile.
                Delivery::Broken => return Some(ChannelEvent::Closed { cc_session_id }),
            },
            // Chiusa dall'adapter: nessun evento.
            Ok(Command::Close) => return None,
            Err(TryRecvError::Empty) => {}
            // Il ciclo principale non c'è più.
            Err(TryRecvError::Disconnected) => return None,
        }
        match pump_frame(&mut stream, &mut reading) {
            FrameRead::Waiting => thread::sleep(READ_POLL),
            FrameRead::Document(document) => match Outcome::decode(&document) {
                Some((request_id, status)) => {
                    report(ChannelEvent::Outcome { request_id, status });
                }
                // Una cornice che non è un esito chiude la connessione: il
                // processo MCP ha parlato fuori dal protocollo.
                None => return Some(ChannelEvent::Closed { cc_session_id }),
            },
            FrameRead::Closed => return Some(ChannelEvent::Closed { cc_session_id }),
        }
    }
}

/// Esito della scrittura di una consegna.
enum Delivery {
    Written,
    /// La scrittura è fallita: la cornice non è partita.
    Unwritten,
    /// Una scrittura che potrebbe essere partita, o un socket inaffidabile.
    Broken,
}

/// Scrive una cornice: il socket è non bloccante, quindi la scrittura passa
/// temporaneamente in modalità bloccante con una scadenza.
fn write_deliver(stream: &mut UnixStream, document: &[u8]) -> Delivery {
    if stream.set_nonblocking(false).is_err() {
        return Delivery::Unwritten;
    }
    let _ = stream.set_write_timeout(Some(WRITE_BUDGET));
    let written = write_frame(stream, document).is_ok();
    let _ = stream.set_write_timeout(None);
    if stream.set_nonblocking(true).is_err() {
        return Delivery::Broken;
    }
    if written {
        Delivery::Written
    } else {
        Delivery::Unwritten
    }
}

/// Stato incrementale della lettura di una cornice.
enum Reading {
    Header {
        buffer: [u8; 4],
        filled: usize,
    },
    Body {
        length: usize,
        filled: usize,
        body: Vec<u8>,
    },
}

impl Reading {
    fn header() -> Self {
        Self::Header {
            buffer: [0u8; 4],
            filled: 0,
        }
    }
}

/// Esito di una lettura incrementale.
enum FrameRead {
    /// Niente di completo per ora.
    Waiting,
    /// Una cornice completa.
    Document(Vec<u8>),
    /// Il flusso è chiuso o la cornice non è valida.
    Closed,
}

/// Legge quanto è disponibile senza attendere.
fn pump_frame(stream: &mut UnixStream, reading: &mut Reading) -> FrameRead {
    match reading {
        Reading::Header { buffer, filled } => match stream.read(&mut buffer[*filled..]) {
            Ok(0) => FrameRead::Closed,
            Ok(read) => {
                *filled += read;
                if *filled < buffer.len() {
                    return FrameRead::Waiting;
                }
                let length = u32::from_be_bytes(*buffer) as usize;
                if length == 0 || length > MAX_FRAME_BYTES {
                    return FrameRead::Closed;
                }
                *reading = Reading::Body {
                    length,
                    filled: 0,
                    body: vec![0u8; length],
                };
                FrameRead::Waiting
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => FrameRead::Waiting,
            Err(error) if error.kind() == ErrorKind::WouldBlock => FrameRead::Waiting,
            Err(_) => FrameRead::Closed,
        },
        Reading::Body {
            length,
            filled,
            body,
        } => match stream.read(&mut body[*filled..]) {
            Ok(0) => FrameRead::Closed,
            Ok(read) => {
                *filled += read;
                if *filled < *length {
                    return FrameRead::Waiting;
                }
                let document = std::mem::take(body);
                *reading = Reading::header();
                FrameRead::Document(document)
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => FrameRead::Waiting,
            Err(error) if error.kind() == ErrorKind::WouldBlock => FrameRead::Waiting,
            Err(_) => FrameRead::Closed,
        },
    }
}

/// Una cornice di prova, con il prefisso di lunghezza.
#[cfg(test)]
fn framed(document: &[u8]) -> Vec<u8> {
    let mut bytes = (document.len() as u32).to_be_bytes().to_vec();
    bytes.extend_from_slice(document);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;

    const S1: &str = "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01";

    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "totum-m6-1-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or_default()
            ));
            fs::create_dir_all(&path).expect("directory");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("0700");
            Self(path)
        }

        fn socket(&self) -> PathBuf {
            self.0.join("c.sock")
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn hello_body(session_id: &str) -> Vec<u8> {
        format!("{{\"v\":1,\"frame\":\"hello\",\"sessionId\":\"{session_id}\",\"pid\":4242}}")
            .into_bytes()
    }

    fn outcome_body(request_id: &str, status: &str) -> Vec<u8> {
        format!(
            "{{\"v\":1,\"frame\":\"outcome\",\"requestId\":\"{request_id}\",\"status\":\"{status}\"}}"
        )
        .into_bytes()
    }

    fn read_frame(stream: &mut UnixStream) -> Option<String> {
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).ok()?;
        let length = u32::from_be_bytes(header) as usize;
        let mut body = vec![0u8; length];
        stream.read_exact(&mut body).ok()?;
        String::from_utf8(body).ok()
    }

    #[test]
    fn a_directory_that_others_can_enter_is_refused() {
        let dir = Dir::new("dir");
        fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o755)).expect("0755");
        assert!(bind(&dir.socket()).unwrap_err().contains("0700"));
        fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o700)).expect("0700");
        // Un oggetto già presente al percorso non si tocca.
        fs::write(dir.socket(), b"x").expect("file");
        let error = bind(&dir.socket()).unwrap_err();
        assert!(error.contains("già un oggetto"), "{error}");
        assert!(dir.socket().exists());
    }

    #[test]
    fn the_bound_socket_is_0600_and_the_guard_removes_it() {
        let dir = Dir::new("bound");
        let (guard, listener) = bind(&dir.socket()).expect("bind");
        let mode = fs::symlink_metadata(dir.socket()).expect("voce").mode() & 0o777;
        assert_eq!(mode, 0o600);
        // Un secondo bind rifiuta il socket esistente: non lo sostituisce.
        assert!(bind(&dir.socket()).is_err());
        drop(listener);
        drop(guard);
        assert!(!dir.socket().exists());
    }

    /// Accetta una connessione e la consegna al test.
    fn serve_once(dir: &Dir) -> (thread::JoinHandle<()>, mpsc::Receiver<ChannelEvent>) {
        let (guard, listener) = bind(&dir.socket()).expect("bind");
        let (events, receiver) = mpsc::channel();
        let handle = thread::spawn(move || {
            serve(listener, move |event| events.send(event).is_ok());
            drop(guard);
        });
        (handle, receiver)
    }

    #[test]
    fn a_hello_opens_a_connection_that_delivers_and_reports_the_outcome() {
        let dir = Dir::new("hello");
        let (handle, events) = serve_once(&dir);
        let mut client = UnixStream::connect(dir.socket()).expect("connessione");
        client.write_all(&framed(&hello_body(S1))).expect("hello");
        let (cc_session_id, connection) = match events.recv_timeout(Duration::from_secs(5)) {
            Ok(ChannelEvent::Hello {
                cc_session_id,
                connection,
            }) => (cc_session_id, connection),
            other => panic!("atteso un hello, trovato {}", describe(other)),
        };
        assert_eq!(cc_session_id, S1);

        // La consegna arriva al client come cornice `deliver`.
        let request = RequestId::new("cc-i-4242-1").expect("id");
        assert!(connection.deliver(&request, "testo di prova"));
        let document = read_frame(&mut client).expect("deliver");
        assert_eq!(
            document,
            format!(
                "{{\"v\":1,\"frame\":\"deliver\",\"requestId\":\"cc-i-4242-1\",\"text\":\"testo di prova\"}}"
            )
        );

        // L'esito torna come evento.
        client
            .write_all(&framed(&outcome_body("cc-i-4242-1", "written")))
            .expect("outcome");
        match events.recv_timeout(Duration::from_secs(5)) {
            Ok(ChannelEvent::Outcome { request_id, status }) => {
                assert_eq!(request_id, request);
                assert_eq!(status, OutcomeStatus::Written);
            }
            other => panic!("atteso un esito, trovato {}", describe(other)),
        }
        drop(connection);
        // Il client vede la chiusura; il thread della connessione è finito.
        let mut rest = Vec::new();
        let _ = client.read_to_end(&mut rest);
        drop(client);
        drop(handle);
    }

    #[test]
    fn a_malformed_hello_closes_only_that_connection() {
        let dir = Dir::new("malformed");
        let (_guard, listener) = bind(&dir.socket()).expect("bind");
        let (events, receiver) = mpsc::channel();
        thread::spawn(move || {
            serve(listener, move |event| events.send(event).is_ok());
        });
        // Hello con un campo in più.
        let mut client = UnixStream::connect(dir.socket()).expect("connessione");
        client
            .write_all(&framed(
                br#"{"v":1,"frame":"hello","sessionId":"0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01","pid":1,"extra":true}"#,
            ))
            .expect("hello");
        let mut rest = Vec::new();
        let _ = client.read_to_end(&mut rest);
        assert!(receiver.recv_timeout(Duration::from_millis(200)).is_err());
        // Il canale resta in ascolto per una connessione valida.
        let mut client = UnixStream::connect(dir.socket()).expect("connessione");
        client.write_all(&framed(&hello_body(S1))).expect("hello");
        assert!(matches!(
            receiver.recv_timeout(Duration::from_secs(5)),
            Ok(ChannelEvent::Hello { .. })
        ));
    }

    #[test]
    fn an_oversized_frame_is_refused_before_the_body() {
        let dir = Dir::new("oversized");
        let (_guard, listener) = bind(&dir.socket()).expect("bind");
        let (events, receiver) = mpsc::channel();
        thread::spawn(move || {
            serve(listener, move |event| events.send(event).is_ok());
        });
        let mut client = UnixStream::connect(dir.socket()).expect("connessione");
        client
            .write_all(&(100_000u32).to_be_bytes())
            .expect("prefisso");
        let mut rest = Vec::new();
        let _ = client.read_to_end(&mut rest);
        assert!(receiver.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn a_closed_connection_reports_closed_and_refuses_deliveries() {
        let dir = Dir::new("closed");
        let (_handle, events) = serve_once(&dir);
        let mut client = UnixStream::connect(dir.socket()).expect("connessione");
        client.write_all(&framed(&hello_body(S1))).expect("hello");
        let connection = match events.recv_timeout(Duration::from_secs(5)) {
            Ok(ChannelEvent::Hello { connection, .. }) => connection,
            other => panic!("atteso un hello, trovato {}", describe(other)),
        };
        drop(client);
        match events.recv_timeout(Duration::from_secs(5)) {
            Ok(ChannelEvent::Closed { cc_session_id }) => assert_eq!(cc_session_id, S1),
            other => panic!("attesa una chiusura, trovata {}", describe(other)),
        }
        // Il thread è finito: la consegna non ha più destinazione.
        assert!(!connection.deliver(&RequestId::new("cc-i-4242-1").expect("id"), "t"));
    }

    #[test]
    fn a_frame_that_is_not_an_outcome_closes_the_connection() {
        let dir = Dir::new("foreign");
        let (_handle, events) = serve_once(&dir);
        let mut client = UnixStream::connect(dir.socket()).expect("connessione");
        client.write_all(&framed(&hello_body(S1))).expect("hello");
        // La connessione va tenuta viva: scartarla la chiuderebbe in silenzio
        // prima che la cornice estranea arrivi.
        let connection = match events.recv_timeout(Duration::from_secs(5)) {
            Ok(ChannelEvent::Hello { connection, .. }) => connection,
            other => panic!("atteso un hello, trovato {}", describe(other)),
        };
        client.write_all(&framed(b"not json")).expect("cornice");
        match events.recv_timeout(Duration::from_secs(5)) {
            Ok(ChannelEvent::Closed { cc_session_id }) => assert_eq!(cc_session_id, S1),
            other => panic!("attesa una chiusura, trovata {}", describe(other)),
        }
        drop(connection);
    }

    fn describe(event: Result<ChannelEvent, mpsc::RecvTimeoutError>) -> &'static str {
        match event {
            Ok(ChannelEvent::Hello { .. }) => "hello",
            Ok(ChannelEvent::Outcome { .. }) => "outcome",
            Ok(ChannelEvent::Unwritten { .. }) => "unwritten",
            Ok(ChannelEvent::Closed { .. }) => "closed",
            Err(_) => "nessun evento",
        }
    }
}
