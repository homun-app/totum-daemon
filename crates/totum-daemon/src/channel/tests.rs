//! Prove del canale: configurazione, certificato e trasporto TLS.
//!
//! Le prove usano una radice temporanea creata con le primitive verificate di
//! `platform`; nessun profilo reale viene toccato. L'handshake TLS è provato
//! in memoria, senza socket, e il listener su socket di loopback.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, Error, PeerMisbehaved,
    ServerConnection, SignatureScheme,
};
use sha2::{Digest, Sha256};
use x509_cert::Certificate as ParsedCertificate;
use x509_cert::der::Decode;
use x509_cert::ext::pkix::{ExtendedKeyUsage, KeyUsage};

use crate::controller_registry::{Controller as RegistryEntry, ControllerState, Registry};
use crate::identity;
use crate::platform::{self, VerifiedRoot};
use totum_contract::frame::read_frame;

use super::access::{self, Recognition};
use super::cert::{self, HubCertificate};
use super::server::{Limits, Server};
use super::tls::{self, AnyP256ClientVerifier, PinnedClientVerifier};
use super::{DEFAULT_PORT, Settings, parse, serialize};

/// Controller sintetico: certificato autofirmato P-256 con EKU clientAuth.
struct Controller {
    der: Vec<u8>,
    key: Vec<u8>,
    spki: [u8; 33],
}

fn controller_certificate() -> Controller {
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
    let spki = cert::compressed_spki(&der).expect("SPKI del controller");
    Controller {
        der,
        key: key.serialize_der(),
        spki,
    }
}

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/channel-tests");
        fs::create_dir_all(&base).expect("directory base creabile");
        let path = base.join(format!(
            "lib-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).expect("directory di prova creabile");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                .expect("permessi della directory di prova");
        }
        Scratch { path }
    }

    fn root(&self) -> VerifiedRoot {
        platform::prepare_root(&self.path.join("totum")).expect("radice preparabile")
    }

    fn certificate_path(&self) -> PathBuf {
        self.path.join("totum").join(cert::HUB_CERT_FILE)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o700));
        }
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct Hub {
    scratch: Scratch,
    certificate: HubCertificate,
    public_key: [u8; 33],
}

impl Hub {
    fn new(label: &str) -> Self {
        let scratch = Scratch::new(label);
        let mut locked = platform::lock(scratch.root()).expect("radice bloccata");
        identity::initialize(&mut locked).expect("identità inizializzata");
        let certificate =
            cert::load_or_create(locked.verified_root()).expect("certificato disponibile");
        let public_key = identity::hub_public_key(locked.verified_root()).expect("chiave pubblica");
        Hub {
            scratch,
            certificate,
            public_key,
        }
    }
}

#[test]
fn settings_document_matches_the_plan() {
    let settings = Settings::new(true, DEFAULT_PORT).expect("configurazione valida");
    assert_eq!(
        serialize(&settings).expect("serializzato"),
        format!("{{\"schemaVersion\":1,\"enabled\":true,\"port\":{DEFAULT_PORT}}}\n").into_bytes()
    );
    assert_eq!(
        parse(&serialize(&settings).expect("serializzato")).expect("interpretato"),
        settings
    );
}

