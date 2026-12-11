//! Prove d'integrazione della cerimonia SPAKE2+ (D12 P2).
//!
//! L'hub è il modulo `pairing::ceremony`; il controller è simulato con
//! `pakery_spake2plus::Prover` e con una derivazione indipendente delle chiavi
//! del canale e del codice di verifica, scritta qui come la scriverebbe un
//! client: le etichette HKDF e il troncamento RFC 4226 §5.3 sono ripetuti, non
//! importati dal modulo sotto prova, così un'etichetta cambiata rompe la prova.
//! Non c'è trasporto, né file, né stato condiviso: solo memoria.

use aes_gcm::aead::consts::U12;
use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, KeyInit, Mac};
use pakery_core::crypto::CpaceGroup;
use pakery_crypto::Spake2PlusP256;
use pakery_spake2plus::{Prover, ProverState, Spake2PlusCiphersuite};
use serde_json::json;
use sha2::{Digest, Sha256};
use totum_daemon::pairing::ceremony::{
    self, CeremonyError, CodeChoice, LONG_CODE_CHARS, PlatformRng, SHORT_CODE_DIGITS,
};
use totum_daemon::pairing::{PAIRING_ID_BYTES, Record, State, TTL_MS};

type Suite = Spake2PlusP256;
type Group = <Suite as Spake2PlusCiphersuite>::Group;

const AEAD_LABEL: &[u8] = b"totum-e2/v1/pairing-channel/aead-key";
const VERIFY_LABEL: &[u8] = b"totum-e2/v1/verify/mac-key";
const ID_PROVER: &[u8] = b"totum-controller";
const ID_VERIFIER: &[u8] = b"totum-hub";

const NOW: u64 = 1_000;
const DURING: u64 = 2_000;

