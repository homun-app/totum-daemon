//! Trasporto TLS 1.3 del canale (D13 P1).
//!
//! Il server accetta soltanto TLS 1.3 con autenticazione mutua e senza
//! biglietti di ripresa. Il certificato del controller non è verificato per
//! catena: è autofirmato e viene accettato soltanto se lo SPKI compresso
//! coincide con la chiave P-256 fissata. La firma del `CertificateVerify` è
//! verificata comunque, quindi la chiave presentata deve possedere la
//! controparte privata. Nessun byte applicativo precede questa verifica.

use std::fmt;
use std::sync::Arc;

use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, UnixTime};
use rustls::server::ServerConfig;
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    CertificateError, DigitallySignedStruct, DistinguishedName, Error, PeerMisbehaved,
    SignatureScheme,
};

use super::ChannelError;
use super::cert::{COMPRESSED_KEY_BYTES, HubCertificate, compressed_spki};

/// Verificatore del controller fissato per SPKI.
///
/// In P1 la chiave attesa è fornita dal chiamante; nelle prove D13 resta il
/// modo più diretto per legare un client a una chiave. Il server di prodotto
/// usa [`AnyP256ClientVerifier`] e riconosce la chiave dopo l'handshake,
/// contro il registro (P2). Un certificato con uno SPKI diverso, malformato o
/// non P-256 chiude l'handshake senza risposta applicativa.
pub struct PinnedClientVerifier {
    expected: [u8; COMPRESSED_KEY_BYTES],
    algorithms: WebPkiSupportedAlgorithms,
}

impl PinnedClientVerifier {
    /// Verifica contro la chiave pubblica compressa attesa.
    pub fn new(expected: [u8; COMPRESSED_KEY_BYTES]) -> Self {
        Self {
            expected,
            algorithms: rustls::crypto::ring::default_provider().signature_verification_algorithms,
        }
    }
}

impl fmt::Debug for PinnedClientVerifier {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // La chiave pubblica non è un segreto, ma non serve nei rapporti: il
        // verificatore si descrive senza materiale.
        formatter.write_str("PinnedClientVerifier")
    }
}

impl ClientCertVerifier for PinnedClientVerifier {
    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        match compressed_spki(end_entity.as_ref()) {
            Ok(spki) if spki == self.expected => Ok(ClientCertVerified::assertion()),
            Ok(_) => Err(Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            )),
            Err(_) => Err(Error::InvalidCertificate(CertificateError::BadEncoding)),
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, Error> {
        Err(Error::PeerMisbehaved(
            PeerMisbehaved::AttemptedDowngradeToTls12WhenTls13IsSupported,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// Verificatore che accetta qualsiasi certificato client P-256 ben formato.
///
/// I certificati del controller sono autofirmati e la catena non esiste: la
/// firma del `CertificateVerify` è comunque verificata da rustls, quindi il
/// client deve possedere la controparte privata della chiave presentata. Il
/// riconoscimento della chiave avviene soltanto dopo l'handshake, contro le
/// chiavi fissate nel registro (D13 P2): una chiave sconosciuta viene chiusa
/// in silenzio, senza byte applicativi. Uno SPKI non P-256 chiude
/// l'handshake.
#[derive(Debug)]
pub struct AnyP256ClientVerifier {
    algorithms: WebPkiSupportedAlgorithms,
}

impl AnyP256ClientVerifier {
    /// Verifica la sola struttura della chiave del controller.
    pub fn new() -> Self {
        Self {
            algorithms: rustls::crypto::ring::default_provider().signature_verification_algorithms,
        }
    }
}

impl Default for AnyP256ClientVerifier {
    fn default() -> Self {
        Self::new()
    }
}

impl ClientCertVerifier for AnyP256ClientVerifier {
    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        match compressed_spki(end_entity.as_ref()) {
            Ok(_) => Ok(ClientCertVerified::assertion()),
            Err(_) => Err(Error::InvalidCertificate(CertificateError::BadEncoding)),
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, Error> {
        Err(Error::PeerMisbehaved(
            PeerMisbehaved::AttemptedDowngradeToTls12WhenTls13IsSupported,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// Costruisce la configurazione del server TLS 1.3.
///
/// La configurazione è condivisa fra le connessioni e non contiene lo stato
/// delle sessioni: nessun biglietto, nessuna ripresa.
pub fn server_config<V>(
    certificate: &HubCertificate,
    verifier: V,
) -> Result<Arc<ServerConfig>, ChannelError>
where
    V: ClientCertVerifier + 'static,
{
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| ChannelError::Tls {
            detail: format!("TLS 1.3 non disponibile: {error}"),
        })?
        .with_client_cert_verifier(Arc::new(verifier))
        .with_single_cert(
            vec![CertificateDer::from(certificate.der().to_vec())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(certificate.key_pkcs8().to_vec())),
        )
        .map_err(|error| ChannelError::Tls {
            detail: format!("certificato del server rifiutato: {error}"),
        })?;
    // Nessuna ripresa e nessun biglietto: ogni connessione autentica il
    // controller da capo e non esiste stato di sessione lato hub.
    config.send_tls13_tickets = 0;
    config.max_early_data_size = 0;
    Ok(Arc::new(config))
}
