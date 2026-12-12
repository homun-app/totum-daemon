//! Vettori dorati della cerimonia SPAKE2+ per il client mobile (C1.2).
//!
//! Il test è di sola attrezzatura: non cambia il comportamento del daemon e
//! usa soltanto API pubbliche di `pairing::ceremony` e di `pakery`. Gli
//! ephemeri del prover e del verifier sono fissati da un generatore
//! deterministico, così lo scambio completo — `shareP`, `shareV`, `confirmV`,
//! `K_shared`, `confirmP` — è riproducibile e identico a quello che il client
//! Dart deve produrre. Il file `tests/fixtures/d12-pairing-vectors-v1.json`
//! contiene gli stessi valori in forma confrontabile dal client.
//!
//! La seconda prova lega le derivazioni locali al percorso reale dell'hub:
//! lo stesso prover fisso completa una cerimonia con `ceremony::start`, e le
//! chiavi derivate dal `K_shared` ottenuto sono confrontate con il codice di
//! verifica, la chiave di recupero e il canale della `Session` di produzione.
//! Il MAC dell'esito è confrontato con `pairing::commit::outcome`.
//!
//! Rigenerare il file (solo quando il protocollo cambia):
//!
//! ```text
//! cargo test -p totum-daemon --test d12_golden_vectors -- --ignored regenerate_golden_vectors
//! ```

use std::fs;
use std::path::PathBuf;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use pakery_core::crypto::CpaceGroup;
use pakery_crypto::Spake2PlusP256;
use pakery_spake2plus::{Prover, Spake2PlusCiphersuite, Verifier};
use rand_core::{Infallible, TryCryptoRng, TryRng};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use totum_daemon::pairing::ceremony::{self, CodeChoice};
use totum_daemon::pairing::{CHALLENGE_BYTES, PAIRING_ID_BYTES, Record, SALT_BYTES};

type Suite = Spake2PlusP256;
type Group = <Suite as Spake2PlusCiphersuite>::Group;
type Scalar = <Group as CpaceGroup>::Scalar;

const AEAD_LABEL: &[u8] = b"totum-e2/v1/pairing-channel/aead-key";
const RECOVERY_LABEL: &[u8] = b"totum-e2/v1/recovery/mac-key";
const VERIFY_LABEL: &[u8] = b"totum-e2/v1/verify/mac-key";
const RECOVERY_OUTCOME_LABEL: &[u8] = b"totum-e2/v1/recovery/outcome";
const ID_PROVER: &[u8] = b"totum-controller";
const ID_VERIFIER: &[u8] = b"totum-hub";
const PAIRING_ID_BYTE: u8 = 0x11;
const CHALLENGE_BYTE: u8 = 0x22;
const SALT_BYTE: u8 = 0x33;
const PROVER_EPHEMERAL_BYTE: u8 = 0x44;
const VERIFIER_EPHEMERAL_BYTE: u8 = 0x55;
const HUB_SCALAR_BYTE: u8 = 0x66;
const CONTROLLER_SCALAR_BYTE: u8 = 0x77;
const RECOVERY_NONCE_BYTE: u8 = 0x5c;
const CHANNEL_NONCE_BYTE: u8 = 0x42;
const NOW_MS: u64 = 1_000;
const DURING_MS: u64 = 2_000;
const CONTROLLER_NAME: &str = "Pixel di prova";
const PROPOSAL_ID_BYTE: u8 = 0x55;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("d12-pairing-vectors-v1.json")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn record() -> Record {
    Record::start_with(
        NOW_MS,
        [PAIRING_ID_BYTE; PAIRING_ID_BYTES],
        [CHALLENGE_BYTE; CHALLENGE_BYTES],
        [SALT_BYTE; SALT_BYTES],
    )
    .expect("record della cerimonia")
}

/// Generatore infallibile che ripete un solo byte: fissa lo scalare ephemero
/// senza attivare la feature `test-utils` di `pakery`, che resta riservata ai
/// vettori ufficiali e non entra nel grafo della daemon.
struct FixedRng {
    bytes: Vec<u8>,
    offset: usize,
}

impl FixedRng {
    fn new(byte: u8) -> Self {
        Self {
            bytes: vec![byte; 64],
            offset: 0,
        }
    }
}

impl TryRng for FixedRng {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
        let mut bytes = [0u8; 4];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
        let mut bytes = [0u8; 8];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u64::from_le_bytes(bytes))
    }

    fn try_fill_bytes(&mut self, destination: &mut [u8]) -> Result<(), Self::Error> {
        let end = self.offset + destination.len();
        assert!(end <= self.bytes.len(), "generatore della prova esaurito");
        destination.copy_from_slice(&self.bytes[self.offset..end]);
        self.offset = end;
        Ok(())
    }
}

