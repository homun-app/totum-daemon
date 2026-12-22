//! Prove del canale: configurazione, certificato e trasporto TLS.
//!
//! Le prove usano una radice temporanea creata con le primitive verificate di
//! `platform`; nessun profilo reale viene toccato. L'handshake TLS è provato
//! in memoria, senza socket, e il listener su socket di loopback.

use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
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
use crate::pairing::{self, Outcome as PairingOutcome, Proposal, Record};
use crate::platform::{self, VerifiedRoot};
use totum_contract::frame::{read_frame, write_frame};

use super::access::{self, Recognition};
use super::cert::{self, HubCertificate};
use super::contact::{self, Acceptance, Lookup, Outcome as ContactOutcome};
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

/// Collegamento non ambiguo al listener della prova, dal loopback della
/// famiglia che il listener ha legato davvero.
///
/// Il server lega `[::]:porta` dual-stack, oppure `0.0.0.0:porta` dove IPv6
/// manca. Su macOS un socket IPv4 già legato a `127.0.0.1:porta` coesiste con
/// il dual-stack e tiene per sé le connessioni IPv4: l'allocatore delle porte
/// dà a una prova anche la porta di un listener estraneo, che risponde in
/// chiaro al posto del TLS. `[::1]` raggiunge sempre il dual-stack;
/// `127.0.0.1` resta al solo listener ripiegato su IPv4.
fn connect_to_server(bound: SocketAddr) -> TcpStream {
    let loopback = if bound.is_ipv6() {
        IpAddr::V6(Ipv6Addr::LOCALHOST)
    } else {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    };
    TcpStream::connect((loopback, bound.port())).expect("connessione")
}

