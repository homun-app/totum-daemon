//! Archivio della chiave dell'hub (`keys.json`, D11).
//!
//! Il documento è `{"schemaVersion":1,"hubKey":"<64 cifre esadecimali>"}`: la
//! chiave è uno scalare P-256 di 32 byte in forma big-endian, con
//! `1 <= k < n`. Il file non contiene altro, non definisce un keystore e non
//! è protetto dal sistema operativo oltre alla modalità 0600 dell'account:
//! la protezione è dichiarata **ridotta** e non viene presentata come
//! equivalente a una chiave hardware.
//!
//! Regole:
//!
//! - la chiave si genera soltanto dalla sorgente di entropia del sistema
//!   ([`platform::random_bytes`](crate::platform::random_bytes)); una sorgente
//!   non disponibile è un errore, mai un valore predefinito o derivato;
//! - il campionamento è a reiezione: un candidato nullo o `>= n` viene
//!   scartato, senza riduzioni modulo che introdurrebbero bias;
//! - un archivio è riconosciuto soltanto dall'esito dedicato
//!   [`PlatformError::FileAbsent`]; un file malformato, con cifre maiuscole,
//!   con campi sconosciuti, con uno scalare fuori intervallo o con protezioni
//!   errate è inutilizzabile e non viene rigenerato;
//! - l'impronta è `SHA-256(k)[..8]` in esadecimale minuscolo: identifica la
//!   chiave locale e non è un segreto, ma non è una prova di possesso.

use std::path::{Path, PathBuf};

use pakery_core::crypto::CpaceGroup;
use pakery_crypto::P256Group;
use sha2::{Digest, Sha256};

use crate::platform::VerifiedRoot;

use super::IdentityError;
use super::document;

/// Nome del file dell'archivio delle chiavi.
pub const KEY_ARCHIVE_FILE: &str = "keys.json";
/// Versione dello schema compresa.
pub const KEY_ARCHIVE_SCHEMA_VERSION: u64 = 1;
/// Lunghezza dello scalare in byte.
pub const HUB_KEY_BYTES: usize = 32;
/// Lunghezza della chiave pubblica compressa in byte.
pub const HUB_PUBLIC_KEY_BYTES: usize = 33;
/// Lunghezza del campo `hubKey` in caratteri esadecimali.
const HUB_KEY_HEX_LEN: usize = 2 * HUB_KEY_BYTES;
/// Byte dell'impronta: i primi otto del digest SHA-256.
pub const FINGERPRINT_BYTES: usize = 8;
/// Tentativi massimi di campionamento a reiezione.
const MAX_GENERATION_ATTEMPTS: u32 = 128;

/// Ordine della curva P-256 (`secp256r1`), big-endian.
///
/// Uno scalare valido è maggiore di zero e strettamente minore di questo
/// valore. La costante è quella pubblicata in SEC 2, sezione 2.4.2.
const P256_ORDER: [u8; HUB_KEY_BYTES] = [
    0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xbc, 0xe6, 0xfa, 0xad, 0xa7, 0x17, 0x9e, 0x84, 0xf3, 0xb9, 0xca, 0xc2, 0xfc, 0x63, 0x25, 0x51,
];

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyDocument {
    #[serde(rename = "schemaVersion")]
    _schema_version: u64,
    #[serde(rename = "hubKey")]
    hub_key: String,
}

#[derive(serde::Serialize)]
struct OutgoingKey {
    #[serde(rename = "schemaVersion")]
    schema_version: u64,
    #[serde(rename = "hubKey")]
    hub_key: String,
}

/// Osserva l'archivio senza modificare nulla.
pub(super) fn observe(root: &VerifiedRoot) -> super::ArchiveObservation {
    let path = root.path().join(KEY_ARCHIVE_FILE);
    let bytes = match super::read_bounded(root, KEY_ARCHIVE_FILE) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return super::ArchiveObservation::Absent,
        Err(error) => return super::ArchiveObservation::Unusable(error),
    };
    match parse(&bytes, &path) {
        Ok(scalar) => super::ArchiveObservation::Valid {
            fingerprint: fingerprint(&scalar),
        },
        Err(error) => super::ArchiveObservation::Unusable(error),
    }
}

