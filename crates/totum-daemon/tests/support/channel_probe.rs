//! Client di prova per il collaudo fra due host (D13).
//!
//! Il modulo e incluso dal minuscolo esempio `examples/channel_probe.rs`, che
//! ne espone la riga di comando, e dalla prova di processo `tests/d13_probe.rs`,
//! che lo esegue contro il daemon residente su una radice temporanea. Non e
//! collegato al daemon di produzione: usa soltanto le dipendenze gia presenti
//! nel crate e il contratto pubblico.
//!
//! Le identita sono P-256 autofirmate con `clientAuth`; le chiavi private
//! restano in memoria o in file temporanei della directory indicata, con
//! protezione 0600 su Unix, e non vengono mai stampate. La credenziale del
//! relay ricevuta nel `welcome` resta in memoria e non compare mai nell'esito.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
use totum_contract::frame::{FrameError, read_frame, write_frame};
use totum_contract::ids::MessageId;
use totum_contract::message::{Body, ControllerMessage, Message};
use totum_contract::surface_b::{
    CommandBody, CommandReceipt, CommandState, CommandSubmit, RequestKind, RequestState,
    RequestUpdate, ResyncReason, RiskBasis, RiskClass, StreamOpen,
};
use x509_cert::Certificate as ParsedCertificate;
use x509_cert::der::Decode;

const READ_TIMEOUT: Duration = Duration::from_secs(15);
const RAW_TIMEOUT: Duration = Duration::from_secs(8);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const WAIT_TIMEOUT: Duration = Duration::from_secs(30);
const RATE_PAUSE: Duration = Duration::from_secs(10);

const ID_ALICE: &str = "probe-alice";
const ID_BOB: &str = "probe-bob";
const ID_REVOKED: &str = "probe-revoked";

const APPROVAL: &str = "req.approval.one";
const INPUT: &str = "req.input.two";
const APPROVAL_DESCRIPTION: &str = "Run the synthetic test command";
const INPUT_DESCRIPTION: &str = "Answer the synthetic runtime question";
const REPLY_TEXT: &str = "risposta sintetica di prova";

const GRANTS_FULL: &str =
    r#"{"maxClass":"high","destinations":[{"kind":"hub"}],"kinds":["approval","input"]}"#;
const GRANTS_NONE: &str = r#"{"maxClass":"high","destinations":[],"kinds":["approval","input"]}"#;

static NEXT_MESSAGE: AtomicU32 = AtomicU32::new(0);

// --- configurazione ed esito -------------------------------------------------

#[derive(Clone)]
pub struct Identity {
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
    spki: [u8; 33],
}

impl Identity {
    pub fn spki_hex(&self) -> String {
        hex_string(&self.spki)
    }
}

#[derive(Clone)]
pub struct Identities {
    pub alice: Identity,
    pub bob: Identity,
    pub revoked: Identity,
    pub stranger: Identity,
}

#[derive(Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub pin: [u8; 32],
    pub identities: Identities,
    pub daemon_log: Option<PathBuf>,
    pub rate_pause: Duration,
}

impl Config {
    pub fn new(host: impl Into<String>, port: u16, pin: [u8; 32], identities: Identities) -> Self {
        Self {
            host: host.into(),
            port,
            pin,
            identities,
            daemon_log: None,
            rate_pause: RATE_PAUSE,
        }
    }
}

#[derive(Debug)]
pub struct Report {
    pub passed: usize,
    pub failed: usize,
}

impl Report {
    pub fn success(&self) -> bool {
        self.failed == 0
    }
}

struct Case {
    id: &'static str,
    title: &'static str,
    result: Result<(), String>,
}

impl Case {
    fn new(id: &'static str, title: &'static str, result: Result<(), String>) -> Self {
        Self { id, title, result }
    }
}

#[derive(Clone, Copy)]
pub enum RegistryMode {
    Full,
    Reduced,
}

// --- identita e registro -----------------------------------------------------

pub fn generate_identities() -> Result<Identities, String> {
    Ok(Identities {
        alice: generate_identity()?,
        bob: generate_identity()?,
        revoked: generate_identity()?,
        stranger: generate_identity()?,
    })
}

fn generate_identity() -> Result<Identity, String> {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)
        .map_err(|error| format!("chiave P-256 non generata: {error}"))?;
    let mut params = rcgen::CertificateParams::new(Vec::new())
        .map_err(|error| format!("parametri del certificato: {error}"))?;
    let mut name = rcgen::DistinguishedName::new();
    name.push(rcgen::DnType::CommonName, "Totum Controller");
    params.distinguished_name = name;
    params.is_ca = rcgen::IsCa::NoCa;
    params.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ClientAuth];
    let certificate = params
        .self_signed(&key)
        .map_err(|error| format!("certificato non generato: {error}"))?;
    let cert_der = certificate.der().to_vec();
    let spki = compressed_spki(&cert_der)?;
    Ok(Identity {
        cert_der,
        key_der: key.serialize_der(),
        spki,
    })
}

fn compressed_spki(der: &[u8]) -> Result<[u8; 33], String> {
    let certificate = ParsedCertificate::from_der(der)
        .map_err(|error| format!("DER del certificato non valido: {error}"))?;
    let spki = certificate.tbs_certificate().subject_public_key_info();
    let point = spki.subject_public_key.raw_bytes();
    if point.len() != 65 || point[0] != 0x04 {
        return Err("chiave pubblica non P-256 non compressa".to_owned());
    }
    let mut compressed = [0u8; 33];
    compressed[0] = if point[64] & 1 == 1 { 0x03 } else { 0x02 };
    compressed[1..].copy_from_slice(&point[1..33]);
    Ok(compressed)
}

