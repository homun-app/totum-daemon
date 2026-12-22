//! Attrezzatura condivisa delle prove D12 P6: il QR riletto, il controller
//! SPAKE2+ su TCP e le derivazioni indipendenti di codici, chiavi e MAC.
//!
//! Da AD-070 [`pair_with_key`] è la cerimonia con una chiave pubblica scelta
//! da chi chiama — il telefono simulato di `support/phone.rs`, che della
//! stessa chiave deve poi presentarsi al canale TLS — e [`Exit`] dice quando il
//! controller smette di leggere: dopo l'esito, oppure subito dopo il payload,
//! come un telefono che perde l'esito del commit.
//!
//! Il file non è una prova a sé: le prove lo includono con
//! `#[path = "support/controller.rs"] mod controller;`. Il controller ripete
//! lato client la cerimonia di D12, così un'etichetta HKDF o un campo del QR
//! cambiati rompono le prove.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;

use aes_gcm::aead::consts::U12;
use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, KeyInit, Mac};
use pakery_core::crypto::CpaceGroup;
use pakery_crypto::Spake2PlusP256;
use pakery_spake2plus::{Prover, Spake2PlusCiphersuite};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use totum_daemon::pairing::ceremony::{self, PlatformRng};

type Suite = Spake2PlusP256;
type Group = <Suite as Spake2PlusCiphersuite>::Group;

const AEAD_LABEL: &[u8] = b"totum-e2/v1/pairing-channel/aead-key";
const RECOVERY_LABEL: &[u8] = b"totum-e2/v1/recovery/mac-key";
const VERIFY_LABEL: &[u8] = b"totum-e2/v1/verify/mac-key";
const RECOVERY_OUTCOME_LABEL: &[u8] = b"totum-e2/v1/recovery/outcome";
const SHORT_CODE_LABEL: &[u8] = b"totum-e2/v1/pairing/short-code";
const ID_PROVER: &[u8] = b"totum-controller";
const ID_VERIFIER: &[u8] = b"totum-hub";

/// Nome dichiarato dal controller di prova.
pub const CONTROLLER_NAME: &str = "Pixel di prova";

const RECOVERY_NONCE: [u8; 16] = [0xa7; 16];

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn decode_hex(value: &str) -> Vec<u8> {
    (0..value.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&value[index..index + 2], 16).expect("esadecimale"))
        .collect()
}

pub fn is_lower_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub fn short_code_of(challenge: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(challenge).expect("HMAC");
    mac.update(SHORT_CODE_LABEL);
    let digest = mac.finalize().into_bytes();
    let mut prefix = [0u8; 8];
    prefix.copy_from_slice(&digest[..8]);
    format!("{:06}", u64::from_be_bytes(prefix) % 1_000_000)
}

pub fn public_key(scalar_byte: u8) -> Vec<u8> {
    let mut wide = [0u8; 64];
    wide[63] = scalar_byte;
    let scalar = <Group as CpaceGroup>::scalar_from_wide_bytes(&wide).expect("scalare");
    let uncompressed = <Group as CpaceGroup>::basepoint_mul(&scalar).to_bytes();
    let mut compressed = Vec::with_capacity(33);
    compressed.push(if uncompressed[64] & 1 == 1 {
        0x03
    } else {
        0x02
    });
    compressed.extend_from_slice(&uncompressed[1..33]);
    <Group as CpaceGroup>::from_bytes(&compressed).expect("punto P-256 valido");
    compressed
}

fn aead_key(session_key: &[u8]) -> [u8; 32] {
    let hkdf = Hkdf::<Sha256>::new(None, session_key);
    let mut key = [0u8; 32];
    hkdf.expand(AEAD_LABEL, &mut key).expect("HKDF del canale");
    key
}

fn recovery_key(session_key: &[u8]) -> [u8; 32] {
    let hkdf = Hkdf::<Sha256>::new(None, session_key);
    let mut key = [0u8; 32];
    hkdf.expand(RECOVERY_LABEL, &mut key)
        .expect("HKDF di recupero");
    key
}

