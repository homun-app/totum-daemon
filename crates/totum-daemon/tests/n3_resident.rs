//! Prove di N3 (AD-059) con il binario residente: un avvio di sessione dal
//! canale TLS del controller, dal telefono fino alla ricevuta finale.
//!
//! La prova prepara lo stato a daemon fermo — l'adapter di riferimento in
//! modalità `start` con un registro degli avvii e una cartella nell'elenco dei
//! progetti —, avvia il daemon con il canale acceso e un registro schema 4 che
//! concede al controller di prova l'azione `startSession`, e dal client TLS
//! chiede l'elenco dei progetti, avvia una sessione, ne segue la vista dal
//! vivo, decide l'approvazione che la sessione chiede poco dopo e consulta il
//! comando.
//!
//! Alla fine, a daemon fermo, si rileggono il registro dell'adapter, il
//! journal e il log: all'adapter è arrivato il `cwd` dell'elenco, nel journal
//! resta il solo digest SHA-256 del prompt e né il percorso né il prompt
//! raggiungono journal, log o messaggi verso il controller.
//!
//! Nessun processo tocca il profilo reale: la HOME è una directory temporanea
//! rimossa alla fine. Come per le prove di D13 P5, su Windows il canale è
//! coperto dalla compilazione e dalle prove di modulo; qui le prove di
//! processo sono Unix. Le attese hanno scadenze ampie e seguono gli eventi del
//! protocollo, senza sonni fissi.

#![cfg(unix)]

#[path = "support/channel_loopback.rs"]
mod channel_loopback;
#[path = "support/harness.rs"]
mod harness;

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, Error, PeerMisbehaved,
    SignatureScheme,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use totum_contract::ADMIN_SURFACE_VERSION;
use totum_contract::envelope::{ApiSurface, Envelope, MessageType};
use totum_contract::frame::{read_frame, write_frame};
use totum_contract::ids::MessageId;
use totum_contract::message::{Body, ControllerMessage, Message};
use totum_contract::surface_a::LogLevel;
use totum_contract::surface_b::{
    CommandBody, CommandLookup, CommandLookupOutcome, CommandLookupResult, CommandReceipt,
    CommandState, CommandSubmit, ListProjects, RequestState, RequestUpdate, SessionUpdate,
    StartSession, StreamOpen,
};
use totum_contract::surface_c::{SessionMode, SessionState};
use totum_daemon::administration::project_id_for;
use totum_daemon::channel::{self, cert::HUB_CERT_FILE};
use totum_daemon::controller_registry::CONTROLLERS_FILE;
use totum_daemon::diagnostics::events::{self, Event, LogMinLevel};
use totum_daemon::journal::Journal;
use totum_daemon::platform;
use x509_cert::Certificate as ParsedCertificate;
use x509_cert::der::Decode;

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const PATIENCE: Duration = Duration::from_secs(30);
const IO_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);

const APPROVAL: &str = "req.started.1";
const PROMPT: &str = "Spiega cosa cambia in questa branch.";
const LABEL: &str = "Progetto di prova";

const GRANTS_START: &str = r#"{"maxClass":"high","destinations":[{"kind":"hub"}],"kinds":["approval","input"],"actions":["startSession"]}"#;

static NEXT: AtomicU32 = AtomicU32::new(0);