fn identity_paths(dir: &Path, label: &str) -> (PathBuf, PathBuf) {
    (
        dir.join(format!("{label}.crt.der")),
        dir.join(format!("{label}.key.der")),
    )
}

pub fn save_identities(dir: &Path, identities: &Identities) -> Result<(), String> {
    let entries = [
        ("alice", &identities.alice),
        ("bob", &identities.bob),
        ("revoked", &identities.revoked),
        ("stranger", &identities.stranger),
    ];
    for (label, _) in entries {
        let (cert, key) = identity_paths(dir, label);
        if cert.exists() || key.exists() {
            return Err(format!(
                "la directory contiene gia una identita {label}; usarne una nuova"
            ));
        }
    }
    fs::create_dir_all(dir).map_err(|error| {
        format!(
            "directory delle chiavi non creabile ({}): {error}",
            dir.display()
        )
    })?;
    set_private_permissions(dir, true)?;
    for (label, identity) in entries {
        let (cert, key) = identity_paths(dir, label);
        fs::write(&key, &identity.key_der)
            .map_err(|error| format!("chiave {label} non scritta ({}): {error}", key.display()))?;
        set_private_permissions(&key, false)?;
        fs::write(&cert, &identity.cert_der).map_err(|error| {
            format!(
                "certificato {label} non scritto ({}): {error}",
                cert.display()
            )
        })?;
        set_private_permissions(&cert, false)?;
    }
    Ok(())
}

pub fn load_identities(dir: &Path) -> Result<Identities, String> {
    Ok(Identities {
        alice: load_identity(dir, "alice")?,
        bob: load_identity(dir, "bob")?,
        revoked: load_identity(dir, "revoked")?,
        stranger: load_identity(dir, "stranger")?,
    })
}

fn load_identity(dir: &Path, label: &str) -> Result<Identity, String> {
    let (cert_path, key_path) = identity_paths(dir, label);
    let cert_der = fs::read(&cert_path).map_err(|error| {
        format!(
            "certificato {label} non letto ({}): {error}",
            cert_path.display()
        )
    })?;
    let key_der = fs::read(&key_path)
        .map_err(|error| format!("chiave {label} non letta ({}): {error}", key_path.display()))?;
    let spki = compressed_spki(&cert_der)?;
    Ok(Identity {
        cert_der,
        key_der,
        spki,
    })
}

pub fn registry_document(identities: &Identities, mode: RegistryMode) -> Result<String, String> {
    let grants = match mode {
        RegistryMode::Full => GRANTS_FULL,
        RegistryMode::Reduced => GRANTS_NONE,
    };
    let grants: Value = serde_json::from_str(grants)
        .map_err(|error| format!("grant interni non validi: {error}"))?;
    let document = json!({
        "schemaVersion": 3,
        "grantRevision": 0,
        "controllers": [
            {
                "id": ID_ALICE,
                "name": "Probe Alice",
                "state": "active",
                "revision": 0,
                "grants": grants.clone(),
                "publicKey": identities.alice.spki_hex(),
            },
            {
                "id": ID_BOB,
                "name": "Probe Bob",
                "state": "active",
                "revision": 0,
                "grants": grants.clone(),
                "publicKey": identities.bob.spki_hex(),
            },
            {
                "id": ID_REVOKED,
                "name": "Probe Revoked",
                "state": "revoked",
                "revision": 0,
                "grants": grants,
                "publicKey": identities.revoked.spki_hex(),
            },
        ],
    });
    let mut text = serde_json::to_string(&document)
        .map_err(|error| format!("registro non serializzabile: {error}"))?;
    text.push('\n');
    Ok(text)
}

// --- utilita binarie e pin ---------------------------------------------------

pub fn hex_string(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn parse_hex_32(text: &str) -> Result<[u8; 32], String> {
    if text.len() != 64 {
        return Err(format!(
            "attesa stringa di 64 cifre esadecimali, trovati {} caratteri",
            text.len()
        ));
    }
    let mut value = [0u8; 32];
    for (index, chunk) in text.as_bytes().chunks_exact(2).enumerate() {
        let pair =
            std::str::from_utf8(chunk).map_err(|_| "cifra esadecimale non valida".to_owned())?;
        value[index] =
            u8::from_str_radix(pair, 16).map_err(|_| "cifra esadecimale non valida".to_owned())?;
    }
    Ok(value)
}

pub fn pin_from_certificate(cert_der: &[u8]) -> [u8; 32] {
    Sha256::digest(cert_der).into()
}

fn is_lower_hex_64(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn set_private_permissions(path: &Path, directory: bool) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if directory { 0o700 } else { 0o600 };
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .map_err(|error| format!("protezione non applicata ({}): {error}", path.display()))?;
    }
    #[cfg(not(unix))]
    {
        let _ = (path, directory);
    }
    Ok(())
}

// --- TLS del controller ------------------------------------------------------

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

fn client_config(pin: [u8; 32], identity: &Identity) -> Result<ClientConfig, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| format!("TLS 1.3 non configurato: {error}"))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedHub::new(pin)));
    let mut config = builder
        .with_client_auth_cert(
            vec![CertificateDer::from(identity.cert_der.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key_der.clone())),
        )
        .map_err(|error| format!("certificato client rifiutato: {error}"))?;
    config.resumption = rustls::client::Resumption::disabled();
    config.enable_early_data = false;
    Ok(config)
}

struct Recording {
    inner: TcpStream,
    sent: Arc<Mutex<Vec<u8>>>,
    received: Arc<Mutex<Vec<u8>>>,
}

