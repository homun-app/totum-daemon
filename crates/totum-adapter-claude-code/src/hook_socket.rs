//! Socket locale degli hook: apertura protetta, ciclo di accettazione e
//! connessioni tenute aperte per una decisione.
//!
//! Il socket vive al percorso dato con `--hook-socket`. La directory che lo
//! contiene deve esistere, essere dell'account corrente ed escludere gruppo e
//! altri (0700); il file del socket ha modalità 0600. Un file già presente si
//! sostituisce solo se è un socket.
//!
//! Ogni connessione porta una cornice, letta con scadenza di 1 s e corpo al
//! massimo di 16 KiB. Un altro account viene chiuso senza leggere
//! (`native::peer_uid`). Cornice non valida, JSON rotto o campo non ammesso si
//! scartano senza chiudere l'adapter.
//!
//! Le connessioni si servono una alla volta, nell'ordine in cui arrivano: i
//! segnali non portano un numero di sequenza e il loro ordine è l'unico ordine
//! disponibile. Una connessione lenta occupa al massimo la sua scadenza; le
//! altre restano in coda nel backlog del listener, dove il loro flusso è già
//! accettato.
//!
//! Da M5 la connessione di un `PermissionRequest` resta aperta finché la
//! richiesta non si chiude, a volte per minuti: non può tenere occupato il
//! ciclo di accettazione, che quindi la consegna al ciclo principale subito
//! dopo averne letto la cornice. È [`Connection`] a tenerla da lì in poi, con
//! un thread per connessione che sorveglia l'altro estremo e scrive la
//! decisione. Il ciclo principale non attende mai su un socket: comanda con un
//! canale e riceve gli esiti come eventi, sullo stesso canale e nello stesso
//! ordine degli altri.
//!
//! Il thread riferisce un esito una volta sola, e ogni suo uscita ne ha uno
//! oppure è volutamente muta: [`ConnectionOutcome::Gone`] quando l'hook non
//! attende più, prima che una decisione gli sia stata affidata; l'esito della
//! consegna (`deliver`) dopo. Resta senza esito soltanto quando è l'adapter a
//! chiudere la connessione di una richiesta ancora aperta ([`Command::Close`])
//! o quando il ciclo principale non c'è più: una richiesta chiusa localmente
//! non ha nulla da riferire. Per una richiesta già decisa l'esito arriva
//! sempre, anche quando la decisione era in coda e l'hook se n'è andato prima:
//! lo stabilisce chi comanda, dallo stato della richiesta (`requests`).

use std::fs;
use std::io::{self, ErrorKind, Read};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use totum_contract::frame::write_frame;
use totum_contract::ids::RequestId;
use totum_contract::surface_c::{OperationOutcome, UnknownOutcomeReason};

use crate::decision::{self, DecisionFrame};
use crate::frames;
use crate::native;
use crate::signal::{self, HookFrame};

/// Scadenza di lettura di una connessione degli hook.
const READ_BUDGET: Duration = Duration::from_secs(1);

/// Attesa dopo un errore di accettazione, raddoppiata fino a un massimo.
const BACKOFF: Duration = Duration::from_millis(10);
const MAX_BACKOFF: Duration = Duration::from_millis(500);

/// Intervallo fra un controllo e l'altro di una connessione tenuta aperta.
const HOLD_POLL: Duration = Duration::from_millis(5);

/// Scadenza della scrittura di una decisione.
const WRITE_BUDGET: Duration = Duration::from_millis(500);