/// Scalare dell'hub dalla radice verificata.
///
/// Il file assente non viene creato: la chiave appartiene all'inizializzazione
/// dell'identità, non alla lettura. Un documento inutilizzabile è un errore e
/// non viene rigenerato.
pub(super) fn scalar(root: &VerifiedRoot) -> Result<[u8; HUB_KEY_BYTES], IdentityError> {
    let path = root.path().join(KEY_ARCHIVE_FILE);
    let Some(bytes) = super::read_bounded(root, KEY_ARCHIVE_FILE)? else {
        return Err(IdentityError::MissingKeyArchive { path });
    };
    parse(&bytes, &path)
}

/// Chiave pubblica compressa SEC1 della chiave dell'hub.
///
/// Lo scalare è già convalidato; la moltiplicazione per il punto base non
/// può fallire su un punto del gruppo e un esito impossibile è un errore
/// interno, mai un valore predefinito.
pub(super) fn public_key(
    scalar: &[u8; HUB_KEY_BYTES],
) -> Result<[u8; HUB_PUBLIC_KEY_BYTES], IdentityError> {
    let mut wide = [0u8; 64];
    wide[HUB_KEY_BYTES..].copy_from_slice(scalar);
    let scalar = <P256Group as CpaceGroup>::scalar_from_wide_bytes(&wide).map_err(|error| {
        IdentityError::InvalidDocument {
            path: PathBuf::from(KEY_ARCHIVE_FILE),
            detail: format!("scalare dell'hub rifiutato: {error}"),
        }
    })?;
    let point = <P256Group as CpaceGroup>::basepoint_mul(&scalar).to_bytes();
    let mut compressed = [0u8; HUB_PUBLIC_KEY_BYTES];
    compressed[0] = if point[64] & 1 == 1 { 0x03 } else { 0x02 };
    compressed[1..].copy_from_slice(&point[1..33]);
    Ok(compressed)
}

/// Interpreta il documento e restituisce lo scalare.
fn parse(bytes: &[u8], path: &Path) -> Result<[u8; HUB_KEY_BYTES], IdentityError> {
    if !document::is_object(bytes) {
        return Err(IdentityError::InvalidDocument {
            path: path.to_path_buf(),
            detail: "atteso un oggetto JSON in posizione di documento".to_owned(),
        });
    }
    let Some(version) = document::schema_version(bytes) else {
        return Err(IdentityError::InvalidDocument {
            path: path.to_path_buf(),
            detail: "intestazione schemaVersion non valida".to_owned(),
        });
    };
    if version != KEY_ARCHIVE_SCHEMA_VERSION {
        return Err(IdentityError::UnsupportedSchema {
            path: path.to_path_buf(),
            schema_version: version,
        });
    }
    let document: KeyDocument =
        serde_json::from_slice(bytes).map_err(|error| IdentityError::InvalidDocument {
            path: path.to_path_buf(),
            detail: error.to_string(),
        })?;
    let scalar = decode_key(&document.hub_key).ok_or_else(|| IdentityError::InvalidDocument {
        path: path.to_path_buf(),
        detail: format!(
            "hubKey non è {HUB_KEY_HEX_LEN} cifre esadecimali minuscole che rappresentano \
             uno scalare P-256 diverso da zero e minore dell'ordine"
        ),
    })?;
    Ok(scalar)
}

/// Decodifica `hubKey` e impone l'intervallo dello scalare.
fn decode_key(value: &str) -> Option<[u8; HUB_KEY_BYTES]> {
    if value.len() != HUB_KEY_HEX_LEN {
        return None;
    }
    let mut scalar = [0u8; HUB_KEY_BYTES];
    let bytes = value.as_bytes();
    for (index, pair) in bytes.chunks_exact(2).enumerate() {
        let high = lowercase_hex(pair[0])?;
        let low = lowercase_hex(pair[1])?;
        scalar[index] = (high << 4) | low;
    }
    if is_scalar(&scalar) {
        Some(scalar)
    } else {
        None
    }
}

fn lowercase_hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

/// Indica se i byte rappresentano uno scalare P-256 valido.
fn is_scalar(scalar: &[u8; HUB_KEY_BYTES]) -> bool {
    if scalar.iter().all(|byte| *byte == 0) {
        return false;
    }
    scalar < &P256_ORDER
}