impl Read for Recording {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buffer)?;
        self.received
            .lock()
            .map_err(|_| io::Error::other("registrazione non disponibile"))?
            .extend_from_slice(&buffer[..read]);
        Ok(read)
    }
}

impl Write for Recording {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.sent
            .lock()
            .map_err(|_| io::Error::other("registrazione non disponibile"))?
            .extend_from_slice(buffer);
        self.inner.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

type ClientStream = rustls::StreamOwned<ClientConnection, Recording>;

struct Client {
    stream: ClientStream,
    sent: Arc<Mutex<Vec<u8>>>,
    received: Arc<Mutex<Vec<u8>>>,
    queued: VecDeque<Message>,
}

fn tcp_connect(host: &str, port: u16) -> Result<TcpStream, String> {
    let addresses = (host, port)
        .to_socket_addrs()
        .map_err(|error| format!("indirizzo {host}:{port} non risolto: {error}"))?;
    let mut last = None;
    for address in addresses {
        match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
            Ok(stream) => return Ok(stream),
            Err(error) => last = Some(error),
        }
    }
    match last {
        Some(error) => Err(format!("connessione a {host}:{port} non riuscita: {error}")),
        None => Err(format!("indirizzo {host}:{port} senza risultati")),
    }
}

fn connect(config: &Config, identity: &Identity) -> Result<Client, String> {
    let tls = client_config(config.pin, identity)?;
    let connection = ClientConnection::new(
        Arc::new(tls),
        ServerName::try_from("hub.local")
            .map_err(|error| format!("nome del server non valido: {error}"))?,
    )
    .map_err(|error| format!("connessione TLS non creata: {error}"))?;
    let tcp = tcp_connect(&config.host, config.port)?;
    tcp.set_read_timeout(Some(READ_TIMEOUT))
        .map_err(|error| format!("scadenza di lettura non impostata: {error}"))?;
    tcp.set_write_timeout(Some(READ_TIMEOUT))
        .map_err(|error| format!("scadenza di scrittura non impostata: {error}"))?;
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
        .map_err(|error| format!("handshake TLS non riuscito: {error}"))?;
    Ok(Client {
        stream,
        sent,
        received,
        queued: VecDeque::new(),
    })
}

impl Client {
    fn sent(&self) -> Result<Vec<u8>, String> {
        Ok(self
            .sent
            .lock()
            .map_err(|_| "registrazione dei byte inviati non disponibile".to_owned())?
            .clone())
    }

    fn received(&self) -> Result<Vec<u8>, String> {
        Ok(self
            .received
            .lock()
            .map_err(|_| "registrazione dei byte ricevuti non disponibile".to_owned())?
            .clone())
    }
}

// --- prima consegna e messaggi ----------------------------------------------

struct Welcome {
    credential: String,
}

fn contact_client(client: &mut Client) -> Result<Welcome, String> {
    let welcome = read_frame(&mut client.stream)
        .map_err(|error| format!("consegna del benvenuto non letto: {error}"))?;
    let document: Value =
        serde_json::from_slice(&welcome).map_err(|error| format!("benvenuto non JSON: {error}"))?;
    if document.get("schemaVersion").and_then(Value::as_u64) != Some(1) {
        return Err("versione del benvenuto inattesa".to_owned());
    }
    if document.get("type").and_then(Value::as_str) != Some("welcome") {
        return Err("tipo del benvenuto inatteso".to_owned());
    }
    if document
        .get("grantRevision")
        .and_then(Value::as_u64)
        .is_none()
    {
        return Err("grantRevision assente dal benvenuto".to_owned());
    }
    if document
        .get("firstDelivery")
        .and_then(Value::as_bool)
        .is_none()
    {
        return Err("firstDelivery assente dal benvenuto".to_owned());
    }
    let credential = document
        .get("relayCredential")
        .and_then(Value::as_str)
        .ok_or_else(|| "relayCredential assente dal benvenuto".to_owned())?
        .to_owned();
    if !is_lower_hex_64(&credential) {
        return Err("relayCredential non e di 64 esadecimali minuscoli".to_owned());
    }
    let grants = document
        .get("grants")
        .ok_or_else(|| "grant assenti dal benvenuto".to_owned())?;
    check_full_grants(grants)?;
    write_frame(
        &mut client.stream,
        br#"{"schemaVersion":1,"type":"welcomeAck"}"#,
    )
    .map_err(|error| format!("riscontro del benvenuto non scritto: {error}"))?;
    let ack = read_frame(&mut client.stream)
        .map_err(|error| format!("riscontro del benvenuto non letto: {error}"))?;
    let ack: Value =
        serde_json::from_slice(&ack).map_err(|error| format!("ackOk non JSON: {error}"))?;
    if ack.get("schemaVersion").and_then(Value::as_u64) != Some(1)
        || ack.get("type").and_then(Value::as_str) != Some("ackOk")
    {
        return Err("riscontro ackOk inatteso".to_owned());
    }
    Ok(Welcome { credential })
}

fn check_full_grants(grants: &Value) -> Result<(), String> {
    let max_class = grants
        .get("maxClass")
        .and_then(Value::as_str)
        .ok_or_else(|| "maxClass assente dai grant".to_owned())?;
    if max_class != "high" {
        return Err(format!("maxClass inatteso nei grant: {max_class}"));
    }
    let destinations = grants
        .get("destinations")
        .and_then(Value::as_array)
        .ok_or_else(|| "destinazioni assenti dai grant".to_owned())?;
    if !destinations
        .iter()
        .any(|destination| destination.get("kind").and_then(Value::as_str) == Some("hub"))
    {
        return Err("destinazione hub assente dai grant".to_owned());
    }
    let kinds = grants
        .get("kinds")
        .and_then(Value::as_array)
        .ok_or_else(|| "tipi assenti dai grant".to_owned())?;
    for required in ["approval", "input"] {
        if !kinds.iter().any(|kind| kind.as_str() == Some(required)) {
            return Err(format!("tipo {required} assente dai grant"));
        }
    }
    Ok(())
}