// --- attrezzatura della prova -----------------------------------------------

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        // Radice corta: `sun_path` su macOS è di 103 byte.
        let base = Path::new("/tmp/totum-n3");
        fs::create_dir_all(base).expect("directory base creabile");
        let base = base.canonicalize().expect("base canonica");
        let path = base.join(format!(
            "{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).expect("directory di prova creabile");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
            .expect("permessi della directory di prova");
        let scratch = Scratch { path };
        let state = scratch.state();
        fs::create_dir_all(&state).expect("radice creabile");
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700))
            .expect("permessi della radice");
        scratch
    }

    fn state(&self) -> PathBuf {
        #[cfg(target_os = "macos")]
        {
            self.path.join("Library/Application Support/Totum")
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.path.join("state/totum")
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    /// Il registro in cui l'adapter di riferimento scrive ogni `sessionStart`
    /// ricevuto.
    fn start_log(&self) -> PathBuf {
        self.file("start-log.jsonl")
    }

    /// Scrive un documento della radice con la protezione che `platform`
    /// pretenderà: il daemon non ripara file propri di altri.
    fn write_document(&self, name: &str, bytes: &[u8]) {
        let path = self.state().join(name);
        fs::write(&path, bytes).expect("documento scritto");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
            .expect("protezione del documento");
    }

    fn hub_pin(&self) -> [u8; 32] {
        Sha256::digest(fs::read(self.state().join(HUB_CERT_FILE)).expect("certificato")).into()
    }

    /// La radice di stato bloccata, a daemon fermo.
    fn shared(&self) -> platform::SharedRoot {
        let verified = platform::prepare_root(&self.state()).expect("radice verificata");
        harness::lock(verified).expect("lock della radice").share()
    }

    fn totum(&self) -> Command {
        let mut command = Command::new(sibling_binary("totum"));
        environment(&mut command, &self.path);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut child = harness::spawn(
            self.totum()
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
        )
        .expect("totum avviato");
        let deadline = Instant::now() + PATIENCE;
        loop {
            if child.try_wait().expect("stato del figlio").is_some() {
                return child.wait_with_output().expect("uscita di totum");
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let output = child.wait_with_output().expect("uscita di totum");
                panic!(
                    "totum {args:?} non termina entro {PATIENCE:?}\nstdout:\n{}\nstderr:\n{}",
                    stdout(&output),
                    stderr(&output)
                );
            }
            std::thread::sleep(POLL);
        }
    }

    fn admin(&self, args: &[&str]) {
        let output = self.run(args);
        assert_eq!(code(&output), 0, "{args:?}: {}", stderr(&output));
    }

    /// Primo avvio per inizializzare lo stato, poi a daemon fermo l'adapter di
    /// riferimento in modalità `start` con il registro degli avvii e la
    /// cartella di prova nell'elenco dei progetti.
    fn prepare(&self) -> Project {
        let mut first = Daemon::spawn(self);
        first.wait_ready();
        first.stop();
        let program = self.file("adapter.sh");
        fs::write(
            &program,
            format!(
                "#!/bin/sh\nexec {} start {}\n",
                quoted(&reference_adapter()),
                quoted(&self.start_log())
            ),
        )
        .expect("script scritto");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700))
            .expect("script eseguibile");
        let program = program.to_str().expect("percorso UTF-8");
        self.admin(&["agents", "--enable-adapter", program, "--confirm"]);

        let folder = self.path.join("proj.alpha");
        fs::create_dir(&folder).expect("cartella di prova");
        self.admin(&[
            "projects",
            "add",
            folder.to_str().expect("percorso UTF-8"),
            "--label",
            LABEL,
            "--confirm",
        ]);
        let canonical = folder.canonicalize().expect("percorso canonico");
        let path = canonical.to_str().expect("percorso UTF-8").to_owned();
        Project {
            id: project_id_for(&path),
            path,
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Il progetto di prova come lo registra l'amministrazione locale.
struct Project {
    id: String,
    path: String,
}

fn environment(command: &mut Command, base: &Path) {
    command.env("HOME", base);
    if cfg!(not(target_os = "macos")) {
        command.env("XDG_STATE_HOME", base.join("state"));
        command.env("XDG_CONFIG_HOME", base.join("config"));
    }
}

fn sibling_binary(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_totum-daemon")).with_file_name(name);
    assert!(
        path.is_file(),
        "binario {} assente: eseguire `cargo test --workspace` per compilarlo",
        path.display()
    );
    path
}

fn reference_adapter() -> PathBuf {
    sibling_binary("totum-reference-adapter")
}

fn quoted(path: &Path) -> String {
    let text = path.to_str().expect("percorso UTF-8");
    assert!(!text.contains('\''), "percorso senza apici: {text}");
    format!("'{text}'")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("uscita con codice")
}

/// Esito dell'attesa della prontezza: la riga dichiarata o l'uscita.
enum Wait {
    Ready(String),
    Exited(String),
}

struct Daemon {
    child: Child,
    stderr: PathBuf,
    ready: String,
}

impl Daemon {
    fn spawn(scratch: &Scratch) -> Self {
        let stderr = scratch.file(&format!(
            "daemon-{}.err",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut command = Command::new(env!("CARGO_BIN_EXE_totum-daemon"));
        environment(&mut command, &scratch.path);
        let child = harness::spawn(
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::from(File::create(&stderr).expect("log"))),
        )
        .expect("daemon avviato");
        Daemon {
            child,
            stderr,
            ready: String::new(),
        }
    }

    fn stderr(&self) -> String {
        fs::read_to_string(&self.stderr).unwrap_or_default()
    }

    fn attempt_ready(&mut self) -> Wait {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let text = self.stderr();
            if let Some(marker) = text.find(" pronto:")
                && text[marker..].contains('\n')
            {
                self.ready = text;
                return Wait::Ready(self.ready.clone());
            }
            if let Some(status) = self.child.try_wait().expect("stato del figlio") {
                return Wait::Exited(format!("{status}\n{text}"));
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                panic!("daemon non pronto entro {READY_TIMEOUT:?}\nstderr:\n{text}");
            }
            std::thread::sleep(POLL);
        }
    }

    fn wait_ready(&mut self) -> String {
        match self.attempt_ready() {
            Wait::Ready(line) => line,
            Wait::Exited(detail) => panic!("daemon terminato prima della prontezza: {detail}"),
        }
    }

    /// Attende l'uscita del processo entro la pazienza della prova.
    fn wait_exit(&mut self) -> std::process::ExitStatus {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(status) = self.child.try_wait().expect("stato del figlio") {
                return status;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                panic!(
                    "daemon non escito entro {PATIENCE:?}\nstderr:\n{}",
                    self.stderr()
                );
            }
            std::thread::sleep(POLL);
        }
    }

    fn stop(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Porta effimera scelta dal sistema, come farà il bind del daemon.
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("porta effimera");
    listener.local_addr().expect("indirizzo").port()
}

fn channel_document(port: u16) -> Vec<u8> {
    format!("{{\"schemaVersion\":1,\"enabled\":true,\"port\":{port}}}\n").into_bytes()
}

/// Registro schema 4 con le voci indicate: identificativo, nome, chiave,
/// stato e grant, azioni comprese.
type Entry<'a> = (&'a str, &'a str, &'a Controller, &'a str, &'a str);

fn registry_document(entries: &[Entry<'_>]) -> Vec<u8> {
    let controllers: Vec<String> = entries
        .iter()
        .map(|(id, name, controller, state, grants)| {
            format!(
                "{{\"id\":\"{id}\",\"name\":\"{name}\",\"state\":\"{state}\",\"revision\":0,\"grants\":{grants},\"publicKey\":\"{}\"}}",
                hex(&controller.spki)
            )
        })
        .collect();
    format!(
        "{{\"schemaVersion\":4,\"grantRevision\":0,\"controllers\":[{}]}}\n",
        controllers.join(",")
    )
    .into_bytes()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn controller_id(pair: u8) -> String {
    format!("{pair:02x}").repeat(16)
}

/// Avvia il daemon con il registro e il canale già scritti, riprovando con una
/// porta nuova se un'altra istanza l'ha occupata fra la scelta e il bind.
fn started(scratch: &Scratch, entries: &[Entry<'_>]) -> (Daemon, u16) {
    scratch.write_document(CONTROLLERS_FILE, &registry_document(entries));
    let mut last = String::new();
    for _ in 0..5 {
        let port = free_port();
        scratch.write_document(channel::CHANNEL_FILE, &channel_document(port));
        let mut daemon = Daemon::spawn(scratch);
        match daemon.attempt_ready() {
            Wait::Ready(_) => return (daemon, port),
            Wait::Exited(detail) => {
                // Una porta occupata fra la scelta e il bind è l'unico esito
                // che la prova riprova: ogni altro rifiuto è un guasto.
                assert!(
                    detail.contains("non aperto"),
                    "avvio non riuscito:\n{detail}"
                );
                last = detail;
            }
        }
    }
    panic!("canale non aperto dopo cinque porte diverse:\n{last}");
}

// --- controller sintetico e client TLS ---------------------------------------

/// Controller sintetico: certificato autofirmato P-256 con EKU clientAuth.
struct Controller {
    der: Vec<u8>,
    key: Vec<u8>,
    spki: [u8; 33],
}

fn controller() -> Controller {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("chiave P-256");
    let mut params = rcgen::CertificateParams::new(Vec::new()).expect("parametri");
    let mut name = rcgen::DistinguishedName::new();
    name.push(rcgen::DnType::CommonName, "Totum Controller");
    params.distinguished_name = name;
    params.is_ca = rcgen::IsCa::NoCa;
    params.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ClientAuth];
    let certificate = params.self_signed(&key).expect("certificato");
    let der = certificate.der().to_vec();
    let spki = compressed_spki(&der);
    Controller {
        der,
        key: key.serialize_der(),
        spki,
    }
}

/// Stessa estrazione del registro: la chiave pubblica compressa dello SPKI.
fn compressed_spki(der: &[u8]) -> [u8; 33] {
    let certificate = ParsedCertificate::from_der(der).expect("DER del controller");
    let spki = certificate.tbs_certificate().subject_public_key_info();
    let point = spki.subject_public_key.raw_bytes();
    assert_eq!(point.len(), 65, "punto P-256 non compresso");
    assert_eq!(point[0], 0x04, "punto P-256 non compresso");
    let mut compressed = [0u8; 33];
    compressed[0] = if point[64] & 1 == 1 { 0x03 } else { 0x02 };
    compressed[1..].copy_from_slice(&point[1..33]);
    compressed
}

#[derive(Debug)]
struct PinnedHub {
    expected: [u8; 32],
    algorithms: WebPkiSupportedAlgorithms,
}

impl PinnedHub {
    fn new(expected: [u8; 32]) -> Self {
        Self {
            expected,
            algorithms: rustls::crypto::ring::default_provider().signature_verification_algorithms,
        }
    }
}

impl ServerCertVerifier for PinnedHub {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let digest: [u8; 32] = Sha256::digest(end_entity.as_ref()).into();
        if digest == self.expected {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::PeerMisbehaved(
            PeerMisbehaved::AttemptedDowngradeToTls12WhenTls13IsSupported,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

fn client_config(pin: [u8; 32], identity: Option<&Controller>) -> ClientConfig {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("TLS 1.3")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedHub::new(pin)));
    match identity {
        Some(controller) => builder
            .with_client_auth_cert(
                vec![CertificateDer::from(controller.der.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(controller.key.clone())),
            )
            .expect("certificato del client"),
        None => builder.with_no_client_auth(),
    }
}

/// Socket che registra separatamente i byte inviati e ricevuti: la registrazione
/// resta il testo cifrato, perché avviene sotto TLS.
struct Recording {
    inner: TcpStream,
    sent: Arc<Mutex<Vec<u8>>>,
    received: Arc<Mutex<Vec<u8>>>,
}

impl Read for Recording {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.inner.read(buffer)?;
        self.received
            .lock()
            .expect("registrazione")
            .extend_from_slice(&buffer[..read]);
        Ok(read)
    }
}

impl Write for Recording {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.sent
            .lock()
            .expect("registrazione")
            .extend_from_slice(buffer);
        self.inner.write(buffer)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

type ClientStream = rustls::StreamOwned<ClientConnection, Recording>;

struct Client {
    stream: ClientStream,
    sent: Arc<Mutex<Vec<u8>>>,
    received: Arc<Mutex<Vec<u8>>>,
    /// Messaggi già letti e non ancora consumati dalle attese: eventi dello
    /// snapshot e viste trattenute dalle attese.
    queued: VecDeque<Message>,
}

/// Client TLS collegato al daemon: l'handshake è completo quando ritorna.
fn connect(port: u16, pin: [u8; 32], identity: Option<&Controller>) -> Client {
    let config = Arc::new(client_config(pin, identity));
    let connection =
        ClientConnection::new(config, ServerName::try_from("hub.local").expect("nome"))
            .expect("connessione del client");
    let tcp = channel_loopback::connect(port).expect("connessione al canale");
    tcp.set_read_timeout(Some(IO_TIMEOUT))
        .expect("scadenza di lettura");
    tcp.set_write_timeout(Some(IO_TIMEOUT))
        .expect("scadenza di scrittura");
    let sent = Arc::new(Mutex::new(Vec::new()));
    let received = Arc::new(Mutex::new(Vec::new()));
    let recording = Recording {
        inner: tcp,
        sent: Arc::clone(&sent),
        received: Arc::clone(&received),
    };
    let mut stream = rustls::StreamOwned::new(connection, recording);
    stream
        .conn
        .complete_io(&mut stream.sock)
        .expect("handshake dal client");
    Client {
        stream,
        sent,
        received,
        queued: VecDeque::new(),
    }
}

impl Client {
    fn sent(&self) -> Vec<u8> {
        self.sent.lock().expect("registrazione").clone()
    }

    fn received(&self) -> Vec<u8> {
        self.received.lock().expect("registrazione").clone()
    }
}

/// Prima consegna: `welcome`, `welcomeAck`, `ackOk`; restituisce il documento
/// `welcome`.
fn contact_client(client: &mut Client) -> Value {
    let welcome = read_frame(&mut client.stream).expect("consegna incorniciata");
    let welcome: Value = serde_json::from_slice(&welcome).expect("welcome JSON");
    assert_eq!(welcome["type"], json!("welcome"));
    write_frame(
        &mut client.stream,
        br#"{"schemaVersion":1,"type":"welcomeAck"}"#,
    )
    .expect("riscontro");
    let ack = read_frame(&mut client.stream).expect("esito incorniciato");
    let ack: Value = serde_json::from_slice(&ack).expect("ackOk JSON");
    assert_eq!(ack["type"], json!("ackOk"));
    welcome
}

fn send_message(client: &mut Client, message: &Message) {
    let text = totum_contract::encode(message).expect("messaggio codificabile");
    write_frame(&mut client.stream, text.as_bytes()).expect("frame scritto");
}

fn receive_message(client: &mut Client) -> Message {
    if let Some(message) = client.queued.pop_front() {
        return message;
    }
    let document = read_frame(&mut client.stream).expect("frame letto");
    totum_contract::decode(&document).expect("documento decodificato")
}

fn open_snapshot(client: &mut Client) -> Vec<Message> {
    let message = Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            MessageId::new(format!(
                "totum.n3.open.{}",
                NEXT.fetch_add(1, Ordering::Relaxed)
            ))
            .expect("identificativo"),
            MessageType::StreamOpen,
        ),
        body: Body::Controller(ControllerMessage::StreamOpen(StreamOpen { cursor: None })),
    };
    send_message(client, &message);
    let mut events = Vec::new();
    loop {
        match receive_message(client).body {
            Body::Controller(ControllerMessage::StreamSnapshot(snapshot)) => {
                events.extend(snapshot.events);
                if snapshot.is_final {
                    // Gli eventi restano a disposizione delle attese
                    // successive: lo snapshot è la prima consegna, non una
                    // risposta da scartare.
                    client.queued.extend(events.iter().cloned());
                    return events;
                }
            }
            Body::Controller(ControllerMessage::Heartbeat(_)) => {}
            other => panic!("risposta inattesa allo streamOpen: {other:?}"),
        }
    }
}

/// La vista di sessione dentro un messaggio, se c'è: nuda, o dentro una
/// consegna o una parte di snapshot.
fn session_view(message: &Message) -> Option<SessionUpdate> {
    match &message.body {
        Body::Controller(ControllerMessage::SessionUpdate(view)) => Some(view.clone()),
        Body::Controller(ControllerMessage::StreamDelivery(delivery)) => {
            session_view(&delivery.message)
        }
        Body::Controller(ControllerMessage::StreamSnapshot(snapshot)) => {
            snapshot.events.iter().find_map(session_view)
        }
        _ => None,
    }
}

/// Documenti dello stream e battiti letti mentre si attende una risposta:
/// non riguardano l'attesa e si scartano, come nelle prove di D13 P5.
fn is_stream_noise(message: &Message) -> bool {
    matches!(
        message.body,
        Body::Controller(
            ControllerMessage::StreamDelivery(_)
                | ControllerMessage::StreamSnapshot(_)
                | ControllerMessage::Heartbeat(_)
                | ControllerMessage::SessionUpdate(_)
                | ControllerMessage::RequestUpdate(_)
        )
    )
}

/// Attende la prima vista che soddisfa la condizione, sullo stream già aperto:
/// dallo snapshot o dalle consegne. I messaggi letti durante l'attesa tornano
/// in coda nell'ordine di lettura, così nessuna consegna si perde. L'attesa
/// ha una scadenza ampia: i battiti dello stream non la prolungano.
fn wait_view(client: &mut Client, matching: impl Fn(&SessionUpdate) -> bool) -> SessionUpdate {
    const PATIENCE_VIEW: Duration = Duration::from_secs(60);
    let deadline = Instant::now() + PATIENCE_VIEW;
    loop {
        if let Some(index) = client
            .queued
            .iter()
            .position(|message| session_view(message).is_some_and(|view| matching(&view)))
        {
            let message = client.queued.remove(index).expect("messaggio in coda");
            return session_view(&message).expect("la vista cercata");
        }
        assert!(
            Instant::now() < deadline,
            "la vista della sessione non è arrivata entro {PATIENCE_VIEW:?}"
        );
        let message = receive_message(client);
        if let Some(view) = session_view(&message).filter(|view| matching(view)) {
            return view;
        }
        client.queued.push_back(message);
    }
}

/// Attende la vista `pending` della richiesta indicata, dallo snapshot o da
/// una consegna, con una scadenza ampia: i battiti dello stream non la
/// prolungano. Ciò che si legge durante l'attesa resta in coda, nell'ordine,
/// ma fuori dal cammino della lettura: altrimenti gli eventi già letti
/// tornerebbero in eterno e nessun frame nuovo arriverebbe.
fn wait_pending(client: &mut Client, request: &str) -> RequestUpdate {
    const PATIENCE_REQUEST: Duration = Duration::from_secs(60);
    let pending = |message: &Message| match &message.body {
        Body::Controller(ControllerMessage::StreamSnapshot(snapshot)) => {
            snapshot.events.iter().find_map(|event| match &event.body {
                Body::Controller(ControllerMessage::RequestUpdate(update))
                    if update.request.request_id.as_str() == request
                        && update.state == RequestState::Pending =>
                {
                    Some(update.clone())
                }
                _ => None,
            })
        }
        Body::Controller(ControllerMessage::StreamDelivery(delivery)) => {
            match &delivery.message.body {
                Body::Controller(ControllerMessage::RequestUpdate(update))
                    if update.request.request_id.as_str() == request
                        && update.state == RequestState::Pending =>
                {
                    Some(update.clone())
                }
                _ => None,
            }
        }
        Body::Controller(ControllerMessage::RequestUpdate(update))
            if update.request.request_id.as_str() == request
                && update.state == RequestState::Pending =>
        {
            Some(update.clone())
        }
        _ => None,
    };
    if let Some(index) = client
        .queued
        .iter()
        .position(|message| pending(message).is_some())
    {
        let message = client.queued.remove(index).expect("messaggio in coda");
        return pending(&message).expect("la richiesta cercata");
    }
    let mut held = Vec::new();
    let deadline = Instant::now() + PATIENCE_REQUEST;
    let found = loop {
        assert!(
            Instant::now() < deadline,
            "la richiesta {request} non è arrivata entro {PATIENCE_REQUEST:?}"
        );
        let message = receive_message(client);
        let found = pending(&message);
        held.push(message);
        if let Some(update) = found {
            break update;
        }
    };
    client.queued.extend(held);
    found
}

fn wait_receipt(client: &mut Client) -> CommandReceipt {
    loop {
        let message = receive_message(client);
        if is_stream_noise(&message) {
            continue;
        }
        match message.body {
            Body::Controller(ControllerMessage::CommandReceipt(receipt)) => return receipt,
            other => panic!("messaggio inatteso mentre si attende la ricevuta: {other:?}"),
        }
    }
}

fn ask_projects(client: &mut Client, id: &str) -> Message {
    let message = Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            MessageId::new(id).expect("identificativo"),
            MessageType::ListProjects,
        ),
        body: Body::Controller(ControllerMessage::ListProjects(ListProjects {})),
    };
    send_message(client, &message);
    loop {
        let message = receive_message(client);
        if let Body::Controller(ControllerMessage::ProjectList(_)) = message.body {
            return message;
        }
        assert!(
            is_stream_noise(&message),
            "risposta inattesa a listProjects: {:?}",
            message.body
        );
    }
}

fn lookup(client: &mut Client, command_id: &str) -> CommandLookupResult {
    let message = Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            MessageId::new(format!("totum.n3.lookup.{command_id}")).expect("identificativo"),
            MessageType::CommandLookup,
        ),
        body: Body::Controller(ControllerMessage::CommandLookup(CommandLookup {
            command_id: command_id.parse().expect("comando"),
        })),
    };
    send_message(client, &message);
    loop {
        let message = receive_message(client);
        if let Body::Controller(ControllerMessage::CommandLookupResult(result)) = message.body {
            return result;
        }
        assert!(
            is_stream_noise(&message),
            "risposta inattesa alla consultazione: {:?}",
            message.body
        );
    }
}