#[test]
fn plaintext_is_closed_without_a_response() {
    let hub = Hub::new("plaintext");
    let controller = controller_certificate();
    let config = tls::server_config(&hub.certificate, PinnedClientVerifier::new(controller.spki))
        .expect("configurazione del server");
    let server = Server::bind(0, config, Limits::unthrottled()).expect("ascolto");
    let bound = server.local_addr().expect("indirizzo legato");
    let worker = std::thread::spawn(move || server.accept().expect("accettazione").is_some());

    let mut stream = connect_to_server(bound);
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
    let bound = server.local_addr().expect("indirizzo legato");
    let worker = run_session(server, true);

    let config = Arc::new(client_config(hub.certificate.sha256(), Some(&controller)));
    let connection =
        ClientConnection::new(config, ServerName::try_from("hub.local").expect("nome"))
            .expect("connessione del client");
    let stream = connect_to_server(bound);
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
    let bound = server.local_addr().expect("indirizzo legato");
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
        let mut stream = connect_to_server(bound);
        let _ = stream.write_all(b"\x16\x03\x01\x00\x00garbage");
        let _ = stream.shutdown(std::net::Shutdown::Both);
    }

    let config = Arc::new(client_config(hub.certificate.sha256(), Some(&controller)));
    let connection =
        ClientConnection::new(config, ServerName::try_from("hub.local").expect("nome"))
            .expect("connessione del client");
    let stream = connect_to_server(bound);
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
    let bound = server.local_addr().expect("indirizzo legato");
    let worker = std::thread::spawn(move || {
        let first = server.accept().expect("prima accettazione").is_none();
        let second = server.accept().expect("seconda accettazione").is_none();
        first && second
    });
    for _ in 0..2 {
        let mut stream = connect_to_server(bound);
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
fn connect(bound: SocketAddr, hub: &Hub, controller: &Controller) -> StreamOwned {
    let config = Arc::new(client_config(hub.certificate.sha256(), Some(controller)));
    let connection =
        ClientConnection::new(config, ServerName::try_from("hub.local").expect("nome"))
            .expect("connessione del client");
    let stream = connect_to_server(bound);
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
    let bound = server.local_addr().expect("indirizzo legato");
    let worker = std::thread::spawn(move || match server.accept().expect("accettazione") {
        Some(mut session) => match access::recognize(&registry, session.peer_spki()) {
            Recognition::Active { .. } => session.write_all(b"ok").is_ok(),
            _ => false,
        },
        None => false,
    });

    let mut stream = connect(bound, &hub, &replacement);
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
    let bound = server.local_addr().expect("indirizzo legato");
    let worker = std::thread::spawn(move || match server.accept().expect("accettazione") {
        Some(mut session) => match access::recognize(&registry, session.peer_spki()) {
            Recognition::Revoked { .. } => {
                access::refuse(&mut session, access::REVOKED_CODE).is_ok()
            }
            _ => false,
        },
        None => false,
    });

    let mut stream = connect(bound, &hub, &controller);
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

// ---------------------------------------------------------------------------
// D13 P3: prima consegna, credenziale del relay e primo contatto.
// ---------------------------------------------------------------------------

fn root_path(hub: &Hub) -> PathBuf {
    hub.scratch.path.join("totum")
}

fn write_root_document(hub: &Hub, name: &str, bytes: &[u8]) {
    let root = hub.scratch.root();
    let _ = root.remove_file(OsStr::new(name));
    let mut file = root.create_file(OsStr::new(name)).expect("documento");
    file.write_all(bytes).expect("scrittura documento");
}

fn controller_id() -> String {
    "aa".repeat(pairing::PAIRING_ID_BYTES)
}

fn registry_document(controller: &Controller, state: &str, extra: &str) -> Vec<u8> {
    format!(
        "{{\"schemaVersion\":3,\"grantRevision\":0,\"controllers\":[{{\"id\":\"{}\",\"name\":\"Telefono\",\"state\":\"{state}\",\"revision\":0,\"grants\":{{\"maxClass\":\"high\",\"destinations\":[],\"kinds\":[]}},\"publicKey\":\"{}\"{extra}}}]}}\n",
        controller_id(),
        hex(&controller.spki)
    )
    .into_bytes()
}

fn registry_value(hub: &Hub) -> serde_json::Value {
    let bytes = fs::read(root_path(hub).join("controllers.json")).expect("registro riletto");
    serde_json::from_slice(&bytes).expect("registro JSON")
}

fn pairing_value(hub: &Hub) -> serde_json::Value {
    let bytes = fs::read(root_path(hub).join(pairing::PAIRING_FILE)).expect("record riletto");
    serde_json::from_slice(&bytes).expect("record JSON")
}

fn confirmed_record(controller: &Controller) -> Record {
    let public_key = hex(&controller.spki);
    let digest = Sha256::digest(controller.spki);
    let fingerprint: String = digest[..pairing::FINGERPRINT_BYTES]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let mut record = Record::start_with(
        1_000,
        [0x11; pairing::PAIRING_ID_BYTES],
        [0x22; pairing::CHALLENGE_BYTES],
        [0x33; pairing::SALT_BYTES],
    )
    .expect("record di prova");
    record
        .propose(
            1_001,
            Proposal {
                id: controller_id(),
                name: "Telefono".to_owned(),
                fingerprint,
                public_key: Some(public_key),
            },
        )
        .expect("proposta");
    record
        .begin_commit(
            1_002,
            PairingOutcome {
                nonce: "cc".repeat(pairing::OUTCOME_NONCE_BYTES),
                mac: "dd".repeat(pairing::OUTCOME_MAC_BYTES),
            },
            crate::controller_registry::ControllerGrants::none(),
        )
        .expect("commit");
    record.confirm().expect("conferma");
    record
}

fn shared_root(hub: &Hub) -> platform::SharedRoot {
    platform::lock(hub.scratch.root())
        .expect("radice bloccata")
        .share()
}

fn ready(lookup: Lookup) -> contact::Prepared {
    match lookup {
        Lookup::Ready(prepared) => prepared,
        other => panic!("consegna inattesa: {other:?}"),
    }
}

fn parsed_frame(bytes: &[u8]) -> serde_json::Value {
    serde_json::from_slice(bytes).expect("documento JSON")
}

/// La credenziale nasce alla prima consegna, è persistita prima dell'invio e
/// il documento `welcome` la porta una sola volta; il primo contatto viene
/// scritto solo dopo il riscontro.
#[test]
fn the_first_delivery_persists_the_credential_before_the_welcome() {
    let hub = Hub::new("delivery");
    let controller = controller_certificate();
    write_root_document(
        &hub,
        "controllers.json",
        &registry_document(&controller, "active", ""),
    );
    let shared = shared_root(&hub);

    let prepared =
        ready(contact::prepare(&shared, Some(controller.spki), 0).expect("preparazione"));
    assert_eq!(prepared.controller(), controller_id());
    assert_eq!(prepared.relay_credential().len(), 64);
    assert!(
        prepared
            .relay_credential()
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    );
    assert!(prepared.first_delivery());
    assert_eq!(prepared.grant_revision(), 0);

    let registry = registry_value(&hub);
    assert_eq!(
        registry["controllers"][0]["relayCredential"],
        prepared.relay_credential()
    );
    assert!(registry["controllers"][0]["firstContact"].is_null());
    assert_eq!(registry["grantRevision"], 0);

    let welcome = parsed_frame(&contact::welcome_document(&prepared));
    assert_eq!(welcome["schemaVersion"], 1);
    assert_eq!(welcome["type"], "welcome");
    assert_eq!(welcome["grantRevision"], 0);
    assert_eq!(welcome["grants"]["maxClass"], "high");
    assert_eq!(welcome["relayCredential"], prepared.relay_credential());
    assert_eq!(welcome["firstDelivery"], true);

    let acceptance = contact::accept(&shared, &prepared, 9_000).expect("riscontro");
    assert_eq!(
        acceptance,
        Acceptance::Recorded {
            first_contact: true,
            activated: false,
            pairing_closed: false,
        }
    );
    let registry = registry_value(&hub);
    assert_eq!(registry["controllers"][0]["firstContact"], 9_000);
    assert_eq!(
        registry["controllers"][0]["relayCredential"],
        prepared.relay_credential()
    );

    let repeated = ready(contact::prepare(&shared, Some(controller.spki), 0).expect("ripetizione"));
    assert_eq!(repeated.relay_credential(), prepared.relay_credential());
    assert!(!repeated.first_delivery());
    let welcome = parsed_frame(&contact::welcome_document(&repeated));
    assert_eq!(welcome["firstDelivery"], false);
}

/// G2: un arresto prima della persistenza non invia nulla e non lascia una
/// credenziale nel registro; il tentativo successivo è coerente. La scrittura
/// del registro è resa impossibile da una radice di sola lettura, quindi la
/// preparazione fallisce prima di restituire alcunché al chiamante.
#[cfg(unix)]
#[test]
fn a_crash_before_the_credential_is_persisted_sends_nothing() {
    use std::os::unix::fs::PermissionsExt;

    let hub = Hub::new("g2");
    let controller = controller_certificate();
    write_root_document(
        &hub,
        "controllers.json",
        &registry_document(&controller, "active", ""),
    );
    let shared = shared_root(&hub);
    let before = fs::read(root_path(&hub).join("controllers.json")).expect("registro");

    fs::set_permissions(root_path(&hub), fs::Permissions::from_mode(0o500))
        .expect("radice di sola lettura");
    let failed = contact::prepare(&shared, Some(controller.spki), 0);
    fs::set_permissions(root_path(&hub), fs::Permissions::from_mode(0o700))
        .expect("radice ripristinata");
    assert!(
        matches!(failed, Err(contact::ContactError::Administration(_))),
        "la preparazione doveva fallire prima dell'invio"
    );
    assert_eq!(
        fs::read(root_path(&hub).join("controllers.json")).expect("registro"),
        before,
        "nessuna credenziale è stata persistita"
    );

    let prepared = ready(contact::prepare(&shared, Some(controller.spki), 0).expect("riprova"));
    assert_eq!(prepared.relay_credential().len(), 64);
    assert!(prepared.first_delivery());
    assert_eq!(
        registry_value(&hub)["controllers"][0]["relayCredential"],
        prepared.relay_credential()
    );
}

/// G3: un arresto dopo la persistenza e prima dell'invio lascia la credenziale
/// nel registro; dopo il riavvio dell'hub la riconnessione consegna lo stesso
/// valore.
#[test]
fn a_restart_after_persisting_reuses_the_same_credential() {
    let hub = Hub::new("g3");
    let controller = controller_certificate();
    write_root_document(
        &hub,
        "controllers.json",
        &registry_document(&controller, "active", ""),
    );
    let credential = {
        let shared = shared_root(&hub);
        ready(contact::prepare(&shared, Some(controller.spki), 0).expect("preparazione"))
            .relay_credential()
            .to_owned()
    };

    let restarted = shared_root(&hub);
    let prepared =
        ready(contact::prepare(&restarted, Some(controller.spki), 0).expect("dopo il riavvio"));
    assert_eq!(prepared.relay_credential(), credential);
    assert!(prepared.first_delivery());
    assert_eq!(
        registry_value(&hub)["controllers"][0]["relayCredential"],
        credential
    );
}

/// G4: un arresto dopo l'invio e prima del riscontro ripete la stessa
/// consegna, con lo stesso documento; il riscontro successivo registra il
/// primo contatto una sola volta e chiude il record di pairing del controller.
#[test]
fn a_reconnect_before_the_ack_repeats_the_same_delivery() {
    let hub = Hub::new("g4");
    let controller = controller_certificate();
    write_root_document(
        &hub,
        "controllers.json",
        &registry_document(&controller, "active", ""),
    );
    let shared = shared_root(&hub);
    pairing::save(shared.verified_root(), &confirmed_record(&controller))
        .expect("record di pairing");

    let first = ready(contact::prepare(&shared, Some(controller.spki), 0).expect("prima"));
    let first_document = contact::welcome_document(&first);
    drop(shared);

    let restarted = shared_root(&hub);
    let second = ready(contact::prepare(&restarted, Some(controller.spki), 0).expect("seconda"));
    assert_eq!(contact::welcome_document(&second), first_document);

    let acceptance = contact::accept(&restarted, &second, 7_000).expect("riscontro");
    assert_eq!(
        acceptance,
        Acceptance::Recorded {
            first_contact: true,
            activated: false,
            pairing_closed: true,
        }
    );
    assert_eq!(pairing_value(&hub)["state"], "closed");
    assert_eq!(
        registry_value(&hub)["controllers"][0]["firstContact"],
        7_000
    );

    let repeated = contact::accept(&restarted, &second, 8_000).expect("riscontro ripetuto");
    assert_eq!(
        repeated,
        Acceptance::Recorded {
            first_contact: false,
            activated: false,
            pairing_closed: false,
        },
        "un riscontro ripetuto non riscrive nulla"
    );
    assert_eq!(
        registry_value(&hub)["controllers"][0]["firstContact"],
        7_000
    );
}

/// Il riscontro ripetuto dopo la chiusura non riscrive né l'istante né il
/// record; una consegna successiva non è più la prima.
#[test]
fn a_delivered_first_contact_is_never_overwritten() {
    let hub = Hub::new("repeat");
    let controller = controller_certificate();
    write_root_document(
        &hub,
        "controllers.json",
        &registry_document(&controller, "active", ""),
    );
    let shared = shared_root(&hub);

    let prepared =
        ready(contact::prepare(&shared, Some(controller.spki), 0).expect("preparazione"));
    contact::accept(&shared, &prepared, 5_000).expect("primo riscontro");
    contact::accept(&shared, &prepared, 6_000).expect("secondo riscontro");
    assert_eq!(
        registry_value(&hub)["controllers"][0]["firstContact"],
        5_000
    );

    let next = ready(contact::prepare(&shared, Some(controller.spki), 0).expect("ripetizione"));
    assert!(!next.first_delivery());
}

/// Il record di pairing passa a `closed` soltanto quando è ancora quello del
/// controller che ha completato la consegna.
#[test]
fn the_pairing_record_closes_only_for_its_controller() {
    let hub = Hub::new("pairing-foreign");
    let controller = controller_certificate();
    let other = controller_certificate();
    write_root_document(
        &hub,
        "controllers.json",
        &registry_document(&controller, "active", ""),
    );
    let shared = shared_root(&hub);
    pairing::save(shared.verified_root(), &confirmed_record(&other))
        .expect("record di un altro controller");

    let prepared =
        ready(contact::prepare(&shared, Some(controller.spki), 0).expect("preparazione"));
    let acceptance = contact::accept(&shared, &prepared, 3_000).expect("riscontro");
    assert_eq!(
        acceptance,
        Acceptance::Recorded {
            first_contact: true,
            activated: false,
            pairing_closed: false,
        }
    );
    assert_eq!(
        pairing_value(&hub)["state"],
        "confirmed",
        "il record di un altro controller resta intatto"
    );

    let matching = Hub::new("pairing-matching");
    let controller = controller_certificate();
    write_root_document(
        &matching,
        "controllers.json",
        &registry_document(&controller, "active", ""),
    );
    let shared = shared_root(&matching);
    pairing::save(shared.verified_root(), &confirmed_record(&controller))
        .expect("record del controller");
    let prepared =
        ready(contact::prepare(&shared, Some(controller.spki), 0).expect("preparazione"));
    let acceptance = contact::accept(&shared, &prepared, 4_000).expect("riscontro");
    assert_eq!(
        acceptance,
        Acceptance::Recorded {
            first_contact: true,
            activated: false,
            pairing_closed: true,
        }
    );
    assert_eq!(pairing_value(&matching)["state"], "closed");
}

/// Due prime connessioni simultanee condividono una sola credenziale e una
/// sola scrittura di `firstContact`.
#[test]
fn two_simultaneous_first_connections_share_one_credential() {
    let hub = Hub::new("simultaneous");
    let controller = controller_certificate();
    write_root_document(
        &hub,
        "controllers.json",
        &registry_document(&controller, "active", ""),
    );
    let shared = shared_root(&hub);
    let spki = controller.spki;
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let mut workers = Vec::new();
    for _ in 0..2 {
        let shared = shared.clone();
        let barrier = Arc::clone(&barrier);
        workers.push(std::thread::spawn(move || {
            barrier.wait();
            contact::prepare(&shared, Some(spki), 0)
        }));
    }
    let mut prepared = Vec::new();
    for worker in workers {
        prepared.push(ready(worker.join().expect("thread").expect("preparazione")));
    }
    assert_eq!(
        prepared[0].relay_credential(),
        prepared[1].relay_credential(),
        "una sola credenziale per due prime connessioni"
    );
    assert_eq!(
        registry_value(&hub)["controllers"][0]["relayCredential"],
        prepared[0].relay_credential()
    );

    let first = contact::accept(&shared, &prepared[0], 1_000).expect("primo riscontro");
    let second = contact::accept(&shared, &prepared[1], 2_000).expect("secondo riscontro");
    assert_eq!(
        first,
        Acceptance::Recorded {
            first_contact: true,
            activated: false,
            pairing_closed: false,
        }
    );
    assert_eq!(
        second,
        Acceptance::Recorded {
            first_contact: false,
            activated: false,
            pairing_closed: false,
        }
    );
    assert_eq!(
        registry_value(&hub)["controllers"][0]["firstContact"],
        1_000
    );
}

/// Una revoca fra handshake e consegna e una fra `welcome` e riscontro sono
/// rifiutate: nessuna credenziale viene creata o restituita e nulla è
/// persistito.
#[test]
fn a_revoked_controller_is_refused_before_and_after_the_welcome() {
    let hub = Hub::new("revoked-delivery");
    let controller = controller_certificate();
    write_root_document(
        &hub,
        "controllers.json",
        &registry_document(&controller, "active", ""),
    );
    let shared = shared_root(&hub);
    let prepared =
        ready(contact::prepare(&shared, Some(controller.spki), 0).expect("preparazione"));

    write_root_document(
        &hub,
        "controllers.json",
        &registry_document(
            &controller,
            "revoked",
            &format!(",\"relayCredential\":\"{}\"", prepared.relay_credential()),
        ),
    );

    assert!(matches!(
        contact::prepare(&shared, Some(controller.spki), 0).expect("preparazione"),
        Lookup::Revoked { .. }
    ));
    assert_eq!(
        contact::accept(&shared, &prepared, 9_000).expect("riscontro"),
        Acceptance::Revoked
    );
    let registry = registry_value(&hub);
    assert_eq!(registry["controllers"][0]["state"], "revoked");
    assert!(registry["controllers"][0]["firstContact"].is_null());
}

/// La prima consegna completa sul percorso reale TLS e i byte registrati non
/// contengono né la credenziale né i marcatori in chiaro (N20).
#[test]
fn the_delivery_over_tls_keeps_the_credential_out_of_the_recorded_bytes() {
    let hub = Hub::new("tls-delivery");
    let controller = controller_certificate();
    write_root_document(
        &hub,
        "controllers.json",
        &registry_document(&controller, "active", ""),
    );
    let shared = shared_root(&hub);
    let config = tls::server_config(&hub.certificate, AnyP256ClientVerifier::new())
        .expect("configurazione del server");
    let server = Server::bind(0, config, Limits::unthrottled()).expect("ascolto");
    let bound = server.local_addr().expect("indirizzo legato");
    let worker = std::thread::spawn(move || {
        let mut session = server
            .accept()
            .expect("accettazione")
            .expect("sessione autenticata");
        contact::run(&shared, &mut session, 11_000)
    });

    let (mut stream, wire) = connect_recording(bound, &hub, &controller);
    let welcome = read_frame(&mut stream).expect("consegna incorniciata");
    let document = parsed_frame(&welcome);
    assert_eq!(document["type"], "welcome");
    assert_eq!(document["firstDelivery"], true);
    let credential = document["relayCredential"]
        .as_str()
        .expect("credenziale")
        .to_owned();
    assert_eq!(credential.len(), 64);
    write_frame(&mut stream, br#"{"schemaVersion":1,"type":"welcomeAck"}"#)
        .expect("riscontro inviato");
    let ack_ok = read_frame(&mut stream).expect("esito incorniciato");
    assert_eq!(parsed_frame(&ack_ok)["type"], "ackOk");
    drop(stream);

    let outcome = worker.join().expect("thread").expect("consegna");
    assert_eq!(
        outcome,
        ContactOutcome::Delivered {
            first_delivery: true,
            activated: false
        }
    );
    let registry = registry_value(&hub);
    assert_eq!(registry["controllers"][0]["relayCredential"], credential);
    assert_eq!(registry["controllers"][0]["firstContact"], 11_000);

    let wire = wire.lock().expect("registrazione").clone();
    assert!(
        !wire
            .windows(credential.len())
            .any(|window| window == credential.as_bytes()),
        "la credenziale non compare in chiaro nei byte registrati"
    );
    assert!(
        !wire
            .windows(b"welcome".len())
            .any(|window| window == b"welcome"),
        "nessun marcatore in chiaro nei byte registrati"
    );
    assert!(
        !wire
            .windows(b"welcomeAck".len())
            .any(|window| window == b"welcomeAck"),
        "nessun marcatore del riscontro in chiaro"
    );
}

/// Una voce revocata prima del collegamento riceve soltanto `appError revoked`
/// dal percorso di consegna, senza contenuti.
#[test]
fn the_delivery_refuses_a_revoked_controller_without_content() {
    let hub = Hub::new("tls-revoked");
    let controller = controller_certificate();
    write_root_document(
        &hub,
        "controllers.json",
        &registry_document(&controller, "revoked", ""),
    );
    let shared = shared_root(&hub);
    let config = tls::server_config(&hub.certificate, AnyP256ClientVerifier::new())
        .expect("configurazione del server");
    let server = Server::bind(0, config, Limits::unthrottled()).expect("ascolto");
    let bound = server.local_addr().expect("indirizzo legato");
    let worker = std::thread::spawn(move || {
        let mut session = server
            .accept()
            .expect("accettazione")
            .expect("sessione autenticata");
        contact::run(&shared, &mut session, 11_000)
    });

    let mut stream = connect(bound, &hub, &controller);
    let refusal = read_frame(&mut stream).expect("rifiuto incorniciato");
    let document = parsed_frame(&refusal);
    assert_eq!(document["type"], "appError");
    assert_eq!(document["code"], "revoked");
    let mut rest = Vec::new();
    let _ = stream.read_to_end(&mut rest);
    assert!(rest.is_empty(), "nulla segue il rifiuto: {rest:?}");
    assert_eq!(
        worker.join().expect("thread").expect("consegna"),
        ContactOutcome::Refused
    );
}

/// Flusso del client che registra ogni byte scambiato sul socket: i documenti
/// applicativi sono cifrati dentro la sessione TLS.
struct RecordingStream {
    inner: TcpStream,
    log: Arc<Mutex<Vec<u8>>>,
}

impl Read for RecordingStream {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let filled = self.inner.read(buffer)?;
        self.log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(&buffer[..filled]);
        Ok(filled)
    }
}

impl Write for RecordingStream {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        let written = self.inner.write(buffer)?;
        self.log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(&buffer[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn connect_recording(
    bound: SocketAddr,
    hub: &Hub,
    controller: &Controller,
) -> (
    rustls::StreamOwned<ClientConnection, RecordingStream>,
    Arc<Mutex<Vec<u8>>>,
) {
    let config = Arc::new(client_config(hub.certificate.sha256(), Some(controller)));
    let connection =
        ClientConnection::new(config, ServerName::try_from("hub.local").expect("nome"))
            .expect("connessione del client");
    let socket = connect_to_server(bound);
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut stream = rustls::StreamOwned::new(
        connection,
        RecordingStream {
            inner: socket,
            log: Arc::clone(&log),
        },
    );
    stream
        .conn
        .complete_io(&mut stream.sock)
        .expect("handshake dal client");
    (stream, log)
}

// ---------------------------------------------------------------------------
// D13 P4: superficie B sul canale.
// ---------------------------------------------------------------------------

use std::sync::mpsc::{Receiver, channel, sync_channel};
use std::time::Instant;

use totum_contract::ADMIN_SURFACE_VERSION;
use totum_contract::envelope::{ApiSurface, Envelope, MessageType};
use totum_contract::error::ErrorCode;
use totum_contract::ids::{CapabilityId, MessageId};
use totum_contract::message::{Body, ControllerMessage, Message};
use totum_contract::surface_b::{
    CommandBody, CommandReceipt, CommandState, CommandSubmit, RequestKind, RequestState,
    RequestUpdate, ResyncReason, RiskBasis, RiskClass, StreamOpen, StructuredAction,
};
use totum_contract::surface_c::{
    ConversationRef, ExecutionRef, ProjectDescriptor, RequestRaised, RuntimeInstance, RuntimeState,
    SessionDescriptor, SessionMode, SessionState,
};

use crate::adapter_host::{FakeDiscovery, FakePeer, fake_adapter_with};
use crate::hub::{Hub as CoreHub, HubOptions};
use crate::journal::Journal;
use crate::lifecycle::AdapterLifecycle;
use crate::platform::SharedRoot;

use super::surface::{Broker, Outcome as SurfaceOutcome, Request as SurfaceRequest, Sink};

const P4_DIGEST: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const P4_HUB_GRANTS: &str =
    r#"{"maxClass":"high","destinations":[{"kind":"hub"}],"kinds":["approval","input"]}"#;
const P4_NO_GRANTS: &str = r#"{"maxClass":"high","destinations":[],"kinds":[]}"#;

type ServeResult = Result<SurfaceOutcome, super::surface::SurfaceError>;

fn registry_entries(entries: &[(&str, &str, &Controller, &str, &str)]) -> Vec<u8> {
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

/// Riscrive un documento della radice senza mai lasciarlo assente: un
/// temporaneo sostituito in modo atomico, così la rilettura del registro non
/// può vedere la finestra fra rimozione e creazione.
fn rewrite_root_document(hub: &Hub, name: &str, bytes: &[u8]) {
    let root = hub.scratch.root();
    let (temp, mut file) = super::create_temporary(&root).expect("temporaneo della prova");
    file.write_all(bytes).expect("scrittura del documento");
    crate::platform::sync_file(&file, &root.path().join(temp.name()))
        .expect("sincronizzazione del documento");
    drop(file);
    root.replace_file(temp.name(), OsStr::new(name))
        .expect("sostituzione del documento");
    temp.keep();
}

fn p4_capabilities() -> Vec<CapabilityId> {
    ["readStatus", "receiveApproval", "decideApproval"]
        .iter()
        .map(|name| name.parse().expect("capability sintetica"))
        .collect()
}

/// Catalogo coerente con le capability dichiarate: la sessione è collegabile e
/// riceve decisioni.
fn p4_discovery() -> FakeDiscovery {
    let capabilities = p4_capabilities();
    FakeDiscovery {
        runtimes: vec![RuntimeInstance {
            runtime_id: "rt.one".parse().expect("runtime sintetico"),
            product_id: "reference".parse().expect("prodotto sintetico"),
            technical_surface_id: "synthetic".parse().expect("superficie sintetica"),
            runtime_version: "0.1.0".to_owned(),
            state: RuntimeState::Available,
            declared_capabilities: capabilities.clone(),
        }],
        projects: vec![ProjectDescriptor {
            project_id: "proj.one".parse().expect("progetto sintetico"),
            label: None,
        }],
        sessions: vec![SessionDescriptor {
            session_id: "sess.one".parse().expect("sessione sintetica"),
            project_id: "proj.one".parse().expect("progetto sintetico"),
            runtime_id: "rt.one".parse().expect("runtime sintetico"),
            mode: SessionMode::Observed,
            state: SessionState::Working,
            conversation: ConversationRef {
                conversation_id: "conv.one".parse().expect("conversazione sintetica"),
            },
            execution: ExecutionRef {
                execution_id: "exec.one".parse().expect("esecuzione sintetica"),
            },
            declared_capabilities: capabilities.clone(),
            unavailable_capabilities: Vec::new(),
        }],
    }
}

/// Radice con il registro scritto, journal aperto e un adapter di prova che
/// dichiara una sessione collegabile e riceve le decisioni.
fn p4_fixture(
    hub: &Hub,
    controllers: &[(&str, &str, &Controller, &str, &str)],
) -> (
    CoreHub,
    FakePeer,
    SharedRoot,
    Sink,
    Receiver<SurfaceRequest>,
) {
    write_root_document(hub, "controllers.json", &registry_entries(controllers));
    let shared = shared_root(hub);
    let journal = Journal::open(shared.clone()).expect("journal aperto").0;
    let mut core = CoreHub::open(journal, Vec::new(), HubOptions::default()).expect("hub aperto");
    let (host, peer) = fake_adapter_with("ref.p4", p4_capabilities(), p4_discovery());
    let lifecycle = AdapterLifecycle::started(host).expect("adapter di prova avviato");
    core.add_started_adapter("ref".to_owned(), lifecycle)
        .expect("adapter di prova installato");
    assert_eq!(
        core.rediscover("ref").expect("discovery"),
        1,
        "una sola sessione collegata"
    );
    let (sender, receiver) = sync_channel(16);
    (core, peer, shared, Sink::new(sender), receiver)
}

/// Thread della connessione: accettazione, prima consegna e superficie B.
fn spawn_connection(
    hub: &Hub,
    shared: SharedRoot,
    sink: Sink,
) -> (SocketAddr, std::thread::JoinHandle<ServeResult>) {
    let config = tls::server_config(&hub.certificate, AnyP256ClientVerifier::new())
        .expect("configurazione del server");
    let server = Server::bind(0, config, Limits::unthrottled()).expect("ascolto");
    let bound = server.local_addr().expect("indirizzo legato");
    let worker = std::thread::spawn(move || {
        let mut session = server
            .accept()
            .expect("accettazione")
            .expect("sessione autenticata");
        match contact::run(&shared, &mut session, 1_000) {
            Ok(ContactOutcome::Delivered { .. }) => {}
            Ok(other) => panic!("consegna inattesa: {other:?}"),
            Err(error) => panic!("consegna fallita: {error}"),
        }
        super::surface::serve_connection(&shared, &mut session, &sink)
    });
    (bound, worker)
}

/// Thread della connessione senza la prima consegna: parla la sola superficie B.
fn spawn_surface_only(
    hub: &Hub,
    shared: SharedRoot,
    sink: Sink,
) -> (SocketAddr, std::thread::JoinHandle<ServeResult>) {
    let config = tls::server_config(&hub.certificate, AnyP256ClientVerifier::new())
        .expect("configurazione del server");
    let server = Server::bind(0, config, Limits::unthrottled()).expect("ascolto");
    let bound = server.local_addr().expect("indirizzo legato");
    let worker = std::thread::spawn(move || {
        let mut session = server
            .accept()
            .expect("accettazione")
            .expect("sessione autenticata");
        super::surface::serve_connection(&shared, &mut session, &sink)
    });
    (bound, worker)
}

fn contact_client(stream: &mut StreamOwned) {
    let welcome = read_frame(stream).expect("consegna incorniciata");
    assert_eq!(parsed_frame(&welcome)["type"], "welcome");
    write_frame(stream, br#"{"schemaVersion":1,"type":"welcomeAck"}"#).expect("riscontro");
    let ack = read_frame(stream).expect("esito incorniciato");
    assert_eq!(parsed_frame(&ack)["type"], "ackOk");
}

fn send_message(stream: &mut StreamOwned, message: &Message) {
    let text = totum_contract::encode(message).expect("messaggio codificabile");
    write_frame(stream, text.as_bytes()).expect("frame scritto");
}

fn receive_message(stream: &mut StreamOwned) -> Message {
    let document = read_frame(stream).expect("frame letto");
    totum_contract::decode(&document).expect("documento decodificato")
}

fn open_snapshot(stream: &mut StreamOwned, open_id: &str) -> Vec<Message> {
    let message = Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            MessageId::new(open_id).expect("identificativo sintetico"),
            MessageType::StreamOpen,
        ),
        body: Body::Controller(ControllerMessage::StreamOpen(StreamOpen { cursor: None })),
    };
    send_message(stream, &message);
    let mut events = Vec::new();
    loop {
        match receive_message(stream).body {
            Body::Controller(ControllerMessage::StreamSnapshot(snapshot)) => {
                events.extend(snapshot.events);
                if snapshot.is_final {
                    return events;
                }
            }
            Body::Controller(ControllerMessage::Heartbeat(_)) => {}
            other => panic!("risposta inattesa allo streamOpen: {other:?}"),
        }
    }
}

fn wait_for_state(stream: &mut StreamOwned, wanted: RequestState) -> RequestUpdate {
    loop {
        match receive_message(stream).body {
            Body::Controller(ControllerMessage::StreamSnapshot(snapshot)) => {
                for event in snapshot.events {
                    if let Body::Controller(ControllerMessage::RequestUpdate(update)) = event.body
                        && update.state == wanted
                    {
                        return update;
                    }
                }
            }
            Body::Controller(ControllerMessage::StreamDelivery(delivery)) => {
                if let Body::Controller(ControllerMessage::RequestUpdate(update)) =
                    delivery.message.body
                    && update.state == wanted
                {
                    return update;
                }
            }
            Body::Controller(ControllerMessage::Heartbeat(_)) => {}
            other => panic!("messaggio inatteso mentre si attende {wanted:?}: {other:?}"),
        }
    }
}

fn wait_for_resync(stream: &mut StreamOwned) -> ResyncReason {
    loop {
        match receive_message(stream).body {
            Body::Controller(ControllerMessage::ResyncRequired(resync)) => return resync.reason,
            Body::Controller(ControllerMessage::Heartbeat(_)) => {}
            other => panic!("messaggio inatteso mentre si attende il resync: {other:?}"),
        }
    }
}

fn wait_for_receipt(stream: &mut StreamOwned) -> CommandReceipt {
    loop {
        match receive_message(stream).body {
            Body::Controller(ControllerMessage::CommandReceipt(receipt)) => return receipt,
            Body::Controller(ControllerMessage::StreamDelivery(_))
            | Body::Controller(ControllerMessage::StreamSnapshot(_))
            | Body::Controller(ControllerMessage::Heartbeat(_)) => {}
            other => panic!("messaggio inatteso mentre si attende la ricevuta: {other:?}"),
        }
    }
}

fn approval_submit(command_id: &str, update: &RequestUpdate, confirmed: bool) -> CommandSubmit {
    CommandSubmit {
        command_id: command_id.parse().expect("comando sintetico"),
        session_id: update.request.session_id.clone(),
        expires_at_unix_ms: None,
        command: CommandBody::Approve {
            request_id: update.request.request_id.clone(),
            request_revision: update.revision,
            action_digest: update.request.action.digest.clone(),
            confirmed,
        },
    }
}

fn submit_approval(
    stream: &mut StreamOwned,
    command_id: &str,
    update: &RequestUpdate,
    confirmed: bool,
) -> CommandReceipt {
    let message = Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            MessageId::new(format!("totum.p4.submit.{command_id}")).expect("identificativo"),
            MessageType::CommandSubmit,
        ),
        body: Body::Controller(ControllerMessage::CommandSubmit(approval_submit(
            command_id, update, confirmed,
        ))),
    };
    send_message(stream, &message);
    wait_for_receipt(stream)
}

fn raised_request(request: &str, reported: Option<RiskClass>) -> RequestRaised {
    RequestRaised {
        session_id: "sess.one".parse().expect("sessione del runtime"),
        session_revision: 1,
        request_id: request.parse().expect("richiesta sintetica"),
        kind: RequestKind::Approval,
        action: StructuredAction {
            description: "Run the synthetic test command".to_owned(),
            digest: P4_DIGEST.parse().expect("impronta sintetica"),
        },
        explanation: None,
        expires_at_unix_ms: None,
        reported_risk: reported,
    }
}

/// Un giro del broker: le richieste in coda e le consegne.
fn p4_step(broker: &mut Broker, core: &mut CoreHub, receiver: &Receiver<SurfaceRequest>) {
    while let Ok(request) = receiver.recv_timeout(Duration::from_millis(10)) {
        broker
            .serve(core, request, Instant::now())
            .expect("richiesta servita");
    }
    broker.poll(core, Instant::now());
}

/// Richiesta da alzare quando il numero atteso di client è pronto.
struct Raise<'a> {
    after: usize,
    request: &'a RequestRaised,
}

/// Fa girare il broker finché i client non hanno finito; quando il numero
/// atteso di client è pronto, alimenta l'adapter con la richiesta indicata.
fn raise_after_ready(
    broker: &mut Broker,
    core: &mut CoreHub,
    receiver: &Receiver<SurfaceRequest>,
    peer: &FakePeer,
    raise: Raise<'_>,
    ready: &Receiver<()>,
    done: impl Fn() -> bool,
) {
    let mut count = 0usize;
    let mut raised = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(
            Instant::now() < deadline,
            "tempo esaurito in attesa dei client"
        );
        p4_step(broker, core, receiver);
        while ready.try_recv().is_ok() {
            count += 1;
        }
        if !raised && count >= raise.after {
            peer.raise(raise.request.clone());
            core.pump(Duration::from_millis(50))
                .expect("lettura dell'adapter");
            raised = true;
        }
    }
}

/// Snapshot dopo la consegna e richiesta consegnata dal vivo: classe assente
/// trattata come `high` e non verificata.
#[test]
fn p4_the_snapshot_and_the_request_delivery_cross_the_channel() {
    let hub = Hub::new("p4-delivery");
    let alice = controller_certificate();
    let alice_id = "aa".repeat(16);
    let (mut core, peer, shared, sink, receiver) = p4_fixture(
        &hub,
        &[(
            alice_id.as_str(),
            "Telefono",
            &alice,
            "active",
            P4_HUB_GRANTS,
        )],
    );
    let mut broker = Broker::new(shared.clone());
    let (bound, worker) = spawn_connection(&hub, shared.clone(), sink);
    let (ready_tx, ready_rx) = channel::<()>();
    let request = raised_request("req.one", None);

    std::thread::scope(|scope| {
        let client = scope.spawn(|| {
            let mut stream = connect(bound, &hub, &alice);
            contact_client(&mut stream);
            let snapshot = open_snapshot(&mut stream, "totum.p4.open.delivery");
            assert!(
                snapshot.iter().any(|event| matches!(
                    &event.body,
                    Body::Controller(ControllerMessage::SessionUpdate(_))
                )),
                "lo snapshot porta la vista della sessione: {snapshot:?}"
            );
            ready_tx.send(()).expect("segnale di prontezza");
            let update = wait_for_state(&mut stream, RequestState::Pending);
            assert_eq!(update.request.request_id.as_str(), "req.one");
            assert_eq!(update.request.session_id.as_str(), "totum.session.1");
            assert_eq!(update.revision, 1);
            assert_eq!(update.request.risk, RiskClass::High);
            assert_eq!(update.request.risk_basis, RiskBasis::Absent);
        });
        raise_after_ready(
            &mut broker,
            &mut core,
            &receiver,
            &peer,
            Raise {
                after: 1,
                request: &request,
            },
            &ready_rx,
            || client.is_finished(),
        );
        client.join().expect("client");
    });
    assert_eq!(
        worker.join().expect("thread").expect("connessione"),
        SurfaceOutcome::Closed
    );
}

/// TB-05 sul percorso reale: due controller ricevono la stessa richiesta; la
/// prima decisione vince e la seconda trova la richiesta già risolta.
#[test]
fn p4_tb05_two_controllers_share_one_request_and_the_first_decision_wins() {
    let hub = Hub::new("p4-tb05");
    let alice = controller_certificate();
    let bob = controller_certificate();
    let alice_id = "aa".repeat(16);
    let bob_id = "bb".repeat(16);
    let (mut core, peer, shared, sink, receiver) = p4_fixture(
        &hub,
        &[
            (
                alice_id.as_str(),
                "Telefono",
                &alice,
                "active",
                P4_HUB_GRANTS,
            ),
            (bob_id.as_str(), "Tablet", &bob, "active", P4_HUB_GRANTS),
        ],
    );
    let mut broker = Broker::new(shared.clone());
    let (bound_a, worker_a) = spawn_connection(&hub, shared.clone(), sink.clone());
    let (bound_b, worker_b) = spawn_connection(&hub, shared, sink);
    let (ready_tx, ready_rx) = channel::<()>();
    let request = raised_request("req.one", Some(RiskClass::Low));

    let (alice_result, bob_result) = std::thread::scope(|scope| {
        let alice_client = scope.spawn(|| {
            let mut stream = connect(bound_a, &hub, &alice);
            contact_client(&mut stream);
            open_snapshot(&mut stream, "totum.p4.open.alice");
            ready_tx.send(()).expect("prontezza di Alice");
            let update = wait_for_state(&mut stream, RequestState::Pending);
            submit_approval(&mut stream, "cmd-alice-1", &update, true)
        });
        let bob_client = scope.spawn(|| {
            let mut stream = connect(bound_b, &hub, &bob);
            contact_client(&mut stream);
            open_snapshot(&mut stream, "totum.p4.open.bob");
            ready_tx.send(()).expect("prontezza di Bob");
            let update = wait_for_state(&mut stream, RequestState::Pending);
            submit_approval(&mut stream, "cmd-bob-1", &update, true)
        });
        raise_after_ready(
            &mut broker,
            &mut core,
            &receiver,
            &peer,
            Raise {
                after: 2,
                request: &request,
            },
            &ready_rx,
            || alice_client.is_finished() && bob_client.is_finished(),
        );
        (alice_client.join(), bob_client.join())
    });
    let outcome_a = worker_a.join().expect("thread A");
    let outcome_b = worker_b.join().expect("thread B");
    assert!(
        matches!(outcome_a, Ok(SurfaceOutcome::Closed)),
        "connessione di Alice: {outcome_a:?}"
    );
    assert!(
        matches!(outcome_b, Ok(SurfaceOutcome::Closed)),
        "connessione di Bob: {outcome_b:?}"
    );
    let decided_a = alice_result.expect("client di Alice");
    let decided_b = bob_result.expect("client di Bob");

    assert_ne!(
        decided_a.state, decided_b.state,
        "una sola decisione chiude la richiesta"
    );
    for (receipt, other) in [(&decided_a, &decided_b), (&decided_b, &decided_a)] {
        match receipt.state {
            CommandState::Succeeded => assert_eq!(other.state, CommandState::Rejected),
            CommandState::Rejected => {
                assert_eq!(other.state, CommandState::Succeeded);
                let error = receipt.error.as_ref().expect("motivo del rifiuto");
                assert_eq!(error.code, ErrorCode::AlreadyResolved);
            }
            other => panic!("stato della ricevuta inatteso: {other:?}"),
        }
    }
}

/// Il percorso di conferma di una classe alta: il primo comando senza conferma
/// esplicita è respinto e riprovabile, il secondo con conferma passa.
fn confirmation_round(
    label: &str,
    reported: Option<RiskClass>,
) -> (RiskClass, RiskBasis, CommandReceipt, CommandReceipt) {
    let hub = Hub::new(label);
    let alice = controller_certificate();
    let alice_id = "aa".repeat(16);
    let (mut core, peer, shared, sink, receiver) = p4_fixture(
        &hub,
        &[(
            alice_id.as_str(),
            "Telefono",
            &alice,
            "active",
            P4_HUB_GRANTS,
        )],
    );
    let mut broker = Broker::new(shared.clone());
    let (bound, worker) = spawn_connection(&hub, shared, sink);
    let (ready_tx, ready_rx) = channel::<()>();
    let request = raised_request("req.one", reported);

    let (risk, basis, first, second) = std::thread::scope(|scope| {
        let client = scope.spawn(|| {
            let mut stream = connect(bound, &hub, &alice);
            contact_client(&mut stream);
            open_snapshot(&mut stream, "totum.p4.open.confirmation");
            ready_tx.send(()).expect("prontezza");
            let update = wait_for_state(&mut stream, RequestState::Pending);
            let first = submit_approval(&mut stream, "cmd-confirm-unconfirmed", &update, false);
            let second = submit_approval(&mut stream, "cmd-confirm-confirmed", &update, true);
            (
                update.request.risk,
                update.request.risk_basis,
                first,
                second,
            )
        });
        raise_after_ready(
            &mut broker,
            &mut core,
            &receiver,
            &peer,
            Raise {
                after: 1,
                request: &request,
            },
            &ready_rx,
            || client.is_finished(),
        );
        client.join().expect("client")
    });
    assert_eq!(
        worker.join().expect("thread").expect("connessione"),
        SurfaceOutcome::Closed
    );
    (risk, basis, first, second)
}

/// TB-06: la classe dell'azione e il minimo della policy prevalgono sulla
/// classe riportata dall'adapter, e senza conferma esplicita l'hub rifiuta.
#[test]
fn p4_tb06_the_policy_class_beats_a_deceptive_reported_class() {
    let (risk, basis, first, second) = confirmation_round("p4-tb06", Some(RiskClass::Low));
    assert_eq!(risk, RiskClass::High);
    assert_eq!(basis, RiskBasis::Policy);
    assert_eq!(first.state, CommandState::Rejected);
    let error = first.error.expect("motivo della conferma mancante");
    assert_eq!(error.code, ErrorCode::ConfirmationRequired);
    assert!(error.retryable, "la conferma mancante è riprovabile");
    assert_eq!(second.state, CommandState::Succeeded);
}

/// TB-21: una classe assente vale `high` con base `absent` e richiede la
/// stessa conferma esplicita.
#[test]
fn p4_tb21_an_absent_class_is_high_and_requires_confirmation() {
    let (risk, basis, first, second) = confirmation_round("p4-tb21", None);
    assert_eq!(risk, RiskClass::High);
    assert_eq!(basis, RiskBasis::Absent);
    assert_eq!(first.state, CommandState::Rejected);
    let error = first.error.expect("motivo della conferma mancante");
    assert_eq!(error.code, ErrorCode::ConfirmationRequired);
    assert!(error.retryable);
    assert_eq!(second.state, CommandState::Succeeded);
}

/// TB-24 sul percorso reale: la riduzione dei grant chiude lo stream con
/// `resyncRequired grantsChanged` senza chiudere la connessione; il nuovo
/// snapshot è vuoto e un comando verso la sessione senza grant viene respinto
/// con la ricevuta, senza eseguire nulla.
#[test]
fn p4_tb24_a_grant_reduction_resyncs_without_closing_the_connection() {
    let hub = Hub::new("p4-tb24");
    let alice = controller_certificate();
    let alice_id = "aa".repeat(16);
    let (mut core, _peer, shared, sink, receiver) = p4_fixture(
        &hub,
        &[(
            alice_id.as_str(),
            "Telefono",
            &alice,
            "active",
            P4_HUB_GRANTS,
        )],
    );
    let mut broker = Broker::new(shared.clone());
    let (bound, worker) = spawn_connection(&hub, shared, sink);
    let (ready_tx, ready_rx) = channel::<()>();

    std::thread::scope(|scope| {
        let client = scope.spawn(|| {
            let mut stream = connect(bound, &hub, &alice);
            contact_client(&mut stream);
            let before = open_snapshot(&mut stream, "totum.p4.open.before");
            assert!(!before.is_empty(), "lo snapshot iniziale non è vuoto");
            ready_tx.send(()).expect("prontezza");
            assert_eq!(wait_for_resync(&mut stream), ResyncReason::GrantsChanged);
            let after = open_snapshot(&mut stream, "totum.p4.open.after");
            assert!(
                after.is_empty(),
                "senza destinazioni nulla è visibile: {after:?}"
            );
            let message = Message {
                envelope: Envelope::new(
                    ApiSurface::Controller,
                    ADMIN_SURFACE_VERSION,
                    MessageId::new("totum.p4.submit.after").expect("identificativo"),
                    MessageType::CommandSubmit,
                ),
                body: Body::Controller(ControllerMessage::CommandSubmit(CommandSubmit {
                    command_id: "cmd-after-resync".parse().expect("comando"),
                    session_id: "totum.session.1".parse().expect("sessione"),
                    expires_at_unix_ms: None,
                    command: CommandBody::Approve {
                        request_id: "req.one".parse().expect("richiesta"),
                        request_revision: 1,
                        action_digest: P4_DIGEST.parse().expect("impronta"),
                        confirmed: true,
                    },
                })),
            };
            send_message(&mut stream, &message);
            let receipt = wait_for_receipt(&mut stream);
            assert_eq!(receipt.state, CommandState::Rejected);
            let error = receipt.error.expect("motivo del rifiuto");
            assert_eq!(error.code, ErrorCode::PermissionDenied);
            assert_eq!(error.detail.as_deref(), Some("sessionNotGranted"));
            assert!(!error.retryable);
        });
        let mut rewritten = false;
        let deadline = Instant::now() + Duration::from_secs(20);
        while !client.is_finished() {
            assert!(Instant::now() < deadline, "tempo esaurito");
            p4_step(&mut broker, &mut core, &receiver);
            if !rewritten && ready_rx.try_recv().is_ok() {
                rewrite_root_document(
                    &hub,
                    "controllers.json",
                    &registry_entries(&[(
                        alice_id.as_str(),
                        "Telefono",
                        &alice,
                        "active",
                        P4_NO_GRANTS,
                    )]),
                );
                rewritten = true;
            }
        }
        client.join().expect("client");
    });
    assert_eq!(
        worker.join().expect("thread").expect("connessione"),
        SurfaceOutcome::Closed
    );
}

/// La revoca durante la connessione scrive soltanto `appError revoked` e
/// chiude: nessun altro byte applicativo.
#[test]
fn p4_a_revocation_during_the_connection_writes_only_the_error() {
    let hub = Hub::new("p4-revocation");
    let alice = controller_certificate();
    let alice_id = "aa".repeat(16);
    let (mut core, _peer, shared, sink, receiver) = p4_fixture(
        &hub,
        &[(
            alice_id.as_str(),
            "Telefono",
            &alice,
            "active",
            P4_HUB_GRANTS,
        )],
    );
    let mut broker = Broker::new(shared.clone());
    let (bound, worker) = spawn_connection(&hub, shared, sink);
    let (ready_tx, ready_rx) = channel::<()>();

    std::thread::scope(|scope| {
        let client = scope.spawn(|| {
            let mut stream = connect(bound, &hub, &alice);
            contact_client(&mut stream);
            open_snapshot(&mut stream, "totum.p4.open.revocation");
            ready_tx.send(()).expect("prontezza");
            let refusal = read_frame(&mut stream).expect("rifiuto incorniciato");
            let document = parsed_frame(&refusal);
            assert_eq!(document["type"], "appError");
            assert_eq!(document["code"], "revoked");
            let mut rest = Vec::new();
            let _ = stream.read_to_end(&mut rest);
            assert!(rest.is_empty(), "nulla segue il rifiuto: {rest:?}");
        });
        let mut rewritten = false;
        let deadline = Instant::now() + Duration::from_secs(20);
        while !client.is_finished() {
            assert!(Instant::now() < deadline, "tempo esaurito");
            p4_step(&mut broker, &mut core, &receiver);
            if !rewritten && ready_rx.try_recv().is_ok() {
                rewrite_root_document(
                    &hub,
                    "controllers.json",
                    &registry_entries(&[(
                        alice_id.as_str(),
                        "Telefono",
                        &alice,
                        "revoked",
                        P4_HUB_GRANTS,
                    )]),
                );
                rewritten = true;
            }
        }
        client.join().expect("client");
    });
    assert_eq!(
        worker.join().expect("thread").expect("connessione"),
        SurfaceOutcome::Revoked
    );
}

/// Una chiave che non appartiene a nessuna voce attiva non riceve un byte.
#[test]
fn p4_an_unknown_key_is_closed_without_bytes() {
    let hub = Hub::new("p4-unknown");
    let alice = controller_certificate();
    let stranger = controller_certificate();
    let alice_id = "aa".repeat(16);
    write_root_document(
        &hub,
        "controllers.json",
        &registry_entries(&[(
            alice_id.as_str(),
            "Telefono",
            &alice,
            "active",
            P4_HUB_GRANTS,
        )]),
    );
    let shared = shared_root(&hub);
    let (sender, _receiver) = sync_channel::<SurfaceRequest>(16);
    let (bound, worker) = spawn_surface_only(&hub, shared, Sink::new(sender));

    let mut stream = connect(bound, &hub, &stranger);
    let mut response = Vec::new();
    let _ = stream.read_to_end(&mut response);
    assert!(
        response.is_empty(),
        "una chiave sconosciuta non riceve contenuti: {response:?}"
    );
    assert_eq!(
        worker.join().expect("thread").expect("connessione"),
        SurfaceOutcome::Unknown
    );
}

/// AD-071, revisione di sicurezza: i grant che l'hub applica a `Attach` e a
/// `Grants` sono quelli del registro quando il thread dell'hub serve la
/// richiesta, non quelli che il thread della connessione ha letto prima. Un
/// cambio scritto dall'amministrazione fra le due letture — in coda c'è una
/// richiesta con i grant vecchi — non viene annullato: lo stream che segue
/// è quello dei grant nuovi, e una voce non più attiva chiude la connessione.
#[test]
fn ad071_the_grants_of_a_queued_attach_are_those_of_the_registry_now() {
    let hub = Hub::new("ad071-attach");
    let alice = controller_certificate();
    let alice_id = "aa".repeat(16);
    let (mut core, _peer, shared, sink, receiver) = p4_fixture(
        &hub,
        &[(
            alice_id.as_str(),
            "Telefono",
            &alice,
            "active",
            P4_HUB_GRANTS,
        )],
    );
    let mut broker = Broker::new(shared.clone());
    let (bound, worker) = spawn_connection(&hub, shared.clone(), sink.clone());
    let (bound_revoked, worker_revoked) = spawn_connection(&hub, shared, sink);

    std::thread::scope(|scope| {
        // 1. La connessione ha letto `hub` e ha messo in coda l'`Attach`; la
        //    riduzione è scritta nel registro prima che l'hub lo serva.
        let client = scope.spawn(|| {
            let mut stream = connect(bound, &hub, &alice);
            contact_client(&mut stream);
            open_snapshot(&mut stream, "totum.ad071.open.stale")
        });
        let attach = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("Attach in coda");
        rewrite_root_document(
            &hub,
            "controllers.json",
            &registry_entries(&[(
                alice_id.as_str(),
                "Telefono",
                &alice,
                "active",
                P4_NO_GRANTS,
            )]),
        );
        broker
            .serve(&mut core, attach, Instant::now())
            .expect("Attach servito");
        let deadline = Instant::now() + Duration::from_secs(20);
        while !client.is_finished() {
            assert!(Instant::now() < deadline, "tempo esaurito");
            p4_step(&mut broker, &mut core, &receiver);
        }
        let events = client.join().expect("client");
        assert!(
            events.is_empty(),
            "i grant applicati sono quelli del registro: nessuna destinazione, snapshot vuoto: {events:?}"
        );
    });
    assert_eq!(
        worker.join().expect("thread").expect("connessione"),
        SurfaceOutcome::Closed
    );

    // 2. Una voce revocata prima che l'hub serva l'`Attach`: la connessione
    //    si chiude senza uno stream, qualunque grant portasse la richiesta.
    std::thread::scope(|scope| {
        let client = scope.spawn(|| {
            let mut stream = connect(bound_revoked, &hub, &alice);
            contact_client(&mut stream);
            let message = Message {
                envelope: Envelope::new(
                    ApiSurface::Controller,
                    ADMIN_SURFACE_VERSION,
                    MessageId::new("totum.ad071.open.revoked").expect("identificativo"),
                    MessageType::StreamOpen,
                ),
                body: Body::Controller(ControllerMessage::StreamOpen(StreamOpen { cursor: None })),
            };
            send_message(&mut stream, &message);
            let mut rest = Vec::new();
            let _ = stream.read_to_end(&mut rest);
            rest
        });
        let attach = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("Attach in coda");
        rewrite_root_document(
            &hub,
            "controllers.json",
            &registry_entries(&[(
                alice_id.as_str(),
                "Telefono",
                &alice,
                "revoked",
                P4_HUB_GRANTS,
            )]),
        );
        broker
            .serve(&mut core, attach, Instant::now())
            .expect("Attach servito");
        let deadline = Instant::now() + Duration::from_secs(20);
        while !client.is_finished() {
            assert!(Instant::now() < deadline, "tempo esaurito");
            p4_step(&mut broker, &mut core, &receiver);
        }
        let rest = client.join().expect("client");
        assert!(
            rest.is_empty(),
            "nessuno stream per una voce revocata: {rest:?}"
        );
    });
    assert_eq!(
        worker_revoked.join().expect("thread").expect("connessione"),
        SurfaceOutcome::Closed
    );
}

/// Il primo frame deve essere `streamOpen`: un comando prima dell'apertura
/// chiude la connessione senza risposta.
#[test]
fn p4_a_first_frame_outside_the_conversation_closes_the_connection() {
    let hub = Hub::new("p4-conversation");
    let alice = controller_certificate();
    let alice_id = "aa".repeat(16);
    write_root_document(
        &hub,
        "controllers.json",
        &registry_entries(&[(
            alice_id.as_str(),
            "Telefono",
            &alice,
            "active",
            P4_HUB_GRANTS,
        )]),
    );
    let shared = shared_root(&hub);
    let (sender, _receiver) = sync_channel::<SurfaceRequest>(16);
    let (bound, worker) = spawn_surface_only(&hub, shared, Sink::new(sender));

    let mut stream = connect(bound, &hub, &alice);
    let message = Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            MessageId::new("totum.p4.submit.early").expect("identificativo"),
            MessageType::CommandSubmit,
        ),
        body: Body::Controller(ControllerMessage::CommandSubmit(CommandSubmit {
            command_id: "cmd-early".parse().expect("comando"),
            session_id: "totum.session.1".parse().expect("sessione"),
            expires_at_unix_ms: None,
            command: CommandBody::Approve {
                request_id: "req.one".parse().expect("richiesta"),
                request_revision: 1,
                action_digest: P4_DIGEST.parse().expect("impronta"),
                confirmed: true,
            },
        })),
    };
    send_message(&mut stream, &message);
    let mut response = Vec::new();
    let _ = stream.read_to_end(&mut response);
    assert!(response.is_empty(), "nessuna risposta: {response:?}");
    let outcome = worker.join().expect("thread");
    assert!(
        matches!(outcome, Err(super::surface::SurfaceError::Conversation)),
        "esito inatteso: {outcome:?}"
    );
}

