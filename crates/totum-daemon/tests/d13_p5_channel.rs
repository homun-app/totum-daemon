//! Prove di accettazione D13 P5: il canale TLS del controller sul processo
//! residente, sul percorso reale.
//!
//! Ogni prova avvia il binario `totum-daemon` con una HOME temporanea, gli
//! lascia inizializzare lo stato, abilita l'adapter di riferimento in modalità
//! `requests` a daemon fermo e poi riavvia il processo con `channel.json`
//! acceso e un registro schema 3 che fissa la chiave pubblica del controller
//! di prova. Il client parla TLS 1.3 con la chiave fissata, riceve la prima
//! consegna e la superficie B, e decide come un controller reale.
//!
//! Copre la matrice TB-02, TB-03, TB-04, TB-05, TB-06, TB-09, TB-16, TB-21 e
//! TB-24 sul percorso reale, più N20: nessun contenuto prima
//! dell'autenticazione e niente credenziali o contenuti in chiaro sul filo.
//! La prova con due host sulla rete di sviluppo resta una verifica manuale del
//! proprietario, registrata in `docs/controller-channel.md`.
//!
//! Nessun processo tocca il profilo reale: la HOME è una directory temporanea
//! rimossa alla fine. Su Windows il canale è coperto dalla compilazione e
//! dalle prove di modulo; qui le prove di processo sono Unix.

#![cfg(unix)]

#[path = "support/channel_loopback.rs"]
mod channel_loopback;

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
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
use totum_contract::error::ErrorCode;
use totum_contract::frame::{read_frame, write_frame};
use totum_contract::ids::MessageId;
use totum_contract::message::{Body, ControllerMessage, Message};
use totum_contract::surface_b::{
    CommandBody, CommandReceipt, CommandState, CommandSubmit, RequestState, RequestUpdate,
    ResyncReason, RiskBasis, RiskClass, SessionUpdate, StreamOpen,
};
use totum_daemon::channel::{self, cert::HUB_CERT_FILE};
use totum_daemon::controller_registry::CONTROLLERS_FILE;
use x509_cert::Certificate as ParsedCertificate;
use x509_cert::der::Decode;

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const PATIENCE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);

/// Scadenza dell'attesa della vista della sessione sullo stream. La riga di
/// prontezza del daemon non attende gli adapter, quindi la vista può arrivare
/// con le consegne dopo lo snapshot; sotto il carico dell'intera suite in
/// parallelo l'adapter di riferimento impiega di più a registrare le sessioni.
const SESSION_VIEW_TIMEOUT: Duration = Duration::from_secs(20);

const APPROVAL: &str = "req.approval.one";
const INPUT: &str = "req.input.two";

const GRANTS_HUB: &str =
    r#"{"maxClass":"high","destinations":[{"kind":"hub"}],"kinds":["approval","input"]}"#;
const GRANTS_NONE: &str = r#"{"maxClass":"high","destinations":[],"kinds":["approval","input"]}"#;

static NEXT: AtomicU32 = AtomicU32::new(0);

// --- attrezzatura della prova -----------------------------------------------

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-p5");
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

    /// Scrive un documento della radice con la protezione che `platform`
    /// pretenderà: il daemon non ripara file propri di altri.
    fn write_document(&self, name: &str, bytes: &[u8]) {
        let path = self.state().join(name);
        fs::write(&path, bytes).expect("documento scritto");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
            .expect("protezione del documento");
    }

    fn read_document(&self, name: &str) -> Vec<u8> {
        fs::read(self.state().join(name)).expect("documento letto")
    }

    fn hub_pin(&self) -> [u8; 32] {
        Sha256::digest(self.read_document(HUB_CERT_FILE)).into()
    }

    fn totum(&self) -> Command {
        let mut command = Command::new(sibling_binary("totum"));
        environment(&mut command, &self.path);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut child = self
            .totum()
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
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

    /// Primo avvio per inizializzare lo stato e poi l'adapter di riferimento
    /// in modalità `requests`, abilitato a daemon fermo.
    fn prepare(&self) {
        let mut first = Daemon::spawn(self);
        first.wait_ready();
        first.stop();
        let program = self.file("adapter.sh");
        fs::write(
            &program,
            format!(
                "#!/bin/sh\nexec {} requests\n",
                quoted(&reference_adapter())
            ),
        )
        .expect("script scritto");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700))
            .expect("script eseguibile");
        let program = program.to_str().expect("percorso UTF-8");
        self.admin(&["agents", "--enable-adapter", program, "--confirm"]);
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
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
        "binario {} assente: esegui `cargo test --workspace` per compilarlo",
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
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(File::create(&stderr).expect("log")))
            .spawn()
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

