//! Certificato autofirmato dell'hub (D13 P1).
//!
//! Il certificato deriva dallo scalare P-256 di `keys.json` e viene persistito
//! in DER in `hub.crt`: la firma ECDSA non è deterministica, quindi un
//! certificato ricostruito a ogni avvio cambierebbe byte e impronta, e il
//! client fissa l'impronta del DER. `hub.crt` è un dato pubblico e derivato:
//! se è illeggibile o non corrisponde alla chiave corrente viene sostituito
//! in modo atomico, perché non esiste alcun uso sicuro di un certificato
//! disallineato. La chiave privata non viene mai scritta in un terzo file:
//! rimane nell'archivio e nella copia azzerabile; la configurazione TLS di
//! rustls ne riceve una propria copia che questo modulo non può azzerare.
//!
//! Il certificato ha `keyUsage = digitalSignature`, EKU `serverAuth`, nessun
//! SAN verificabile e un seriale derivato dalla chiave pubblica. Il certificato
//! del controller non è emesso dall'hub: è autofirmato e viene riconosciuto
//! soltanto per lo SPKI fissato nel registro (P2).

use std::ffi::OsStr;
use std::io::Write;

use p256::pkcs8::EncodePrivateKey;
use rcgen::{
    CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    KeyUsagePurpose, SerialNumber, date_time_ymd,
};
use sha2::{Digest, Sha256};
use x509_cert::Certificate as ParsedCertificate;
use x509_cert::der::{Decode, Encode};
use zeroize::Zeroizing;

use crate::identity;
use crate::platform::{VerifiedRoot, sync_file};

use super::{ChannelError, create_temporary, read_bounded};

/// Nome del certificato dell'hub in DER.
pub const HUB_CERT_FILE: &str = "hub.crt";
/// Lunghezza della chiave pubblica compressa P-256.
pub const COMPRESSED_KEY_BYTES: usize = 33;
/// Lunghezza della chiave pubblica P-256 non compressa in un certificato.
const UNCOMPRESSED_KEY_BYTES: usize = 65;
/// Ottetti del valore OID `id-ecPublicKey` (1.2.840.10045.2.1).
const ID_EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
/// DER del parametro `prime256v1` (1.2.840.10045.3.1.7).
const PRIME256V1_PARAMETERS: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];

/// Certificato dell'hub con la chiave privata PKCS#8 in memoria.
///
/// La chiave privata è ricostruita dall'archivio a ogni apertura e non ha un
/// secondo file persistito; il contenitore la azzera all'uscita.
pub struct HubCertificate {
    der: Vec<u8>,
    key_pkcs8: Zeroizing<Vec<u8>>,
}

impl HubCertificate {
    /// Certificato in DER, come viene servito nell'handshake.
    pub fn der(&self) -> &[u8] {
        &self.der
    }

    /// Impronta SHA-256 del DER, quella che il client fissa.
    pub fn sha256(&self) -> [u8; 32] {
        Sha256::digest(&self.der).into()
    }

    /// Chiave privata PKCS#8 per la configurazione del server TLS.
    pub(crate) fn key_pkcs8(&self) -> &[u8] {
        &self.key_pkcs8
    }
}

/// Carica il certificato persistito oppure lo genera e lo pubblica.
///
/// Il caricamento richiede la chiave dell'hub: l'archivio assente o
/// inutilizzabile è un [`ChannelError::Identity`], perché il certificato non
/// viene mai creato senza un'identità. Un DER invalido o con uno SPKI diverso
/// dalla chiave corrente non è un errore bloccante: viene sostituito, perché
/// è un artefatto derivato che non può essere usato.
pub fn load_or_create(root: &VerifiedRoot) -> Result<HubCertificate, ChannelError> {
    let public_key = identity::hub_public_key(root)?;
    let key_pkcs8 = signing_key(root)?;
    if let Some(bytes) = read_bounded(root, HUB_CERT_FILE)?
        && compressed_spki(&bytes).is_ok_and(|spki| spki == public_key)
    {
        return Ok(HubCertificate {
            der: bytes,
            key_pkcs8,
        });
    }
    let der = generate(&public_key, &key_pkcs8)?;
    publish(root, &der)?;
    Ok(HubCertificate { der, key_pkcs8 })
}

/// Estrae la chiave pubblica compressa dallo SPKI di un certificato DER.
///
/// La funzione è usata anche per il certificato del controller: la stessa
/// estrazione alimenta il confronto con la chiave fissata nel registro.
pub(crate) fn compressed_spki(der: &[u8]) -> Result<[u8; COMPRESSED_KEY_BYTES], ChannelError> {
    let certificate =
        ParsedCertificate::from_der(der).map_err(|error| ChannelError::InvalidCertificate {
            detail: format!("DER non interpretabile: {error}"),
        })?;
    let spki = certificate.tbs_certificate().subject_public_key_info();
    let parameters = spki
        .algorithm
        .parameters
        .as_ref()
        .and_then(|value| value.to_der().ok());
    if spki.algorithm.oid.as_bytes() != ID_EC_PUBLIC_KEY
        || parameters.as_deref() != Some(PRIME256V1_PARAMETERS)
    {
        return Err(ChannelError::InvalidCertificate {
            detail: "la chiave pubblica non è una P-256 (id-ecPublicKey/prime256v1)".to_owned(),
        });
    }
    let point = spki.subject_public_key.raw_bytes();
    compress_p256_point(point)
}