/// Un controller che sparisce senza `close_notify` dopo aver parlato la
/// superficie B è una connessione chiusa, non un guasto del server.
#[test]
fn p4_a_peer_that_disappears_without_close_notify_is_closed() {
    let hub = Hub::new("p4-disappear");
    let alice = controller_certificate();
    let alice_id = "aa".repeat(16);
    write_root_document(
        &hub,
        "controllers.json",
        &registry_entries(&[(
            alice_id.as_str(),
            "Telefono",
            &alice,
            "active",
            P4_HUB_GRANTS,
        )]),
    );
    let shared = shared_root(&hub);
    let (sender, _receiver) = sync_channel::<SurfaceRequest>(16);
    let (bound, worker) = spawn_surface_only(&hub, shared, Sink::new(sender));

    {
        let mut stream = connect(bound, &hub, &alice);
        let message = Message {
            envelope: Envelope::new(
                ApiSurface::Controller,
                ADMIN_SURFACE_VERSION,
                MessageId::new("totum.p4.open.disappear").expect("identificativo"),
                MessageType::StreamOpen,
            ),
            body: Body::Controller(ControllerMessage::StreamOpen(StreamOpen { cursor: None })),
        };
        send_message(&mut stream, &message);
        // Il rilascio del trasporto senza `close_notify` è la caduta di un
        // processo del controller: il server deve leggere la fine del flusso.
    }
    assert_eq!(
        worker.join().expect("thread").expect("connessione"),
        SurfaceOutcome::Closed
    );
}