impl TryCryptoRng for FixedRng {}

fn scalar(byte: u8) -> Scalar {
    let mut wide = [0u8; 64];
    wide[32..].fill(byte);
    <Group as CpaceGroup>::scalar_from_wide_bytes(&wide).expect("scalare P-256")
}

fn compressed_public_key(byte: u8) -> Vec<u8> {
    let uncompressed = <Group as CpaceGroup>::basepoint_mul(&scalar(byte)).to_bytes();
    let mut compressed = Vec::with_capacity(33);
    compressed.push(if uncompressed[64] & 1 == 1 {
        0x03
    } else {
        0x02
    });
    compressed.extend_from_slice(&uncompressed[1..33]);
    <Group as CpaceGroup>::from_bytes(&compressed).expect("punto P-256 compresso");
    compressed
}

fn hkdf(key: &[u8], label: &[u8], length: usize) -> Vec<u8> {
    let hkdf = Hkdf::<Sha256>::new(None, key);
    let mut output = vec![0u8; length];
    hkdf.expand(label, &mut output)
        .expect("HKDF della cerimonia");
    output
}

fn hmac(key: &[u8], message: &[u8]) -> Vec<u8> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC della prova");
    mac.update(message);
    mac.finalize().into_bytes().to_vec()
}

fn verification_code(shared: &[u8], hub_key: &[u8], controller_key: &[u8]) -> String {
    let verify_key = hkdf(shared, VERIFY_LABEL, 32);
    let mut message = Vec::new();
    message.extend_from_slice(hub_key);
    message.extend_from_slice(controller_key);
    message.extend_from_slice(shared);
    let digest = hmac(&verify_key, &message);
    let offset = usize::from(digest[19] & 0x0f);
    let value = u32::from_be_bytes([
        digest[offset],
        digest[offset + 1],
        digest[offset + 2],
        digest[offset + 3],
    ]) & 0x7fff_ffff;
    format!("{:08}", value % 100_000_000)
}

fn recovery_mac(shared: &[u8], pairing_id: &str, nonce_hex: &str, fingerprint: &str) -> String {
    let recovery_key = hkdf(shared, RECOVERY_LABEL, 32);
    let mut message = Vec::new();
    message.extend_from_slice(RECOVERY_OUTCOME_LABEL);
    message.extend_from_slice(pairing_id.as_bytes());
    message.extend_from_slice(nonce_hex.as_bytes());
    message.extend_from_slice(fingerprint.as_bytes());
    hex(&hmac(&recovery_key, &message))
}

fn payload(controller_key: &[u8], nonce_hex: &str) -> Vec<u8> {
    format!(
        "{{\"schemaVersion\":1,\"name\":\"{CONTROLLER_NAME}\",\"publicKey\":\"{}\",\"recoveryNonce\":\"{nonce_hex}\"}}",
        hex(controller_key)
    )
    .into_bytes()
}

