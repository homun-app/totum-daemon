//! Prove di processo D14: amministrazione dei controller con il daemon acceso.
//!
//! Ogni prova avvia il binario `totum-daemon` con una HOME temporanea, gli
//! lascia inizializzare lo stato e poi lo riavvia con un registro schema 3 che
//! fissa la chiave pubblica dei controller sintetici e, dove serve, con
//! `channel.json` acceso. La CLI `totum` parla con il daemon in esecuzione sul
//! canale amministrativo: elenca i controller e revoca un telefono collegato,
//! che riceve il solo `appError revoked` e non si ricollega (TB-03 sul percorso
//! dell'amministrazione dal vivo).
//!
//! Nessun processo tocca il profilo reale: la HOME è una directory temporanea
//! rimossa alla fine. Le prove di processo sono Unix, come quelle di D13 P5.

#![cfg(unix)]

#[path = "support/channel_loopback.rs"]
mod channel_loopback;

use std::fs::{self, File};
use std::io::Read;
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Arc;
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
use totum_contract::frame::{read_frame, write_frame};
use totum_daemon::channel::{self, cert::HUB_CERT_FILE};
use totum_daemon::controller_registry::CONTROLLERS_FILE;
use x509_cert::Certificate as ParsedCertificate;
use x509_cert::der::Decode;

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const PATIENCE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);

const GRANTS_HUB: &str =
    r#"{"maxClass":"high","destinations":[{"kind":"hub"}],"kinds":["approval","input"]}"#;

static NEXT: AtomicU32 = AtomicU32::new(0);

