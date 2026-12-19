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

#[test]
fn the_previous_registry_schema_is_upgraded_once() {
    let scratch = Scratch::new();
    scratch.write(SCHEMA_2);
    let shared = scratch.shared();

    let upgrade = administration::upgrade_registry(&shared).expect("migrazione");
    assert!(upgrade.migrated);
    assert!(upgrade.durability.is_some(), "la riscrittura è persistita");
    let document = String::from_utf8(scratch.read()).expect("documento");
    assert!(
        document.contains("\"schemaVersion\":4"),
        "N2: la versione corrente è la 4: {document}"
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

    let second = administration::upgrade_registry(&shared).expect("seconda apertura");
    assert!(!second.migrated);
    assert_eq!(second.durability, None);
    assert_eq!(scratch.read(), document.as_bytes());
}

#[test]
fn the_initial_container_and_future_schemas_are_left_alone() {
    for contents in [
        br#"{"schemaVersion":1,"grantRevision":0,"controllers":[]}"#.as_slice(),
        br#"{"schemaVersion":5,"grantRevision":0,"controllers":[]}"#.as_slice(),
    ] {
        let scratch = Scratch::new();
        scratch.write(contents);
        let upgrade = administration::upgrade_registry(&scratch.shared()).expect("lettura");
        assert!(
            !upgrade.migrated,
            "nessuna riscrittura fuori dalle versioni precedenti"
        );
        assert_eq!(upgrade.durability, None);
        assert_eq!(scratch.read(), contents, "il documento resta identico");
    }
}