fn next_message_id(kind: &str) -> Result<MessageId, String> {
    let sequence = NEXT_MESSAGE.fetch_add(1, Ordering::Relaxed);
    MessageId::new(format!("probe.{}.{kind}.{sequence}", std::process::id()))
        .map_err(|error| format!("identificativo del messaggio non valido: {error}"))
}

fn send_message(client: &mut Client, message: &Message) -> Result<(), String> {
    let text = totum_contract::encode(message)
        .map_err(|error| format!("messaggio non codificabile: {error}"))?;
    write_frame(&mut client.stream, text.as_bytes())
        .map_err(|error| format!("frame non scritto: {error}"))
}

fn receive_message(client: &mut Client) -> Result<Message, String> {
    if let Some(message) = client.queued.pop_front() {
        return Ok(message);
    }
    let document =
        read_frame(&mut client.stream).map_err(|error| format!("frame non letto: {error}"))?;
    totum_contract::decode(&document)
        .map_err(|error| format!("documento non decodificato: {error}"))
}

fn open_snapshot(client: &mut Client) -> Result<Vec<Message>, String> {
    let message = Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            next_message_id("open")?,
            MessageType::StreamOpen,
        ),
        body: Body::Controller(ControllerMessage::StreamOpen(StreamOpen { cursor: None })),
    };
    send_message(client, &message)?;
    let mut events = Vec::new();
    loop {
        match receive_message(client)?.body {
            Body::Controller(ControllerMessage::StreamSnapshot(snapshot)) => {
                events.extend(snapshot.events);
                if snapshot.is_final {
                    client.queued.extend(events.iter().cloned());
                    return Ok(events);
                }
            }
            Body::Controller(ControllerMessage::Heartbeat(_)) => {}
            _ => return Err("risposta inattesa allo streamOpen".to_owned()),
        }
    }
}

fn wait_pending(client: &mut Client, request: &str) -> Result<RequestUpdate, String> {
    let deadline = Instant::now() + WAIT_TIMEOUT;
    loop {
        if Instant::now() >= deadline {
            return Err(format!(
                "attesa scaduta per la richiesta {request} pendente"
            ));
        }
        match receive_message(client)?.body {
            Body::Controller(ControllerMessage::StreamSnapshot(snapshot)) => {
                for event in snapshot.events {
                    if let Body::Controller(ControllerMessage::RequestUpdate(update)) = event.body
                        && update.request.request_id.as_str() == request
                        && update.state == RequestState::Pending
                    {
                        return Ok(update);
                    }
                }
            }
            Body::Controller(ControllerMessage::RequestUpdate(update))
                if update.request.request_id.as_str() == request
                    && update.state == RequestState::Pending =>
            {
                return Ok(update);
            }
            Body::Controller(ControllerMessage::StreamDelivery(delivery)) => {
                if let Body::Controller(ControllerMessage::RequestUpdate(update)) =
                    delivery.message.body
                    && update.request.request_id.as_str() == request
                    && update.state == RequestState::Pending
                {
                    return Ok(update);
                }
            }
            _ => {}
        }
    }
}

fn wait_request_state(
    client: &mut Client,
    request: &str,
    wanted: RequestState,
) -> Result<RequestUpdate, String> {
    let deadline = Instant::now() + WAIT_TIMEOUT;
    loop {
        if Instant::now() >= deadline {
            return Err(format!(
                "attesa scaduta per la richiesta {request} nello stato {wanted:?}"
            ));
        }
        match receive_message(client)?.body {
            Body::Controller(ControllerMessage::StreamSnapshot(snapshot)) => {
                for event in snapshot.events {
                    if let Body::Controller(ControllerMessage::RequestUpdate(update)) = event.body
                        && update.request.request_id.as_str() == request
                        && update.state == wanted
                    {
                        return Ok(update);
                    }
                }
            }
            Body::Controller(ControllerMessage::RequestUpdate(update))
                if update.request.request_id.as_str() == request && update.state == wanted =>
            {
                return Ok(update);
            }
            Body::Controller(ControllerMessage::StreamDelivery(delivery)) => {
                if let Body::Controller(ControllerMessage::RequestUpdate(update)) =
                    delivery.message.body
                    && update.request.request_id.as_str() == request
                    && update.state == wanted
                {
                    return Ok(update);
                }
            }
            _ => {}
        }
    }
}

fn wait_receipt(client: &mut Client) -> Result<CommandReceipt, String> {
    let deadline = Instant::now() + WAIT_TIMEOUT;
    loop {
        if Instant::now() >= deadline {
            return Err("attesa scaduta per la ricevuta del comando".to_owned());
        }
        match receive_message(client)?.body {
            Body::Controller(ControllerMessage::CommandReceipt(receipt)) => return Ok(receipt),
            Body::Controller(ControllerMessage::StreamDelivery(_))
            | Body::Controller(ControllerMessage::StreamSnapshot(_))
            | Body::Controller(ControllerMessage::Heartbeat(_))
            | Body::Controller(ControllerMessage::SessionUpdate(_))
            | Body::Controller(ControllerMessage::RequestUpdate(_)) => {}
            _ => return Err("messaggio inatteso in attesa della ricevuta".to_owned()),
        }
    }
}

