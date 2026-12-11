//! Prove d'integrazione D12 P3: canale di prova, commit e recupero.
//!
//! L'hub è `pairing::flow`, il controller un `Prover` di
//! `pakery_spake2plus` collegato da una coppia di socket in memoria; il test
//! ripete in modo indipendente codici, etichette HKDF e MAC, così un'etichetta
//! cambiata rompe la prova. Le radici sono temporanee sotto `target/` e non
//! toccano il profilo reale.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Cursor, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;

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
use totum_contract::surface_b::RiskClass;
use totum_daemon::administration::{Administration, ControllerGrants};
use totum_daemon::controller_registry::ControllerState;
use totum_daemon::identity;
use totum_daemon::journal::Journal;
use totum_daemon::pairing::ceremony::{self, CodeChoice, PlatformRng};
use totum_daemon::pairing::{self, Record};
use totum_daemon::pairing::{commit, flow};
use totum_daemon::platform::{self, SharedRoot};

type Suite = Spake2PlusP256;
type Group = <Suite as Spake2PlusCiphersuite>::Group;

const AEAD_LABEL: &[u8] = b"totum-e2/v1/pairing-channel/aead-key";
const RECOVERY_LABEL: &[u8] = b"totum-e2/v1/recovery/mac-key";
const VERIFY_LABEL: &[u8] = b"totum-e2/v1/verify/mac-key";
const RECOVERY_OUTCOME_LABEL: &[u8] = b"totum-e2/v1/recovery/outcome";
const SHORT_CODE_LABEL: &[u8] = b"totum-e2/v1/pairing/short-code";
const ID_PROVER: &[u8] = b"totum-controller";
const ID_VERIFIER: &[u8] = b"totum-hub";
const NOW: u64 = 1_000;
const CONTROLLER_NAME: &str = "Pixel di prova";
const RECOVERY_NONCE: [u8; 16] = [0xa7; 16];

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/d12-pair-tests");
        std::fs::create_dir_all(&base).expect("directory di prova");
        let path = base.join(format!(
            "{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).expect("radice di prova");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
            .expect("permessi della radice di prova");
        Self(path)
    }

    fn root(&self) -> platform::VerifiedRoot {
        platform::prepare_root(&self.0).expect("radice verificata")
    }

    fn shared(&self) -> SharedRoot {
        let mut locked = platform::lock(self.root()).expect("lock");
        identity::initialize(&mut locked).expect("identità iniziale");
        locked.share()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn public_key(scalar_byte: u8) -> Vec<u8> {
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

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn decode(value: &str) -> Vec<u8> {
    (0..value.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&value[index..index + 2], 16).expect("esadecimale"))
        .collect()
}

fn short_code(challenge: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(challenge).expect("HMAC");
    mac.update(SHORT_CODE_LABEL);
    let digest = mac.finalize().into_bytes();
    let mut prefix = [0u8; 8];
    prefix.copy_from_slice(&digest[..8]);
    format!("{:06}", u64::from_be_bytes(prefix) % 1_000_000)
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

fn read_message(reader: &mut BufReader<UnixStream>) -> Value {
    let mut line = String::new();
    let read = reader.read_line(&mut line).expect("riga dal canale");
    assert!(read > 0, "canale chiuso in attesa di un messaggio");
    serde_json::from_str(line.trim()).unwrap_or_else(|error| panic!("{error}: {line}"))
}

fn send_message(writer: &mut UnixStream, value: Value) {
    let line = value.to_string();
    writer.write_all(line.as_bytes()).expect("scrittura");
    writer.write_all(b"\n").expect("scrittura");
    writer.flush().expect("flush");
}

struct Side {
    pairing_id: String,
    code: String,
    fingerprint: String,
    nonce: String,
    mac: String,
}

/// Controller di prova: codice lungo, payload con la nonce di recupero e
/// verifica indipendente di codice di verifica e MAC.
fn controller(stream: UnixStream, approve: bool) -> Side {
    let mut writer = stream.try_clone().expect("clone");
    let mut reader = BufReader::new(stream);

    let window = read_message(&mut reader);
    assert_eq!(window["kind"], "window");
    let pairing_id = window["pairingId"].as_str().expect("pairing").to_owned();
    let long_code = window["longCode"]
        .as_str()
        .expect("codice lungo")
        .to_owned();
    let salt = window["salt"].as_str().expect("sale").to_owned();
    assert_eq!(
        short_code(&decode(&long_code)),
        window["shortCode"].as_str().expect("codice breve")
    );
    assert!(window["expiresAtMs"].as_u64().expect("scadenza") > NOW);

    let password = ceremony::password_scalars(&long_code, &salt).expect("password");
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
            "code": "long",
            "shareP": hex(&share_p),
        }),
    );

    let response = read_message(&mut reader);
    assert_eq!(response["kind"], "shareV");
    let output = prover
        .finish(
            &decode(response["shareV"].as_str().expect("shareV")),
            &decode(response["confirmV"].as_str().expect("confirmV")),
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

    let controller_public_key = public_key(3);
    let nonce = hex(&RECOVERY_NONCE);
    let context = ceremony::context(&pairing_id);
    let cipher = Aes256Gcm::new_from_slice(&aead_key(&session_key)).expect("chiave");
    let sealed = cipher
        .encrypt(
            &Nonce::<U12>::from([0x42; 12]),
            Payload {
                msg: json!({
                    "schemaVersion": 1,
                    "name": CONTROLLER_NAME,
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

    let verify = read_message(&mut reader);
    assert_eq!(verify["kind"], "verify");
    assert_eq!(verify["pairingId"], pairing_id);
    assert_eq!(verify["name"], CONTROLLER_NAME);
    let fingerprint = hex(&Sha256::digest(&controller_public_key)[..8]);
    assert_eq!(verify["fingerprint"], fingerprint);
    let hub_public_key = decode(verify["hubPublicKey"].as_str().expect("chiave hub"));
    let expected_code = verification_code(&session_key, &hub_public_key, &controller_public_key);
    assert_eq!(verify["code"], expected_code);

    let final_message = read_message(&mut reader);
    if approve {
        assert_eq!(final_message["kind"], "confirmed");
        assert_eq!(final_message["pairingId"], pairing_id);
        assert_eq!(final_message["state"], "confirmed");
        assert_eq!(final_message["nonce"], nonce);
        let mac = outcome_mac(&session_key, &pairing_id, &nonce, &fingerprint);
        assert_eq!(final_message["mac"], mac);
        Side {
            pairing_id,
            code: expected_code,
            fingerprint,
            nonce,
            mac,
        }
    } else {
        assert_eq!(final_message["kind"], "cancelled");
        assert_eq!(final_message["reason"], "localConfirmation");
        Side {
            pairing_id,
            code: expected_code,
            fingerprint,
            nonce,
            mac: String::new(),
        }
    }
}

fn run_channel(
    shared: &SharedRoot,
    approve: bool,
) -> (
    Result<flow::FlowOutcome, flow::FlowError>,
    Side,
    Option<flow::Pending>,
) {
    let (hub_end, controller_end) = UnixStream::pair().expect("socket di prova");
    let mut reader = BufReader::new(hub_end.try_clone().expect("clone"));
    let mut writer = hub_end;
    let controller_thread = thread::spawn(move || controller(controller_end, approve));
    let shown = std::cell::RefCell::new(None);
    let result = flow::run(
        shared,
        &mut reader,
        &mut writer,
        || NOW,
        |pending| {
            *shown.borrow_mut() = Some(pending.clone());
            approve
        },
    );
    let side = controller_thread.join().expect("controller");
    (result, side, shown.into_inner())
}

#[test]
fn the_channel_pairs_a_controller_and_commits_the_association() {
    let scratch = Scratch::new();
    let shared = scratch.shared();
    let (result, side, shown) = run_channel(&shared, true);
    let outcome = result.expect("canale di prova");
    let pending = shown.expect("conferma mostrata");
    assert_eq!(pending.pairing_id(), side.pairing_id);
    assert_eq!(
        pending.controller_id(),
        outcome.committed.applied.change.controller
    );
    assert_eq!(pending.name(), CONTROLLER_NAME);
    assert_eq!(pending.code(), side.code);
    assert_eq!(pending.fingerprint(), side.fingerprint);

    assert_eq!(outcome.pairing_id, side.pairing_id);
    assert_eq!(outcome.committed.outcome.nonce, side.nonce);
    assert_eq!(outcome.committed.outcome.mac, side.mac);
    assert!(outcome.committed.applied.change.changed);
    assert_eq!(outcome.committed.applied.change.kind.as_str(), "paired");
    assert!(outcome.committed.applied.event_seq.is_some());

    let record = pairing::load(&scratch.root())
        .expect("record")
        .expect("record presente");
    assert_eq!(record.state(), pairing::State::Confirmed);

    let registry = Administration::open(&shared)
        .expect("amministrazione")
        .registry()
        .expect("registro");
    assert_eq!(registry.controllers().len(), 1);
    let controller = &registry.controllers()[0];
    assert_eq!(controller.name, CONTROLLER_NAME);
    assert_eq!(controller.state, ControllerState::Active);
    assert_eq!(controller.grants, ControllerGrants::none());
    assert_eq!(controller.grants.max_class, RiskClass::High);
    assert!(controller.grants.destinations.is_empty());
    assert!(controller.grants.kinds.is_empty());
    // D13 P2: il commit persiste la chiave del controller; credenziale e
    // primo contatto restano a P3.
    let expected_key = hex(&public_key(3));
    assert_eq!(
        controller.public_key.as_deref(),
        Some(expected_key.as_str()),
        "la chiave del pairing è nel registro"
    );
    assert!(controller.first_contact.is_none());
    assert!(controller.relay_credential.is_none());
    assert_eq!(
        record
            .controller()
            .and_then(|controller| controller.public_key.as_deref()),
        Some(expected_key.as_str()),
        "la chiave del pairing è nel record"
    );
    assert_eq!(outcome.committed.applied.change.controller, controller.id);
    assert_eq!(
        outcome.committed.applied.change.grant_revision,
        registry.grant_revision()
    );

    let recovery = commit::recover(
        &scratch.root(),
        commit::RecoveryRequest {
            pairing_id: &side.pairing_id,
            nonce: &side.nonce,
        },
    )
    .expect("recupero");
    assert_eq!(recovery.mac(), side.mac);
    assert_eq!(recovery.state(), "confirmed");
    assert_eq!(
        recovery.document(),
        format!(
            "{{\"pairingId\":\"{}\",\"nonce\":\"{}\",\"state\":\"confirmed\",\"mac\":\"{}\"}}",
            side.pairing_id, side.nonce, side.mac
        )
    );

    let wrong_nonce = "b0".repeat(16);
    assert!(matches!(
        commit::recover(
            &scratch.root(),
            commit::RecoveryRequest {
                pairing_id: &side.pairing_id,
                nonce: &wrong_nonce,
            }
        ),
        Err(commit::RecoveryError::Mismatch)
    ));
    let wrong_id = "c0".repeat(16);
    assert!(matches!(
        commit::recover(
            &scratch.root(),
            commit::RecoveryRequest {
                pairing_id: &wrong_id,
                nonce: &side.nonce,
            }
        ),
        Err(commit::RecoveryError::Mismatch)
    ));
}

#[test]
fn a_refused_local_confirmation_leaves_no_association() {
    let scratch = Scratch::new();
    let shared = scratch.shared();
    let (result, _side, shown) = run_channel(&shared, false);
    assert!(matches!(result, Err(flow::FlowError::Refused)));
    let pending = shown.expect("conferma mostrata");
    assert_eq!(pending.name(), CONTROLLER_NAME);

    let record = pairing::load(&scratch.root())
        .expect("record")
        .expect("record presente");
    assert_eq!(record.state(), pairing::State::Cancelled);
    let registry = Administration::open(&shared)
        .expect("amministrazione")
        .registry()
        .expect("registro");
    assert!(registry.controllers().is_empty());

    assert!(matches!(
        commit::recover(
            &scratch.root(),
            commit::RecoveryRequest {
                pairing_id: record.pairing_id(),
                nonce: &hex(&RECOVERY_NONCE),
            }
        ),
        Err(commit::RecoveryError::NotConfirmed {
            state: pairing::State::Cancelled
        })
    ));
}

#[test]
fn reconcile_completes_a_commit_interrupted_after_the_intent() {
    let scratch = Scratch::new();
    let shared = scratch.shared();

    let mut record = Record::start(NOW).expect("apertura");
    pairing::save(&scratch.root(), &record).expect("record aperto");
    let codes = ceremony::codes(&record).expect("codici");
    let password = ceremony::password_scalars(codes.long(), record.salt()).expect("password");
    let mut rng = PlatformRng::new().expect("entropia");
    let context = ceremony::context(record.pairing_id());
    let (share_p, prover) = Prover::<Suite>::start(
        &password.w0,
        &password.w1,
        &context,
        ID_PROVER,
        ID_VERIFIER,
        &mut rng,
    )
    .expect("prover");
    let (response, waiting) =
        ceremony::start(&mut record, NOW + 1, CodeChoice::Long, &share_p).expect("verifier");
    let output = prover
        .finish(&response.share_v, &response.confirm_v)
        .expect("conferma");
    let session = waiting.finish(&output.confirm_p).expect("sessione");

    let controller_public_key = public_key(4);
    let cipher =
        Aes256Gcm::new_from_slice(&aead_key(output.session_key.as_bytes())).expect("chiave");
    let sealed = cipher
        .encrypt(
            &Nonce::<U12>::from([0x43; 12]),
            Payload {
                msg: json!({
                    "schemaVersion": 1,
                    "name": "Tablet",
                    "publicKey": hex(&controller_public_key),
                    "recoveryNonce": hex(&RECOVERY_NONCE),
                })
                .to_string()
                .as_bytes(),
                aad: &context,
            },
        )
        .expect("payload");
    let mut message = vec![0x43; 12];
    message.extend_from_slice(&sealed);
    let description = session.open(&message).expect("descrizione");
    let mut id = [0u8; pairing::PAIRING_ID_BYTES];
    platform::random_bytes(&mut id).expect("id");
    record
        .propose(NOW + 2, description.proposal(id))
        .expect("proposta");
    let outcome = commit::prepare(&mut record, NOW + 3, &session, &description).expect("esito");
    assert_eq!(record.state(), pairing::State::Committing);
    pairing::save(&scratch.root(), &record).expect("intento persistito");
    let expected_nonce = hex(&RECOVERY_NONCE);
    assert_eq!(outcome.nonce, expected_nonce);
    let fingerprint = description.fingerprint();
    let session_key = output.session_key.as_bytes().to_vec();
    drop(session);

    let (mut journal, _) = Journal::open(shared.clone()).expect("journal");
    let mut reloaded = pairing::load(&scratch.root())
        .expect("ricarica")
        .expect("record");
    let committed = commit::reconcile(&shared, &mut reloaded, &mut journal)
        .expect("riconciliazione")
        .expect("commit riconciliato");
    assert_eq!(reloaded.state(), pairing::State::Confirmed);
    assert!(committed.applied.change.changed);
    assert_eq!(committed.outcome, outcome);
    assert!(
        commit::reconcile(&shared, &mut reloaded, &mut journal)
            .expect("seconda riconciliazione")
            .is_none(),
        "la seconda riconciliazione non ripete il commit"
    );

    let registry = Administration::open(&shared)
        .expect("amministrazione")
        .registry()
        .expect("registro");
    assert_eq!(registry.controllers().len(), 1);
    assert_eq!(registry.controllers()[0].name, "Tablet");
    assert_eq!(registry.controllers()[0].grants, ControllerGrants::none());

    let mac = outcome_mac(
        &session_key,
        reloaded.pairing_id(),
        &expected_nonce,
        &fingerprint,
    );
    assert_eq!(committed.outcome.mac, mac);
    let recovery = commit::recover(
        &scratch.root(),
        commit::RecoveryRequest {
            pairing_id: reloaded.pairing_id(),
            nonce: &expected_nonce,
        },
    )
    .expect("recupero dopo riavvio");
    assert_eq!(recovery.mac(), mac);
}

#[test]
fn an_open_window_refuses_a_second_ceremony_and_recovery_is_read_only() {
    let scratch = Scratch::new();
    let shared = scratch.shared();
    let record = Record::start(NOW).expect("apertura");
    pairing::save(&scratch.root(), &record).expect("record");
    let pairing_id = record.pairing_id().to_owned();

    let mut input = Cursor::new(Vec::new());
    let mut output = Vec::new();
    let result = flow::run(&shared, &mut input, &mut output, || NOW, |_| true);
    assert!(matches!(
        result,
        Err(flow::FlowError::AlreadyOpen {
            state: pairing::State::Open
        })
    ));

    assert_eq!(
        flow::cancel(&shared, NOW + 1).expect("annullamento"),
        Some(pairing::State::Cancelled)
    );
    assert_eq!(
        pairing::load(&scratch.root())
            .expect("ricarica")
            .expect("record")
            .state(),
        pairing::State::Cancelled
    );
    assert_eq!(
        flow::cancel(&shared, NOW + 2).expect("secondo annullamento"),
        Some(pairing::State::Cancelled),
        "un terminale resta invariato"
    );
    assert!(matches!(
        commit::recover(
            &scratch.root(),
            commit::RecoveryRequest {
                pairing_id: &pairing_id,
                nonce: &hex(&RECOVERY_NONCE),
            }
        ),
        Err(commit::RecoveryError::NotConfirmed {
            state: pairing::State::Cancelled
        })
    ));
    assert!(matches!(
        commit::recover(
            &scratch.root(),
            commit::RecoveryRequest {
                pairing_id: "zz",
                nonce: "aa"
            }
        ),
        Err(commit::RecoveryError::InvalidRequest)
    ));
    assert_eq!(
        pairing::load(&scratch.root())
            .expect("lettura di sola lettura")
            .expect("record")
            .state(),
        pairing::State::Cancelled,
        "il recupero non cambia stato"
    );

    let empty = Scratch::new();
    assert!(matches!(
        commit::recover(
            &empty.root(),
            commit::RecoveryRequest {
                pairing_id: &"aa".repeat(16),
                nonce: &"bb".repeat(16),
            }
        ),
        Err(commit::RecoveryError::NotFound)
    ));
}

#[test]
fn the_channel_counts_refusals_and_respects_the_message_allowlist() {
    let scratch = Scratch::new();
    let shared = scratch.shared();
    let (hub_end, controller_end) = UnixStream::pair().expect("socket");
    let mut reader = BufReader::new(hub_end.try_clone().expect("clone"));
    let mut writer = hub_end;
    let script = thread::spawn(move || {
        let mut writer = controller_end.try_clone().expect("clone");
        let mut reader = BufReader::new(controller_end);
        let window = read_message(&mut reader);
        assert_eq!(window["kind"], "window");
        assert_eq!(window["salt"].as_str().expect("sale").len(), 32);

        send_message(
            &mut writer,
            json!({"schemaVersion": 1, "kind": "cancel", "extra": true}),
        );
        let error = read_message(&mut reader);
        assert_eq!(error["code"], "invalidMessage");

        send_message(
            &mut writer,
            json!({"schemaVersion": 1, "kind": "share", "code": "bogus", "shareP": ""}),
        );
        let error = read_message(&mut reader);
        assert_eq!(error["code"], "invalidCode");

        send_message(
            &mut writer,
            json!({"schemaVersion": 1, "kind": "share", "code": "long", "shareP": "00"}),
        );
        let refused = read_message(&mut reader);
        assert_eq!(refused["kind"], "refused");
        assert_eq!(refused["attempts"], 1);
        assert_eq!(refused["maxAttempts"], 5);

        send_message(&mut writer, json!({"schemaVersion": 1, "kind": "cancel"}));
        let cancelled = read_message(&mut reader);
        assert_eq!(cancelled["kind"], "cancelled");
        assert_eq!(cancelled["reason"], "controller");
    });
    let result = flow::run(&shared, &mut reader, &mut writer, || NOW, |_| true);
    assert!(matches!(result, Err(flow::FlowError::Cancelled)));
    script.join().expect("script del controller");

    let record = pairing::load(&scratch.root())
        .expect("record")
        .expect("record presente");
    assert_eq!(record.state(), pairing::State::Cancelled);
    assert_eq!(record.attempts(), 1);
    let registry = Administration::open(&shared)
        .expect("amministrazione")
        .registry()
        .expect("registro");
    assert!(registry.controllers().is_empty());
}