fn encrypt(shared: &[u8], aad: &[u8], nonce: &[u8; 12], plaintext: &[u8]) -> Vec<u8> {
    let key = hkdf(shared, AEAD_LABEL, 32);
    let cipher = Aes256Gcm::new_from_slice(&key).expect("chiave del canale");
    let sealed = cipher
        .encrypt(
            &Nonce::from(*nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .expect("cifratura del canale");
    let mut message = nonce.to_vec();
    message.extend_from_slice(&sealed);
    message
}

fn decrypt(shared: &[u8], aad: &[u8], message: &[u8]) -> Vec<u8> {
    let key = hkdf(shared, AEAD_LABEL, 32);
    let (nonce, sealed) = message.split_at(12);
    let nonce: [u8; 12] = nonce.try_into().expect("nonce del canale");
    let cipher = Aes256Gcm::new_from_slice(&key).expect("chiave del canale");
    cipher
        .decrypt(&Nonce::from(nonce), Payload { msg: sealed, aad })
        .expect("decifratura del canale")
}

struct Exchange {
    share_p: Vec<u8>,
    share_v: Vec<u8>,
    confirm_v: Vec<u8>,
    confirm_p: Vec<u8>,
    shared: Vec<u8>,
}

fn fixed_exchange(record: &Record, choice: CodeChoice) -> Exchange {
    let codes = ceremony::codes(record).expect("codici");
    let password =
        ceremony::password_scalars(codes.choose(choice), record.salt()).expect("password PAKE");
    let context = ceremony::context(record.pairing_id());
    let (share_p, prover) = Prover::<Suite>::start(
        &password.w0,
        &password.w1,
        &context,
        ID_PROVER,
        ID_VERIFIER,
        &mut FixedRng::new(PROVER_EPHEMERAL_BYTE),
    )
    .expect("prover fisso");
    let verifier_record = ceremony::verifier_record(&password);
    let (share_v, confirm_v, verifier) = Verifier::<Suite>::start(
        &share_p,
        &password.w0,
        &verifier_record,
        &context,
        ID_PROVER,
        ID_VERIFIER,
        &mut FixedRng::new(VERIFIER_EPHEMERAL_BYTE),
    )
    .expect("verifier fisso");
    let output = prover
        .finish(&share_v, &confirm_v)
        .expect("conferma del prover");
    let shared = output.session_key.as_bytes().to_vec();
    let confirm_p = output.confirm_p.clone();
    let verifier_output = verifier.finish(&confirm_p).expect("conferma del verifier");
    assert_eq!(
        verifier_output.session_key.as_bytes(),
        shared.as_slice(),
        "prover e verifier devono derivare lo stesso K_shared"
    );
    assert_eq!(share_p.len(), 65, "shareP non compressa");
    assert_eq!(share_v.len(), 65, "shareV non compressa");
    assert_eq!(confirm_v.len(), 32);
    assert_eq!(confirm_p.len(), 32);
    assert_eq!(shared.len(), 32);
    Exchange {
        share_p,
        share_v,
        confirm_v,
        confirm_p,
        shared,
    }
}

#[allow(clippy::too_many_lines)]
fn vectors() -> Value {
    let record = record();
    let codes = ceremony::codes(&record).expect("codici");
    let long_spans =
        ceremony::password_scalars(codes.long(), record.salt()).expect("password del codice lungo");
    let short_spans = ceremony::password_scalars(codes.short(), record.salt())
        .expect("password del codice breve");
    let exchange = fixed_exchange(&record, CodeChoice::Long);
    let context = ceremony::context(record.pairing_id());
    let hub_key = compressed_public_key(HUB_SCALAR_BYTE);
    let controller_key = compressed_public_key(CONTROLLER_SCALAR_BYTE);
    let nonce_hex = hex(&[RECOVERY_NONCE_BYTE; 16]);
    let payload = payload(&controller_key, &nonce_hex);
    let channel_nonce = [CHANNEL_NONCE_BYTE; 12];
    let ciphertext = encrypt(&exchange.shared, &context, &channel_nonce, &payload);
    let fingerprint = hex(&Sha256::digest(&controller_key)[..8]);
    let code = verification_code(&exchange.shared, &hub_key, &controller_key);
    assert_eq!(code.len(), 8);
    assert!(code.bytes().all(|byte| byte.is_ascii_digit()));
    assert_eq!(fingerprint.len(), 16);
    assert_ne!(
        long_spans.w0.to_bytes(),
        short_spans.w0.to_bytes(),
        "i due codici devono derivare password diverse"
    );

    json!({
        "schemaVersion": 1,
        "description": "Vettori sintetici della cerimonia SPAKE2+ P-256 di D12 per il client C1.2. Nessuna chiave reale.",
        "inputs": {
            "nowMs": NOW_MS,
            "pairingId": record.pairing_id(),
            "challenge": record.challenge(),
            "salt": record.salt(),
            "codeChoice": "long",
            "codes": {
                "long": codes.long(),
                "short": codes.short(),
            },
            "context": String::from_utf8(context).expect("contesto UTF-8"),
            "proverEphemeral": hex(&[PROVER_EPHEMERAL_BYTE; 32]),
            "verifierEphemeral": hex(&[VERIFIER_EPHEMERAL_BYTE; 32]),
            "hubPublicKey": hex(&hub_key),
            "controllerPublicKey": hex(&controller_key),
            "controllerName": CONTROLLER_NAME,
            "recoveryNonce": nonce_hex,
            "channelNonce": hex(&channel_nonce),
            "payload": String::from_utf8(payload).expect("payload UTF-8"),
        },
        "passwords": {
            "long": {
                "code": codes.long(),
                "w0": hex(&long_spans.w0.to_bytes()),
                "w1": hex(&long_spans.w1.to_bytes()),
                "verifierRecord": hex(&ceremony::verifier_record(&long_spans)),
            },
            "short": {
                "code": codes.short(),
                "w0": hex(&short_spans.w0.to_bytes()),
                "w1": hex(&short_spans.w1.to_bytes()),
                "verifierRecord": hex(&ceremony::verifier_record(&short_spans)),
            },
        },
        "ceremony": {
            "shareP": hex(&exchange.share_p),
            "shareV": hex(&exchange.share_v),
            "confirmV": hex(&exchange.confirm_v),
            "confirmP": hex(&exchange.confirm_p),
            "sharedKey": hex(&exchange.shared),
            "channelKey": hex(&hkdf(&exchange.shared, AEAD_LABEL, 32)),
            "recoveryKey": hex(&hkdf(&exchange.shared, RECOVERY_LABEL, 32)),
            "verificationKey": hex(&hkdf(&exchange.shared, VERIFY_LABEL, 32)),
            "verificationCode": code,
            "controllerFingerprint": fingerprint,
            "recoveryMac": recovery_mac(
                &exchange.shared,
                record.pairing_id(),
                &nonce_hex,
                &fingerprint,
            ),
        },
        "channel": {
            "aad": String::from_utf8(ceremony::context(record.pairing_id())).expect("AAD UTF-8"),
            "ciphertext": hex(&ciphertext),
        },
    })
}

#[test]
fn the_committed_vectors_match_the_ceremony() {
    let path = fixture_path();
    let text = fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "vettore dorato mancante in {}: {error}; rigenerarlo con `cargo test -p totum-daemon --test d12_golden_vectors -- --ignored regenerate_golden_vectors`",
            path.display()
        )
    });
    let committed: Value = serde_json::from_str(&text).expect("vettore dorato JSON");
    assert_eq!(
        committed,
        vectors(),
        "il vettore dorato è cambiato: verificare se il protocollo è cambiato o rigenerarlo"
    );
}