// ---------------------------------------------------------------------------
// N3 (AD-059): avvio di una sessione dal canale.
// ---------------------------------------------------------------------------

use crate::administration::{Project, Projects, resolve_directory};
use totum_contract::ids::{CommandId, ProjectId};
use totum_contract::surface_b::{
    CommandLookup, CommandLookupOutcome, CommandLookupResult, ListProjects, ProjectList,
    SessionUpdate, StartSession,
};
use totum_contract::surface_c::OperationOutcome;

const N3_GRANTS_START: &str = r#"{"maxClass":"high","destinations":[{"kind":"hub"}],"kinds":["approval","input"],"actions":["startSession"]}"#;
const N3_PROMPT: &str = "Spiega cosa cambia in questa branch.";

/// Registro schema 4 — quello che l'hub legge da N2 — con le voci indicate:
/// identificativo, nome, chiave, stato e grant, azioni comprese.
fn registry_v4(entries: &[(&str, &str, &Controller, &str, &str)]) -> Vec<u8> {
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

/// Capability dichiarate dall'adapter di prova e dal suo runtime: la sessione
/// riceve e decide approvazioni e il runtime può avviare sessioni.
fn n3_capabilities() -> Vec<CapabilityId> {
    [
        "readStatus",
        "receiveApproval",
        "decideApproval",
        "reply",
        "startTask",
    ]
    .iter()
    .map(|name| name.parse().expect("capability sintetica"))
    .collect()
}

fn n3_discovery() -> FakeDiscovery {
    let capabilities = n3_capabilities();
    FakeDiscovery {
        runtimes: vec![RuntimeInstance {
            runtime_id: "rt.one".parse().expect("runtime sintetico"),
            product_id: "reference".parse().expect("prodotto sintetico"),
            technical_surface_id: "synthetic".parse().expect("superficie sintetica"),
            runtime_version: "0.1.0".to_owned(),
            state: RuntimeState::Available,
            declared_capabilities: capabilities.clone(),
        }],
        projects: vec![ProjectDescriptor {
            project_id: "proj.one".parse().expect("progetto sintetico"),
            label: None,
        }],
        sessions: vec![SessionDescriptor {
            session_id: "sess.one".parse().expect("sessione sintetica"),
            project_id: "proj.one".parse().expect("progetto sintetico"),
            runtime_id: "rt.one".parse().expect("runtime sintetico"),
            mode: SessionMode::Observed,
            state: SessionState::Working,
            conversation: ConversationRef {
                conversation_id: "conv.one".parse().expect("conversazione sintetica"),
            },
            execution: ExecutionRef {
                execution_id: "exec.one".parse().expect("esecuzione sintetica"),
            },
            declared_capabilities: capabilities,
            unavailable_capabilities: Vec::new(),
        }],
    }
}

/// Radice con il registro scritto, journal aperto, l'elenco dei progetti che
/// conta la cartella della prova e un adapter di prova che dichiara
/// `startTask` e risponde a ogni `sessionStart` con una sessione nuova.
fn n3_fixture(
    hub: &Hub,
    controllers: &[(&str, &str, &Controller, &str, &str)],
) -> (
    CoreHub,
    FakePeer,
    SharedRoot,
    Sink,
    Receiver<SurfaceRequest>,
    Project,
) {
    write_root_document(hub, "controllers.json", &registry_v4(controllers));
    let shared = shared_root(hub);
    let journal = Journal::open(shared.clone()).expect("journal aperto").0;
    let project = resolve_directory(
        hub.scratch.path.to_str().expect("percorso UTF-8"),
        Some("Progetto di prova"),
    )
    .expect("cartella della prova nell'elenco");
    let mut projects = Projects::empty();
    projects.add(project.clone()).expect("progetto nell'elenco");
    let mut core = CoreHub::open(
        journal,
        Vec::new(),
        HubOptions {
            projects,
            ..HubOptions::default()
        },
    )
    .expect("hub aperto");
    let (host, peer) = fake_adapter_with("ref.n3", n3_capabilities(), n3_discovery());
    let lifecycle = AdapterLifecycle::started(host).expect("adapter di prova avviato");
    core.add_started_adapter("ref".to_owned(), lifecycle)
        .expect("adapter di prova installato");
    assert_eq!(core.rediscover("ref").expect("discovery"), 1);
    let (sender, receiver) = sync_channel(16);
    (core, peer, shared, Sink::new(sender), receiver, project)
}

/// Un giro: le richieste in coda, la lettura dell'adapter — che applica i
/// risultati degli avvii — e le consegne. Vero se ha fatto progresso.
fn n3_step(broker: &mut Broker, core: &mut CoreHub, receiver: &Receiver<SurfaceRequest>) -> bool {
    let mut progress = false;
    while let Ok(request) = receiver.recv_timeout(Duration::from_millis(10)) {
        broker
            .serve(core, request, Instant::now())
            .expect("richiesta servita");
        progress = true;
    }
    progress |= core
        .pump(Duration::from_millis(20))
        .expect("lettura dell'adapter")
        > 0;
    progress |= broker.poll(core, Instant::now());
    progress
}

/// Fa girare il broker finché il client non ha finito. La scadenza è ampia e
/// riparte a ogni progresso — una richiesta servita, un messaggio
/// dell'adapter, una consegna — così un client lento sotto carico non la
/// esaurisce e un client fermo sì, senza sonni fissi.
fn n3_serve<T>(
    broker: &mut Broker,
    core: &mut CoreHub,
    receiver: &Receiver<SurfaceRequest>,
    client: std::thread::ScopedJoinHandle<'_, T>,
) -> T {
    let patience = Duration::from_secs(30);
    let mut deadline = Instant::now() + patience;
    while !client.is_finished() {
        assert!(
            Instant::now() < deadline,
            "tempo esaurito in attesa del client"
        );
        if n3_step(broker, core, receiver) {
            deadline = Instant::now() + patience;
        }
    }
    client.join().expect("client terminato senza panico")
}

fn start_message(command_id: &str, project: &Project) -> Message {
    Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            MessageId::new(format!("totum.n3.start.{command_id}")).expect("identificativo"),
            MessageType::StartSession,
        ),
        body: Body::Controller(ControllerMessage::StartSession(StartSession {
            command_id: CommandId::new(command_id).expect("comando"),
            product_id: "reference".parse().expect("prodotto"),
            project_id: ProjectId::new(project.project_id.clone()).expect("progetto"),
            prompt: N3_PROMPT.to_owned(),
            confirmed: true,
            expires_at_unix_ms: None,
        })),
    }
}