/// Scadenza della conferma dopo la scrittura della decisione.
const ACK_BUDGET: Duration = Duration::from_secs(2);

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
/// entro la scadenza e la consegna. Un evento ordinario chiude qui la propria
/// connessione; una `PermissionRequest` la consegna aperta, perché attende una
/// decisione. Ogni scarto chiude soltanto la connessione, mai l'adapter.
pub(crate) fn serve(listener: UnixListener, mut on_frame: impl FnMut(HookFrame) -> bool) {
    let expected = native::euid();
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
                let Some(body) = frames::read_hook_frame(
                    &mut stream,
                    Instant::now() + READ_BUDGET,
                    signal::MAX_FRAME_BYTES,
                ) else {
                    continue;
                };
                // La connessione segue la cornice: chiusa per un evento
                // ordinario o per uno scarto, aperta per una richiesta.
                let Some(frame) = HookFrame::decode(&body, stream) else {
                    continue;
                };
                if !on_frame(frame) {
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

/// Comando dell'adapter al thread di una connessione tenuta aperta.
enum Command {
    /// Scrivere la decisione, attendere la conferma e riferirne l'esito: al
    /// più uno per connessione, e l'unico che produce un esito.
    Decide(DecisionFrame),
    /// Chiudere la connessione senza decisione e senza riferire nulla.
    Close,
}

/// La connessione non c'è più: la decisione non è stata scritta.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ConnectionLost;

/// Una connessione di richiesta tenuta aperta da un thread dedicato.
///
/// Il ciclo principale non tocca mai il socket: comanda con [`Self::decide`]
/// e legge gli esiti dal canale degli eventi. Rilasciare la connessione la
/// chiude senza decisione, qualunque cosa stia facendo il thread.
#[derive(Debug)]
pub(crate) struct Connection {
    commands: Sender<Command>,
}

impl Connection {
    /// Avvia il thread che tiene aperta `stream`, per la richiesta
    /// `request_id`. `report` riceve l'esito della connessione, una volta
    /// sola; un thread che non parte chiude la connessione.
    pub(crate) fn spawn(
        stream: UnixStream,
        request_id: RequestId,
        report: impl FnOnce(ConnectionEvent) + Send + 'static,
    ) -> io::Result<Self> {
        let (commands, receiver) = mpsc::channel();
        thread::Builder::new()
            .name("totum-cc-hook-request".to_owned())
            .spawn(move || hold(stream, receiver, request_id, report))?;
        Ok(Self { commands })
    }

    /// Affida la decisione al thread, che la scrive e attende la conferma;
    /// l'esito arriva come [`ConnectionEvent`]. `Err` se la connessione non
    /// c'è più e la decisione non è stata scritta.
    pub(crate) fn decide(&self, frame: DecisionFrame) -> Result<(), ConnectionLost> {
        self.commands
            .send(Command::Decide(frame))
            .map_err(|_| ConnectionLost)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // Dopo una decisione il thread non legge più comandi: questo resta
        // nella coda e scompare con lei.
        let _ = self.commands.send(Command::Close);
    }
}

/// Esito di una connessione tenuta aperta, riferito al ciclo principale una
/// volta sola, quando la connessione è chiusa o la decisione consegnata.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ConnectionEvent {
    /// La richiesta a cui appartiene la connessione.
    pub(crate) request_id: RequestId,
    pub(crate) outcome: ConnectionOutcome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConnectionOutcome {
    /// L'hook ha chiuso la connessione prima di ricevere una decisione.
    Gone,
    /// Decisione scritta e confermata dall'hook.
    Confirmed,
    /// Decisione scritta, ma nessuna conferma valida entro la scadenza.
    Unconfirmed,
    /// La decisione non si è scritta: l'esito per l'hook è ignoto.
    Unwritten,
}

impl ConnectionOutcome {
    /// L'esito dell'operazione dell'hub per come è andata la consegna, per
    /// una decisione che il thread ha provato a scrivere; `None` per
    /// [`Self::Gone`], che riguarda una connessione chiusa prima e non una
    /// consegna (specifica, «Decisione dall'hub»).
    ///
    /// La conferma dell'hook dimostra soltanto che la decisione è arrivata al
    /// processo, non che il runtime l'abbia applicata (C2): resta un esito
    /// ignoto e osservabile solo più tardi, con un segnale di effetto.
    pub(crate) fn operation_outcome(self) -> Option<OperationOutcome> {
        match self {
            Self::Gone => None,
            Self::Confirmed => Some(OperationOutcome::OutcomeUnknown {
                reason: UnknownOutcomeReason::RuntimeUnobservable,
            }),
            Self::Unconfirmed => Some(OperationOutcome::OutcomeUnknown {
                reason: UnknownOutcomeReason::NoAcknowledgement,
            }),
            Self::Unwritten => Some(OperationOutcome::OutcomeUnknown {
                reason: UnknownOutcomeReason::ConnectionLost,
            }),
        }
    }
}

/// Tiene aperta la connessione finché l'hook attende, poi riferisce l'esito.
fn hold(
    mut stream: UnixStream,
    commands: Receiver<Command>,
    request_id: RequestId,
    report: impl FnOnce(ConnectionEvent),
) {
    let outcome = match stream.set_nonblocking(true) {
        // Una connessione che non si può sorvegliare vale come persa.
        Err(_) => ConnectionOutcome::Gone,
        Ok(()) => loop {
            match peer_state(&mut stream) {
                Peer::Waiting => {}
                // Chiuso, oppure ha scritto prima di una decisione: in entrambi
                // i casi non attende più.
                Peer::Closed | Peer::Wrote => break ConnectionOutcome::Gone,
            }
            match commands.recv_timeout(HOLD_POLL) {
                Ok(Command::Decide(frame)) => break deliver(&mut stream, &frame),
                // Chiusa dall'adapter: nessun esito da riferire.
                Ok(Command::Close) => return,
                Err(RecvTimeoutError::Timeout) => {}
                // Il ciclo principale non c'è più: la connessione si chiude.
                Err(RecvTimeoutError::Disconnected) => return,
            }
        },
    };
    report(ConnectionEvent {
        request_id,
        outcome,
    });
}

/// Ciò che si vede dell'altro estremo di una connessione tenuta aperta.
#[derive(Debug, PartialEq, Eq)]
enum Peer {
    /// Tiene aperta la connessione senza scrivere.
    Waiting,
    /// Ha chiuso la connessione.
    Closed,
    /// Ha scritto prima di una decisione: non è il comportamento dell'hook di
    /// Totum, che scrive soltanto la conferma e soltanto dopo una decisione.
    Wrote,
}

/// Legge senza consumare una decisione non ancora arrivata: l'altro estremo
/// attende, ha chiuso oppure ha scritto.
fn peer_state(stream: &mut UnixStream) -> Peer {
    let mut scratch = [0u8; 1];
    match stream.read(&mut scratch) {
        Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
            Peer::Waiting
        }
        // Un errore di lettura vale come una connessione persa.
        Err(_) => Peer::Closed,
        Ok(0) => Peer::Closed,
        Ok(_) => Peer::Wrote,
    }
}

/// Vero se l'hook attende ancora una decisione sulla connessione `stream`
/// (M7-C1): non ha chiuso e non ha scritto. Una connessione che non si può
/// sorvegliare vale come persa, come nel thread che la tiene aperta.
pub(crate) fn waits(stream: &mut UnixStream) -> bool {
    if stream.set_nonblocking(true).is_err() {
        return false;
    }
    matches!(peer_state(stream), Peer::Waiting)
}

/// Scrive la decisione e attende la conferma; in ogni caso la connessione è
/// poi chiusa da chi la possiede.
fn deliver(stream: &mut UnixStream, frame: &DecisionFrame) -> ConnectionOutcome {
    let Some(body) = frame.encode() else {
        return ConnectionOutcome::Unwritten;
    };
    // Per la scrittura la connessione torna bloccante, con una scadenza.
    if stream.set_nonblocking(false).is_err()
        || stream.set_write_timeout(Some(WRITE_BUDGET)).is_err()
        || write_frame(stream, &body).is_err()
    {
        return ConnectionOutcome::Unwritten;
    }
    let confirmation = frames::read_hook_frame(
        stream,
        Instant::now() + ACK_BUDGET,
        decision::MAX_FRAME_BYTES,
    );
    match confirmation {
        Some(body) if decision::is_confirmation(&body) => ConnectionOutcome::Confirmed,
        // Nessuna conferma, una conferma diversa o una connessione chiusa:
        // la decisione è partita, ma l'hook non ha detto di averla scritta.
        _ => ConnectionOutcome::Unconfirmed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::Shutdown;
    use std::sync::mpsc;

    use crate::decision::Decision;

    fn temp_dir(mode: u32) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tm5-unit-sock-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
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

    /// Legge una cornice dall'altro estremo con il lettore dell'adapter, che
    /// vale anche a collegamento chiuso.
    fn receive(stream: &mut UnixStream) -> Option<Vec<u8>> {
        frames::read_hook_frame(stream, Instant::now() + Duration::from_secs(2), 4096)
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
        let frame = |event: &str| signal::SignalFrame {
            v: signal::FRAME_VERSION,
            event: event.to_owned(),
            session_id: "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01".to_owned(),
            pid: 4242,
            cwd: "/t/root".to_owned(),
            notification_type: None,
            reason: None,
            digest: None,
        };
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
        oversized.extend_from_slice(&((signal::MAX_FRAME_BYTES + 1) as u32).to_be_bytes());
        oversized.extend(std::iter::repeat_n(b'x', 64));
        UnixStream::connect(&path)
            .expect("connessione")
            .write_all(&oversized)
            .expect("cornice oltre il limite");
        send(&frame("third").encode().expect("cornice"));
        let signal_of = |decoded: HookFrame| match decoded {
            HookFrame::Signal(frame) => frame,
            HookFrame::Request(..) => panic!("atteso un segnale"),
        };
        let first = signal_of(
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("frame"),
        );
        assert_eq!(first.event, "first");
        let second = signal_of(
            receiver
                .recv_timeout(Duration::from_secs(3))
                .expect("frame"),
        );
        let third = signal_of(
            receiver
                .recv_timeout(Duration::from_secs(3))
                .expect("frame"),
        );
        assert_eq!(
            (second.event.as_str(), third.event.as_str()),
            ("second", "third")
        );
        // Una connessione che non scrive: scade, e il listener serve ancora.
        let (_silent, _held) = (UnixStream::connect(&path).expect("connessione"), ());
        send(&frame("fourth").encode().expect("cornice"));
        let fourth = signal_of(
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("frame dopo la connessione muta"),
        );
        assert_eq!(fourth.event, "fourth");
        // Con il ricevitore sparito la consegna seguente chiude il ciclo.
        drop(receiver);
        send(&frame("last").encode().expect("cornice"));
        server
            .join()
            .expect("il ciclo termina quando il ricevitore sparisce");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn serve_hands_a_permission_request_over_with_its_connection_open() {
        let dir = temp_dir(0o700);
        let path = dir.join("h.sock");
        let (_guard, listener) = bind(&path).expect("socket");
        let (sender, receiver) = mpsc::channel();
        let server = thread::spawn(move || {
            serve(listener, |frame| sender.send(frame).is_ok());
        });
        // Un evento ordinario prima e uno dopo la richiesta: l'ordine si conserva.
        let signal = |event: &str| {
            signal::SignalFrame {
                v: signal::FRAME_VERSION,
                event: event.to_owned(),
                session_id: "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01".to_owned(),
                pid: 4242,
                cwd: "/t/root".to_owned(),
                notification_type: None,
                reason: None,
                digest: None,
            }
            .encode()
            .expect("cornice")
        };
        let mut hook = UnixStream::connect(&path).expect("connessione");
        hook.write_all(&framed(&signal("PreToolUse")))
            .expect("cornice");
        let mut hook_request = UnixStream::connect(&path).expect("connessione");
        let request = signal::RequestFrame {
            v: signal::FRAME_VERSION,
            event: signal::PERMISSION_REQUEST.to_owned(),
            session_id: "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01".to_owned(),
            pid: 4242,
            cwd: "/t/root".to_owned(),
            action: signal::RequestAction {
                description: "Bash: true".to_owned(),
                digest: totum_contract::surface_b::ActionDigest::new(
                    "fef624c22d0aff5a51a7d5e4fa2771016cc2149e8ab40c452409d9ad45f3c1b5",
                )
                .expect("impronta"),
            },
        };
        hook_request
            .write_all(&framed(&request.encode().expect("cornice")))
            .expect("cornice");
        let mut later = UnixStream::connect(&path).expect("connessione");
        later
            .write_all(&framed(&signal("PostToolUse")))
            .expect("cornice");

        let HookFrame::Signal(before) = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("segnale")
        else {
            panic!("atteso un segnale");
        };
        assert_eq!(before.event, "PreToolUse");
        let HookFrame::Request(frame, mut held) = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("richiesta")
        else {
            panic!("attesa una richiesta");
        };
        assert_eq!(frame, request);
        // La connessione è aperta: la decisione arriva all'hook, che risponde.
        write_frame(&mut held, b"{\"v\":1,\"decision\":\"allow\"}").expect("decisione");
        assert_eq!(
            receive(&mut hook_request).as_deref(),
            Some(br#"{"v":1,"decision":"allow"}"#.as_slice())
        );
        hook_request
            .write_all(&framed(br#"{"v":1,"delivered":true}"#))
            .expect("conferma");
        assert_eq!(
            receive(&mut held).as_deref(),
            Some(br#"{"v":1,"delivered":true}"#.as_slice())
        );
        let HookFrame::Signal(after) = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("segnale")
        else {
            panic!("atteso un segnale");
        };
        assert_eq!(after.event, "PostToolUse");
        // `PermissionRequest` senza `action` non è più un evento ordinario.
        let mut stale = UnixStream::connect(&path).expect("connessione");
        let without_action = signal::SignalFrame {
            v: signal::FRAME_VERSION,
            event: signal::PERMISSION_REQUEST.to_owned(),
            session_id: "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01".to_owned(),
            pid: 4242,
            cwd: "/t/root".to_owned(),
            notification_type: None,
            reason: None,
            digest: None,
        };
        stale
            .write_all(&framed(&without_action.encode().expect("cornice")))
            .expect("cornice");
        // La cornice scartata chiude la connessione, e il ciclo serve ancora.
        assert!(receive(&mut stale).is_none());
        let mut again = UnixStream::connect(&path).expect("connessione");
        again.write_all(&framed(&signal("Stop"))).expect("cornice");
        let HookFrame::Signal(last) = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("segnale")
        else {
            panic!("atteso un segnale");
        };
        assert_eq!(last.event, "Stop");
        drop(receiver);
        let mut last = UnixStream::connect(&path).expect("connessione");
        last.write_all(&framed(&signal("Stop"))).expect("cornice");
        server.join().expect("termine");
        let _ = fs::remove_dir_all(&dir);
    }

    /// Una connessione tenuta aperta, il canale dei suoi esiti e l'altro
    /// estremo, che fa da hook.
    fn held() -> (Connection, Receiver<ConnectionEvent>, UnixStream) {
        let (stream, peer) = UnixStream::pair().expect("pair");
        let (reports, receiver) = mpsc::channel();
        let connection =
            Connection::spawn(stream, RequestId::new("req-1").expect("id"), move |event| {
                let _ = reports.send(event);
            })
            .expect("thread");
        (connection, receiver, peer)
    }

    fn next(events: &Receiver<ConnectionEvent>) -> ConnectionEvent {
        events
            .recv_timeout(Duration::from_secs(5))
            .expect("esito della connessione")
    }

    /// Nessun esito deve più arrivare: un thread terminato senza riferire
    /// chiude il canale, ed è il caso più netto.
    fn assert_silent(events: &Receiver<ConnectionEvent>) {
        let unexpected = match events.recv_timeout(Duration::from_millis(200)) {
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => None,
            Ok(event) => Some(event),
        };
        assert!(unexpected.is_none(), "nessun esito atteso: {unexpected:?}");
    }

    #[test]
    fn a_hook_that_goes_away_is_reported_once() {
        let (_connection, events, peer) = held();
        thread::sleep(Duration::from_millis(30));
        assert_silent(&events);
        drop(peer);
        let event = next(&events);
        assert_eq!(
            event,
            ConnectionEvent {
                request_id: RequestId::new("req-1").expect("id"),
                outcome: ConnectionOutcome::Gone
            }
        );
        assert_silent(&events);
    }

    #[test]
    fn a_hook_that_writes_before_a_decision_counts_as_gone() {
        let (_connection, events, mut peer) = held();
        peer.write_all(b"x").expect("byte inatteso");
        assert_eq!(next(&events).outcome, ConnectionOutcome::Gone);
    }

    #[test]
    fn a_decision_is_written_and_confirmed() {
        let (connection, events, mut peer) = held();
        connection
            .decide(DecisionFrame::new(&Decision::Deny {
                message: Some("Not now".to_owned()),
            }))
            .expect("consegna al thread");
        assert_eq!(
            receive(&mut peer).as_deref(),
            Some(br#"{"v":1,"decision":"deny","message":"Not now"}"#.as_slice())
        );
        write_frame(&mut peer, decision::encode_confirmation()).expect("conferma");
        assert_eq!(next(&events).outcome, ConnectionOutcome::Confirmed);
        // La connessione è chiusa: l'hook legge il fine flusso.
        assert!(receive(&mut peer).is_none());
    }

    #[test]
    fn a_hook_that_closes_after_the_decision_leaves_it_unconfirmed() {
        let (connection, events, mut peer) = held();
        connection
            .decide(DecisionFrame::new(&Decision::Allow))
            .expect("consegna al thread");
        assert_eq!(
            receive(&mut peer).as_deref(),
            Some(br#"{"v":1,"decision":"allow"}"#.as_slice())
        );
        drop(peer);
        assert_eq!(next(&events).outcome, ConnectionOutcome::Unconfirmed);
    }

    #[test]
    fn a_frame_that_is_not_the_confirmation_leaves_the_decision_unconfirmed() {
        for other in [
            &br#"{"v":1,"delivered":false}"#[..],
            &br#"{"v":1,"decision":"allow"}"#[..],
            b"not json",
        ] {
            let (connection, events, mut peer) = held();
            connection
                .decide(DecisionFrame::new(&Decision::Allow))
                .expect("consegna al thread");
            assert!(receive(&mut peer).is_some());
            write_frame(&mut peer, other).expect("risposta");
            assert_eq!(
                next(&events).outcome,
                ConnectionOutcome::Unconfirmed,
                "{other:?}"
            );
        }
    }

    #[test]
    fn a_silent_hook_is_unconfirmed_at_the_deadline() {
        let (connection, events, mut peer) = held();
        let started = Instant::now();
        connection
            .decide(DecisionFrame::new(&Decision::Allow))
            .expect("consegna al thread");
        assert!(receive(&mut peer).is_some());
        assert_eq!(next(&events).outcome, ConnectionOutcome::Unconfirmed);
        assert!(
            started.elapsed() >= ACK_BUDGET && started.elapsed() < Duration::from_secs(4),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn releasing_the_connection_closes_it_without_a_report() {
        let (connection, events, mut peer) = held();
        drop(connection);
        assert!(receive(&mut peer).is_none(), "la connessione è chiusa");
        assert_silent(&events);
    }

    #[test]
    fn a_decision_for_a_lost_connection_is_not_delivered() {
        let (connection, events, peer) = held();
        drop(peer);
        assert_eq!(next(&events).outcome, ConnectionOutcome::Gone);
        // Il thread ha riferito `Gone`: la decisione non viene mai scritta.
        // Il thread può non aver ancora lasciato il canale dei comandi, e
        // allora l'accodamento riesce senza effetto: è la gara che l'adapter
        // salda con `outcomeUnknown` (`Requests::on_connection`). Entrambi gli
        // esiti sono ammessi; nessuna consegna lo è.
        let queued = connection.decide(DecisionFrame::new(&Decision::Allow));
        assert!(matches!(queued, Ok(()) | Err(ConnectionLost)), "{queued:?}");
        assert_silent(&events);
    }

    #[test]
    fn a_hook_that_goes_away_before_the_queued_decision_is_written_reports_gone() {
        // La gara fra la decisione dell'hub e la fine dell'hook, nell'ordine
        // che le faceva perdere l'esito: l'hub ha deciso e la decisione è in
        // coda al thread, ma l'hook ha già chiuso e il thread guarda prima
        // l'altro estremo. Riprodotta chiamando `hold` sul thread di prova,
        // senza temporizzazione: il thread riferisce `Gone` e la decisione in
        // coda resta tale.
        let (stream, mut peer) = UnixStream::pair().expect("pair");
        peer.shutdown(Shutdown::Write)
            .expect("l'hook chiude in scrittura");
        let (commands, receiver) = mpsc::channel();
        commands
            .send(Command::Decide(DecisionFrame::new(&Decision::Allow)))
            .expect("decisione in coda al thread");
        let mut reported = None;
        hold(
            stream,
            receiver,
            RequestId::new("req-race").expect("id"),
            |event| reported = Some(event),
        );
        let event = reported.expect("un esito riferito");
        assert_eq!(
            event,
            ConnectionEvent {
                request_id: RequestId::new("req-race").expect("id"),
                outcome: ConnectionOutcome::Gone,
            }
        );
        // `Gone` non è l'esito di una consegna: l'esito dell'operazione
        // dell'hub lo stabilisce chi comanda, dallo stato della richiesta.
        assert_eq!(event.outcome.operation_outcome(), None);
        // La decisione in coda non è mai stata scritta: l'hook legge il fine
        // flusso, non una cornice.
        assert!(receive(&mut peer).is_none());
    }

    #[test]
    fn every_outcome_of_a_delivery_names_the_outcome_of_the_operation() {
        // La conferma dell'hook non osserva l'effetto: l'esito resta ignoto.
        assert_eq!(
            ConnectionOutcome::Confirmed.operation_outcome(),
            Some(OperationOutcome::OutcomeUnknown {
                reason: UnknownOutcomeReason::RuntimeUnobservable,
            })
        );
        for (outcome, reason) in [
            (
                ConnectionOutcome::Unconfirmed,
                UnknownOutcomeReason::NoAcknowledgement,
            ),
            (
                ConnectionOutcome::Unwritten,
                UnknownOutcomeReason::ConnectionLost,
            ),
        ] {
            assert_eq!(
                outcome.operation_outcome(),
                Some(OperationOutcome::OutcomeUnknown { reason })
            );
        }
    }

    #[test]
    fn a_connection_waits_only_while_the_hook_keeps_it_open() {
        let (mut stream, mut peer) = UnixStream::pair().expect("pair");
        // L'hook attende: non ha chiuso e non ha scritto.
        assert!(waits(&mut stream));
        // L'hook ha scritto prima di una decisione: non attende più.
        peer.write_all(b"x").expect("scrittura");
        assert!(!waits(&mut stream));
        // L'hook è andato via.
        let (mut stream, peer) = UnixStream::pair().expect("pair");
        drop(peer);
        assert!(!waits(&mut stream));
    }
}
