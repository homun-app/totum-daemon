//! Prove d'integrazione D13 P2 delle migrazioni del registro dei controller.
//!
//! Il registro di D10/D12 è schema 2; D13 P2 scrive lo schema 3 con la chiave
//! pubblica, mantenendo leggibile il precedente, e N2 (AD-059) scrive lo
//! schema 4 con le azioni dei grant, mantenendo leggibili gli schemi 2 e 3.
//! La riscrittura avviene soltanto in avanti e soltanto da una versione
//! precedente ancora letta: il contenitore iniziale e gli schemi futuri
//! restano come sono. Le prove usano radici temporanee sotto `target/` e non
//! toccano il profilo reale.

#![cfg(unix)]

use std::ffi::OsStr;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use totum_daemon::administration::{self, Administration};
use totum_daemon::controller_registry::CONTROLLERS_FILE;
use totum_daemon::platform::{self, SharedRoot};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/d13-registry-tests");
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

    fn root(&self) -> platform::VerifiedRoot {
        platform::prepare_root(&self.0).expect("radice verificata")
    }

    fn shared(&self) -> SharedRoot {
        platform::lock(self.root()).expect("lock").share()
    }

    fn write(&self, contents: &[u8]) {
        let root = self.root();
        let mut file = root
            .create_file(OsStr::new(CONTROLLERS_FILE))
            .expect("registro di prova");
        file.write_all(contents).expect("scrittura registro");
    }

    fn read(&self) -> Vec<u8> {
        std::fs::read(self.0.join(CONTROLLERS_FILE)).expect("registro riletto")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Registro schema 2 di D10: una voce attiva senza chiave.
const SCHEMA_2: &[u8] = br#"{"schemaVersion":2,"grantRevision":1,"controllers":[{"id":"ctrl-1","name":"Telefono","state":"active","revision":1,"grants":{"maxClass":"medium","destinations":[{"kind":"hub"}],"kinds":["approval","input"]}}]}"#;

/// L'istante della migrazione nelle prove.
const NOW: u64 = 4_102_444_800_000;

#[test]
fn the_previous_registry_schema_is_upgraded_once() {
    let scratch = Scratch::new();
    scratch.write(SCHEMA_2);
    let shared = scratch.shared();

    let upgrade = administration::upgrade_registry(&shared, NOW).expect("migrazione");
    assert!(upgrade.migrated);
    assert!(
        !upgrade.retired,
        "una voce senza chiave non è mai stata in attesa"
    );
    assert!(upgrade.durability.is_some(), "la riscrittura è persistita");
    let document = String::from_utf8(scratch.read()).expect("documento");
    assert!(
        document.contains("\"schemaVersion\":5"),
        "AD-070: la versione corrente è la 5: {document}"
    );

    // Contenuti conservati: la voce resta senza chiave, come creata da D12.
    let registry = Administration::open(&shared)
        .expect("amministrazione")
        .registry()
        .expect("registro");
    assert_eq!(registry.grant_revision(), 1);
    assert_eq!(registry.controllers().len(), 1);
    assert!(registry.controllers()[0].public_key.is_none());
    assert!(registry.controllers()[0].first_contact.is_none());
    assert!(registry.controllers()[0].relay_credential.is_none());

    let second = administration::upgrade_registry(&shared, NOW).expect("seconda apertura");
    assert!(!second.migrated);
    assert_eq!(second.durability, None);
    assert_eq!(scratch.read(), document.as_bytes());
}

#[test]
fn the_initial_container_and_future_schemas_are_left_alone() {
    for contents in [
        br#"{"schemaVersion":1,"grantRevision":0,"controllers":[]}"#.as_slice(),
        br#"{"schemaVersion":6,"grantRevision":0,"controllers":[]}"#.as_slice(),
    ] {
        let scratch = Scratch::new();
        scratch.write(contents);
        let upgrade = administration::upgrade_registry(&scratch.shared(), NOW).expect("lettura");
        assert!(
            !upgrade.migrated,
            "nessuna riscrittura fuori dalle versioni precedenti"
        );
        assert_eq!(upgrade.durability, None);
        assert_eq!(scratch.read(), contents, "il documento resta identico");
    }
}

/// AD-070: la migrazione allo schema 5 porta a `pending`, con la scadenza
/// contata dall'avvio, le voci `active` con una chiave e senza primo contatto
/// che le versioni precedenti scrivevano al commit del pairing; quelle con un
/// primo contatto restano attive, e la revisione non avanza.
#[test]
fn the_migration_retires_the_entries_the_phone_never_contacted() {
    use totum_daemon::controller_registry::{ControllerState, PENDING_TTL_MS};
    const KEY: &str = "021111111111111111111111111111111111111111111111111111111111111111";
    let scratch = Scratch::new();
    scratch.write(format!(
        concat!(
            "{{\"schemaVersion\":4,\"grantRevision\":5,\"controllers\":[",
            "{{\"id\":\"ghost\",\"name\":\"Fantasma\",\"state\":\"active\",\"revision\":1,\"grants\":{{\"maxClass\":\"high\",\"destinations\":[],\"kinds\":[]}},\"publicKey\":\"{}\"}},",
            "{{\"id\":\"live\",\"name\":\"Telefono\",\"state\":\"active\",\"revision\":2,\"grants\":{{\"maxClass\":\"high\",\"destinations\":[{{\"kind\":\"hub\"}}],\"kinds\":[\"approval\",\"input\"],\"actions\":[\"startSession\"]}},\"publicKey\":\"03{}\",\"firstContact\":1000,\"relayCredential\":\"{}\"}},",
            "{{\"id\":\"plain\",\"name\":\"Prova locale\",\"state\":\"active\",\"revision\":3,\"grants\":{{\"maxClass\":\"high\",\"destinations\":[],\"kinds\":[]}}}},",
            "{{\"id\":\"gone\",\"name\":\"Vecchio\",\"state\":\"revoked\",\"revision\":4,\"grants\":{{\"maxClass\":\"high\",\"destinations\":[],\"kinds\":[]}}}}",
            "]}}\n"
        ),
        KEY,
        "22".repeat(32),
        "aa".repeat(32)
    )
    .as_bytes(),
    );
    let shared = scratch.shared();

    let upgrade = administration::upgrade_registry(&shared, NOW).expect("migrazione");
    assert!(upgrade.migrated);
    assert!(
        upgrade.retired,
        "una voce mai contattata è andata in attesa"
    );
    let registry = Administration::open(&shared)
        .expect("amministrazione")
        .registry()
        .expect("registro");
    assert_eq!(
        registry.grant_revision(),
        5,
        "la migrazione non è una modifica"
    );
    let ghost = registry.get("ghost").expect("voce");
    assert_eq!(ghost.state, ControllerState::Pending);
    assert_eq!(ghost.pending_expires_at_ms, Some(NOW + PENDING_TTL_MS));
    assert!(ghost.public_key.is_some());
    let live = registry.get("live").expect("voce");
    assert_eq!(live.state, ControllerState::Active);
    assert_eq!(live.first_contact, Some(1_000));
    assert!(live.pending_expires_at_ms.is_none());
    assert_eq!(live.grants.actions.len(), 1);
    assert_eq!(
        registry.get("plain").expect("voce").state,
        ControllerState::Active,
        "senza chiave non è nata dal pairing"
    );
    assert_eq!(
        registry.get("gone").expect("voce").state,
        ControllerState::Revoked
    );
    let document = String::from_utf8(scratch.read()).expect("documento");
    assert!(document.contains("\"schemaVersion\":5"), "{document}");
    assert!(
        document.contains(&format!("\"pendingExpiresAtMs\":{}", NOW + PENDING_TTL_MS)),
        "{document}"
    );
    // Una seconda apertura non sposta la scadenza.
    let again = administration::upgrade_registry(&shared, NOW + 1).expect("seconda apertura");
    assert!(!again.migrated);
    assert!(!again.retired);
}