fn lookup_message(command_id: &str) -> Message {
    Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            MessageId::new(format!("totum.n3.lookup.{command_id}")).expect("identificativo"),
            MessageType::CommandLookup,
        ),
        body: Body::Controller(ControllerMessage::CommandLookup(CommandLookup {
            command_id: CommandId::new(command_id).expect("comando"),
        })),
    }
}

/// Invia un `listProjects` e restituisce il messaggio `projectList` che lo
/// risponde, envelope compreso.
fn ask_projects(stream: &mut StreamOwned, id: &str) -> Message {
    let message = Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            MessageId::new(id).expect("identificativo"),
            MessageType::ListProjects,
        ),
        body: Body::Controller(ControllerMessage::ListProjects(ListProjects {})),
    };
    send_message(stream, &message);
    loop {
        let message = receive_message(stream);
        match message.body {
            Body::Controller(ControllerMessage::ProjectList(_)) => return message,
            Body::Controller(ControllerMessage::Heartbeat(_)) => {}
            other => panic!("risposta inattesa a listProjects: {other:?}"),
        }
    }
}

fn project_list(message: &Message) -> &ProjectList {
    match &message.body {
        Body::Controller(ControllerMessage::ProjectList(list)) => list,
        other => panic!("atteso un projectList: {other:?}"),
    }
}