fn verification_code(session_key: &[u8], hub: &[u8], controller: &[u8]) -> String {
    let hkdf = Hkdf::<Sha256>::new(None, session_key);
    let mut verify_key = [0u8; 32];
    hkdf.expand(VERIFY_LABEL, &mut verify_key)
        .expect("HKDF di verifica");
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&verify_key).expect("HMAC");
    mac.update(hub);
    mac.update(controller);
    mac.update(session_key);
    let digest = mac.finalize().into_bytes();
    let offset = usize::from(digest[19] & 0x0f);
    let value = u32::from_be_bytes([
        digest[offset],
        digest[offset + 1],
        digest[offset + 2],
        digest[offset + 3],
    ]) & 0x7fff_ffff;
    format!("{:08}", value % 100_000_000)
}

fn outcome_mac(session_key: &[u8], pairing_id: &str, nonce: &str, fingerprint: &str) -> String {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&recovery_key(session_key))
        .expect("HMAC di recupero");
    mac.update(RECOVERY_OUTCOME_LABEL);
    mac.update(pairing_id.as_bytes());
    mac.update(nonce.as_bytes());
    mac.update(fingerprint.as_bytes());
    hex(&mac.finalize().into_bytes())
}

/// Campi di un URI `totum://pair/1` riletti dal parser di prova.
#[derive(Clone, Debug)]
pub struct Qr {
    pub pairing_id: String,
    pub long_code: String,
    pub salt: String,
    pub exp: u64,
    pub pin: String,
    pub name: String,
    /// La porta del canale TLS, `tls=<porta>` (D12 P7): assente col canale
    /// spento.
    pub tls: Option<u16>,
    pub addresses: Vec<String>,
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            decoded
                .push(u8::from_str_radix(&value[index + 1..index + 3], 16).expect("percentuale"));
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).expect("UTF-8")
}

pub fn parse_qr(uri: &str) -> Qr {
    let rest = uri
        .strip_prefix("totum://pair/1?")
        .expect("prefisso del QR");
    let mut pairing_id = None;
    let mut long_code = None;
    let mut salt = None;
    let mut exp = None;
    let mut pin = None;
    let mut name = None;
    let mut tls = None;
    let mut addresses = Vec::new();
    for pair in rest.split('&') {
        let (key, value) = pair.split_once('=').expect("coppia del QR");
        let value = percent_decode(value);
        match key {
            "id" => pairing_id = Some(value),
            "code" => long_code = Some(value),
            "salt" => salt = Some(value),
            "exp" => exp = Some(value.parse::<u64>().expect("scadenza")),
            "pin" => pin = Some(value),
            "name" => name = Some(value),
            "addr" => addresses.push(value),
            "tls" => tls = Some(value),
            other => panic!("campo inatteso nel QR: {other}"),
        }
    }
    // La porta del canale è canonica — cifre, nessuno zero iniziale — e sta
    // nell'intervallo del canale (D13 P1).
    let tls = tls.map(|value| {
        assert!(
            !value.is_empty() && (value.len() == 1 || !value.starts_with('0')),
            "porta del canale non canonica: {value}"
        );
        let port = value.parse::<u16>().expect("porta del canale");
        assert!((1024..=65535).contains(&port), "porta del canale: {port}");
        port
    });
    Qr {
        pairing_id: pairing_id.expect("id"),
        long_code: long_code.expect("code"),
        salt: salt.expect("salt"),
        exp: exp.expect("exp"),
        pin: pin.expect("pin"),
        name: name.expect("name"),
        tls,
        addresses,
    }
}

pub fn port_of(address: &str) -> u16 {
    let (_, port) = address.rsplit_once(':').expect("porta dell'indirizzo");
    port.parse().expect("porta numerica")
}

pub fn read_message(reader: &mut BufReader<TcpStream>, received: &mut Vec<String>) -> Value {
    let mut line = String::new();
    let read = reader.read_line(&mut line).expect("riga dal canale");
    assert!(read > 0, "canale chiuso in attesa di un messaggio");
    received.push(line.clone());
    serde_json::from_str(line.trim()).unwrap_or_else(|error| panic!("{error}: {line}"))
}