#[test]
#[ignore = "scrive il vettore dorato: eseguire soltanto per rigenerarlo"]
fn regenerate_golden_vectors() {
    let path = fixture_path();
    fs::create_dir_all(path.parent().expect("cartella del vettore")).expect("cartella");
    let text = serde_json::to_string_pretty(&vectors()).expect("vettore JSON");
    fs::write(&path, format!("{text}\n")).expect("scrittura del vettore");
    println!("{}", path.display());
}

/// Le derivazioni locali del client devono coincidere con la `Session` di
/// produzione quando lo stesso prover fisso completa una cerimonia reale.
#[test]
fn the_fixed_prover_completes_the_real_hub_ceremony() {
    let mut record = record();
    let codes = ceremony::codes(&record).expect("codici");
    let password = ceremony::password_scalars(codes.long(), record.salt()).expect("password PAKE");
    let context = ceremony::context(record.pairing_id());
    let (share_p, prover) = Prover::<Suite>::start(
        &password.w0,
        &password.w1,
        &context,
        ID_PROVER,
        ID_VERIFIER,
        &mut FixedRng::new(PROVER_EPHEMERAL_BYTE),
    )
    .expect("prover fisso");
    let (response, waiting) =
        ceremony::start(&mut record, DURING_MS, CodeChoice::Long, &share_p).expect("hub reale");
    let output = prover
        .finish(&response.share_v, &response.confirm_v)
        .expect("conferma del prover");
    let shared = output.session_key.as_bytes().to_vec();
    let confirm_p = output.confirm_p.clone();
    let session = waiting.finish(&confirm_p).expect("conferma dell'hub");

    let hub_key = compressed_public_key(HUB_SCALAR_BYTE);
    let controller_key = compressed_public_key(CONTROLLER_SCALAR_BYTE);
    assert_eq!(
        session
            .verification_code(&hub_key, &controller_key)
            .expect("codice dell'hub"),
        verification_code(&shared, &hub_key, &controller_key)
    );
    assert_eq!(
        session.recovery_key(),
        hkdf(&shared, RECOVERY_LABEL, 32).as_slice()
    );
    let reply = session
        .encrypt(&[0x07; 12], b"pairing accepted")
        .expect("risposta dell'hub");
    assert_eq!(
        decrypt(&shared, &context, &reply),
        b"pairing accepted".to_vec()
    );

    let nonce_hex = hex(&[RECOVERY_NONCE_BYTE; 16]);
    let message = encrypt(
        &shared,
        &context,
        &[CHANNEL_NONCE_BYTE; 12],
        &payload(&controller_key, &nonce_hex),
    );
    let description = session.open(&message).expect("descrizione del controller");
    record
        .propose(
            DURING_MS + 1,
            description.proposal([PROPOSAL_ID_BYTE; PAIRING_ID_BYTES]),
        )
        .expect("proposta del controller");
    let outcome = totum_daemon::pairing::commit::outcome(&record, &session, &description)
        .expect("esito di produzione");
    assert_eq!(
        outcome.mac,
        recovery_mac(
            &shared,
            record.pairing_id(),
            &nonce_hex,
            &description.fingerprint()
        )
    );
}