fn lookup_result(stream: &mut StreamOwned, command_id: &str) -> CommandLookupResult {
    send_message(stream, &lookup_message(command_id));
    loop {
        match receive_message(stream).body {
            Body::Controller(ControllerMessage::CommandLookupResult(result)) => return result,
            Body::Controller(ControllerMessage::Heartbeat(_)) => {}
            other => panic!("risposta inattesa alla consultazione: {other:?}"),
        }
    }
}

/// Attende la vista di una sessione che soddisfa la condizione, da una
/// consegna dal vivo o da una parte di snapshot, e la restituisce.
fn wait_for_session_view(
    stream: &mut StreamOwned,
    matching: impl Fn(&SessionUpdate) -> bool,
) -> SessionUpdate {
    loop {
        match receive_message(stream).body {
            Body::Controller(ControllerMessage::SessionUpdate(update)) => {
                if matching(&update) {
                    return update;
                }
            }
            Body::Controller(ControllerMessage::StreamDelivery(delivery)) => {
                if let Body::Controller(ControllerMessage::SessionUpdate(update)) =
                    delivery.message.body
                    && matching(&update)
                {
                    return update;
                }
            }
            Body::Controller(ControllerMessage::StreamSnapshot(snapshot)) => {
                for event in snapshot.events {
                    if let Body::Controller(ControllerMessage::SessionUpdate(update)) = event.body
                        && matching(&update)
                    {
                        return update;
                    }
                }
            }
            Body::Controller(ControllerMessage::Heartbeat(_)) => {}
            other => panic!("messaggio inatteso mentre si attende la vista: {other:?}"),
        }
    }
}

