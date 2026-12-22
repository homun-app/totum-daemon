//! Il telefono simulato delle prove end-to-end del pairing (AD-070, AD-071):
//! una chiave fissa per prova, con cui fa la cerimonia e con cui poi si
//! presenta al canale TLS; il client del canale — prima consegna, superficie
//! B, stream — e le letture che le prove aspettano.
//!
//! Il file non è una prova a sé: le prove lo includono con
//! `#[path = "support/phone.rs"] mod phone;`, accanto a
//! `#[path = "support/controller.rs"] mod controller;` e a
//! `#[path = "support/channel_loopback.rs"] mod channel_loopback;`, di cui
//! riusa l'attrezzatura. La cerimonia è quella di `controller`: il telefono
//! mostra lo stesso codice di verifica e verifica lo stesso MAC, e presenta
//! la chiave pubblica compressa del proprio certificato — è quella che il
//! canale riconosce dopo il pairing.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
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
use totum_contract::message::{Body, ControllerMessage, Message};
use totum_contract::surface_b::{SessionUpdate, StreamOpen};
use totum_contract::{ADMIN_SURFACE_VERSION, ApiSurface, Envelope, MessageId, MessageType};
use x509_cert::Certificate as ParsedCertificate;
use x509_cert::der::Decode;

use super::channel_loopback;
use super::controller;

/// Nome dichiarato dal telefono simulato: è quello che il foglio di pairing
/// mostra, e non è il nome fisso «Totum Controller» di prima.
pub const PHONE_NAME: &str = "Pixel di Fabio";

/// Attesa massima di una vista di sessione sullo stream: la riga di prontezza
/// del daemon non attende gli adapter, e sotto il carico della suite la
/// discovery dell'adapter di riferimento impiega di più.
pub const SESSION_VIEW_TIMEOUT: Duration = Duration::from_secs(20);

/// Attesa massima di una lettura sul canale.
pub const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Il telefono: certificato autofirmato P-256 con EKU clientAuth, la chiave
/// privata e la chiave pubblica compressa dello SPKI — quella della cerimonia
/// e del registro.
pub struct Phone {
    der: Vec<u8>,
    key: Vec<u8>,
    pub spki: [u8; 33],
}

impl Phone {
    pub fn new() -> Self {
        let key =
            rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("chiave P-256");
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
        Self {
            der,
            key: key.serialize_der(),
            spki,
        }
    }

    /// La chiave pubblica compressa, 66 esadecimali minuscoli: la forma del
    /// registro.
    pub fn public_key(&self) -> String {
        controller::hex(&self.spki)
    }

    /// L'impronta `SHA-256[..8]` della chiave, 16 esadecimali: quella che il
    /// foglio di pairing mostra e l'elenco porta.
    pub fn fingerprint(&self) -> String {
        controller::hex(&Sha256::digest(self.spki)[..8])
    }

    /// Si collega al canale TLS del daemon: l'handshake è completo quando
    /// ritorna.
    pub fn connect(&self, port: u16, pin: [u8; 32]) -> Client {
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
                vec![CertificateDer::from(self.der.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone())),
            )
            .expect("certificato del client");
        let connection = ClientConnection::new(
            Arc::new(config),
            ServerName::try_from("hub.local").expect("nome"),
        )
        .expect("connessione del client");
        let tcp = channel_loopback::connect(port).expect("connessione al canale");
        tcp.set_read_timeout(Some(READ_TIMEOUT))
            .expect("scadenza di lettura");
        tcp.set_write_timeout(Some(READ_TIMEOUT))
            .expect("scadenza di scrittura");
        let mut stream = rustls::StreamOwned::new(connection, tcp);
        stream
            .conn
            .complete_io(&mut stream.sock)
            .expect("handshake dal client");
        Client {
            stream,
            counter: 0,
            queued: VecDeque::new(),
        }
    }
}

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

/// Il telefono collegato al canale.
pub struct Client {
    stream: rustls::StreamOwned<ClientConnection, TcpStream>,
    counter: u64,
    /// Messaggi già letti e non ancora consumati dalle attese.
    queued: VecDeque<Message>,
}

impl Client {
    fn id(&mut self, what: &str) -> MessageId {
        self.counter += 1;
        MessageId::new(format!("totum.lifecycle.{what}.{}", self.counter)).expect("identificativo")
    }