// --- attrezzatura della prova -----------------------------------------------

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        // Radice corta: `sun_path` su macOS è di 103 byte.
        let base = Path::new("/tmp/totum-d14");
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

    fn run(&self, args: &[&str]) -> Output {
        let mut command = Command::new(sibling_binary("totum"));
        environment(&mut command, &self.path);
        let mut child = command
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

    /// Primo avvio: identità, archivio delle chiavi e registro iniziale.
    fn initialize(&self) {
        let mut first = Daemon::spawn(self);
        first.wait_ready();
        first.stop();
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

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("uscita con codice")
}

enum Wait {
    Ready,
    Exited(String),
}

struct Daemon {
    child: Child,
    stderr: PathBuf,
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
        Daemon { child, stderr }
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
                return Wait::Ready;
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

    fn wait_ready(&mut self) {
        if let Wait::Exited(detail) = self.attempt_ready() {
            panic!("daemon terminato prima della prontezza: {detail}");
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

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("porta effimera");
    listener.local_addr().expect("indirizzo").port()
}

fn channel_document(port: u16) -> Vec<u8> {
    format!("{{\"schemaVersion\":1,\"enabled\":true,\"port\":{port}}}\n").into_bytes()
}

/// Registro schema 3: identificativo, nome, controller, stato.
type Entry<'a> = (&'a str, &'a str, &'a Controller, &'a str);

fn registry_document(entries: &[Entry<'_>]) -> Vec<u8> {
    let controllers: Vec<String> = entries
        .iter()
        .map(|(id, name, controller, state)| {
            format!(
                "{{\"id\":\"{id}\",\"name\":\"{name}\",\"state\":\"{state}\",\"revision\":0,\"grants\":{GRANTS_HUB},\"publicKey\":\"{}\"}}",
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

/// Avvia il daemon con registro e canale scritti, con una porta nuova se
/// un'altra istanza l'ha occupata fra la scelta e il bind.
fn started_with_channel(scratch: &Scratch, entries: &[Entry<'_>]) -> (Daemon, u16) {
    scratch.write_document(CONTROLLERS_FILE, &registry_document(entries));
    let mut last = String::new();
    for _ in 0..5 {
        let port = free_port();
        scratch.write_document(channel::CHANNEL_FILE, &channel_document(port));
        let mut daemon = Daemon::spawn(scratch);
        match daemon.attempt_ready() {
            Wait::Ready => return (daemon, port),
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

// --- controller sintetico e client TLS ---------------------------------------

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

/// Impronta che l'elenco deve mostrare: `SHA-256[..8]` della chiave compressa.
fn fingerprint(controller: &Controller) -> String {
    hex(&Sha256::digest(controller.spki)[..8])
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

type Client = rustls::StreamOwned<ClientConnection, TcpStream>;

fn connect(port: u16, pin: [u8; 32], identity: &Controller) -> Client {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("TLS 1.3")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedHub {
            expected: pin,
            algorithms: provider.signature_verification_algorithms,
        }))
        .with_client_auth_cert(
            vec![CertificateDer::from(identity.der.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key.clone())),
        )
        .expect("certificato del client");
    let connection = ClientConnection::new(
        Arc::new(config),
        ServerName::try_from("hub.local").expect("nome"),
    )
    .expect("connessione del client");
    let tcp = channel_loopback::connect(port).expect("connessione al canale");
    tcp.set_read_timeout(Some(Duration::from_secs(10)))
        .expect("scadenza di lettura");
    let mut stream = rustls::StreamOwned::new(connection, tcp);
    stream
        .conn
        .complete_io(&mut stream.sock)
        .expect("handshake dal client");
    stream
}

/// Prima consegna: `welcome`, `welcomeAck`, `ackOk`.
fn contact(client: &mut Client) {
    let welcome = read_frame(client).expect("consegna incorniciata");
    let welcome: Value = serde_json::from_slice(&welcome).expect("welcome JSON");
    assert_eq!(welcome["type"], json!("welcome"));
    write_frame(client, br#"{"schemaVersion":1,"type":"welcomeAck"}"#).expect("riscontro");
    let ack = read_frame(client).expect("esito incorniciato");
    let ack: Value = serde_json::from_slice(&ack).expect("ackOk JSON");
    assert_eq!(ack["type"], json!("ackOk"));
}

/// Attende il solo rifiuto `revoked` e la chiusura della connessione.
fn expect_revoked(client: &mut Client) {
    let frame = read_frame(client).expect("rifiuto incorniciato");
    let document: Value = serde_json::from_slice(&frame).expect("rifiuto JSON");
    assert_eq!(document["type"], json!("appError"));
    assert_eq!(document["code"], json!("revoked"));
    let mut rest = Vec::new();
    let _ = client.read_to_end(&mut rest);
    assert!(rest.is_empty(), "nulla segue il rifiuto: {rest:?}");
}

fn registry(scratch: &Scratch) -> Value {
    serde_json::from_slice(&scratch.read_document(CONTROLLERS_FILE)).expect("registro JSON")
}

// --- prove ---------------------------------------------------------------------

/// `totum status` riporta il canale in ascolto e `totum controllers` elenca
/// dal daemon: impronta sì, chiave intera e credenziale del relay mai.
#[test]
fn d14_w01_the_running_daemon_lists_controllers_without_secrets() {
    let scratch = Scratch::new("w01");
    scratch.initialize();
    let alice = controller();
    let bob = controller();
    let alice_id = controller_id(0xaa);
    let bob_id = controller_id(0xbb);
    let (daemon, port) = started_with_channel(
        &scratch,
        &[
            (alice_id.as_str(), "Telefono", &alice, "active"),
            (bob_id.as_str(), "Tablet", &bob, "revoked"),
        ],
    );

    // La prima consegna crea la credenziale del relay: l'elenco non la mostra.
    let mut client = connect(port, scratch.hub_pin(), &alice);
    contact(&mut client);
    let credential = registry(&scratch)["controllers"][0]["relayCredential"]
        .as_str()
        .expect("credenziale persistita alla prima consegna")
        .to_owned();

    let status = scratch.run(&["status"]);
    assert_eq!(code(&status), 0, "{}", stderr(&status));
    assert!(
        stdout(&status).contains(&format!(
            "Canale del controller: in ascolto sulla porta {port}"
        )),
        "{}",
        stdout(&status)
    );

    let listed = scratch.run(&["controllers", "list"]);
    assert_eq!(code(&listed), 0, "{}", stderr(&listed));
    let text = stdout(&listed);
    assert!(
        text.contains(&format!(
            "{alice_id} \"Telefono\" active rev=0 maxClass=high kinds=approval,input destinations=hub fingerprint={}",
            fingerprint(&alice)
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!("{bob_id} \"Tablet\" revoked")),
        "{text}"
    );
    assert!(
        !text.contains(&credential),
        "credenziale nell'elenco: {text}"
    );
    assert!(
        !text.contains(&hex(&alice.spki)),
        "chiave intera nell'elenco: {text}"
    );
    let _ = daemon;
}

/// TB-03 dall'amministrazione dal vivo: la revoca con il daemon acceso chiude
/// la connessione del telefono con il solo `revoked`, una nuova connessione è
/// rifiutata, la seconda revoca non cambia nulla e gli errori sono tipizzati.
#[test]
fn d14_w02_a_live_revocation_closes_the_connection() {
    let scratch = Scratch::new("w02");
    scratch.initialize();
    let alice = controller();
    let alice_id = controller_id(0xaa);
    let (daemon, port) = started_with_channel(
        &scratch,
        &[(alice_id.as_str(), "Telefono", &alice, "active")],
    );
    let pin = scratch.hub_pin();
    let mut client = connect(port, pin, &alice);
    contact(&mut client);

    let revoked = scratch.run(&["controllers", "revoke", &alice_id]);
    assert_eq!(code(&revoked), 0, "{}", stderr(&revoked));
    assert_eq!(
        stdout(&revoked).trim(),
        format!("revoca: controller {alice_id} con revisione 1.")
    );
    assert_eq!(registry(&scratch)["controllers"][0]["state"], "revoked");

    // La connessione aperta si chiude con il rifiuto entro la rilettura.
    expect_revoked(&mut client);
    // Una nuova connessione è rifiutata alla prima consegna.
    let mut again = connect(port, pin, &alice);
    expect_revoked(&mut again);

    let repeated = scratch.run(&["controllers", "revoke", &alice_id]);
    assert_eq!(code(&repeated), 0, "{}", stderr(&repeated));
    assert_eq!(
        stdout(&repeated).trim(),
        format!("revoca: nessuna modifica per {alice_id}.")
    );

    let unknown = scratch.run(&["controllers", "revoke", "nessuno"]);
    assert_eq!(code(&unknown), 1);
    assert!(
        stderr(&unknown).contains("UnknownController"),
        "{}",
        stderr(&unknown)
    );

    let local = scratch.run(&["controllers", "revoke", "local-test"]);
    assert_eq!(code(&local), 1);
    assert!(stderr(&local).contains("Unsupported"), "{}", stderr(&local));

    // Il daemon resta in servizio e l'elenco riflette la revoca.
    let listed = scratch.run(&["controllers"]);
    assert_eq!(code(&listed), 0, "{}", stderr(&listed));
    assert!(
        stdout(&listed).contains(&format!("{alice_id} \"Telefono\" revoked rev=1")),
        "{}",
        stdout(&listed)
    );
    let _ = daemon;
}

/// Senza `channel.json` lo stato dichiara il canale spento, e con il daemon
/// fermo la revoca torna al registro su disco come prima di D14.
#[test]
fn d14_w03_without_channel_and_with_the_daemon_stopped() {
    let scratch = Scratch::new("w03");
    scratch.initialize();
    let alice = controller();
    let alice_id = controller_id(0xaa);
    scratch.write_document(
        CONTROLLERS_FILE,
        &registry_document(&[(alice_id.as_str(), "Telefono", &alice, "active")]),
    );
    let mut daemon = Daemon::spawn(&scratch);
    daemon.wait_ready();
    let status = scratch.run(&["status"]);
    assert_eq!(code(&status), 0, "{}", stderr(&status));
    assert!(
        stdout(&status).contains("Canale del controller: spento"),
        "{}",
        stdout(&status)
    );
    daemon.stop();

    let revoked = scratch.run(&["controllers", "revoke", &alice_id]);
    assert_eq!(code(&revoked), 0, "{}", stderr(&revoked));
    assert_eq!(
        stdout(&revoked).trim(),
        format!("revoca: controller {alice_id} con revisione 1.")
    );
    assert_eq!(registry(&scratch)["controllers"][0]["state"], "revoked");
}