/// Registro schema 3 con le voci indicate: identificativo, nome, chiave,
/// stato e grant.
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
        "{{\"schemaVersion\":3,\"grantRevision\":0,\"controllers\":[{}]}}\n",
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
    /// snapshot e consegne trattenute da `wait_session_view`.
    queued: VecDeque<Message>,
}

/// Client TLS collegato al daemon: l'handshake è completo quando ritorna.
fn connect(port: u16, pin: [u8; 32], identity: Option<&Controller>) -> Client {
    let config = Arc::new(client_config(pin, identity));
    let connection =
        ClientConnection::new(config, ServerName::try_from("hub.local").expect("nome"))
            .expect("connessione del client");
    let tcp = channel_loopback::connect(port).expect("connessione al canale");
    tcp.set_read_timeout(Some(Duration::from_secs(10)))
        .expect("scadenza di lettura");
    tcp.set_write_timeout(Some(Duration::from_secs(10)))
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
                "totum.p5.open.{}",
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

/// Attende che la vista di una sessione diventi visibile sullo stream già
/// aperto e la restituisce.
///
/// La riga di prontezza del daemon non attende gli adapter e il listener del
/// canale apre prima dell'hub: la prima `streamOpen` del controller può
/// precedere la registrazione delle sessioni dell'adapter di riferimento —
/// con l'intera suite in parallelo succede — e lo snapshot è allora
/// legittimamente vuoto, senza che sia un guasto del daemon. La vista arriva
/// comunque, con le consegne dello stream già aperto. L'attesa è sugli eventi
/// del protocollo, con una scadenza esplicita e non con sonni fissi.
///
/// I messaggi letti durante l'attesa, quello con la vista compresa, tornano in
/// coda nell'ordine di lettura: le attese successive li ritrovano e nessuna
/// consegna si perde.
fn wait_session_view(client: &mut Client) -> SessionUpdate {
    // La vista può già essere fra gli eventi dello snapshot, accodati da
    // `open_snapshot`: si cercano senza consumarli.
    if let Some(view) = client.queued.iter().find_map(session_view) {
        return view;
    }
    // Ciò che si legge durante l'attesa si trattiene in un elenco, non in
    // coda: `receive_message` consuma la coda e rimettervelo farebbe
    // ripercorrere in ciclo gli stessi messaggi.
    let mut held: Vec<Message> = client.queued.drain(..).collect();
    let deadline = Instant::now() + SESSION_VIEW_TIMEOUT;
    loop {
        let message = receive_message(client);
        let found = session_view(&message);
        held.push(message);
        if let Some(view) = found {
            client.queued.extend(held);
            return view;
        }
        if Instant::now() >= deadline {
            panic!(
                "la vista della sessione non è diventata visibile sullo stream \
                 entro {SESSION_VIEW_TIMEOUT:?}: l'adapter di riferimento non ha \
                 registrato le proprie sessioni nell'hub, oppure lo stream non \
                 consegna"
            );
        }
    }
}

/// Attende la vista `pending` della richiesta indicata, dallo snapshot o da una
/// consegna.
fn wait_pending(client: &mut Client, request: &str) -> RequestUpdate {
    loop {
        match receive_message(client).body {
            Body::Controller(ControllerMessage::StreamSnapshot(snapshot)) => {
                for event in snapshot.events {
                    if let Body::Controller(ControllerMessage::RequestUpdate(update)) = event.body
                        && update.request.request_id.as_str() == request
                        && update.state == RequestState::Pending
                    {
                        return update;
                    }
                }
            }
            // Evento nudo dello snapshot iniziale, già letto.
            Body::Controller(ControllerMessage::RequestUpdate(update))
                if update.request.request_id.as_str() == request
                    && update.state == RequestState::Pending =>
            {
                return update;
            }
            Body::Controller(ControllerMessage::StreamDelivery(delivery)) => {
                if let Body::Controller(ControllerMessage::RequestUpdate(update)) =
                    delivery.message.body
                    && update.request.request_id.as_str() == request
                    && update.state == RequestState::Pending
                {
                    return update;
                }
            }
            // Altre consegne (sessioni, avvisi) non riguardano l'attesa e
            // vengono scartate: lo stream non garantisce l'ordine fra tipi.
            _ => {}
        }
    }
}

/// Attende lo stato indicato della richiesta indicata.
fn wait_request_state(client: &mut Client, request: &str, wanted: RequestState) -> RequestUpdate {
    loop {
        match receive_message(client).body {
            Body::Controller(ControllerMessage::StreamSnapshot(snapshot)) => {
                for event in snapshot.events {
                    if let Body::Controller(ControllerMessage::RequestUpdate(update)) = event.body
                        && update.request.request_id.as_str() == request
                        && update.state == wanted
                    {
                        return update;
                    }
                }
            }
            Body::Controller(ControllerMessage::RequestUpdate(update))
                if update.request.request_id.as_str() == request && update.state == wanted =>
            {
                return update;
            }
            Body::Controller(ControllerMessage::StreamDelivery(delivery)) => {
                if let Body::Controller(ControllerMessage::RequestUpdate(update)) =
                    delivery.message.body
                    && update.request.request_id.as_str() == request
                    && update.state == wanted
                {
                    return update;
                }
            }
            _ => {}
        }
    }
}

fn wait_receipt(client: &mut Client) -> CommandReceipt {
    loop {
        match receive_message(client).body {
            Body::Controller(ControllerMessage::CommandReceipt(receipt)) => return receipt,
            Body::Controller(ControllerMessage::StreamDelivery(_))
            | Body::Controller(ControllerMessage::StreamSnapshot(_))
            | Body::Controller(ControllerMessage::Heartbeat(_))
            | Body::Controller(ControllerMessage::SessionUpdate(_))
            | Body::Controller(ControllerMessage::RequestUpdate(_)) => {}
            other => panic!("messaggio inatteso mentre si attende la ricevuta: {other:?}"),
        }
    }
}

fn wait_resync(client: &mut Client) -> ResyncReason {
    loop {
        // Viste di sessione e battiti possono precedere il resync.
        if let Body::Controller(ControllerMessage::ResyncRequired(resync)) =
            receive_message(client).body
        {
            return resync.reason;
        }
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
                MessageId::new(format!("totum.p5.submit.{command_id}")).expect("identificativo"),
                MessageType::CommandSubmit,
            ),
            body: Body::Controller(ControllerMessage::CommandSubmit(submit)),
        },
    );
    wait_receipt(client)
}