    /// Il primo contatto: `welcome`, `welcomeAck`, `ackOk`; restituisce il
    /// documento `welcome`.
    pub fn contact(&mut self) -> Value {
        let welcome = read_frame(&mut self.stream).expect("consegna incorniciata");
        let welcome: Value = serde_json::from_slice(&welcome).expect("welcome JSON");
        assert_eq!(welcome["type"], json!("welcome"));
        write_frame(
            &mut self.stream,
            br#"{"schemaVersion":1,"type":"welcomeAck"}"#,
        )
        .expect("riscontro");
        let ack = read_frame(&mut self.stream).expect("esito incorniciato");
        let ack: Value = serde_json::from_slice(&ack).expect("ackOk JSON");
        assert_eq!(ack["type"], json!("ackOk"));
        welcome
    }

    /// Apre lo stream e restituisce gli eventi dello snapshot; ciò che
    /// arriva dopo resta in coda per le attese. Le consegne e i resync dello
    /// stream di prima, già in volo quando i grant sono cambiati, non
    /// appartengono allo stream nuovo e sono saltati.
    pub fn open_stream(&mut self) -> Vec<Message> {
        self.queued.clear();
        let message = Message {
            envelope: Envelope::new(
                ApiSurface::Controller,
                ADMIN_SURFACE_VERSION,
                self.id("open"),
                MessageType::StreamOpen,
            ),
            body: Body::Controller(ControllerMessage::StreamOpen(StreamOpen { cursor: None })),
        };
        self.send(&message);
        let mut events = Vec::new();
        loop {
            match self.receive().body {
                Body::Controller(ControllerMessage::StreamSnapshot(snapshot)) => {
                    events.extend(snapshot.events);
                    if snapshot.is_final {
                        self.queued.extend(events.iter().cloned());
                        return events;
                    }
                }
                Body::Controller(ControllerMessage::Heartbeat(_))
                | Body::Controller(ControllerMessage::ResyncRequired(_))
                | Body::Controller(ControllerMessage::SessionUpdate(_))
                | Body::Controller(ControllerMessage::RequestUpdate(_))
                | Body::Controller(ControllerMessage::StreamDelivery(_)) => {}
                other => panic!("risposta inattesa allo streamOpen: {other:?}"),
            }
        }
    }

    pub fn send(&mut self, message: &Message) {
        let text = totum_contract::encode(message).expect("messaggio codificabile");
        write_frame(&mut self.stream, text.as_bytes()).expect("frame scritto");
    }

    pub fn receive(&mut self) -> Message {
        if let Some(message) = self.queued.pop_front() {
            return message;
        }
        let document = read_frame(&mut self.stream).expect("frame letto");
        totum_contract::decode(&document).expect("documento decodificato")
    }

    /// Attende che la vista di una sessione diventi visibile sullo stream
    /// già aperto e la restituisce.
    pub fn wait_session_view(&mut self) -> SessionUpdate {
        if let Some(view) = self.queued.iter().find_map(session_view) {
            return view;
        }
        let mut held: Vec<Message> = self.queued.drain(..).collect();
        let deadline = Instant::now() + SESSION_VIEW_TIMEOUT;
        loop {
            let message = self.receive();
            let found = session_view(&message);
            held.push(message);
            if let Some(view) = found {
                self.queued.extend(held);
                return view;
            }
            assert!(
                Instant::now() < deadline,
                "nessuna vista di sessione sullo stream entro {SESSION_VIEW_TIMEOUT:?}"
            );
        }
    }

    /// Attende che lo stream aperto sia chiuso da un cambio dei grant e ne
    /// restituisce il motivo: la connessione resta aperta per uno stream
    /// nuovo.
    pub fn wait_resync(&mut self) -> totum_contract::surface_b::ResyncReason {
        loop {
            if let Body::Controller(ControllerMessage::ResyncRequired(resync)) = self.receive().body
            {
                self.queued.clear();
                return resync.reason;
            }
        }
    }

    /// Attende il solo rifiuto `revoked` e la chiusura della connessione.
    pub fn expect_revoked(&mut self) {
        let frame = read_frame(&mut self.stream).expect("rifiuto incorniciato");
        let document: Value = serde_json::from_slice(&frame).expect("rifiuto JSON");
        assert_eq!(document["type"], json!("appError"));
        assert_eq!(document["code"], json!("revoked"));
        self.expect_closed();
    }

    /// Nessun byte applicativo: la connessione si chiude.
    pub fn expect_closed(&mut self) {
        let mut rest = Vec::new();
        let _ = self.stream.read_to_end(&mut rest);
        assert!(rest.is_empty(), "nulla segue: {rest:?}");
    }

    /// Chiude la connessione dal lato del telefono.
    pub fn disconnect(self) {
        let _ = self.stream.sock.shutdown(std::net::Shutdown::Both);
    }
}

/// La vista di sessione dentro un messaggio, se c'è.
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

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.stream.sock.shutdown(std::net::Shutdown::Both);
        let _ = self.stream.flush();
    }
}