pub fn send_message(writer: &mut TcpStream, value: Value) {
    let line = value.to_string();
    writer.write_all(line.as_bytes()).expect("scrittura");
    writer.write_all(b"\n").expect("scrittura");
    writer.flush().expect("flush");
}

/// Esito verificato dal controller.
pub struct Side {
    pub pairing_id: String,
    pub code: String,
    pub fingerprint: String,
    pub nonce: String,
    pub mac: String,
    /// Il motivo di un `cancelled` ricevuto quando l'associazione era attesa
    /// (AD-070): `alreadyPaired` per la chiave di una voce attiva.
    pub cancelled: Option<String>,
}

/// Come il controller entra nella finestra: con il codice lungo del QR sulla
/// porta QR, oppure con il codice breve sulla porta manuale.
pub enum Entry {
    Qr {
        pairing_id: String,
        long_code: String,
        salt: String,
        expires_at_ms: u64,
    },
    Manual {
        short_code: String,
    },
}

impl Entry {
    pub fn from_qr(qr: &Qr) -> Self {
        Self::Qr {
            pairing_id: qr.pairing_id.clone(),
            long_code: qr.long_code.clone(),
            salt: qr.salt.clone(),
            expires_at_ms: qr.exp,
        }
    }
}

/// Quando il controller di prova smette di leggere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    /// Dopo l'esito dell'hub: `confirmed` o `cancelled`.
    Outcome,
    /// Subito dopo il payload cifrato: il telefono non riceve né il codice di
    /// verifica né l'esito del commit.
    AfterPayload,
    /// Dopo il codice di verifica: il telefono resta collegato mentre l'utente
    /// conferma sul computer, ma l'esito non lo legge — l'app chiusa o il
    /// collegamento perso nel momento sbagliato. Scarta ciò che arriva finché
    /// l'hub chiude.
    LosesOutcome,
}

/// Controller di prova sulla porta con la chiave pubblica fissa di sempre.
pub fn controller(stream: TcpStream, entry: Entry, approve: bool) -> (Side, Vec<String>) {
    pair_with_key(
        stream,
        entry,
        approve,
        &public_key(3),
        CONTROLLER_NAME,
        Exit::Outcome,
    )
}