fn submit_reply(
    client: &mut Client,
    command_id: &str,
    update: &RequestUpdate,
    text: &str,
    confirmed: bool,
) -> CommandReceipt {
    let submit = CommandSubmit {
        command_id: command_id.parse().expect("comando sintetico"),
        session_id: update.request.session_id.clone(),
        expires_at_unix_ms: None,
        command: CommandBody::Reply {
            request_id: update.request.request_id.clone(),
            request_revision: update.revision,
            action_digest: update.request.action.digest.clone(),
            confirmed,
            text: text.to_owned(),
        },
    };
    send_message(
        client,
        &Message {
            envelope: Envelope::new(
                ApiSurface::Controller,
                ADMIN_SURFACE_VERSION,
                MessageId::new(format!("totum.p5.submit.{command_id}")).expect("identificativo"),
                MessageType::CommandSubmit,
            ),
            body: Body::Controller(ControllerMessage::CommandSubmit(submit)),
        },
    );
    wait_receipt(client)
}

// --- sonde grezze -----------------------------------------------------------

/// Connessione TCP grezza: scrive i byte indicati, chiude l'invio e legge la
/// risposta fino alla chiusura del peer o alla scadenza. Il secondo valore è
/// vero solo quando la chiusura è stata osservata (`read` tornato a zero).
fn raw_exchange(port: u16, payload: &[u8]) -> (Vec<u8>, bool) {
    let mut stream = channel_loopback::connect(port).expect("connessione grezza");
    stream
        .set_read_timeout(Some(Duration::from_secs(8)))
        .expect("scadenza");
    stream.write_all(payload).expect("byte grezzi scritti");
    let _ = stream.shutdown(Shutdown::Write);
    let mut received = Vec::new();
    let mut closed = false;
    let mut buffer = [0u8; 4096];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => {
                closed = true;
                break;
            }
            Ok(read) => received.extend_from_slice(&buffer[..read]),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                break;
            }
            Err(_) => break,
        }
    }
    (received, closed)
}