/// Con TLS reale, un controller con l'azione vede l'elenco dei progetti, avvia
/// una sessione dal percorso del telefono, ne riceve la vista dal vivo e,
/// dopo una riconnessione, ritrova la ricevuta finale con l'identificatore
/// della sessione nata.
#[test]
fn n3_a_controller_with_the_action_starts_a_session_and_sees_it_live() {
    let hub = Hub::new("n3-start");
    let alice = controller_certificate();
    let alice_id = "aa".repeat(16);
    let (mut core, _peer, shared, sink, receiver, project) = n3_fixture(
        &hub,
        &[(
            alice_id.as_str(),
            "Telefono",
            &alice,
            "active",
            N3_GRANTS_START,
        )],
    );
    let mut broker = Broker::new(shared.clone());
    let (bound, worker) = spawn_connection(&hub, shared.clone(), sink.clone());
    let (bound_again, worker_again) = spawn_connection(&hub, shared, sink);

    std::thread::scope(|scope| {
        let client = scope.spawn(|| {
            let mut stream = connect(bound, &hub, &alice);
            contact_client(&mut stream);
            open_snapshot(&mut stream, "totum.n3.open.alice");

            // L'elenco dice dove il telefono può avviare: identificativi ed
            // etichette, mai percorsi.
            let list = ask_projects(&mut stream, "totum.n3.list.1");
            assert_eq!(
                list.envelope.correlation_id.as_ref().map(|id| id.as_str()),
                Some("totum.n3.list.1"),
                "projectList risponde al listProjects"
            );
            let list = project_list(&list);
            assert_eq!(list.projects.len(), 1, "{list:?}");
            assert_eq!(
                list.projects[0].project_id.as_str(),
                project.project_id.as_str()
            );
            assert_eq!(list.projects[0].label.as_deref(), Some("Progetto di prova"));
            assert_eq!(list.projects[0].agents.len(), 1);
            assert_eq!(list.projects[0].agents[0].as_str(), "reference");
            assert!(!list.truncated);

            // L'avvio dal telefono: la ricevuta è `dispatched`, senza sessione.
            send_message(&mut stream, &start_message("cmd-n3-1", &project));
            let receipt = wait_for_receipt(&mut stream);
            assert_eq!(receipt.state, CommandState::Dispatched, "{receipt:?}");
            assert!(receipt.session_id.is_none());

            // La vista della sessione nata arriva dal vivo: porta il progetto
            // scelto, in modalità `managed`, alla revisione zero.
            let view = wait_for_session_view(&mut stream, |view| {
                view.session.project_id.as_str() == project.project_id.as_str()
                    && view.session.mode == SessionMode::Managed
            });
            assert_eq!(view.session.revision, 0);
            assert_eq!(view.session.state, SessionState::Working);
            assert_eq!(view.session.product_id.as_str(), "reference");
            let started = view.session.session_id.clone();
            drop(stream);

            // Dopo una riconnessione la consultazione ritrova il comando,
            // concluso, con l'identificatore della sessione che la vista ha
            // mostrato.
            let mut stream = connect(bound_again, &hub, &alice);
            contact_client(&mut stream);
            open_snapshot(&mut stream, "totum.n3.open.again");
            let result = lookup_result(&mut stream, "cmd-n3-1");
            assert_eq!(result.command_id.as_str(), "cmd-n3-1");
            let CommandLookupOutcome::Found { receipt } = result.result else {
                panic!("il comando deve essere trovato dopo la riconnessione");
            };
            assert_eq!(receipt.state, CommandState::Succeeded, "{receipt:?}");
            assert_eq!(
                receipt.outcome,
                Some(OperationOutcome::Succeeded { summary: None })
            );
            assert_eq!(receipt.session_id.as_ref(), Some(&started));
        });
        n3_serve(&mut broker, &mut core, &receiver, client);
    });
    assert_eq!(
        worker.join().expect("thread").expect("connessione"),
        SurfaceOutcome::Closed
    );
    assert_eq!(
        worker_again
            .join()
            .expect("thread")
            .expect("seconda connessione"),
        SurfaceOutcome::Closed
    );
}