fn wait_resync(client: &mut Client) -> Result<ResyncReason, String> {
    let deadline = Instant::now() + WAIT_TIMEOUT;
    loop {
        if Instant::now() >= deadline {
            return Err("attesa scaduta per resyncRequired".to_owned());
        }
        if let Body::Controller(ControllerMessage::ResyncRequired(resync)) =
            receive_message(client)?.body
        {
            return Ok(resync.reason);
        }
    }
}

fn submit_approve(
    client: &mut Client,
    command_id: &str,
    update: &RequestUpdate,
    confirmed: bool,
) -> Result<CommandReceipt, String> {
    let submit = CommandSubmit {
        command_id: command_id
            .parse()
            .map_err(|error| format!("identificativo comando non valido: {error}"))?,
        session_id: update.request.session_id.clone(),
        expires_at_unix_ms: None,
        command: CommandBody::Approve {
            request_id: update.request.request_id.clone(),
            request_revision: update.revision,
            action_digest: update.request.action.digest.clone(),
            confirmed,
        },
    };
    let message = Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            next_message_id("submit")?,
            MessageType::CommandSubmit,
        ),
        body: Body::Controller(ControllerMessage::CommandSubmit(submit)),
    };
    send_message(client, &message)?;
    wait_receipt(client)
}

fn submit_reply(
    client: &mut Client,
    command_id: &str,
    update: &RequestUpdate,
    text: &str,
    confirmed: bool,
) -> Result<CommandReceipt, String> {
    let submit = CommandSubmit {
        command_id: command_id
            .parse()
            .map_err(|error| format!("identificativo comando non valido: {error}"))?,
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
    let message = Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            next_message_id("submit")?,
            MessageType::CommandSubmit,
        ),
        body: Body::Controller(ControllerMessage::CommandSubmit(submit)),
    };
    send_message(client, &message)?;
    wait_receipt(client)
}

// --- sonde grezze ------------------------------------------------------------

fn raw_exchange(host: &str, port: u16, payload: &[u8]) -> Result<(Vec<u8>, bool), String> {
    let mut stream = tcp_connect(host, port)?;
    stream
        .set_read_timeout(Some(RAW_TIMEOUT))
        .map_err(|error| format!("scadenza grezza non impostata: {error}"))?;
    if !payload.is_empty() {
        stream
            .write_all(payload)
            .map_err(|error| format!("byte grezzi non scritti: {error}"))?;
    }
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
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                break;
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                ) =>
            {
                closed = true;
                break;
            }
            Err(_) => break,
        }
    }
    Ok((received, closed))
}