fn public_key(scalar_byte: u8) -> Vec<u8> {
    let mut wide = [0u8; 64];
    wide[63] = scalar_byte;
    let scalar = <Group as CpaceGroup>::scalar_from_wide_bytes(&wide).expect("scalare del gruppo");
    let uncompressed = <Group as CpaceGroup>::basepoint_mul(&scalar).to_bytes();
    let mut compressed = Vec::with_capacity(33);
    compressed.push(if uncompressed[64] & 1 == 1 {
        0x03
    } else {
        0x02
    });
    compressed.extend_from_slice(&uncompressed[1..33]);
    assert_eq!(compressed.len(), 33);
    <Group as CpaceGroup>::from_bytes(&compressed).expect("punto P-256 valido");
    compressed
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn controller_start(
    record: &Record,
    choice: CodeChoice,
) -> Result<(Vec<u8>, ProverState<Suite>), CeremonyError> {
    let codes = ceremony::codes(record)?;
    let password = ceremony::password_scalars(codes.choose(choice), record.salt())?;
    let mut rng = PlatformRng::new()?;
    Prover::<Suite>::start(
        &password.w0,
        &password.w1,
        &ceremony::context(record.pairing_id()),
        ID_PROVER,
        ID_VERIFIER,
        &mut rng,
    )
    .map_err(|error| CeremonyError::Protocol {
        detail: error.to_string(),
    })
}

fn controller_aead_key(session_key: &[u8]) -> [u8; 32] {
    let hkdf = Hkdf::<Sha256>::new(None, session_key);
    let mut key = [0u8; 32];
    hkdf.expand(AEAD_LABEL, &mut key).expect("HKDF del canale");
    key
}

fn controller_encrypt(key: &[u8; 32], aad: &[u8], nonce: &[u8; 12], plaintext: &[u8]) -> Vec<u8> {
    let cipher = Aes256Gcm::new_from_slice(key).expect("chiave del canale");
    let sealed = cipher
        .encrypt(
            &Nonce::<U12>::from(*nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .expect("cifratura del controller");
    let mut message = nonce.to_vec();
    message.extend_from_slice(&sealed);
    message
}

fn controller_decrypt(
    key: &[u8; 32],
    aad: &[u8],
    message: &[u8],
) -> Result<Vec<u8>, CeremonyError> {
    let (nonce, sealed) = message.split_at(12);
    let nonce: [u8; 12] = nonce.try_into().expect("nonce del canale");
    let cipher = Aes256Gcm::new_from_slice(key).expect("chiave del canale");
    cipher
        .decrypt(&Nonce::<U12>::from(nonce), Payload { msg: sealed, aad })
        .map_err(|_| CeremonyError::Channel {
            detail: "decifratura del controller fallita".to_owned(),
        })
}

fn controller_verification_code(session_key: &[u8], hub: &[u8], controller: &[u8]) -> String {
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

/// Porta a termine lo scambio e restituisce la sessione dell'hub e la chiave
/// di sessione vista dal controller.
fn complete(
    record: &mut Record,
    choice: CodeChoice,
) -> (ceremony::Session, Vec<u8>, Vec<u8>, String) {
    let (share_p, prover) = controller_start(record, choice).expect("apertura del controller");
    let (response, waiting) =
        ceremony::start(record, DURING, choice, &share_p).expect("apertura dell'hub");
    let output = prover
        .finish(&response.share_v, &response.confirm_v)
        .expect("conferma del controller");
    let controller_session_key = output.session_key.as_bytes().to_vec();
    let session = waiting
        .finish(&output.confirm_p)
        .expect("conferma dell'hub");
    let session_key_hex = hex(&controller_session_key);
    (session, controller_session_key, share_p, session_key_hex)
}

fn payload(name: &str, key: &[u8]) -> Vec<u8> {
    json!({
        "schemaVersion": 1,
        "name": name,
        "publicKey": hex(key),
        "recoveryNonce": "5c".repeat(16),
    })
    .to_string()
    .into_bytes()
}

#[test]
fn long_code_ceremony_establishes_the_channel_and_equal_verification_codes() {
    let mut record = Record::start(NOW).expect("finestra");
    let codes = ceremony::codes(&record).expect("codici");
    assert_eq!(codes.long(), record.challenge());
    assert_eq!(codes.long().len(), LONG_CODE_CHARS);
    assert_eq!(codes.short().len(), SHORT_CODE_DIGITS);

    let controller_key = public_key(1);
    let hub_key = public_key(7);
    let (session, controller_session_key, _share_p, _) = complete(&mut record, CodeChoice::Long);

    let context = ceremony::context(record.pairing_id());
    let controller_channel = controller_aead_key(&controller_session_key);

    let message = controller_encrypt(
        &controller_channel,
        &context,
        &[0x42; 12],
        &payload("Pixel di prova", &controller_key),
    );
    let description = session.open(&message).expect("descrizione del controller");
    assert_eq!(description.name(), "Pixel di prova");
    assert_eq!(description.public_key(), controller_key.as_slice());
    assert_eq!(description.recovery_nonce(), [0x5c; 16]);

    let reply = session
        .encrypt(&[0x07; 12], b"pairing accepted")
        .expect("risposta dell'hub");
    assert_eq!(
        controller_decrypt(&controller_channel, &context, &reply).expect("risposta del controller"),
        b"pairing accepted"
    );

    let hub_code = session
        .verification_code(&hub_key, &controller_key)
        .expect("codice dell'hub");
    let controller_code =
        controller_verification_code(&controller_session_key, &hub_key, &controller_key);
    assert_eq!(hub_code, controller_code);
    assert_eq!(hub_code.len(), 8);
    assert!(hub_code.bytes().all(|byte| byte.is_ascii_digit()));

    let fingerprint = description.fingerprint();
    assert_eq!(fingerprint.len(), 16);
    assert!(fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let proposal = description.proposal([0x55; PAIRING_ID_BYTES]);
    assert_eq!(proposal.name, "Pixel di prova");
    assert_eq!(proposal.fingerprint, fingerprint);
    assert_eq!(proposal.id, "55".repeat(PAIRING_ID_BYTES));
    record.propose(DURING + 1, proposal).expect("proposta");
    assert_eq!(record.state(), State::Proposed);
}

#[test]
fn short_code_ceremony_uses_the_code_read_from_the_screen() {
    let mut record = Record::start(NOW).expect("finestra");
    let codes = ceremony::codes(&record).expect("codici");
    assert_eq!(codes.short().len(), SHORT_CODE_DIGITS);
    let (session, controller_session_key, _, _) = complete(&mut record, CodeChoice::Short);
    let hub_code = session
        .verification_code(&public_key(2), &public_key(3))
        .expect("codice");
    assert_eq!(
        hub_code,
        controller_verification_code(&controller_session_key, &public_key(2), &public_key(3))
    );
}

#[test]
fn a_controller_using_the_other_code_cannot_confirm() {
    let mut record = Record::start(NOW).expect("finestra");
    let (share_p, prover) = controller_start(&record, CodeChoice::Short).expect("controller");
    let (response, _waiting) =
        ceremony::start(&mut record, DURING, CodeChoice::Long, &share_p).expect("hub");
    let result = prover.finish(&response.share_v, &response.confirm_v);
    assert!(result.is_err(), "codice diverso accettato");
    record.refuse(DURING + 1).expect("tentativo contato");
    assert_eq!(record.attempts(), 1);
    assert_eq!(record.state(), State::Open);
}

#[test]
fn a_tampered_confirmation_is_rejected_and_counted() {
    let mut record = Record::start(NOW).expect("finestra");
    let (share_p, prover) = controller_start(&record, CodeChoice::Long).expect("controller");
    let (response, waiting) =
        ceremony::start(&mut record, DURING, CodeChoice::Long, &share_p).expect("hub");
    let output = prover
        .finish(&response.share_v, &response.confirm_v)
        .expect("controller");
    let mut confirm_p = output.confirm_p.clone();
    confirm_p[0] ^= 0x01;
    let error = waiting.finish(&confirm_p).expect_err("conferma alterata");
    assert!(matches!(error, CeremonyError::ConfirmationFailed));
    record.refuse(DURING + 1).expect("tentativo contato");
    assert_eq!(record.attempts(), 1);
}

#[test]
fn the_channel_rejects_tampered_messages_and_foreign_pairings() {
    let mut first = Record::start(NOW).expect("prima finestra");
    let (first_session, first_key, _, _) = complete(&mut first, CodeChoice::Long);
    let first_context = ceremony::context(first.pairing_id());

    let mut second = Record::start(NOW).expect("seconda finestra");
    let (_second_session, second_key, _, _) = complete(&mut second, CodeChoice::Long);
    let second_context = ceremony::context(second.pairing_id());
    assert_ne!(first_context, second_context);

    let controller_key = public_key(4);
    let controller_channel = controller_aead_key(&first_key);

    let mut message = controller_encrypt(
        &controller_channel,
        &first_context,
        &[0x11; 12],
        &payload("Pixel", &controller_key),
    );
    let last = message.len() - 1;
    message[last] ^= 0x80;
    assert!(matches!(
        first_session.open(&message),
        Err(CeremonyError::Channel { .. })
    ));

    let foreign = controller_encrypt(
        &controller_aead_key(&second_key),
        &second_context,
        &[0x12; 12],
        &payload("Pixel", &controller_key),
    );
    assert!(matches!(
        first_session.open(&foreign),
        Err(CeremonyError::Channel { .. })
    ));
}

#[test]
fn the_payload_must_be_canonical_and_on_curve() {
    let mut record = Record::start(NOW).expect("finestra");
    let (session, session_key, _, _) = complete(&mut record, CodeChoice::Long);
    let context = ceremony::context(record.pairing_id());
    let channel = controller_aead_key(&session_key);

    let nonce = "5c".repeat(16);
    let documents: Vec<Vec<u8>> = vec![
        json!({
            "schemaVersion": 2,
            "name": "Pixel",
            "publicKey": hex(&public_key(5)),
            "recoveryNonce": nonce,
        })
        .to_string()
        .into_bytes(),
        json!({"schemaVersion": 1, "name": "", "publicKey": hex(&public_key(5)), "recoveryNonce": nonce})
            .to_string()
            .into_bytes(),
        json!({"schemaVersion": 1, "name": "a\nb", "publicKey": hex(&public_key(5)), "recoveryNonce": nonce})
            .to_string()
            .into_bytes(),
        json!({"schemaVersion": 1, "name": "x".repeat(65), "publicKey": hex(&public_key(5)), "recoveryNonce": nonce})
            .to_string()
            .into_bytes(),
        json!({"schemaVersion": 1, "name": "Pixel", "publicKey": "00".repeat(32), "recoveryNonce": nonce})
            .to_string()
            .into_bytes(),
        json!({"schemaVersion": 1, "name": "Pixel", "publicKey": "zz".repeat(33), "recoveryNonce": nonce})
            .to_string()
            .into_bytes(),
        json!({"schemaVersion": 1, "name": "Pixel", "publicKey": "04".repeat(33), "recoveryNonce": nonce})
            .to_string()
            .into_bytes(),
        json!({
            "schemaVersion": 1,
            "name": "Pixel",
            "publicKey": hex(&public_key(5)),
            "recoveryNonce": nonce,
            "extra": true,
        })
        .to_string()
        .into_bytes(),
        json!({"schemaVersion": 1, "name": "Pixel", "publicKey": hex(&public_key(5))})
            .to_string()
            .into_bytes(),
        json!({"schemaVersion": 1, "name": "Pixel", "publicKey": hex(&public_key(5)), "recoveryNonce": "5c".repeat(15)})
            .to_string()
            .into_bytes(),
        json!({"schemaVersion": 1, "name": "Pixel", "publicKey": hex(&public_key(5)), "recoveryNonce": "5C".repeat(16)})
            .to_string()
            .into_bytes(),
    ];
    for (index, document) in documents.iter().enumerate() {
        let message = controller_encrypt(&channel, &context, &[0x20; 12], document);
        assert!(
            matches!(session.open(&message), Err(CeremonyError::Payload { .. })),
            "documento {index} accettato"
        );
    }
}

#[test]
fn the_verification_code_binds_both_public_keys() {
    let mut record = Record::start(NOW).expect("finestra");
    let (session, _, _, _) = complete(&mut record, CodeChoice::Long);
    let hub = public_key(8);
    let controller = public_key(9);
    let baseline = session
        .verification_code(&hub, &controller)
        .expect("codice");

    let other_controller = public_key(10);
    let other_hub = public_key(11);
    assert_ne!(
        baseline,
        session
            .verification_code(&hub, &other_controller)
            .expect("codice")
    );
    assert_ne!(
        baseline,
        session
            .verification_code(&other_hub, &controller)
            .expect("codice")
    );
    assert!(session.verification_code(&hub, b"short").is_err());
}

#[test]
fn the_window_controls_the_ceremony() {
    let mut expired = Record::start(NOW).expect("finestra");
    let (share_p, _prover) = controller_start(&expired, CodeChoice::Long).expect("controller");
    let error = ceremony::start(&mut expired, NOW + TTL_MS, CodeChoice::Long, &share_p)
        .expect_err("scadenza");
    assert!(matches!(error, CeremonyError::State(_)));
    assert_eq!(expired.state(), State::Expired);

    let mut proposed = Record::start(NOW).expect("finestra");
    let key = public_key(7);
    proposed
        .propose(
            NOW + 1,
            totum_daemon::pairing::Proposal {
                id: "aa".repeat(PAIRING_ID_BYTES),
                name: "Telefono".to_owned(),
                fingerprint: hex(&Sha256::digest(&key)[..8]),
                public_key: Some(hex(&key)),
            },
        )
        .expect("proposta");
    let (share_p, _prover) =
        controller_start(&Record::start(NOW).expect("finestra"), CodeChoice::Long)
            .expect("prover di prova");
    let error = ceremony::start(&mut proposed, NOW + 2, CodeChoice::Long, &share_p)
        .expect_err("stato non aperto");
    assert!(matches!(
        error,
        CeremonyError::State(totum_daemon::pairing::PairingError::NotOpen { .. })
    ));
}