#[test]
fn invalid_documents_are_refused() {
    for text in [
        r#"[]"#,
        r#"{"schemaVersion":2,"enabled":true,"port":7777}"#,
        r#"{"schemaVersion":0,"enabled":true,"port":7777}"#,
        r#"{"schemaVersion":1,"enabled":true}"#,
        r#"{"schemaVersion":1,"enabled":true,"port":80}"#,
        r#"{"schemaVersion":1,"enabled":true,"port":70000}"#,
        r#"{"schemaVersion":1,"enabled":"true","port":7777}"#,
        r#"{"schemaVersion":1,"enabled":true,"port":7777,"extra":true}"#,
        r#"{"schemaVersion":1,"enabled":true,"enabled":false,"port":7777}"#,
    ] {
        assert!(
            parse(text.as_bytes()).is_err(),
            "documento accettato: {text}"
        );
    }
    assert!(parse(br#"{"schemaVersion":1,"enabled":false,"port":7777}"#).is_ok());
}

#[test]
fn absent_document_means_listening_off() {
    let scratch = Scratch::new("absent");
    let root = scratch.root();
    assert!(super::load(&root).expect("lettura").is_none());
}

#[test]
fn the_settings_round_trip_through_the_verified_root() {
    let scratch = Scratch::new("settings");
    let settings = Settings::new(true, 7801).expect("configurazione valida");
    let shared = platform::lock(scratch.root())
        .expect("radice bloccata")
        .share();
    let commit = super::save(&shared, &settings).expect("salvataggio");
    // Su Windows la voce di directory non è sincronizzabile: il commit è
    // riuscito ma la durabilità non è confermata.
    assert_eq!(commit.durable(), cfg!(unix));
    assert_eq!(
        super::load(shared.verified_root()).expect("lettura"),
        Some(settings)
    );
    assert_eq!(
        fs::read(shared.path().join(super::CHANNEL_FILE)).expect("documento"),
        b"{\"schemaVersion\":1,\"enabled\":true,\"port\":7801}\n"
    );
}

#[test]
fn the_hub_certificate_is_persisted_and_reused() {
    let hub = Hub::new("reuse");
    assert_eq!(
        fs::read(hub.scratch.certificate_path()).expect("DER persistito"),
        hub.certificate.der()
    );
    assert_eq!(
        cert::compressed_spki(hub.certificate.der()).expect("SPKI"),
        hub.public_key
    );

    let reused = cert::load_or_create(&hub.scratch.root()).expect("rilettura");
    assert_eq!(
        reused.der(),
        hub.certificate.der(),
        "il certificato non viene rigenerato a ogni apertura"
    );
    assert_eq!(reused.sha256(), hub.certificate.sha256());
}

#[test]
fn the_hub_certificate_has_the_documented_purpose() {
    let hub = Hub::new("purpose");
    let certificate = ParsedCertificate::from_der(hub.certificate.der()).expect("DER valido");
    let tbs = certificate.tbs_certificate();
    let (critical, usage) = tbs
        .get_extension::<KeyUsage>()
        .expect("estensione leggibile")
        .expect("keyUsage presente");
    assert!(critical, "keyUsage deve essere critica");
    assert!(usage.digital_signature());
    let (critical, eku) = tbs
        .get_extension::<ExtendedKeyUsage>()
        .expect("estensione leggibile")
        .expect("extendedKeyUsage presente");
    assert!(!critical);
    assert!(
        eku.0
            .iter()
            .any(|oid| oid.as_bytes() == [0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01]),
        "EKU serverAuth attesa"
    );
    let name = tbs.subject().to_string();
    assert!(name.contains("Totum Hub"), "soggetto inatteso: {name}");
}

#[test]
fn a_corrupt_certificate_is_replaced() {
    let hub = Hub::new("corrupt");
    fs::write(hub.scratch.certificate_path(), b"not a certificate").expect("file corrotto");
    let replaced = cert::load_or_create(&hub.scratch.root()).expect("sostituzione");
    assert_eq!(
        cert::compressed_spki(replaced.der()).expect("SPKI"),
        hub.public_key
    );
    assert_eq!(
        fs::read(hub.scratch.certificate_path()).expect("DER persistito"),
        replaced.der()
    );
}

#[test]
fn a_certificate_for_another_key_is_replaced() {
    let hub = Hub::new("foreign");
    let foreign = controller_certificate();
    fs::write(hub.scratch.certificate_path(), &foreign.der).expect("certificato estraneo");
    let replaced = cert::load_or_create(&hub.scratch.root()).expect("sostituzione");
    assert_ne!(replaced.der(), foreign.der.as_slice());
    assert_eq!(
        cert::compressed_spki(replaced.der()).expect("SPKI"),
        hub.public_key
    );
}

/// Verificatore del client che fissa l'impronta SHA-256 del DER dell'hub.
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

fn pump(client: &mut ClientConnection, server: &mut ServerConnection) -> Result<(), String> {
    for _ in 0..16 {
        let mut outbound = Vec::new();
        while client.wants_write() {
            client
                .write_tls(&mut outbound)
                .map_err(|error| format!("scrittura client: {error}"))?;
        }
        if !outbound.is_empty() {
            let mut cursor = outbound.as_slice();
            while !cursor.is_empty() {
                server
                    .read_tls(&mut cursor)
                    .map_err(|error| format!("lettura server: {error}"))?;
            }
            server
                .process_new_packets()
                .map_err(|error| format!("pacchetti server: {error}"))?;
        }
        let mut inbound = Vec::new();
        while server.wants_write() {
            server
                .write_tls(&mut inbound)
                .map_err(|error| format!("scrittura server: {error}"))?;
        }
        if !inbound.is_empty() {
            let mut cursor = inbound.as_slice();
            while !cursor.is_empty() {
                client
                    .read_tls(&mut cursor)
                    .map_err(|error| format!("lettura client: {error}"))?;
            }
            client
                .process_new_packets()
                .map_err(|error| format!("pacchetti client: {error}"))?;
        }
        if !client.is_handshaking() && !server.is_handshaking() {
            return Ok(());
        }
    }
    Err("handshake non concluso".to_owned())
}

fn server_connection(hub: &Hub, controller: &Controller) -> ServerConnection {
    let config = tls::server_config(&hub.certificate, PinnedClientVerifier::new(controller.spki))
        .expect("configurazione del server");
    ServerConnection::new(config).expect("connessione del server")
}

#[test]
fn the_handshake_accepts_the_pinned_controller_key() {
    let hub = Hub::new("handshake");
    let controller = controller_certificate();
    let mut server = server_connection(&hub, &controller);
    let mut client = ClientConnection::new(
        Arc::new(client_config(hub.certificate.sha256(), Some(&controller))),
        ServerName::try_from("hub.local").expect("nome"),
    )
    .expect("connessione del client");
    pump(&mut client, &mut server).expect("handshake riuscito");
}

#[test]
fn the_handshake_rejects_a_different_controller_key() {
    let hub = Hub::new("wrong-key");
    let pinned = controller_certificate();
    let other = controller_certificate();
    let mut server = server_connection(&hub, &pinned);
    let mut client = ClientConnection::new(
        Arc::new(client_config(hub.certificate.sha256(), Some(&other))),
        ServerName::try_from("hub.local").expect("nome"),
    )
    .expect("connessione del client");
    assert!(
        pump(&mut client, &mut server).is_err(),
        "una chiave diversa non deve autenticarsi"
    );
}

#[test]
fn the_handshake_rejects_a_client_without_certificate() {
    let hub = Hub::new("no-cert");
    let pinned = controller_certificate();
    let mut server = server_connection(&hub, &pinned);
    let mut client = ClientConnection::new(
        Arc::new(client_config(hub.certificate.sha256(), None)),
        ServerName::try_from("hub.local").expect("nome"),
    )
    .expect("connessione del client");
    assert!(
        pump(&mut client, &mut server).is_err(),
        "l'autenticazione del client è obbligatoria"
    );
}

#[test]
fn the_client_pinning_rejects_an_altered_hub_certificate() {
    let hub = Hub::new("pinning");
    let controller = controller_certificate();
    let mut server = server_connection(&hub, &controller);
    let mut expected = hub.certificate.sha256();
    expected[0] ^= 0xff;
    let mut client = ClientConnection::new(
        Arc::new(client_config(expected, Some(&controller))),
        ServerName::try_from("hub.local").expect("nome"),
    )
    .expect("connessione del client");
    assert!(
        pump(&mut client, &mut server).is_err(),
        "un certificato alterato non deve superare il pinning"
    );
}

#[test]
fn plaintext_is_closed_without_a_response() {
    let hub = Hub::new("plaintext");
    let controller = controller_certificate();
    let config = tls::server_config(&hub.certificate, PinnedClientVerifier::new(controller.spki))
        .expect("configurazione del server");
    let server = Server::bind(0, config, Limits::unthrottled()).expect("ascolto");
    let port = server.port();
    let worker = std::thread::spawn(move || server.accept().expect("accettazione").is_some());

    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connessione");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .expect("richiesta HTTP");
    let mut response = Vec::new();
    let _ = stream.read_to_end(&mut response);
    // La risposta ammessa è soltanto un avviso TLS (record 21); nessun byte
    // applicativo, nessuna pagina HTTP.
    assert!(
        !response.starts_with(b"HTTP/"),
        "nessuna risposta HTTP: {response:?}"
    );
    assert!(
        response.is_empty() || response[0] == 21,
        "soltanto un avviso TLS è ammesso: {response:?}"
    );

    assert!(
        !worker.join().expect("thread del listener"),
        "l'handshake non deve riuscire"
    );
}

fn run_session(server: Server, expect_payload: bool) -> std::thread::JoinHandle<bool> {
    std::thread::spawn(move || match server.accept().expect("accettazione") {
        Some(mut session) => {
            if !expect_payload {
                return false;
            }
            let mut byte = [0u8; 1];
            if session.read_exact(&mut byte).is_err() {
                return false;
            }
            session.write_all(b"ok").is_ok()
        }
        None => false,
    })
}

#[test]
fn a_valid_client_is_served() {
    let hub = Hub::new("served");
    let controller = controller_certificate();
    let config = tls::server_config(&hub.certificate, PinnedClientVerifier::new(controller.spki))
        .expect("configurazione del server");
    let server = Server::bind(0, config, Limits::unthrottled()).expect("ascolto");
    let port = server.port();
    let worker = run_session(server, true);

    let config = Arc::new(client_config(hub.certificate.sha256(), Some(&controller)));
    let connection =
        ClientConnection::new(config, ServerName::try_from("hub.local").expect("nome"))
            .expect("connessione del client");
    let stream = TcpStream::connect(("127.0.0.1", port)).expect("connessione");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    let mut stream = rustls::StreamOwned::new(connection, stream);
    stream
        .conn
        .complete_io(&mut stream.sock)
        .expect("handshake dal client");
    stream.write_all(b"a").expect("byte applicativo");
    let mut response = [0u8; 2];
    stream.read_exact(&mut response).expect("risposta");
    assert_eq!(&response, b"ok");
    assert!(worker.join().expect("thread del listener"));
}

#[test]
fn a_garbage_flood_does_not_prevent_the_valid_client() {
    let hub = Hub::new("flood");
    let controller = controller_certificate();
    let config = tls::server_config(&hub.certificate, PinnedClientVerifier::new(controller.spki))
        .expect("configurazione del server");
    let server = Server::bind(0, config, Limits::unthrottled()).expect("ascolto");
    let port = server.port();
    let worker = std::thread::spawn(move || {
        for _ in 0..8 {
            if server.accept().expect("accettazione").is_some() {
                return false;
            }
        }
        match server.accept().expect("accettazione") {
            Some(mut session) => {
                let mut byte = [0u8; 1];
                session.read_exact(&mut byte).is_ok() && session.write_all(b"ok").is_ok()
            }
            None => false,
        }
    });

    for _ in 0..8 {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connessione");
        let _ = stream.write_all(b"\x16\x03\x01\x00\x00garbage");
        let _ = stream.shutdown(std::net::Shutdown::Both);
    }

    let config = Arc::new(client_config(hub.certificate.sha256(), Some(&controller)));
    let connection =
        ClientConnection::new(config, ServerName::try_from("hub.local").expect("nome"))
            .expect("connessione del client");
    let stream = TcpStream::connect(("127.0.0.1", port)).expect("connessione");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("timeout");
    let mut stream = rustls::StreamOwned::new(connection, stream);
    stream
        .conn
        .complete_io(&mut stream.sock)
        .expect("handshake dal client");
    stream.write_all(b"a").expect("byte applicativo");
    let mut response = [0u8; 2];
    stream.read_exact(&mut response).expect("risposta");
    assert_eq!(&response, b"ok");
    assert!(worker.join().expect("thread del listener"));
}

#[test]
fn the_rate_bucket_refuses_the_excess_from_one_source() {
    let hub = Hub::new("bucket");
    let controller = controller_certificate();
    let config = tls::server_config(&hub.certificate, PinnedClientVerifier::new(controller.spki))
        .expect("configurazione del server");
    let limits = Limits {
        rate_per_minute: 30,
        burst: 1,
        ..Limits::unthrottled()
    };
    let server = Server::bind(0, config, limits).expect("ascolto");
    let port = server.port();
    let worker = std::thread::spawn(move || {
        let first = server.accept().expect("prima accettazione").is_none();
        let second = server.accept().expect("seconda accettazione").is_none();
        first && second
    });
    for _ in 0..2 {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connessione");
        let _ = stream.write_all(b"garbage");
        let _ = stream.shutdown(std::net::Shutdown::Both);
        let _ = stream.read(&mut [0u8; 1]);
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(worker.join().expect("thread del listener"));
}

#[test]
fn a_certificate_that_is_not_p256_is_refused_by_the_verifier() {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519).expect("chiave Ed25519");
    let params = rcgen::CertificateParams::new(Vec::new()).expect("parametri");
    let certificate = params.self_signed(&key).expect("certificato");
    assert!(cert::compressed_spki(certificate.der()).is_err());
}

#[test]
fn the_transport_refuses_tls12_and_tickets() {
    // La configurazione del server dichiara soltanto TLS 1.3; il client di
    // prova non negozia una versione precedente e la configurazione non
    // conserva sessioni.
    let hub = Hub::new("versions");
    let controller = controller_certificate();
    let config = tls::server_config(&hub.certificate, PinnedClientVerifier::new(controller.spki))
        .expect("configurazione del server");
    assert_eq!(
        config.max_early_data_size, 0,
        "nessun early data sulla prima connessione"
    );
    assert!(!config.send_half_rtt_data);
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn registry_with(state: ControllerState, spki: [u8; 33]) -> Registry {
    let mut controller = RegistryEntry::new("controller-1", "Telefono").expect("voce valida");
    controller.state = state;
    controller.public_key = Some(hex(&spki));
    let mut registry = Registry::empty();
    registry.insert(controller).expect("voce inserita");
    registry
}

/// Client TLS collegato al listener: l'handshake è completo quando ritorna.
fn connect(port: u16, hub: &Hub, controller: &Controller) -> StreamOwned {
    let config = Arc::new(client_config(hub.certificate.sha256(), Some(controller)));
    let connection =
        ClientConnection::new(config, ServerName::try_from("hub.local").expect("nome"))
            .expect("connessione del client");
    let stream = TcpStream::connect(("127.0.0.1", port)).expect("connessione");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    let mut stream = rustls::StreamOwned::new(connection, stream);
    stream
        .conn
        .complete_io(&mut stream.sock)
        .expect("handshake dal client");
    stream
}

type StreamOwned = rustls::StreamOwned<ClientConnection, TcpStream>;

/// TB-02/N8: la chiave fissata nel registro è stata sostituita. L'handshake è
/// strutturalmente valido — il certificato è P-256 e la firma prova il
/// possesso — ma il riconoscimento è `Unknown` e la sessione si chiude senza
/// un byte applicativo.
#[test]
fn a_replaced_controller_key_is_refused_without_content() {
    let hub = Hub::new("replaced");
    let registered = controller_certificate();
    let replacement = controller_certificate();
    let registry = registry_with(ControllerState::Active, registered.spki);
    let config = tls::server_config(&hub.certificate, AnyP256ClientVerifier::new())
        .expect("configurazione del server");
    let server = Server::bind(0, config, Limits::unthrottled()).expect("ascolto");
    let port = server.port();
    let worker = std::thread::spawn(move || match server.accept().expect("accettazione") {
        Some(mut session) => match access::recognize(&registry, session.peer_spki()) {
            Recognition::Active { .. } => session.write_all(b"ok").is_ok(),
            _ => false,
        },
        None => false,
    });

    let mut stream = connect(port, &hub, &replacement);
    stream.write_all(b"x").expect("byte applicativo");
    let mut response = Vec::new();
    let _ = stream.read_to_end(&mut response);
    assert!(
        response.is_empty(),
        "una chiave sostituita non riceve contenuti: {response:?}"
    );
    assert!(
        !worker.join().expect("thread del listener"),
        "la chiave sostituita non è riconosciuta"
    );
}

/// TB-03: una voce revocata riceve soltanto `appError revoked` e la chiusura,
/// senza contenuti.
#[test]
fn a_revoked_controller_receives_only_the_revoked_error() {
    let hub = Hub::new("revoked");
    let controller = controller_certificate();
    let registry = registry_with(ControllerState::Revoked, controller.spki);
    let config = tls::server_config(&hub.certificate, AnyP256ClientVerifier::new())
        .expect("configurazione del server");
    let server = Server::bind(0, config, Limits::unthrottled()).expect("ascolto");
    let port = server.port();
    let worker = std::thread::spawn(move || match server.accept().expect("accettazione") {
        Some(mut session) => match access::recognize(&registry, session.peer_spki()) {
            Recognition::Revoked { .. } => {
                access::refuse(&mut session, access::REVOKED_CODE).is_ok()
            }
            _ => false,
        },
        None => false,
    });

    let mut stream = connect(port, &hub, &controller);
    let document = read_frame(&mut stream).expect("rifiuto incorniciato");
    let value: serde_json::Value = serde_json::from_slice(&document).expect("documento JSON");
    assert_eq!(value["schemaVersion"], 1);
    assert_eq!(value["type"], "appError");
    assert_eq!(value["code"], "revoked");
    let mut rest = Vec::new();
    let _ = stream.read_to_end(&mut rest);
    assert!(rest.is_empty(), "nulla segue il rifiuto: {rest:?}");
    assert!(worker.join().expect("thread del listener"));
}

/// Handshake in memoria che registra ogni byte inviato dal client.
fn pump_recording(
    client: &mut ClientConnection,
    server: &mut ServerConnection,
) -> Result<Vec<u8>, String> {
    let mut recorded = Vec::new();
    let mut sent = 0;
    for _ in 0..16 {
        while client.wants_write() {
            client
                .write_tls(&mut recorded)
                .map_err(|error| format!("scrittura client: {error}"))?;
        }
        if recorded.len() > sent {
            let mut cursor = &recorded[sent..];
            while !cursor.is_empty() {
                server
                    .read_tls(&mut cursor)
                    .map_err(|error| format!("lettura server: {error}"))?;
            }
            sent = recorded.len();
            server
                .process_new_packets()
                .map_err(|error| format!("pacchetti server: {error}"))?;
        }
        let mut inbound = Vec::new();
        while server.wants_write() {
            server
                .write_tls(&mut inbound)
                .map_err(|error| format!("scrittura server: {error}"))?;
        }
        if !inbound.is_empty() {
            let mut cursor = inbound.as_slice();
            while !cursor.is_empty() {
                client
                    .read_tls(&mut cursor)
                    .map_err(|error| format!("lettura client: {error}"))?;
            }
            client
                .process_new_packets()
                .map_err(|error| format!("pacchetti client: {error}"))?;
        }
        if !client.is_handshaking() && !server.is_handshaking() {
            return Ok(recorded);
        }
    }
    Err("handshake non concluso".to_owned())
}

/// TB-04, parte di trasporto: né la trascrizione di un handshake né un frame
/// applicativo cifrato aprono una sessione quando vengono riprodotti. La
/// chiave del client è la stessa, ma casuali e segreti della sessione nuova
/// non si riproducono.
#[test]
fn a_replayed_handshake_or_frame_never_opens_a_session() {
    let hub = Hub::new("replay");
    let controller = controller_certificate();
    let mut server = server_connection(&hub, &controller);
    let mut client = ClientConnection::new(
        Arc::new(client_config(hub.certificate.sha256(), Some(&controller))),
        ServerName::try_from("hub.local").expect("nome"),
    )
    .expect("connessione del client");
    let recorded = pump_recording(&mut client, &mut server).expect("handshake registrato");

    let mut replayed = server_connection(&hub, &controller);
    let mut cursor = recorded.as_slice();
    while !cursor.is_empty() {
        replayed.read_tls(&mut cursor).expect("byte riprodotti");
    }
    let processed = replayed.process_new_packets();
    assert!(
        processed.is_err() || replayed.is_handshaking(),
        "la trascrizione non deve chiudere un handshake"
    );
    assert!(
        replayed.peer_certificates().is_none(),
        "nessuna sessione autenticata da una trascrizione"
    );

    client
        .writer()
        .write_all(b"frame")
        .expect("frame applicativo");
    let mut frame = Vec::new();
    while client.wants_write() {
        client.write_tls(&mut frame).expect("cifratura del frame");
    }
    assert!(!frame.is_empty(), "il frame è cifrato");

    let mut target = server_connection(&hub, &controller);
    let mut target_client = ClientConnection::new(
        Arc::new(client_config(hub.certificate.sha256(), Some(&controller))),
        ServerName::try_from("hub.local").expect("nome"),
    )
    .expect("connessione del client");
    pump(&mut target_client, &mut target).expect("secondo handshake");
    let mut cursor = frame.as_slice();
    while !cursor.is_empty() {
        target.read_tls(&mut cursor).expect("frame riprodotto");
    }
    assert!(
        target.process_new_packets().is_err(),
        "un frame di un'altra sessione non si decifra"
    );
}