/// Controller di prova sulla porta, con la chiave pubblica e il nome indicati:
/// verifica indipendente di codice di verifica e MAC; restituisce le righe
/// ricevute.
#[allow(clippy::too_many_arguments)]
pub fn pair_with_key(
    stream: TcpStream,
    entry: Entry,
    approve: bool,
    public_key: &[u8],
    name: &str,
    exit: Exit,
) -> (Side, Vec<String>) {
    let mut writer = stream.try_clone().expect("clone");
    let mut reader = BufReader::new(stream);
    let mut received = Vec::new();

    let (pairing_id, code_name, code_value, salt, expires_at_ms) = match entry {
        Entry::Qr {
            pairing_id,
            long_code,
            salt,
            expires_at_ms,
        } => (pairing_id, "long", long_code, salt, expires_at_ms),
        Entry::Manual { short_code } => {
            let window = read_message(&mut reader, &mut received);
            assert_eq!(window["kind"], "window");
            assert!(
                window.get("longCode").is_none() && window.get("shortCode").is_none(),
                "la porta manuale non espone i codici"
            );
            (
                window["pairingId"].as_str().expect("pairing").to_owned(),
                "short",
                short_code,
                window["salt"].as_str().expect("sale").to_owned(),
                window["expiresAtMs"].as_u64().expect("scadenza"),
            )
        }
    };
    assert!(expires_at_ms > 0);

    let password = ceremony::password_scalars(&code_value, &salt).expect("password");
    let mut rng = PlatformRng::new().expect("entropia");
    let (share_p, prover) = Prover::<Suite>::start(
        &password.w0,
        &password.w1,
        &ceremony::context(&pairing_id),
        ID_PROVER,
        ID_VERIFIER,
        &mut rng,
    )
    .expect("apertura del prover");
    send_message(
        &mut writer,
        json!({
            "schemaVersion": 1,
            "kind": "share",
            "code": code_name,
            "shareP": hex(&share_p),
        }),
    );

    let response = read_message(&mut reader, &mut received);
    assert_eq!(response["kind"], "shareV");
    let output = prover
        .finish(
            &decode_hex(response["shareV"].as_str().expect("shareV")),
            &decode_hex(response["confirmV"].as_str().expect("confirmV")),
        )
        .expect("conferma del controller");
    let session_key = output.session_key.as_bytes().to_vec();
    send_message(
        &mut writer,
        json!({
            "schemaVersion": 1,
            "kind": "confirm",
            "confirmP": hex(&output.confirm_p),
        }),
    );

    let controller_public_key = public_key.to_vec();
    let nonce = hex(&RECOVERY_NONCE);
    let fingerprint = hex(&Sha256::digest(&controller_public_key)[..8]);
    let context = ceremony::context(&pairing_id);
    let cipher = Aes256Gcm::new_from_slice(&aead_key(&session_key)).expect("chiave");
    let sealed = cipher
        .encrypt(
            &Nonce::<U12>::from([0x42; 12]),
            Payload {
                msg: json!({
                    "schemaVersion": 1,
                    "name": name,
                    "publicKey": hex(&controller_public_key),
                    "recoveryNonce": nonce,
                })
                .to_string()
                .as_bytes(),
                aad: &context,
            },
        )
        .expect("cifratura del payload");
    let mut message = vec![0x42; 12];
    message.extend_from_slice(&sealed);
    send_message(
        &mut writer,
        json!({"schemaVersion": 1, "kind": "payload", "message": hex(&message)}),
    );
    if exit == Exit::AfterPayload {
        // Il telefono se ne va prima che l'hub risponda: le righe ricevute
        // finiscono qui e l'esito — se il commit avviene — non lo raggiunge.
        drop(writer);
        drop(reader);
        return (
            Side {
                pairing_id,
                code: String::new(),
                fingerprint,
                nonce,
                mac: String::new(),
                cancelled: None,
            },
            received,
        );
    }

    let verify = read_message(&mut reader, &mut received);
    assert_eq!(verify["kind"], "verify");
    assert_eq!(verify["pairingId"], pairing_id);
    assert_eq!(verify["name"], name);
    assert_eq!(verify["fingerprint"], fingerprint);
    let hub_public_key = decode_hex(verify["hubPublicKey"].as_str().expect("chiave hub"));
    let expected_code = verification_code(&session_key, &hub_public_key, &controller_public_key);
    assert_eq!(verify["code"], expected_code);

    if exit == Exit::LosesOutcome {
        let _ = std::io::copy(&mut reader, &mut std::io::sink());
        drop(writer);
        return (
            Side {
                pairing_id,
                code: expected_code,
                fingerprint,
                nonce,
                mac: String::new(),
                cancelled: None,
            },
            received,
        );
    }

    let final_message = read_message(&mut reader, &mut received);
    if approve && final_message["kind"] == "cancelled" {
        // L'hub ha chiuso la cerimonia prima del commit: il motivo è nel
        // messaggio e il telefono lo mostra.
        return (
            Side {
                pairing_id,
                code: expected_code,
                fingerprint,
                nonce,
                mac: String::new(),
                cancelled: final_message["reason"].as_str().map(str::to_owned),
            },
            received,
        );
    }
    if approve {
        assert_eq!(final_message["kind"], "confirmed");
        assert_eq!(final_message["pairingId"], pairing_id);
        assert_eq!(final_message["state"], "confirmed");
        assert_eq!(final_message["nonce"], nonce);
        let mac = outcome_mac(&session_key, &pairing_id, &nonce, &fingerprint);
        assert_eq!(final_message["mac"], mac);
        (
            Side {
                pairing_id,
                code: expected_code,
                fingerprint,
                nonce,
                mac,
                cancelled: None,
            },
            received,
        )
    } else {
        assert_eq!(final_message["kind"], "cancelled");
        assert_eq!(final_message["reason"], "localConfirmation");
        (
            Side {
                pairing_id,
                code: expected_code,
                fingerprint,
                nonce,
                mac: String::new(),
                cancelled: Some("localConfirmation".to_owned()),
            },
            received,
        )
    }
}