fn submit_approve(
    client: &mut Client,
    command_id: &str,
    update: &RequestUpdate,
    confirmed: bool,
) -> CommandReceipt {
    let submit = CommandSubmit {
        command_id: command_id.parse().expect("comando sintetico"),
        session_id: update.request.session_id.clone(),
        expires_at_unix_ms: None,
        command: CommandBody::Approve {
            request_id: update.request.request_id.clone(),
            request_revision: update.revision,
            action_digest: update.request.action.digest.clone(),
            confirmed,
        },
    };
    send_message(
        client,
        &Message {
            envelope: Envelope::new(
                ApiSurface::Controller,
                ADMIN_SURFACE_VERSION,
                MessageId::new(format!("totum.n3.submit.{command_id}")).expect("identificativo"),
                MessageType::CommandSubmit,
            ),
            body: Body::Controller(ControllerMessage::CommandSubmit(submit)),
        },
    );
    wait_receipt(client)
}

// --- rilettura a daemon fermo ------------------------------------------------

/// Tutti i record del journal di ogni dominio, letti a pagine: il payload
/// com'è scritto.
fn payloads(journal: &Journal) -> Vec<Vec<u8>> {
    const PAGE: usize = 16;
    let mut payloads = Vec::new();
    let mut after = 0;
    loop {
        let page = journal
            .read_after(after, PAGE)
            .expect("lettura del journal");
        let full = page.len() == PAGE;
        if let Some(last) = page.last() {
            after = last.sequence;
        }
        payloads.extend(page.into_iter().map(|event| event.payload));
        if !full {
            return payloads;
        }
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

// --- prove ------------------------------------------------------------------

/// Dal telefono, sul percorso reale: l'elenco dei progetti, l'avvio con la
/// ricevuta `dispatched`, la vista della sessione nata dal vivo, l'approvazione
/// decisa dal telefono e la consultazione che dà la ricevuta finale con
/// l'identificatore della sessione. A daemon fermo, il registro dell'adapter
/// ha il `cwd` dell'elenco, il journal conserva il solo digest del prompt e il
/// log nomina soltanto identificativi.
#[test]
fn n3_w01_a_session_started_from_the_channel_reaches_its_final_receipt() {
    let scratch = Scratch::new("w01");
    let project = scratch.prepare();
    let phone = controller();
    let phone_id = controller_id(0xaa);
    let (mut daemon, port) = started(
        &scratch,
        &[(
            phone_id.as_str(),
            "Telefono",
            &phone,
            "active",
            GRANTS_START,
        )],
    );
    assert!(
        daemon.ready.contains(&format!(
            "canale del controller in ascolto sulla porta {port}"
        )),
        "la prontezza nomina la porta: {}",
        daemon.ready
    );

    let pin = scratch.hub_pin();
    let mut client = connect(port, pin, Some(&phone));
    let welcome = contact_client(&mut client);
    assert_eq!(welcome["grants"]["actions"], json!(["startSession"]));
    open_snapshot(&mut client);

    // L'elenco dice dove il telefono può avviare: identificativo, etichetta e
    // agente pronto, mai il percorso.
    let list = ask_projects(&mut client, "totum.n3.list.1");
    assert_eq!(
        list.envelope.correlation_id.as_ref().map(|id| id.as_str()),
        Some("totum.n3.list.1")
    );
    let Body::Controller(ControllerMessage::ProjectList(list)) = list.body else {
        panic!("atteso un projectList");
    };
    assert_eq!(list.projects.len(), 1, "{list:?}");
    assert_eq!(list.projects[0].project_id.as_str(), project.id);
    assert_eq!(list.projects[0].label.as_deref(), Some(LABEL));
    assert_eq!(list.projects[0].agents.len(), 1);
    assert_eq!(list.projects[0].agents[0].as_str(), "reference");
    assert!(!list.truncated);

    // L'avvio dal telefono: `dispatched`, senza sessione.
    let message = Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            MessageId::new("totum.n3.start.1").expect("identificativo"),
            MessageType::StartSession,
        ),
        body: Body::Controller(ControllerMessage::StartSession(StartSession {
            command_id: "cmd-n3-1".parse().expect("comando"),
            product_id: "reference".parse().expect("prodotto"),
            project_id: project.id.parse().expect("progetto"),
            prompt: PROMPT.to_owned(),
            confirmed: true,
            expires_at_unix_ms: None,
        })),
    };
    send_message(&mut client, &message);
    let receipt = wait_receipt(&mut client);
    assert_eq!(receipt.command_id.as_str(), "cmd-n3-1");
    assert_eq!(receipt.state, CommandState::Dispatched, "{receipt:?}");
    assert!(receipt.session_id.is_none());

    // La vista della sessione nata arriva dal vivo: il progetto scelto, in
    // modalità `managed`, alla revisione zero.
    let view = wait_view(&mut client, |view| {
        view.session.project_id.as_str() == project.id && view.session.mode == SessionMode::Managed
    });
    assert_eq!(view.session.revision, 0);
    assert_eq!(view.session.state, SessionState::Working);
    assert_eq!(view.session.product_id.as_str(), "reference");
    let session = view.session.session_id;

    // Poco dopo la sessione chiede un'approvazione e il telefono la decide.
    let approval = wait_pending(&mut client, APPROVAL);
    assert_eq!(approval.request.session_id, session);
    let decided = submit_approve(&mut client, "cmd-n3-approve", &approval, true);
    assert_eq!(decided.state, CommandState::Succeeded, "{decided:?}");

    // La consultazione dà la ricevuta finale, con l'identificatore della
    // sessione che la vista ha mostrato.
    let result = lookup(&mut client, "cmd-n3-1");
    assert_eq!(result.command_id.as_str(), "cmd-n3-1");
    let CommandLookupOutcome::Found { receipt } = result.result else {
        panic!("il comando deve essere trovato");
    };
    assert_eq!(receipt.state, CommandState::Succeeded, "{receipt:?}");
    assert_eq!(receipt.session_id.as_ref(), Some(&session));

    // Sul filo nulla è in chiaro: le registrazioni sono testo cifrato, in
    // entrambe le direzioni.
    let received = client.received();
    let sent = client.sent();
    assert!(
        !contains(&sent, PROMPT.as_bytes()) && !contains(&received, PROMPT.as_bytes()),
        "il prompt non è mai in chiaro sul filo"
    );
    drop(client);

    // Arresto ordinato: journal e log sono chiusi e rileggibili.
    scratch.admin(&["daemon", "stop"]);
    let status = daemon.wait_exit();
    assert_eq!(code_of(&status), 0, "stderr:\n{}", daemon.stderr());

    // All'adapter è arrivato un solo `sessionStart`, con il `cwd` dell'elenco.
    let text = fs::read_to_string(scratch.start_log()).expect("registro degli avvii");
    let lines: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("documento del registro"))
        .collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["type"], json!("sessionStart"));
    assert_eq!(lines[0]["operationId"], json!("totum.op.cmd-n3-1"));
    assert_eq!(lines[0]["projectId"], json!(project.id));
    assert_eq!(lines[0]["cwd"], json!(project.path));
    assert_eq!(lines[0]["prompt"], json!(PROMPT));

    // Il journal non conserva né il percorso né il prompt: dell'avvio resta il
    // digest SHA-256 del prompt.
    let shared = scratch.shared();
    let journal = Journal::open(shared.clone()).expect("journal aperto").0;
    let mut digests = Vec::new();
    for payload in payloads(&journal) {
        for sentinel in [project.path.as_str(), PROMPT] {
            assert!(
                !contains(&payload, sentinel.as_bytes()),
                "{sentinel:?} nel journal"
            );
        }
        if let Ok(value) = serde_json::from_slice::<Value>(&payload)
            && value["domain"] == json!("commands")
            && value["event"]["commandId"] == json!("cmd-n3-1")
            && value["event"]["kind"] == json!("accepted")
        {
            let submission = &value["event"]["submission"];
            assert!(submission.get("prompt").is_none(), "{submission}");
            digests.push(
                submission["promptDigest"]
                    .as_str()
                    .expect("digest del prompt")
                    .to_owned(),
            );
        }
    }
    let expected: String = hex(&Sha256::digest(PROMPT.as_bytes()));
    assert_eq!(digests, [expected], "nel journal il solo digest del prompt");

    // Il log riceve `session.started` con controller, adapter, progetto e
    // sessione, e nessun percorso né prompt.
    let records = events::read_locked(&shared, 500, LogMinLevel::Info).expect("log letto");
    let started: Vec<_> = records
        .records
        .iter()
        .filter(|record| record.code == Event::SESSION_STARTED)
        .collect();
    assert_eq!(started.len(), 1, "{:?}", records.records);
    let started = started[0];
    assert_eq!(started.level, LogLevel::Info);
    assert_eq!(started.controller.as_deref(), Some(phone_id.as_str()));
    assert_eq!(started.adapter.as_deref(), Some("reference"));
    assert_eq!(started.project.as_deref(), Some(project.id.as_str()));
    assert_eq!(started.session.as_deref(), Some(session.as_str()));
    let log = fs::read_to_string(scratch.state().join("daemon.log")).expect("log");
    assert!(
        !log.contains(&project.path),
        "il percorso non è nel log:\n{log}"
    );
    assert!(!log.contains(PROMPT), "il prompt non è nel log:\n{log}");
    assert!(
        !daemon.stderr().contains(PROMPT),
        "il prompt non è sullo standard error:\n{}",
        daemon.stderr()
    );
}

fn code_of(status: &std::process::ExitStatus) -> i32 {
    status.code().expect("uscita con codice")
}
