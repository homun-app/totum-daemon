//! Prove di processo N7 (AD-059): l'elenco dei progetti consentiti con il
//! daemon acceso.
//!
//! Fino a N6 cambiare l'elenco — le cartelle da cui un telefono può avviare un
//! agente — richiedeva il daemon fermo, e l'applicazione desktop lo fermava e
//! lo riavviava. Qui la CLI parla con il daemon in esecuzione sul canale
//! amministrativo: `totum projects add` e `remove` sono serviti dal thread
//! dell'hub con le funzioni della libreria, il daemon non si riavvia, e un
//! telefono già collegato al canale TLS vede la modifica sulla stessa
//! connessione — `listProjects` risponde con la cartella appena aggiunta e un
//! avvio da lì Nasce — perché l'hub ha preso in carico l'elenco nuovo.
//!
//! Le stesse regole di N2 valgono dal vivo: senza `--confirm` nulla è scritto,
//! una cartella che non c'è è rifiutata, il journal conserva il solo
//! identificativo — mai il percorso né l'etichetta — e il log del processo
//! porta `admin.changed` col solo identificativo, come la modifica a daemon
//! fermo. Con il daemon fermo i comandi tornano al file su disco, e valgono dal
//! prossimo avvio.
//!
//! Ogni prova avvia il binario `totum-daemon` con una HOME temporanea sotto
//! `/tmp` — corta, per `sun_path` — con l'adapter di riferimento in modalità
//! `start` e un registro schema 4 che concede al telefono di prova l'azione
//! `startSession`. Nessun processo tocca il profilo reale: la HOME è rimossa
//! alla fine. Come le prove di D13 P5 e di N3, queste sono Unix: su Windows il
//! canale è coperto dalla compilazione e dalle prove di modulo. Le attese
//! hanno scadenze ampie e seguono gli eventi del protocollo.

#![cfg(unix)]

#[path = "support/channel_loopback.rs"]
mod channel_loopback;
#[path = "support/harness.rs"]
mod harness;

use std::collections::VecDeque;
use std::fs::{self, File};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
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
use totum_contract::surface_b::{
    CommandReceipt, CommandState, ListProjects, ProjectList, SessionUpdate, StartSession,
    StreamOpen,
};
use totum_contract::surface_c::SessionMode;
use totum_daemon::administration::{PROJECTS_FILE, project_id_for};
use totum_daemon::channel::{self, cert::HUB_CERT_FILE};
use totum_daemon::controller_registry::CONTROLLERS_FILE;
use totum_daemon::streaming;
use x509_cert::Certificate as ParsedCertificate;
use x509_cert::der::Decode;

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const PATIENCE: Duration = Duration::from_secs(30);
const IO_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);

const PROMPT: &str = "Spiega cosa cambia in questa branch.";
const FIRST_LABEL: &str = "Primo progetto";
const PHONE_ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

const GRANTS_START: &str = r#"{"maxClass":"high","destinations":[{"kind":"hub"}],"kinds":["approval","input"],"actions":["startSession"]}"#;

static NEXT: AtomicU32 = AtomicU32::new(0);