/// Genera uno scalare P-256 valido con campionamento a reiezione.
pub(super) fn generate() -> Result<[u8; HUB_KEY_BYTES], IdentityError> {
    let mut candidate = [0u8; HUB_KEY_BYTES];
    for _ in 0..MAX_GENERATION_ATTEMPTS {
        crate::platform::random_bytes(&mut candidate).map_err(IdentityError::Entropy)?;
        if is_scalar(&candidate) {
            return Ok(candidate);
        }
    }
    Err(IdentityError::EntropyExhausted {
        attempts: MAX_GENERATION_ATTEMPTS,
    })
}

/// Impronta locale: i primi [`FINGERPRINT_BYTES`] byte di `SHA-256(k)`.
pub(super) fn fingerprint(scalar: &[u8; HUB_KEY_BYTES]) -> [u8; FINGERPRINT_BYTES] {
    let digest = Sha256::digest(scalar);
    let mut fingerprint = [0u8; FINGERPRINT_BYTES];
    fingerprint.copy_from_slice(&digest[..FINGERPRINT_BYTES]);
    fingerprint
}

/// Codifica l'impronta in esadecimale minuscolo.
pub fn fingerprint_hex(fingerprint: &[u8; FINGERPRINT_BYTES]) -> String {
    hex_lower(fingerprint)
}

/// Serializza il documento dell'archivio.
pub(super) fn serialize(scalar: &[u8; HUB_KEY_BYTES]) -> Result<Vec<u8>, IdentityError> {
    let document = OutgoingKey {
        schema_version: KEY_ARCHIVE_SCHEMA_VERSION,
        hub_key: hex_lower(scalar),
    };
    serde_json::to_vec(&document)
        .map(|mut bytes| {
            bytes.push(b'\n');
            bytes
        })
        .map_err(|error| IdentityError::Serialize {
            detail: error.to_string(),
        })
}

fn hex_lower(value: &[u8]) -> String {
    let mut text = String::with_capacity(2 * value.len());
    for byte in value {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_curve_order_is_the_published_constant() {
        // Una costante troncata o sbagliata accetterebbe scalari non validi.
        assert_eq!(P256_ORDER.len(), 32);
        assert_eq!(P256_ORDER[0], 0xff);
        assert_eq!(P256_ORDER[31], 0x51);
        assert!(!is_scalar(&P256_ORDER));
    }

    #[test]
    fn only_lowercase_hex_scalars_in_range_are_accepted() {
        assert!(decode_key(&"11".repeat(32)).is_some());
        assert!(
            decode_key(&"AA".repeat(32)).is_none(),
            "maiuscole rifiutate"
        );
        assert!(decode_key(&"00".repeat(32)).is_none(), "zero rifiutato");
        assert!(decode_key(&"0".repeat(63)).is_none(), "lunghezza errata");
        let mut over = P256_ORDER;
        // `n + 1` non è uno scalare.
        over[31] = 0x52;
        assert!(!is_scalar(&over));
    }

    #[test]
    fn fingerprint_is_the_first_eight_bytes_of_sha256() {
        let scalar = [0x11u8; 32];
        let digest = Sha256::digest(scalar);
        let expected: [u8; 8] = digest[..8].try_into().expect("otto byte");
        assert_eq!(fingerprint(&scalar), expected);
        assert_eq!(fingerprint_hex(&expected).len(), 16);
    }

    #[test]
    fn duplicate_and_unknown_fields_are_refused() {
        let key = "11".repeat(32);
        let other = "22".repeat(32);
        for text in [
            format!(r#"{{"schemaVersion":1,"hubKey":"{key}","hubKey":"{other}"}}"#),
            format!(r#"{{"schemaVersion":1,"schemaVersion":1,"hubKey":"{key}"}}"#),
            format!(r#"{{"schemaVersion":1,"hubKey":"{key}","extra":true}}"#),
        ] {
            assert!(
                parse(text.as_bytes(), Path::new("keys.json")).is_err(),
                "documento accettato: {text}"
            );
        }
    }

    #[test]
    fn generated_keys_are_valid_and_round_trip() {
        let scalar = generate().expect("entropia disponibile");
        assert!(is_scalar(&scalar));
        let bytes = serialize(&scalar).expect("serializzazione");
        let parsed = parse(&bytes, Path::new("keys.json")).expect("parsing");
        assert_eq!(parsed, scalar);
    }
}