fn starts_a_handshake(bytes: &[u8]) -> bool {
    bytes.windows(3).any(|window| window == [0x16, 0x03, 0x03])
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn raw_basic_cases(config: &Config) -> Result<(), String> {
    let inputs: [(&str, &[u8]); 3] = [
        (
            "richiesta HTTP in chiaro",
            b"GET / HTTP/1.1\r\nHost: hub.local\r\n\r\n",
        ),
        ("byte casuali", b"\x00\x16\x03\x01\xff\xfe non tls"),
        ("nessun byte", b""),
    ];
    let mut errors = Vec::new();
    for (what, payload) in inputs {
        match raw_exchange(&config.host, config.port, payload) {
            Ok((received, closed)) => {
                if starts_a_handshake(&received) {
                    errors.push(format!("{what}: ServerHello inatteso"));
                }
                if !closed {
                    errors.push(format!("{what}: connessione non chiusa"));
                }
            }
            Err(error) => errors.push(format!("{what}: {error}")),
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

fn raw_flood_case(config: &Config) -> Result<(), String> {
    let mut errors = Vec::new();
    for index in 0..6u8 {
        let payload = vec![index; 512];
        match raw_exchange(&config.host, config.port, &payload) {
            Ok((received, closed)) => {
                if starts_a_handshake(&received) {
                    errors.push(format!("raffica {index}: ServerHello inatteso"));
                }
                if !closed {
                    errors.push(format!("raffica {index}: connessione non chiusa"));
                }
            }
            Err(error) => errors.push(format!("raffica {index}: {error}")),
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

fn raw_cases(config: &Config) -> Vec<Case> {
    vec![
        Case::new(
            "TB-09",
            "HTTP, byte casuali e connessione vuota: nessun handshake e chiusura",
            raw_basic_cases(config),
        ),
        Case::new(
            "TB-16",
            "raffica di sei connessioni invalide: nessun handshake",
            raw_flood_case(config),
        ),
    ]
}

// --- casi autenticati --------------------------------------------------------

fn tb02_unknown(config: &Config) -> Result<(), String> {
    let mut unknown = connect(config, &config.identities.stranger)?;
    match read_frame(&mut unknown.stream) {
        Ok(_) => Err("la chiave non registrata ha ricevuto una cornice applicativa".to_owned()),
        Err(FrameError::Io(error))
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) =>
        {
            Err("la connessione della chiave non registrata non e stata chiusa".to_owned())
        }
        Err(FrameError::Empty) | Err(FrameError::Oversized { .. }) => {
            Err("la chiave non registrata ha ricevuto una cornice non valida".to_owned())
        }
        Err(FrameError::Truncated) | Err(FrameError::Io(_)) => Ok(()),
    }
}

fn tb03_revoked(config: &Config) -> Result<(), String> {
    let mut refused = connect(config, &config.identities.revoked)?;
    let frame = read_frame(&mut refused.stream)
        .map_err(|error| format!("rifiuto del controller revocato non letto: {error}"))?;
    let document: Value =
        serde_json::from_slice(&frame).map_err(|error| format!("rifiuto non JSON: {error}"))?;
    let expected = json!({"schemaVersion": 1, "type": "appError", "code": "revoked"});
    if document != expected {
        return Err("il controller revocato non ha ricevuto il solo appError revoked".to_owned());
    }
    read_until_close(&mut refused.stream)
}

fn read_until_close(stream: &mut ClientStream) -> Result<(), String> {
    let mut rest = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => rest.extend_from_slice(&buffer[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Err("connessione non chiusa dopo il rifiuto".to_owned());
            }
            Err(_) => break,
        }
    }
    if rest.is_empty() {
        Ok(())
    } else {
        Err(format!("{} byte inattesi dopo il rifiuto", rest.len()))
    }
}

fn tb04_replay(config: &Config, alice: &Client) -> Result<(), String> {
    let recorded = alice.sent()?;
    if recorded.is_empty() {
        return Err("trascrizione TLS del client valido assente".to_owned());
    }
    let (received, closed) = raw_exchange(&config.host, config.port, &recorded)?;
    if !starts_a_handshake(&received) {
        return Err("la trascrizione TLS non ha ricevuto una risposta TLS".to_owned());
    }
    if !closed {
        return Err("la connessione della trascrizione TLS non e stata chiusa".to_owned());
    }
    Ok(())
}

fn check_rejected(
    receipt: &CommandReceipt,
    code: ErrorCode,
    retryable: bool,
    detail: Option<&str>,
) -> Result<(), String> {
    if receipt.state != CommandState::Rejected {
        return Err(format!(
            "stato della ricevuta inatteso: {:?}",
            receipt.state
        ));
    }
    if receipt.outcome.is_some() {
        return Err("esito presente in una ricevuta rifiutata".to_owned());
    }
    let error = receipt
        .error
        .as_ref()
        .ok_or_else(|| "errore assente da una ricevuta rifiutata".to_owned())?;
    if error.code != code {
        return Err(format!("codice di errore inatteso: {:?}", error.code));
    }
    if error.retryable != retryable {
        return Err(format!(
            "riprova inattesa per {:?}: {}",
            error.code, error.retryable
        ));
    }
    if let Some(expected) = detail
        && error.detail.as_deref() != Some(expected)
    {
        return Err(format!("dettaglio di errore inatteso: {:?}", error.detail));
    }
    Ok(())
}

fn check_succeeded(receipt: &CommandReceipt) -> Result<(), String> {
    if receipt.state != CommandState::Succeeded {
        return Err(format!(
            "stato della ricevuta inatteso: {:?}",
            receipt.state
        ));
    }
    if receipt.outcome.is_none() {
        return Err("esito assente da una ricevuta riuscita".to_owned());
    }
    if receipt.error.is_some() {
        return Err("errore presente in una ricevuta riuscita".to_owned());
    }
    Ok(())
}

fn tb06_approval(client: &mut Client, approval: &RequestUpdate, run: &str) -> Result<(), String> {
    if approval.request.request_id.as_str() != APPROVAL {
        return Err("identificativo della richiesta di approvazione inatteso".to_owned());
    }
    if approval.request.kind != RequestKind::Approval {
        return Err("tipo della richiesta di approvazione inatteso".to_owned());
    }
    if approval.request.action.description != APPROVAL_DESCRIPTION {
        return Err("descrizione della richiesta di approvazione inattesa".to_owned());
    }
    if approval.request.risk != RiskClass::High
        || approval.request.risk_basis != RiskBasis::Policy
        || approval.request.reported_risk != Some(RiskClass::Low)
    {
        return Err("classificazione della richiesta di approvazione inattesa".to_owned());
    }
    let refused = submit_approve(
        client,
        &format!("probe.{run}.approve-unconfirmed"),
        approval,
        false,
    )?;
    check_rejected(&refused, ErrorCode::ConfirmationRequired, true, None)?;
    let done = submit_approve(
        client,
        &format!("probe.{run}.approve-confirmed"),
        approval,
        true,
    )?;
    check_succeeded(&done)?;
    let applied = wait_request_state(client, APPROVAL, RequestState::Applied)?;
    if applied.revision != approval.revision {
        return Err("revisione cambiata dopo la decisione di approvazione".to_owned());
    }
    Ok(())
}

fn tb05_race(client: &mut Client, pending: &RequestUpdate, run: &str) -> Result<(), String> {
    let receipt = submit_approve(client, &format!("probe.{run}.bob-approve"), pending, true)?;
    check_rejected(&receipt, ErrorCode::AlreadyResolved, false, None)
}

fn tb21_input(client: &mut Client, input: &RequestUpdate, run: &str) -> Result<(), String> {
    if input.request.request_id.as_str() != INPUT {
        return Err("identificativo della richiesta di input inatteso".to_owned());
    }
    if input.request.kind != RequestKind::Input {
        return Err("tipo della richiesta di input inatteso".to_owned());
    }
    if input.request.action.description != INPUT_DESCRIPTION {
        return Err("descrizione della richiesta di input inattesa".to_owned());
    }
    if input.request.risk != RiskClass::High
        || input.request.risk_basis != RiskBasis::Absent
        || input.request.reported_risk.is_some()
    {
        return Err("classificazione della richiesta di input inattesa".to_owned());
    }
    let refused = submit_reply(
        client,
        &format!("probe.{run}.reply-unconfirmed"),
        input,
        REPLY_TEXT,
        false,
    )?;
    check_rejected(&refused, ErrorCode::ConfirmationRequired, true, None)?;
    let done = submit_reply(
        client,
        &format!("probe.{run}.reply-confirmed"),
        input,
        REPLY_TEXT,
        true,
    )?;
    check_succeeded(&done)?;
    let applied = wait_request_state(client, INPUT, RequestState::Applied)?;
    if applied.revision != input.revision {
        return Err("revisione cambiata dopo la risposta di input".to_owned());
    }
    Ok(())
}

fn tb24_resync<F>(
    client: &mut Client,
    approval: &RequestUpdate,
    run: &str,
    hook: &mut F,
) -> Result<(), String>
where
    F: FnMut() -> Result<(), String>,
{
    hook()?;
    let reason = wait_resync(client)?;
    if reason != ResyncReason::GrantsChanged {
        return Err(format!("motivo del resync inatteso: {reason:?}"));
    }
    let snapshot = open_snapshot(client)?;
    if !snapshot.is_empty() {
        return Err(format!(
            "snapshot non vuoto dopo la riduzione: {} eventi",
            snapshot.len()
        ));
    }
    let receipt = submit_approve(client, &format!("probe.{run}.after-resync"), approval, true)?;
    check_rejected(
        &receipt,
        ErrorCode::PermissionDenied,
        false,
        Some("sessionNotGranted"),
    )
}

fn secret_needles(
    alice_credential: &str,
    bob_credential: &str,
    approval: &RequestUpdate,
    input: &RequestUpdate,
) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut needles = Vec::new();
    for (label, credential) in [("alice", alice_credential), ("bob", bob_credential)] {
        needles.push((
            format!("credenziale del relay di {label} (esadecimale)"),
            credential.as_bytes().to_vec(),
        ));
        let raw = parse_hex_32(credential)?;
        needles.push((
            format!("credenziale del relay di {label} (byte)"),
            raw.to_vec(),
        ));
    }
    for (label, digest) in [
        ("approvazione", approval.request.action.digest.as_str()),
        ("input", input.request.action.digest.as_str()),
    ] {
        needles.push((
            format!("impronta azione {label} (esadecimale)"),
            digest.as_bytes().to_vec(),
        ));
        let raw = parse_hex_32(digest)?;
        needles.push((format!("impronta azione {label} (byte)"), raw.to_vec()));
    }
    for (label, text) in [
        ("descrizione richiesta approvazione", APPROVAL_DESCRIPTION),
        ("descrizione richiesta input", INPUT_DESCRIPTION),
        ("risposta sintetica", REPLY_TEXT),
        ("campo relayCredential", "relayCredential"),
        ("campo relay_credential", "relay_credential"),
    ] {
        needles.push((label.to_owned(), text.as_bytes().to_vec()));
    }
    Ok(needles)
}

fn scan_for_needles(
    where_: &str,
    bytes: &[u8],
    needles: &[(String, Vec<u8>)],
) -> Result<(), String> {
    for (label, needle) in needles {
        if contains_bytes(bytes, needle) {
            return Err(format!("{label} presente in chiaro {where_}"));
        }
    }
    Ok(())
}

fn n20_check(
    config: &Config,
    alice: &Client,
    alice_welcome: &Welcome,
    approval: &RequestUpdate,
    input: &RequestUpdate,
    bob: Option<&(Client, Welcome, RequestUpdate)>,
) -> Result<(), String> {
    let Some((bob_client, bob_welcome, _)) = bob else {
        return Err("controller bob non collegato: N20 incompleto".to_owned());
    };
    let needles = secret_needles(
        &alice_welcome.credential,
        &bob_welcome.credential,
        approval,
        input,
    )?;
    scan_for_needles("nei byte inviati da alice", &alice.sent()?, &needles)?;
    scan_for_needles("nei byte ricevuti da alice", &alice.received()?, &needles)?;
    scan_for_needles("nei byte inviati da bob", &bob_client.sent()?, &needles)?;
    scan_for_needles(
        "nei byte ricevuti da bob",
        &bob_client.received()?,
        &needles,
    )?;
    if let Some(path) = &config.daemon_log {
        let log = fs::read(path).map_err(|error| {
            format!("log del daemon non leggibile ({}): {error}", path.display())
        })?;
        scan_for_needles("nel log del daemon", &log, &needles)?;
    }
    Ok(())
}

fn push_failures(cases: &mut Vec<Case>, ids: &[(&'static str, &'static str)], reason: &str) {
    for (id, title) in ids {
        cases.push(Case::new(id, title, Err(reason.to_owned())));
    }
}

fn session_cases<F>(config: &Config, run: &str, hook: &mut F) -> Vec<Case>
where
    F: FnMut() -> Result<(), String>,
{
    const APPROVAL_CASE: (&str, &str) = (
        "TB-06",
        "approvazione high/policy: conferma obbligatoria e decisione riuscita",
    );
    const RACE_CASE: (&str, &str) = (
        "TB-05",
        "due controller: una decisione vince, la seconda alreadyResolved",
    );
    const INPUT_CASE: (&str, &str) = (
        "TB-21",
        "input high/absent: conferma obbligatoria e risposta applicata",
    );
    const RESYNC_CASE: (&str, &str) = (
        "TB-24",
        "riduzione dei grant dal vivo: resync, snapshot vuoto, comando respinto",
    );
    const N20_CASE: (&str, &str) = (
        "N20",
        "nessuna credenziale, impronta o contenuto in chiaro nei byte TLS e nei log",
    );
    const REPLAY_CASE: (&str, &str) = (
        "TB-04",
        "trascrizione TLS riprodotta: risposta TLS e chiusura senza superficie",
    );

    let mut cases = Vec::new();
    let mut alice = match connect(config, &config.identities.alice) {
        Ok(client) => client,
        Err(error) => {
            push_failures(
                &mut cases,
                &[
                    REPLAY_CASE,
                    APPROVAL_CASE,
                    RACE_CASE,
                    INPUT_CASE,
                    RESYNC_CASE,
                    N20_CASE,
                ],
                &format!("collegamento alice: {error}"),
            );
            return cases;
        }
    };
    let alice_welcome = match contact_client(&mut alice) {
        Ok(welcome) => welcome,
        Err(error) => {
            push_failures(
                &mut cases,
                &[
                    REPLAY_CASE,
                    APPROVAL_CASE,
                    RACE_CASE,
                    INPUT_CASE,
                    RESYNC_CASE,
                    N20_CASE,
                ],
                &format!("prima consegna alice: {error}"),
            );
            return cases;
        }
    };
    cases.push(Case::new(
        REPLAY_CASE.0,
        REPLAY_CASE.1,
        tb04_replay(config, &alice),
    ));

    let approval = match open_snapshot(&mut alice).and_then(|_| wait_pending(&mut alice, APPROVAL))
    {
        Ok(update) => update,
        Err(error) => {
            push_failures(
                &mut cases,
                &[APPROVAL_CASE, RACE_CASE, INPUT_CASE, RESYNC_CASE, N20_CASE],
                &format!("snapshot di alice: {error}"),
            );
            return cases;
        }
    };
    let input = match wait_pending(&mut alice, INPUT) {
        Ok(update) => update,
        Err(error) => {
            push_failures(
                &mut cases,
                &[APPROVAL_CASE, RACE_CASE, INPUT_CASE, RESYNC_CASE, N20_CASE],
                &format!("richiesta di input non vista da alice: {error}"),
            );
            return cases;
        }
    };

    let bob_result: Result<(Client, Welcome, RequestUpdate), String> = (|| {
        let mut client = connect(config, &config.identities.bob)?;
        let welcome =
            contact_client(&mut client).map_err(|error| format!("prima consegna bob: {error}"))?;
        open_snapshot(&mut client).map_err(|error| format!("snapshot di bob: {error}"))?;
        let pending = wait_pending(&mut client, APPROVAL)
            .map_err(|error| format!("richiesta pendente non vista da bob: {error}"))?;
        Ok((client, welcome, pending))
    })();
    let bob_error = bob_result.as_ref().err().cloned();
    let mut bob = bob_result.ok();

    let approval_result = tb06_approval(&mut alice, &approval, run);
    cases.push(Case::new(APPROVAL_CASE.0, APPROVAL_CASE.1, approval_result));

    let race_result = match bob.as_mut() {
        Some((client, _welcome, pending)) => {
            let pending = pending.clone();
            tb05_race(client, &pending, run)
        }
        None => Err(format!(
            "controller bob non collegato: {}",
            bob_error.unwrap_or_else(|| "errore sconosciuto".to_owned())
        )),
    };
    cases.push(Case::new(RACE_CASE.0, RACE_CASE.1, race_result));

    let input_result = tb21_input(&mut alice, &input, run);
    cases.push(Case::new(INPUT_CASE.0, INPUT_CASE.1, input_result));

    let resync_result = tb24_resync(&mut alice, &approval, run, hook);
    cases.push(Case::new(RESYNC_CASE.0, RESYNC_CASE.1, resync_result));

    let n20_result = n20_check(
        config,
        &alice,
        &alice_welcome,
        &approval,
        &input,
        bob.as_ref(),
    );
    cases.push(Case::new(N20_CASE.0, N20_CASE.1, n20_result));

    cases
}

// --- esecuzione --------------------------------------------------------------

pub fn execute<F>(config: &Config, out: &mut dyn Write, hook: &mut F) -> Result<Report, String>
where
    F: FnMut() -> Result<(), String>,
{
    writeln!(
        out,
        "probe del canale Totum verso {}:{}",
        config.host, config.port
    )
    .map_err(|error| format!("scrittura esito: {error}"))?;
    let mut cases = raw_cases(config);
    if !config.rate_pause.is_zero() {
        writeln!(
            out,
            "attesa {} s prima dei client autenticati per il limite del listener",
            config.rate_pause.as_secs()
        )
        .map_err(|error| format!("scrittura esito: {error}"))?;
        out.flush()
            .map_err(|error| format!("scrittura esito: {error}"))?;
        std::thread::sleep(config.rate_pause);
    }
    cases.push(Case::new(
        "TB-02",
        "chiave non registrata: chiusura silenziosa",
        tb02_unknown(config),
    ));
    cases.push(Case::new(
        "TB-03",
        "controller revocato: solo appError revoked e chiusura",
        tb03_revoked(config),
    ));
    let run = format!(
        "{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or(0)
    );
    cases.extend(session_cases(config, &run, hook));

    let mut passed = 0usize;
    let mut failed = 0usize;
    for case in &cases {
        match &case.result {
            Ok(()) => {
                writeln!(out, "[PASS] {} {}", case.id, case.title)
                    .map_err(|error| format!("scrittura esito: {error}"))?;
                passed += 1;
            }
            Err(detail) => {
                writeln!(out, "[FAIL] {} {}: {}", case.id, case.title, detail)
                    .map_err(|error| format!("scrittura esito: {error}"))?;
                failed += 1;
            }
        }
    }
    if config.daemon_log.is_none() {
        writeln!(
            out,
            "[NOTA] N20: log del daemon non fornito, verificare i log su host A"
        )
        .map_err(|error| format!("scrittura esito: {error}"))?;
    }
    writeln!(out, "esito: {passed} superate, {failed} fallite")
        .map_err(|error| format!("scrittura esito: {error}"))?;
    Ok(Report { passed, failed })
}
