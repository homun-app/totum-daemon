//! Prove d'integrazione D12 P1 del record di pairing: persistenza atomica,
//! ricaricamento, scadenza persistita e rifiuto dei documenti inutilizzabili.
//!
//! Le prove usano radici temporanee sotto `target/` e non toccano il profilo
//! reale. Il pairing non ha ancora un percorso operativo: il modulo è provato
//! come libreria, con istanti iniettati.

#![cfg(unix)]

use std::ffi::OsStr;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use sha2::{Digest, Sha256};
use totum_daemon::administration::ControllerGrants;
use totum_daemon::pairing::{
    self, Durability, FINGERPRINT_BYTES, MAX_DOCUMENT_BYTES, OUTCOME_MAC_BYTES,
    OUTCOME_NONCE_BYTES, Outcome, PAIRING_ID_BYTES, PairingError, Proposal, Record, State, TTL_MS,
};
use totum_daemon::platform::{self, VerifiedRoot};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/d12-pairing-tests");
        std::fs::create_dir_all(&base).expect("directory di prova");
        let path = base.join(format!(
            "{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).expect("radice di prova");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
            .expect("permessi della radice di prova");
        Self(path)
    }

    fn root(&self) -> VerifiedRoot {
        platform::prepare_root(&self.0).expect("radice verificata")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn controller_key() -> [u8; 33] {
    let mut key = [0x11u8; 33];
    key[0] = 0x02;
    key
}

fn proposal() -> Proposal {
    Proposal {
        id: "aa".repeat(PAIRING_ID_BYTES),
        name: "Telefono".to_owned(),
        fingerprint: hex(&Sha256::digest(controller_key())[..FINGERPRINT_BYTES]),
        public_key: Some(hex(&controller_key())),
    }
}

fn outcome() -> Outcome {
    Outcome {
        nonce: "cc".repeat(OUTCOME_NONCE_BYTES),
        mac: "dd".repeat(OUTCOME_MAC_BYTES),
    }
}

fn confirmed_record() -> Record {
    let mut record = Record::start(1_000).expect("apertura");
    record.propose(1_100, proposal()).expect("proposta");
    record
        .begin_commit(1_200, outcome(), ControllerGrants::none())
        .expect("commit");
    record.confirm().expect("conferma");
    record
}

fn private_mode(path: &Path) -> u32 {
    std::fs::metadata(path)
        .expect("metadati")
        .permissions()
        .mode()
        & 0o777
}

#[test]
fn an_absent_root_has_no_record_and_a_save_round_trips() {
    let scratch = Scratch::new();
    let root = scratch.root();
    assert!(pairing::load(&root).expect("lettura").is_none());

    let record = Record::start(1_000).expect("apertura");
    let durability = pairing::save(&root, &record).expect("salvataggio");
    assert!(matches!(
        durability,
        Durability::Synced | Durability::Unknown
    ));
    assert_eq!(pairing::load(&root).expect("rilettura"), Some(record));

    let path = root.path().join(pairing::PAIRING_FILE);
    assert_eq!(private_mode(&path), 0o600);
    let names: Vec<_> = std::fs::read_dir(root.path())
        .expect("elenco")
        .map(|entry| entry.expect("voce").file_name())
        .collect();
    assert_eq!(names.len(), 1, "nessun temporaneo deve restare: {names:?}");
}

#[test]
fn a_window_survives_reload_and_expiry_is_persisted() {
    let scratch = Scratch::new();
    let root = scratch.root();

    let mut record = Record::start(0).expect("apertura");
    record.propose(1_000, proposal()).expect("proposta");
    pairing::save(&root, &record).expect("salvataggio della proposta");

    let mut reloaded = pairing::load(&root).expect("lettura").expect("record");
    assert_eq!(reloaded.state(), State::Proposed);
    assert_eq!(reloaded.controller(), Some(&proposal()));
    assert_eq!(reloaded.expires_at_ms(), TTL_MS);

    let error = reloaded
        .begin_commit(TTL_MS, outcome(), ControllerGrants::none())
        .unwrap_err();
    assert!(matches!(
        error,
        PairingError::AlreadyResolved {
            state: State::Expired
        }
    ));
    pairing::save(&root, &reloaded).expect("salvataggio della scadenza");

    let reloaded = pairing::load(&root).expect("lettura").expect("record");
    assert_eq!(reloaded.state(), State::Expired);
    assert!(matches!(
        reloaded.clone().cancel(TTL_MS + 1).unwrap_err(),
        PairingError::AlreadyResolved {
            state: State::Expired
        }
    ));
}

#[test]
fn a_confirmed_outcome_survives_reload_and_time() {
    let scratch = Scratch::new();
    let root = scratch.root();
    let record = confirmed_record();
    pairing::save(&root, &record).expect("salvataggio");

    let mut reloaded = pairing::load(&root).expect("lettura").expect("record");
    assert_eq!(reloaded.state(), State::Confirmed);
    assert_eq!(reloaded.outcome(), Some(&outcome()));
    assert_eq!(reloaded.controller(), Some(&proposal()));
    assert!(!reloaded.expire_if_due(u64::MAX));
}

#[test]
fn a_new_pairing_replaces_a_terminal_record() {
    let scratch = Scratch::new();
    let root = scratch.root();
    pairing::save(&root, &confirmed_record()).expect("salvataggio del primo pairing");

    let next = Record::start(10_000).expect("apertura");
    pairing::save(&root, &next).expect("salvataggio del secondo pairing");
    let reloaded = pairing::load(&root).expect("lettura").expect("record");
    assert_eq!(reloaded.state(), State::Open);
    assert_eq!(reloaded.pairing_id(), next.pairing_id());
    assert!(reloaded.outcome().is_none());
}

#[test]
fn an_unusable_document_is_refused() {
    let scratch = Scratch::new();
    let root = scratch.root();
    let mut file = root
        .create_file(OsStr::new(pairing::PAIRING_FILE))
        .expect("file di prova");
    file.write_all(b"{\"schemaVersion\":1,\"state\":\"open\"}")
        .expect("scrittura");
    drop(file);
    assert!(matches!(
        pairing::load(&root).unwrap_err(),
        PairingError::Invalid { .. }
    ));

    root.remove_file(OsStr::new(pairing::PAIRING_FILE))
        .expect("rimozione");
    let mut file = root
        .create_file(OsStr::new(pairing::PAIRING_FILE))
        .expect("file di prova");
    file.write_all(br#"{"schemaVersion":4}"#)
        .expect("scrittura");
    drop(file);
    assert!(matches!(
        pairing::load(&root).unwrap_err(),
        PairingError::UnsupportedSchema { schema_version: 4 }
    ));
}

#[test]
fn an_oversized_document_is_refused_before_parsing() {
    let scratch = Scratch::new();
    let root = scratch.root();
    let mut file = root
        .create_file(OsStr::new(pairing::PAIRING_FILE))
        .expect("file di prova");
    file.write_all(&vec![b'{'; MAX_DOCUMENT_BYTES as usize + 1])
        .expect("scrittura");
    drop(file);
    assert!(matches!(
        pairing::load(&root).unwrap_err(),
        PairingError::TooLarge { .. }
    ));
}