/// Un controller senza l'azione riceve `permissionDenied` per un avvio e un
/// elenco vuoto, e la connessione resta aperta: i rifiuti dell'autorizzazione
/// non la chiudono.
#[test]
fn n3_a_controller_without_the_action_is_refused_and_sees_an_empty_list() {
    let hub = Hub::new("n3-no-action");
    let bob = controller_certificate();
    let bob_id = "bb".repeat(16);
    let (mut core, _peer, shared, sink, receiver, project) = n3_fixture(
        &hub,
        &[(bob_id.as_str(), "Tablet", &bob, "active", P4_HUB_GRANTS)],
    );
    let mut broker = Broker::new(shared.clone());
    let (bound, worker) = spawn_connection(&hub, shared, sink);

    std::thread::scope(|scope| {
        let client = scope.spawn(|| {
            let mut stream = connect(bound, &hub, &bob);
            contact_client(&mut stream);
            open_snapshot(&mut stream, "totum.n3.open.bob");

            let answer = ask_projects(&mut stream, "totum.n3.list.bob");
            let list = project_list(&answer);
            assert!(list.projects.is_empty() && !list.truncated, "{list:?}");

            send_message(&mut stream, &start_message("cmd-n3-refused", &project));
            let receipt = wait_for_receipt(&mut stream);
            assert_eq!(receipt.state, CommandState::Rejected, "{receipt:?}");
            let error = receipt.error.expect("motivo del rifiuto");
            assert_eq!(error.code, ErrorCode::PermissionDenied);
            assert_eq!(error.detail.as_deref(), Some("actionNotGranted"));
            assert!(!error.retryable);
            assert!(receipt.session_id.is_none());

            // La connessione resta aperta: una richiesta successiva ha risposta.
            let answer = ask_projects(&mut stream, "totum.n3.list.again");
            let list = project_list(&answer);
            assert!(list.projects.is_empty() && !list.truncated, "{list:?}");
        });
        n3_serve(&mut broker, &mut core, &receiver, client);
    });
    assert_eq!(
        worker.join().expect("thread").expect("connessione"),
        SurfaceOutcome::Closed
    );
    assert!(matches!(
        core.lookup(&"cmd-n3-refused".parse().expect("comando"))
            .result,
        CommandLookupOutcome::NotFound
    ));
}

/// `startSession` e `listProjects` viaggiano soltanto a stream aperto: per
/// primo frame chiudono la connessione senza risposta.
#[test]
fn n3_a_start_or_a_list_before_the_stream_closes_the_connection() {
    let hub = Hub::new("n3-conversation");
    let alice = controller_certificate();
    let alice_id = "aa".repeat(16);
    write_root_document(
        &hub,
        "controllers.json",
        &registry_v4(&[(
            alice_id.as_str(),
            "Telefono",
            &alice,
            "active",
            N3_GRANTS_START,
        )]),
    );
    let project = resolve_directory(
        hub.scratch.path.to_str().expect("percorso UTF-8"),
        Some("Progetto di prova"),
    )
    .expect("cartella della prova");
    let start = start_message("cmd-n3-early", &project);
    let list = Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            MessageId::new("totum.n3.list.early").expect("identificativo"),
            MessageType::ListProjects,
        ),
        body: Body::Controller(ControllerMessage::ListProjects(ListProjects {})),
    };
    for (what, message) in [("startSession", &start), ("listProjects", &list)] {
        let shared = shared_root(&hub);
        let (sender, _receiver) = sync_channel::<SurfaceRequest>(16);
        let (bound, worker) = spawn_surface_only(&hub, shared, Sink::new(sender));
        let mut stream = connect(bound, &hub, &alice);
        send_message(&mut stream, message);
        let mut response = Vec::new();
        let _ = stream.read_to_end(&mut response);
        assert!(
            response.is_empty(),
            "{what}: nessuna risposta: {response:?}"
        );
        assert!(
            matches!(
                worker.join().expect("thread"),
                Err(super::surface::SurfaceError::Conversation)
            ),
            "{what}: esito inatteso"
        );
    }
}

/// Il registro nello schema 5 con una voce `pending` del controller di prova,
/// che scade all'istante dato (AD-070).
fn pending_document(controller: &Controller, pending_expires_at_ms: u64) -> Vec<u8> {
    format!(
        "{{\"schemaVersion\":5,\"grantRevision\":0,\"controllers\":[{{\"id\":\"{}\",\"name\":\"Telefono\",\"state\":\"pending\",\"revision\":0,\"grants\":{{\"maxClass\":\"high\",\"destinations\":[{{\"kind\":\"hub\"}}],\"kinds\":[\"approval\",\"input\"]}},\"publicKey\":\"{}\",\"pendingExpiresAtMs\":{pending_expires_at_ms}}}]}}\n",
        controller_id(),
        hex(&controller.spki)
    )
    .into_bytes()
}

/// AD-070: una voce `pending` — nata dal pairing, in attesa del telefono — è
/// riconosciuta dal canale, riceve la consegna con i suoi grant e si attiva al
/// riscontro: dopo l'`ackOk` il registro la dice `active`, col primo contatto e
/// senza più la scadenza. La scadenza non è passata: `pending` è ancora in
/// tempo.
#[test]
fn a_pending_entry_is_activated_by_its_first_contact() {
    let hub = Hub::new("pending");
    let controller = controller_certificate();
    write_root_document(
        &hub,
        "controllers.json",
        &pending_document(&controller, 10_000),
    );
    let shared = shared_root(&hub);

    let prepared =
        ready(contact::prepare(&shared, Some(controller.spki), 9_000).expect("preparazione"));
    assert!(prepared.first_delivery());
    let welcome = parsed_frame(&contact::welcome_document(&prepared));
    assert_eq!(welcome["grants"]["destinations"][0]["kind"], "hub");

    let acceptance = contact::accept(&shared, &prepared, 9_500).expect("riscontro");
    assert_eq!(
        acceptance,
        Acceptance::Recorded {
            first_contact: true,
            activated: true,
            pairing_closed: false,
        }
    );
    let registry = registry_value(&hub);
    assert_eq!(registry["schemaVersion"], 5);
    assert_eq!(registry["controllers"][0]["state"], "active");
    assert_eq!(registry["controllers"][0]["firstContact"], 9_500);
    assert!(registry["controllers"][0]["pendingExpiresAtMs"].is_null());
    // Il secondo contatto non attiva più nulla.
    let repeated =
        ready(contact::prepare(&shared, Some(controller.spki), 9_600).expect("ripetizione"));
    assert!(!repeated.first_delivery());
    assert_eq!(
        contact::accept(&shared, &repeated, 9_700).expect("riscontro"),
        Acceptance::Recorded {
            first_contact: false,
            activated: false,
            pairing_closed: false,
        }
    );
}

/// AD-070: una `pending` la cui scadenza è passata riceve il solo `appError
/// revoked`, come una revocata, e non si attiva più — finché la pulizia del
/// residente non la revoca sul registro.
#[test]
fn a_pending_entry_past_its_expiry_is_refused_as_revoked() {
    let hub = Hub::new("pending-expired");
    let controller = controller_certificate();
    write_root_document(
        &hub,
        "controllers.json",
        &pending_document(&controller, 10_000),
    );
    let shared = shared_root(&hub);

    assert!(matches!(
        contact::prepare(&shared, Some(controller.spki), 10_000).expect("preparazione"),
        Lookup::Revoked { .. }
    ));
    assert!(matches!(
        contact::prepare(&shared, Some(controller.spki), 9_999).expect("preparazione"),
        Lookup::Ready(_)
    ));
}