/// Comprime un punto P-256 non compresso `04 || X || Y`.
fn compress_p256_point(point: &[u8]) -> Result<[u8; COMPRESSED_KEY_BYTES], ChannelError> {
    if point.len() != UNCOMPRESSED_KEY_BYTES || point[0] != 0x04 {
        return Err(ChannelError::InvalidCertificate {
            detail: format!(
                "atteso un punto P-256 non compresso di {UNCOMPRESSED_KEY_BYTES} byte, \
                 trovati {} byte",
                point.len()
            ),
        });
    }
    let mut compressed = [0u8; COMPRESSED_KEY_BYTES];
    compressed[0] = if point[UNCOMPRESSED_KEY_BYTES - 1] & 1 == 1 {
        0x03
    } else {
        0x02
    };
    compressed[1..].copy_from_slice(&point[1..1 + COMPRESSED_KEY_BYTES - 1]);
    Ok(compressed)
}

/// Ricostruisce la chiave privata PKCS#8 dallo scalare dell'archivio.
///
/// Lo scalare è già convalidato da `identity`; il documento PKCS#8 vive solo
/// in memoria e non viene mai pubblicato.
fn signing_key(root: &VerifiedRoot) -> Result<Zeroizing<Vec<u8>>, ChannelError> {
    let scalar = identity::hub_key_scalar(root)?;
    let secret = p256::SecretKey::from_slice(&scalar[..]).map_err(|error| {
        ChannelError::InvalidCertificate {
            detail: format!("scalare dell'hub rifiutato: {error}"),
        }
    })?;
    let document = secret
        .to_pkcs8_der()
        .map_err(|error| ChannelError::InvalidCertificate {
            detail: format!("codifica PKCS#8 fallita: {error}"),
        })?;
    Ok(Zeroizing::new(document.as_bytes().to_vec()))
}

/// Costruisce il certificato autofirmato dell'hub.
fn generate(
    public_key: &[u8; COMPRESSED_KEY_BYTES],
    key_pkcs8: &[u8],
) -> Result<Vec<u8>, ChannelError> {
    let key_pair = KeyPair::from_pkcs8_der_and_sign_algo(
        &rustls::pki_types::PrivatePkcs8KeyDer::from(key_pkcs8),
        &rcgen::PKCS_ECDSA_P256_SHA256,
    )
    .map_err(|error| ChannelError::Tls {
        detail: format!("chiave dell'hub non utilizzabile per la firma: {error}"),
    })?;

    let mut params = CertificateParams::new(Vec::new()).map_err(|error| ChannelError::Tls {
        detail: format!("parametri del certificato rifiutati: {error}"),
    })?;
    let mut name = DistinguishedName::new();
    name.push(DnType::CommonName, "Totum Hub");
    params.distinguished_name = name;
    params.is_ca = IsCa::NoCa;
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.subject_alt_names = Vec::new();
    params.not_before = date_time_ymd(2026, 1, 1);
    params.not_after = date_time_ymd(2056, 1, 1);
    params.serial_number = Some(serial_number(public_key));

    let certificate = params
        .self_signed(&key_pair)
        .map_err(|error| ChannelError::Tls {
            detail: format!("firma del certificato fallita: {error}"),
        })?;
    Ok(certificate.der().to_vec())
}

/// Seriale positivo derivato dalla chiave pubblica.
///
/// Il seriale non identifica un'autorità: serve solo a rendere il documento
/// ben formato e stabile per la stessa chiave. Il primo bit è azzerato perché
/// l'intero DER deve restare positivo.
fn serial_number(public_key: &[u8; COMPRESSED_KEY_BYTES]) -> SerialNumber {
    let digest = Sha256::digest(public_key);
    let mut serial = [0u8; 16];
    serial.copy_from_slice(&digest[..16]);
    serial[0] &= 0x7f;
    if serial.iter().all(|byte| *byte == 0) {
        serial[15] = 1;
    }
    SerialNumber::from_slice(&serial)
}

/// Pubblica il DER con un temporaneo protetto e una sostituzione atomica.
fn publish(root: &VerifiedRoot, der: &[u8]) -> Result<(), ChannelError> {
    root.verify_path().map_err(ChannelError::Protection)?;
    let (temp, mut file) = create_temporary(root)?;
    let path = root.path().join(temp.name());
    file.write_all(der).map_err(|source| ChannelError::Write {
        action: "scrittura del certificato",
        source: crate::platform::PlatformError::io(&path, source),
    })?;
    sync_file(&file, &path).map_err(|error| ChannelError::Write {
        action: "sincronizzazione del certificato",
        source: error,
    })?;
    drop(file);
    root.replace_file(temp.name(), OsStr::new(HUB_CERT_FILE))
        .map_err(|error| ChannelError::Write {
            action: "sostituzione del certificato",
            source: error,
        })?;
    temp.keep();
    // La durabilità della voce di directory non è una condizione per usare il
    // certificato appena servito: se la piattaforma non la conferma, il DER
    // resta valido e viene riletto o riscritto al prossimo avvio.
    let _ = root.sync_directory();
    Ok(())
}