// --- attrezzatura della prova -----------------------------------------------

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        // Radice corta: `sun_path` su macOS è di 103 byte.
        let base = Path::new("/tmp/totum-n7");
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
        fs::create_dir_all(&state).expect("radice creata");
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

    fn read_document(&self, name: &str) -> Vec<u8> {
        fs::read(self.state().join(name)).expect("documento letto")
    }

    fn hub_pin(&self) -> [u8; 32] {
        Sha256::digest(fs::read(self.state().join(HUB_CERT_FILE)).expect("certificato")).into()
    }

    /// Una cartella di progetto: l'ultima cartella si chiama `proj.alpha`,
    /// la scena che l'adapter di riferimento conclude con `started`.
    fn project_folder(&self, parent: &str) -> PathBuf {
        let folder = self.path.join(parent).join("proj.alpha");
        fs::create_dir_all(&folder).expect("cartella di prova");
        folder.canonicalize().expect("percorso canonico")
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

    fn totum(&self) -> Command {
        let mut command = Command::new(sibling_binary("totum"));
        environment(&mut command, &self.path);
        command
    }

    fn admin(&self, args: &[&str]) {
        let output = self.run(args);
        assert_eq!(code(&output), 0, "{args:?}: {}", stderr(&output));
    }

    /// Primo avvio per inizializzare lo stato, poi a daemon fermo l'adapter di
    /// riferimento in modalità `start` con il registro degli avvii.
    fn prepare(&self) {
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

fn text(path: &Path) -> String {
    path.to_str().expect("percorso UTF-8").to_owned()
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
                self.ready = text.clone();
                return Wait::Ready(text);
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
                    "daemon non uscito entro {PATIENCE:?}\nstderr:\n{}",
                    self.stderr()
                );
            }
            std::thread::sleep(POLL);
        }
    }

    /// Vero finché il processo è vivo: il daemon non è stato riavviato.
    fn alive(&mut self) -> bool {
        self.child.try_wait().expect("stato del figlio").is_none()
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

/// Registro schema 4 con un telefono attivo che ha l'azione `startSession`.
fn registry_document(phone: &Controller) -> Vec<u8> {
    format!(
        "{{\"schemaVersion\":4,\"grantRevision\":1,\"controllers\":[{{\"id\":\"{PHONE_ID}\",\"name\":\"Telefono\",\"state\":\"active\",\"revision\":1,\"grants\":{GRANTS_START},\"publicKey\":\"{}\"}}]}}\n",
        hex(&phone.spki)
    )
    .into_bytes()
}

/// Avvia il daemon con il registro e il canale già scritti, riprovando con una
/// porta nuova se un'altra istanza l'ha occupata fra la scelta e il bind.
fn started(scratch: &Scratch, phone: &Controller) -> (Daemon, u16) {
    scratch.write_document(CONTROLLERS_FILE, &registry_document(phone));
    let mut last = String::new();
    for _ in 0..5 {
        let port = free_port();
        scratch.write_document(channel::CHANNEL_FILE, &channel_document(port));
        let mut daemon = Daemon::spawn(scratch);
        match daemon.attempt_ready() {
            Wait::Ready(_) => return (daemon, port),
            Wait::Exited(detail) => {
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

// --- telefono sintetico e client TLS ----------------------------------------

/// Telefono sintetico: certificato autofirmato P-256 con EKU clientAuth.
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
    let mut compressed = [0u8; 33];
    compressed[0] = if point[64] & 1 == 1 { 0x03 } else { 0x02 };
    compressed[1..].copy_from_slice(&point[1..33]);
    compressed
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Debug)]
struct PinnedHub {
    expected: [u8; 32],
    algorithms: WebPkiSupportedAlgorithms,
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

struct Client {
    stream: rustls::StreamOwned<ClientConnection, TcpStream>,
    /// Messaggi già letti e non ancora consumati dalle attese: eventi dello
    /// snapshot e viste trattenute dalle attese.
    queued: VecDeque<Message>,
}

/// Client TLS collegato al daemon: l'handshake è completo quando ritorna.
fn connect(port: u16, pin: [u8; 32], identity: &Controller) -> Client {
    let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("TLS 1.3")
        .dangerous()
        .with_custom_certificate_verifier(std::sync::Arc::new(PinnedHub {
            expected: pin,
            algorithms: rustls::crypto::ring::default_provider().signature_verification_algorithms,
        }))
        .with_client_auth_cert(
            vec![CertificateDer::from(identity.der.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key.clone())),
        )
        .expect("certificato del client");
    let connection = ClientConnection::new(
        std::sync::Arc::new(config),
        ServerName::try_from("hub.local").expect("nome"),
    )
    .expect("connessione del client");
    let tcp = channel_loopback::connect(port).expect("connessione al canale");
    tcp.set_read_timeout(Some(IO_TIMEOUT))
        .expect("scadenza di lettura");
    tcp.set_write_timeout(Some(IO_TIMEOUT))
        .expect("scadenza di scrittura");
    let mut stream = rustls::StreamOwned::new(connection, tcp);
    stream
        .conn
        .complete_io(&mut stream.sock)
        .expect("handshake dal client");
    Client {
        stream,
        queued: VecDeque::new(),
    }
}

/// Prima consegna: `welcome`, `welcomeAck`, `ackOk`; restituisce il documento
/// `welcome`.
fn contact(client: &mut Client) -> Value {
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

/// Documenti dello stream, viste e battiti letti mentre si attende una
/// risposta: non riguardano l'attesa e si scartano, come nelle prove di D13 P5.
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

fn open_snapshot(client: &mut Client) -> Vec<Message> {
    let message = Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            MessageId::new(format!(
                "totum.n7.open.{}",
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

/// Chiede l'elenco dei progetti e attende il `projectList`.
fn ask_projects(client: &mut Client, id: &str) -> ProjectList {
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
        if let Body::Controller(ControllerMessage::ProjectList(list)) = message.body {
            assert_eq!(
                message
                    .envelope
                    .correlation_id
                    .as_ref()
                    .map(|id| id.as_str()),
                Some(id)
            );
            return list;
        }
        assert!(
            is_stream_noise(&message),
            "risposta inattesa a listProjects: {:?}",
            message.body
        );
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

/// Attende la prima vista che soddisfa la condizione, sullo stream già aperto,
/// con una scadenza ampia: i battiti dello stream non la prolungano.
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

/// Avvia una sessione dal telefono e attende la ricevuta.
fn start_session(client: &mut Client, command_id: &str, project_id: &str) -> CommandReceipt {
    let message = Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            MessageId::new(format!("totum.n7.start.{command_id}")).expect("identificativo"),
            MessageType::StartSession,
        ),
        body: Body::Controller(ControllerMessage::StartSession(StartSession {
            command_id: command_id.parse().expect("comando"),
            product_id: "reference".parse().expect("prodotto"),
            project_id: project_id.parse().expect("progetto"),
            prompt: PROMPT.to_owned(),
            confirmed: true,
            expires_at_unix_ms: None,
        })),
    };
    send_message(client, &message);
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

// --- rilettura a daemon fermo ------------------------------------------------

/// Tutti i record del journal di ogni dominio, letti a pagine: il payload
/// com'è scritto.
fn payloads(journal: &totum_daemon::journal::Journal) -> Vec<Vec<u8>> {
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

fn projects_document(scratch: &Scratch) -> Value {
    serde_json::from_slice(&scratch.read_document(PROJECTS_FILE)).expect("projects.json")
}

// --- prove ------------------------------------------------------------------

/// Dal telefono, sul percorso reale: la CLI cambia l'elenco con il daemon
/// acceso, il daemon non si riavvia, e la stessa connessione TLS vede la
/// modifica — `listProjects` risponde con la cartella appena aggiunta e da lì
/// nasce una sessione. Valgono le regole di N2: senza `--confirm` e con una
/// cartella che non c'è nulla è scritto, il journal conserva il solo
/// identificativo e il log del processo porta `admin.changed` col solo
/// identificativo, come a daemon fermo.
#[test]
fn n7_w01_the_list_changes_while_the_daemon_runs_and_the_phone_sees_it_at_once() {
    let scratch = Scratch::new("w01");
    scratch.prepare();
    let first = scratch.project_folder("one");
    let second = scratch.project_folder("two");
    let missing = scratch.path.join("missing");
    let first_path = text(&first);
    let second_path = text(&second);
    let first_id = project_id_for(&first_path);
    let second_id = project_id_for(&second_path);
    // Il primo progetto è dell'elenco da fermo: vale dall'avvio.
    scratch.admin(&[
        "projects",
        "add",
        &first_path,
        "--label",
        FIRST_LABEL,
        "--confirm",
    ]);

    let phone = controller();
    let (mut daemon, port) = started(&scratch, &phone);
    assert!(
        daemon.ready.contains(&format!(
            "canale del controller in ascolto sulla porta {port}"
        )),
        "la prontezza nomina la porta: {}",
        daemon.ready
    );

    let pin = scratch.hub_pin();
    let mut client = connect(port, pin, &phone);
    contact(&mut client);
    open_snapshot(&mut client);

    // Dal telefono: una sola cartella, la prima, con l'agente che può partire.
    let list = ask_projects(&mut client, "totum.n7.list.1");
    assert_eq!(list.projects.len(), 1, "{list:?}");
    assert_eq!(list.projects[0].project_id.as_str(), first_id);
    assert_eq!(list.projects[0].label.as_deref(), Some(FIRST_LABEL));
    assert_eq!(list.projects[0].agents.len(), 1);
    assert_eq!(list.projects[0].agents[0].as_str(), "reference");

    // L'elenco dalla CLI, con il daemon acceso: id, etichetta e percorso.
    let listed = scratch.run(&["projects"]);
    assert_eq!(code(&listed), 0, "{}", stderr(&listed));
    assert!(
        stdout(&listed).contains(&format!("{first_id} label={FIRST_LABEL} path={first_path}")),
        "{}",
        stdout(&listed)
    );

    // L'aggiunta con il daemon acceso: ha effetto subito e il daemon è lo
    // stesso processo — nessun riavvio, una sola riga di prontezza.
    let added = scratch.run(&["projects", "add", &second_path, "--confirm"]);
    assert_eq!(code(&added), 0, "{}", stderr(&added));
    assert_eq!(
        stdout(&added).trim(),
        format!("Progetto {second_id} aggiunto, revisione 2; ha effetto subito.")
    );
    assert!(daemon.alive(), "il daemon non si riavvia");
    assert_eq!(
        stdout(&scratch.run(&["projects"]))
            .matches(&second_id)
            .count(),
        1,
        "la seconda cartella è dell'elenco"
    );
    assert_eq!(projects_document(&scratch)["revision"], 2);

    // La stessa cartella, di nuovo: nulla cambia.
    let again = scratch.run(&["projects", "add", &second_path]);
    assert_eq!(code(&again), 0, "{}", stderr(&again));
    assert!(
        stdout(&again).contains(&format!("Progetto {second_id} già presente.")),
        "{}",
        stdout(&again)
    );
    assert_eq!(projects_document(&scratch)["revision"], 2);

    // Senza conferma una cartella nuova è rifiutata e nulla è scritto.
    let third = scratch.project_folder("three");
    let refused = scratch.run(&["projects", "add", &text(&third)]);
    assert_eq!(code(&refused), 1, "{}", stderr(&refused));
    assert!(
        stderr(&refused).contains("ConfirmationRequired"),
        "{}",
        stderr(&refused)
    );
    assert!(
        !stdout(&refused).contains("Progetto"),
        "{}",
        stdout(&refused)
    );
    assert_eq!(projects_document(&scratch)["revision"], 2);

    // Una cartella che non c'è è rifiutata, col percorso indicato: la CLI la
    // verifica con la libreria prima di chiedere al daemon, come fa a daemon
    // fermo, e nulla è scritto.
    let refused = scratch.run(&["projects", "add", &text(&missing), "--confirm"]);
    assert_eq!(code(&refused), 1, "{}", stderr(&refused));
    assert!(stderr(&refused).contains("missing"), "{}", stderr(&refused));
    assert_eq!(projects_document(&scratch)["revision"], 2);

    // Dalla stessa connessione del telefono: l'elenco ha due cartelle, in
    // ordine di identificativo, senza che il daemon sia ripartito.
    let list = ask_projects(&mut client, "totum.n7.list.2");
    assert_eq!(list.projects.len(), 2, "{list:?}");
    let mut ids = [first_id.as_str(), second_id.as_str()];
    ids.sort();
    assert_eq!(
        list.projects
            .iter()
            .map(|view| view.project_id.as_str())
            .collect::<Vec<_>>(),
        ids
    );
    assert!(!list.truncated);
    for view in &list.projects {
        // Al telefono soltanto identificativo ed etichetta: mai il percorso.
        assert!(view.label.is_some());
    }

    // E da quella cartella nasce una sessione: l'hub ha preso in carico
    // l'elenco nuovo.
    let receipt = start_session(&mut client, "cmd-n7-1", &second_id);
    assert_eq!(receipt.state, CommandState::Dispatched, "{receipt:?}");
    let view = wait_view(&mut client, |view| {
        view.session.project_id.as_str() == second_id && view.session.mode == SessionMode::Managed
    });
    assert_eq!(view.session.revision, 0);
    drop(client);

    // Togliere non richiede conferma; ripeterlo non è un errore.
    let removed = scratch.run(&["projects", "remove", &first_id]);
    assert_eq!(code(&removed), 0, "{}", stderr(&removed));
    assert_eq!(
        stdout(&removed).trim(),
        format!("Progetto {first_id} rimosso, revisione 3; ha effetto subito.")
    );
    let repeated = scratch.run(&["projects", "remove", &first_id]);
    assert_eq!(code(&repeated), 0, "{}", stderr(&repeated));
    assert_eq!(
        stdout(&repeated).trim(),
        format!("Progetto {first_id} non era configurato.")
    );
    assert!(daemon.alive(), "il daemon non si riavvia");

    // Il log del processo: due avvii in tutto — quello che inizializza e
    // questo, nessun riavvio — e, da quest'ultimo, le due modifiche con il
    // solo identificativo, nell'ordine: la traccia della modifica a daemon
    // fermo. Nessun percorso.
    let log = scratch.run(&["log", "--json"]);
    assert_eq!(code(&log), 0, "{}", stderr(&log));
    let records: Value = serde_json::from_str(stdout(&log).trim()).expect("logRecords JSON");
    let records: Vec<Value> = records["records"].as_array().expect("record").clone();
    let starts = records
        .iter()
        .filter(|record| record["code"] == json!("daemon.started"))
        .count();
    assert_eq!(starts, 2, "nessun riavvio: {records:?}");
    let last_start = records
        .iter()
        .rposition(|record| record["code"] == json!("daemon.started"))
        .expect("l'avvio di questa esecuzione");
    let changes: Vec<&str> = records[last_start..]
        .iter()
        .filter(|record| record["code"] == json!("admin.changed"))
        .map(|record| record["project"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        changes,
        [second_id.as_str(), first_id.as_str()],
        "{records:?}"
    );
    assert!(
        !stdout(&log).contains(&first_path) && !stdout(&log).contains(&second_path),
        "il percorso non è nel log"
    );

    // Arresto ordinato: journal e log sono chiusi e rileggibili.
    scratch.admin(&["daemon", "stop"]);
    let status = daemon.wait_exit();
    assert_eq!(status.code(), Some(0), "stderr:\n{}", daemon.stderr());
    assert_eq!(
        daemon.stderr().matches(" pronto:").count(),
        1,
        "una sola prontezza: {}",
        daemon.stderr()
    );

    // L'elenco com'è rimasto: la seconda cartella, senza etichetta scritta —
    // vale il nome della cartella —, a revisione tre.
    let document = projects_document(&scratch);
    assert_eq!(document["revision"], 3);
    let projects = document["projects"].as_array().expect("voci");
    assert_eq!(projects.len(), 1, "{document}");
    assert_eq!(projects[0]["projectId"], json!(second_id));
    assert_eq!(projects[0]["path"], json!(second_path));
    assert!(projects[0].get("label").is_none(), "{document}");

    // Nel journal i tre `projectChanged` — le due aggiunte e la rimozione —
    // col solo identificativo: mai il percorso né l'etichetta.
    let state = scratch.state();
    let payloads = harness::read_journal(&state, payloads);
    let mut changes = Vec::new();
    for payload in &payloads {
        if let Ok(streaming::Decoded::Event(event)) = streaming::decode(payload)
            && let Ok(value) = serde_json::from_slice::<Value>(event.payload.as_bytes())
            && value["kind"] == json!("projectChanged")
        {
            changes.push((
                value["project"].as_str().unwrap_or_default().to_owned(),
                value["change"].as_str().unwrap_or_default().to_owned(),
            ));
        }
        for sentinel in [first_path.as_str(), second_path.as_str(), FIRST_LABEL] {
            assert!(
                !payload
                    .windows(sentinel.len())
                    .any(|window| window == sentinel.as_bytes()),
                "{sentinel:?} nel journal"
            );
        }
    }
    let mut expected = [
        (first_id.clone(), "added".to_owned()),
        (second_id.clone(), "added".to_owned()),
        (first_id.clone(), "removed".to_owned()),
    ];
    expected.sort();
    changes.sort();
    assert_eq!(changes, expected);

    // All'adapter è arrivato un solo `sessionStart`, dalla cartella appena
    // aggiunta: il `cwd` dell'elenco, col suo identificativo.
    let text = fs::read_to_string(scratch.start_log()).expect("registro degli avvii");
    let lines: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("documento del registro"))
        .collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["type"], json!("sessionStart"));
    assert_eq!(lines[0]["projectId"], json!(second_id));
    assert_eq!(lines[0]["cwd"], json!(second_path));
}

/// Con il daemon fermo i comandi tornano al file su disco, come prima di N7, e
/// la modifica vale dal prossimo avvio; con il daemon acceso la CLI passa dal
/// daemon, e lo dice.
#[test]
fn n7_w02_with_the_daemon_stopped_the_commands_return_to_the_file() {
    let scratch = Scratch::new("w02");
    scratch.prepare();
    let folder = scratch.project_folder("one");
    let path = text(&folder);
    let id = project_id_for(&path);

    // A daemon fermo l'aggiunta passa dal file: vale dal prossimo avvio.
    let added = scratch.run(&["projects", "add", &path, "--confirm"]);
    assert_eq!(code(&added), 0, "{}", stderr(&added));
    let added_text = stdout(&added);
    assert!(
        added_text.contains(&format!("Progetto {id} aggiunto, revisione 1")),
        "{added_text}"
    );
    assert!(added_text.contains("dal prossimo avvio"), "{added_text}");
    let listed = scratch.run(&["projects"]);
    assert!(
        stdout(&listed).contains(&format!("{id} label=proj.alpha path={path}")),
        "{}",
        stdout(&listed)
    );

    // Con il daemon acceso la CLI passa dal daemon: la stessa cartella è già
    // in vigore, e nulla parla del prossimo avvio.
    let phone = controller();
    let (mut daemon, _port) = started(&scratch, &phone);
    let again = scratch.run(&["projects", "add", &path]);
    assert_eq!(code(&again), 0, "{}", stderr(&again));
    let again_text = stdout(&again);
    assert!(
        again_text.contains(&format!("Progetto {id} già presente.")),
        "{again_text}"
    );
    assert!(!again_text.contains("prossimo avvio"), "{again_text}");
    assert!(daemon.alive());

    // Fermo di nuovo, il comando torna al file.
    scratch.admin(&["daemon", "stop"]);
    assert_eq!(daemon.wait_exit().code(), Some(0));
    let removed = scratch.run(&["projects", "remove", &id]);
    assert_eq!(code(&removed), 0, "{}", stderr(&removed));
    let removed_text = stdout(&removed);
    assert!(
        removed_text.contains(&format!("Progetto {id} rimosso, revisione 2")),
        "{removed_text}"
    );
    assert!(
        removed_text.contains("dal prossimo avvio"),
        "{removed_text}"
    );
    assert_eq!(projects_document(&scratch)["revision"], 2);
}