/// Vero se la risposta contiene l'inizio di un record ServerHello TLS
/// (`handshake`, versione 1.2 nel record come richiede TLS 1.3). Un input non
/// TLS non deve produrlo: il server chiude con un avviso o in silenzio.
///
/// Il tipo di record non basta per affermare l'assenza di contenuti: in TLS 1.3
/// i messaggi di handshake successivi al ServerHello viaggiano cifrati dentro
/// record applicativi (`0x17`). L'assenza di byte applicativi prima
/// dell'autenticazione è provata dal codec in `src/channel/tests.rs`; qui si
/// verifica che il residente non apra alcun handshake per input estranei.
fn starts_a_handshake(bytes: &[u8]) -> bool {
    bytes.windows(3).any(|window| window == [0x16, 0x03, 0x03])
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

// --- prove ------------------------------------------------------------------

/// TB-09 (parte di canale): senza `channel.json` la prontezza dichiara
/// l'assenza di listener, non nasce nessun certificato e nessuna porta resta
/// aperta.
#[test]
fn p5_w01_without_channel_json_there_is_no_listener() {
    let scratch = Scratch::new("w01");
    let mut daemon = Daemon::spawn(&scratch);
    let ready = daemon.wait_ready();
    assert!(
        ready.contains("nessun listener di rete"),
        "prontezza senza canale: {ready}"
    );
    assert!(
        !scratch.state().join(HUB_CERT_FILE).exists(),
        "nessun certificato dell'hub senza canale"
    );
    assert!(!scratch.state().join(channel::CHANNEL_FILE).exists());
    daemon.stop();
}

/// Percorso reale: prima consegna, snapshot, classi effettive e giro di
/// conferma (TB-06 e TB-21), con N20 sulle registrazioni cifrate.
#[test]
fn p5_w02_the_real_path_serves_delivery_and_decisions() {
    let scratch = Scratch::new("w02");
    scratch.prepare();
    let alice = controller();
    let id = controller_id(0xaa);
    let (daemon, port) = started(
        &scratch,
        &[(id.as_str(), "Telefono", &alice, "active", GRANTS_HUB)],
    );
    assert!(
        daemon.ready.contains(&format!(
            "canale del controller in ascolto sulla porta {port}"
        )),
        "la prontezza nomina la porta: {}",
        daemon.ready
    );
    assert!(scratch.state().join(HUB_CERT_FILE).is_file());

    let pin = scratch.hub_pin();
    let mut client = connect(port, pin, Some(&alice));
    let welcome = contact_client(&mut client);
    assert_eq!(welcome["firstDelivery"], json!(true));
    let credential = welcome["relayCredential"]
        .as_str()
        .expect("credenziale del relay")
        .to_owned();

    // La riga di prontezza non attende gli adapter e il listener del canale
    // apre prima dell'hub: la prima `streamOpen` può precedere la registrazione
    // delle sessioni dell'adapter di riferimento — con la suite in parallelo
    // succede — e lo snapshot è allora legittimamente vuoto, senza che sia un
    // guasto del daemon. La vista della sessione arriva comunque sullo stream:
    // la si attende con gli eventi del protocollo invece di presumere che lo
    // snapshot la contenesse già.
    open_snapshot(&mut client);
    let view = wait_session_view(&mut client);
    assert_eq!(
        view.session.product_id.as_str(),
        "reference",
        "la vista visibile è una sessione dell'adapter di riferimento"
    );

    // TB-06: la classe riportata `low` non indebolisce la policy `high`.
    let approval = wait_pending(&mut client, APPROVAL);
    assert_eq!(approval.request.risk, RiskClass::High);
    assert_eq!(approval.request.risk_basis, RiskBasis::Policy);
    assert_eq!(approval.state, RequestState::Pending);

    // TB-21: la classe assente vale `high` con base `absent`.
    let input = wait_pending(&mut client, INPUT);
    assert_eq!(input.request.risk, RiskClass::High);
    assert_eq!(input.request.risk_basis, RiskBasis::Absent);

    let refused = submit_approve(&mut client, "cmd-p5-approve-unconfirmed", &approval, false);
    assert_eq!(refused.state, CommandState::Rejected);
    let error = refused.error.expect("motivo della conferma mancante");
    assert_eq!(error.code, ErrorCode::ConfirmationRequired);
    assert!(error.retryable, "la conferma mancante è riprovabile");

    let done = submit_approve(&mut client, "cmd-p5-approve", &approval, true);
    assert_eq!(done.state, CommandState::Succeeded);
    let applied = wait_request_state(&mut client, APPROVAL, RequestState::Applied);
    assert_eq!(applied.revision, approval.revision);

    let refused = submit_reply(&mut client, "cmd-p5-reply-unconfirmed", &input, "sì", false);
    assert_eq!(refused.state, CommandState::Rejected);
    assert_eq!(
        refused.error.expect("motivo").code,
        ErrorCode::ConfirmationRequired
    );
    let done = submit_reply(&mut client, "cmd-p5-reply", &input, "sì", true);
    assert_eq!(done.state, CommandState::Succeeded);
    wait_request_state(&mut client, INPUT, RequestState::Applied);

    // N20: la registrazione è testo cifrato, senza credenziale né contenuti.
    let received = client.received();
    let sent = client.sent();
    assert!(
        !contains(&received, credential.as_bytes()),
        "la credenziale non è mai in chiaro sul filo"
    );
    assert!(
        !contains(&sent, approval.request.action.digest.as_str().as_bytes()),
        "l'impronta dell'azione non è mai in chiaro sul filo"
    );
    let log = daemon.stderr();
    assert!(
        !log.contains(&credential),
        "la credenziale non finisce sui log"
    );
    assert!(
        !log.contains("Run the synthetic test command"),
        "nessun contenuto delle richieste sui log"
    );
}

/// TB-05 sul percorso reale: due controller ricevono la stessa richiesta; la
/// prima decisione vince e la seconda trova la richiesta già risolta.
#[test]
fn p5_w03_two_controllers_first_decision_wins() {
    let scratch = Scratch::new("w03");
    scratch.prepare();
    let alice = controller();
    let bob = controller();
    let alice_id = controller_id(0xaa);
    let bob_id = controller_id(0xbb);
    let (daemon, port) = started(
        &scratch,
        &[
            (alice_id.as_str(), "Telefono", &alice, "active", GRANTS_HUB),
            (bob_id.as_str(), "Tablet", &bob, "active", GRANTS_HUB),
        ],
    );
    let pin = scratch.hub_pin();
    let mut first = connect(port, pin, Some(&alice));
    contact_client(&mut first);
    open_snapshot(&mut first);
    let mut second = connect(port, pin, Some(&bob));
    contact_client(&mut second);
    open_snapshot(&mut second);
    let update_a = wait_pending(&mut first, APPROVAL);
    let update_b = wait_pending(&mut second, APPROVAL);

    let receipt_a = submit_approve(&mut first, "cmd-p5-race-a", &update_a, true);
    let receipt_b = submit_approve(&mut second, "cmd-p5-race-b", &update_b, true);
    assert_eq!(receipt_a.state, CommandState::Succeeded);
    assert_eq!(receipt_b.state, CommandState::Rejected);
    let error = receipt_b.error.expect("motivo del rifiuto");
    assert_eq!(error.code, ErrorCode::AlreadyResolved);
    let _ = daemon;
}

/// TB-02 e TB-03 sul percorso reale: una chiave sconosciuta chiude in silenzio,
/// una revocata riceve il solo `appError revoked`, e il server continua a
/// servire un controller valido.
#[test]
fn p5_w04_unknown_and_revoked_controllers_get_no_content() {
    let scratch = Scratch::new("w04");
    scratch.prepare();
    let alice = controller();
    let revoked = controller();
    let stranger = controller();
    let alice_id = controller_id(0xaa);
    let revoked_id = controller_id(0xbb);
    let (daemon, port) = started(
        &scratch,
        &[
            (alice_id.as_str(), "Telefono", &alice, "active", GRANTS_HUB),
            (
                revoked_id.as_str(),
                "Tablet",
                &revoked,
                "revoked",
                GRANTS_HUB,
            ),
        ],
    );
    let pin = scratch.hub_pin();

    // TB-02: chiave non registrata, nessun byte applicativo.
    let mut unknown = connect(port, pin, Some(&stranger));
    assert!(
        read_frame(&mut unknown.stream).is_err(),
        "la chiave sconosciuta non riceve alcuna cornice"
    );
    let mut rest = Vec::new();
    let _ = unknown.stream.read_to_end(&mut rest);
    assert!(rest.is_empty(), "nessun byte dopo la chiusura: {rest:?}");

    // TB-03: voce revocata, soltanto il rifiuto `revoked`.
    let mut refused = connect(port, pin, Some(&revoked));
    let frame = read_frame(&mut refused.stream).expect("rifiuto incorniciato");
    let document: Value = serde_json::from_slice(&frame).expect("rifiuto JSON");
    assert_eq!(document["type"], json!("appError"));
    assert_eq!(document["code"], json!("revoked"));
    let mut rest = Vec::new();
    let _ = refused.stream.read_to_end(&mut rest);
    assert!(rest.is_empty(), "nulla segue il rifiuto: {rest:?}");

    // Il server continua a servire: il controller valido riceve la consegna.
    let mut valid = connect(port, pin, Some(&alice));
    contact_client(&mut valid);
    let _ = daemon;
}

/// TB-09, TB-16 e TB-04 sul percorso reale: testo in chiaro, byte casuali,
/// nulla e la trascrizione di un handshake non producono una prima consegna né
/// una sessione applicativa; dopo di loro un client valido è servito.
#[test]
fn p5_w05_garbage_and_replayed_bytes_never_reach_the_surface() {
    let scratch = Scratch::new("w05");
    scratch.prepare();
    let alice = controller();
    let id = controller_id(0xaa);
    let (daemon, port) = started(
        &scratch,
        &[(id.as_str(), "Telefono", &alice, "active", GRANTS_HUB)],
    );
    let pin = scratch.hub_pin();

    for (what, payload) in [
        (
            "richiesta HTTP in chiaro",
            b"GET / HTTP/1.1\r\nHost: hub.local\r\n\r\n".as_slice(),
        ),
        (
            "byte casuali",
            b"\x00\x16\x03\x01\xff\xfe non tls".as_slice(),
        ),
        ("nessun byte", b"".as_slice()),
    ] {
        let (received, closed) = raw_exchange(port, payload);
        assert!(
            !starts_a_handshake(&received),
            "handshake aperto in risposta a {what}: {received:02x?}"
        );
        assert!(closed, "il server non chiude la connessione per {what}");
    }

    // TB-04: la trascrizione dell'handshake di un client valido, riprodotta su
    // una connessione nuova, non completa una sessione: il server risponde
    // come TLS richiede e chiude senza servire la superficie. L'assenza di una
    // sessione dalla trascrizione è provata dal trasporto in P4; qui si
    // verifica che il residente non resti in attesa oltre la scadenza.
    let mut client = connect(port, pin, Some(&alice));
    contact_client(&mut client);
    let recorded = client.sent();
    drop(client);
    let (received, closed) = raw_exchange(port, &recorded);
    assert!(
        starts_a_handshake(&received),
        "il server risponde alla trascrizione come a un ClientHello: {received:02x?}"
    );
    assert!(closed, "il server chiude la connessione riprodotta");

    // TB-09/TB-16 estesi al residente: dopo i rifiuti un client valido è
    // servito con la prima consegna.
    let mut valid = connect(port, pin, Some(&alice));
    contact_client(&mut valid);
    let _ = daemon;
}

/// TB-16 sul percorso reale: una raffica di connessioni invalide non trattiene
/// i posti dell'handshake né impedisce al client valido di essere servito.
///
/// Il secchiello del listener è per indirizzo sorgente e la raffica ammessa è
/// di dieci connessioni al minuto: la prova resta sotto la raffica e dimostra
/// che le connessioni rotte non si accumulano sui quattro handshake simultanei.
#[test]
fn p5_w06_a_garbage_flood_does_not_prevent_the_valid_client() {
    let scratch = Scratch::new("w06");
    scratch.prepare();
    let alice = controller();
    let id = controller_id(0xaa);
    let (daemon, port) = started(
        &scratch,
        &[(id.as_str(), "Telefono", &alice, "active", GRANTS_HUB)],
    );
    let pin = scratch.hub_pin();

    for index in 0..6u8 {
        let payload = vec![index; 512];
        let (received, _) = raw_exchange(port, &payload);
        assert!(
            !starts_a_handshake(&received),
            "handshake aperto per la raffica {index}: {received:02x?}"
        );
    }

    let mut valid = connect(port, pin, Some(&alice));
    contact_client(&mut valid);
    let _ = daemon;
}

/// TB-24 sul percorso reale: la riduzione dei grant chiude lo stream con
/// `resyncRequired grantsChanged` senza chiudere la connessione; il nuovo
/// snapshot è vuoto e un comando viene respinto senza eseguire nulla.
#[test]
fn p5_w07_a_grant_reduction_resyncs_without_content() {
    let scratch = Scratch::new("w07");
    scratch.prepare();
    let alice = controller();
    let id = controller_id(0xaa);
    let (daemon, port) = started(
        &scratch,
        &[(id.as_str(), "Telefono", &alice, "active", GRANTS_HUB)],
    );
    let pin = scratch.hub_pin();
    let mut client = connect(port, pin, Some(&alice));
    contact_client(&mut client);
    // La riduzione deve confrontarsi con uno stato in cui il controller vede
    // qualcosa. La riga di prontezza non attende gli adapter, quindi lo
    // snapshot della prima `streamOpen` può essere legittimamente vuoto: la
    // vista della sessione si attende con gli eventi del protocollo, nello
    // snapshot o con le consegne successive, così il contrasto con lo snapshot
    // vuoto dopo la riduzione resta deterministico.
    open_snapshot(&mut client);
    let view = wait_session_view(&mut client);
    assert_eq!(
        view.session.product_id.as_str(),
        "reference",
        "la vista visibile prima della riduzione è una sessione dell'adapter di riferimento"
    );
    let approval = wait_pending(&mut client, APPROVAL);

    // La riduzione è scritta come il resto dello stato: documento nuovo,
    // protezione 0600, sostituzione atomica nella radice.
    let reduced = registry_document(&[(id.as_str(), "Telefono", &alice, "active", GRANTS_NONE)]);
    let temp = scratch.file("controllers.next");
    fs::write(&temp, &reduced).expect("documento ridotto");
    fs::set_permissions(&temp, fs::Permissions::from_mode(0o600)).expect("protezione");
    fs::rename(&temp, scratch.state().join(CONTROLLERS_FILE)).expect("sostituzione");

    assert_eq!(wait_resync(&mut client), ResyncReason::GrantsChanged);
    let after = open_snapshot(&mut client);
    assert!(
        after.is_empty(),
        "senza destinazioni nulla è visibile: {after:?}"
    );
    let receipt = submit_approve(&mut client, "cmd-p5-after-resync", &approval, true);
    assert_eq!(receipt.state, CommandState::Rejected);
    let error = receipt.error.expect("motivo del rifiuto");
    assert_eq!(error.code, ErrorCode::PermissionDenied);
    assert_eq!(error.detail.as_deref(), Some("sessionNotGranted"));
    assert!(!error.retryable);
    let _ = daemon;
}
