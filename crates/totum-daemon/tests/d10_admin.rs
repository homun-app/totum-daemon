//! Prove d'integrazione D10 dell'amministrazione locale: conferme esplicite,
//! eventi `controllerChanged` e `adapterChanged`, policy, adapter abilitati e
//! diagnostica in sola lettura.
//!
//! Le prove usano radici temporanee sotto `target/` e non toccano il profilo
//! reale. Il registro viene seminato scrivendo direttamente `controllers.json`
//! nella radice già verificata: D10 non offre un comando per aggiungere voci,
//! perché il pairing resta fuori perimetro.

#![cfg(unix)]

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use totum_contract::{RequestKind, RiskClass};
use totum_daemon::administration::{
    self, AdminError, AdminPolicy, Administration, Confirmation, POLICY_FILE,
};
use totum_daemon::controller_registry::{ChangeKind, ControllerGrants};
use totum_daemon::doctor::{self, Level};
use totum_daemon::journal::Journal;
use totum_daemon::platform::{self, SharedRoot};
use totum_daemon::streaming::{self, Decoded, Destination, StreamEvent};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/d10-admin-tests");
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
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn seed_registry(root: &Path) {
    let json = concat!(
        r#"{"schemaVersion":2,"grantRevision":1,"controllers":[{"id":"ctrl-1","#,
        r#""name":"Telefono","state":"active","revision":1,"grants":{"maxClass":"medium","#,
        r#""destinations":[{"kind":"hub"}],"kinds":["approval","input"]}}]}"#
    );
    let verified = platform::prepare_root(root).expect("radice verificata");
    let mut file = verified
        .create_file(OsStr::new("controllers.json"))
        .expect("registro di prova");
    file.write_all(json.as_bytes()).expect("scrittura registro");
}

fn shared_root(root: &Path) -> SharedRoot {
    let verified = platform::prepare_root(root).expect("radice verificata");
    platform::lock(verified).expect("lock della radice").share()
}

fn events(journal: &Journal) -> Vec<StreamEvent> {
    journal
        .read_after(0, 16)
        .expect("lettura del journal")
        .iter()
        .filter_map(|event| match streaming::decode(&event.payload) {
            Ok(Decoded::Event(event)) => Some(event),
            Ok(Decoded::Foreign) => None,
            Err(error) => panic!("evento del flusso non valido: {error}"),
        })
        .collect()
}

fn payloads(events: &[StreamEvent]) -> Vec<String> {
    events.iter().map(|event| event.payload.clone()).collect()
}

fn grants(max_class: RiskClass, destinations: bool) -> ControllerGrants {
    ControllerGrants {
        max_class,
        destinations: if destinations {
            BTreeSet::from([Destination::hub()])
        } else {
            BTreeSet::new()
        },
        kinds: if destinations {
            BTreeSet::from([RequestKind::Approval, RequestKind::Input])
        } else {
            BTreeSet::new()
        },
        actions: BTreeSet::new(),
    }
}

#[test]
fn grant_widening_requires_confirmation_and_reduction_does_not() {
    let scratch = Scratch::new();
    seed_registry(&scratch.0);
    let registry_path = scratch.0.join("controllers.json");
    let before = std::fs::read(&registry_path).expect("registro seminato");

    let shared = shared_root(&scratch.0);
    let (mut journal, _) = Journal::open(shared.clone()).expect("journal");
    let admin = Administration::open(&shared).expect("amministrazione");

    let refused = admin.set_grants(
        "ctrl-1",
        grants(RiskClass::High, true),
        Confirmation::Missing,
        &mut journal,
    );
    assert!(matches!(
        refused,
        Err(AdminError::ConfirmationRequired { .. })
    ));
    assert_eq!(
        std::fs::read(&registry_path).expect("registro intatto"),
        before,
        "un rifiuto non deve modificare il registro"
    );
    assert!(events(&journal).is_empty());

    let applied = admin
        .set_grants(
            "ctrl-1",
            grants(RiskClass::High, true),
            Confirmation::Confirmed,
            &mut journal,
        )
        .expect("ampliamento confermato");
    assert!(applied.change.changed);
    assert_eq!(applied.change.kind, ChangeKind::GrantsChanged);
    assert!(applied.event_seq.is_some());
    let published = payloads(&events(&journal));
    assert!(
        published
            .iter()
            .any(|payload| payload.contains("\"controllerChanged\"")
                && payload.contains("\"ctrl-1\"")
                && payload.contains("\"grantsChanged\"")),
        "atteso controllerChanged per il cambio dei grant: {published:?}"
    );

    let reduced = admin
        .set_grants(
            "ctrl-1",
            grants(RiskClass::Low, false),
            Confirmation::Missing,
            &mut journal,
        )
        .expect("riduzione senza conferma");
    assert!(reduced.change.changed);

    let unchanged = admin
        .set_grants(
            "ctrl-1",
            grants(RiskClass::Low, false),
            Confirmation::Missing,
            &mut journal,
        )
        .expect("grant identici");
    assert!(!unchanged.change.changed);
    assert!(unchanged.event_seq.is_none());
}

#[test]
fn revocation_and_policy_changes_publish_controller_changed() {
    let scratch = Scratch::new();
    seed_registry(&scratch.0);
    let policy_path = scratch.0.join(POLICY_FILE);

    let shared = shared_root(&scratch.0);
    let (mut journal, _) = Journal::open(shared.clone()).expect("journal");
    let admin = Administration::open(&shared).expect("amministrazione");

    let renamed = admin
        .rename("ctrl-1", "Telefono nuovo", &mut journal)
        .expect("rinomina");
    assert!(renamed.change.changed);
    let revoked = admin
        .revoke("ctrl-1", &mut journal)
        .expect("revoca senza conferma");
    assert!(revoked.change.changed);
    assert_eq!(revoked.change.kind, ChangeKind::Revoked);
    let again = admin
        .revoke("ctrl-1", &mut journal)
        .expect("seconda revoca");
    assert!(!again.change.changed);
    assert!(again.event_seq.is_none());

    let relaxed = AdminPolicy::conservative().with_minimum(RequestKind::Approval, RiskClass::Low);
    let refused = admin.set_policy(relaxed.clone(), Confirmation::Missing, &mut journal);
    assert!(matches!(
        refused,
        Err(AdminError::ConfirmationRequired { .. })
    ));
    assert!(
        !policy_path.exists(),
        "un rifiuto non deve creare policy.json"
    );

    let applied = admin
        .set_policy(relaxed, Confirmation::Confirmed, &mut journal)
        .expect("allentamento confermato");
    assert!(applied.changed);
    assert!(policy_path.exists());

    let tightened = admin
        .set_policy(
            AdminPolicy::conservative(),
            Confirmation::Missing,
            &mut journal,
        )
        .expect("inasprimento senza conferma");
    assert!(tightened.changed);

    let published = payloads(&events(&journal));
    for needle in [
        "\"controllerChanged\"",
        "\"renamed\"",
        "\"revoked\"",
        "\"policyChanged\"",
    ] {
        assert!(
            published.iter().any(|payload| payload.contains(needle)),
            "evento {needle} assente: {published:?}"
        );
    }
    let policy_event = published
        .iter()
        .find(|payload| payload.contains("\"policyChanged\""))
        .expect("evento di policy");
    assert!(
        !policy_event.contains("\"controller\""),
        "un cambio di policy non appartiene a un controller: {policy_event}"
    );
}

#[test]
fn adapter_enablement_requires_confirmation_and_publishes_adapter_changed() {
    let scratch = Scratch::new();
    let program = scratch.0.join("reference-adapter");
    let adapters_path = scratch.0.join(administration::ADAPTERS_FILE);

    let shared = shared_root(&scratch.0);
    let (mut journal, _) = Journal::open(shared.clone()).expect("journal");
    let admin = Administration::open(&shared).expect("amministrazione");

    let refused = admin.enable_adapter(
        administration::REFERENCE_ADAPTER,
        program.to_str().expect("percorso UTF-8"),
        &[],
        Confirmation::Missing,
        &mut journal,
    );
    assert!(matches!(
        refused,
        Err(AdminError::ConfirmationRequired { .. })
    ));
    assert!(!adapters_path.exists());

    let applied = admin
        .enable_adapter(
            administration::REFERENCE_ADAPTER,
            program.to_str().expect("percorso UTF-8"),
            &[],
            Confirmation::Confirmed,
            &mut journal,
        )
        .expect("abilitazione confermata");
    assert!(applied.change.changed);
    assert_eq!(applied.change.name, administration::REFERENCE_ADAPTER);

    let again = admin
        .enable_adapter(
            administration::REFERENCE_ADAPTER,
            program.to_str().expect("percorso UTF-8"),
            &[],
            Confirmation::Missing,
            &mut journal,
        )
        .expect("abilitazione identica");
    assert!(!again.change.changed);
    assert!(again.event_seq.is_none());

    let published = payloads(&events(&journal));
    assert_eq!(
        published
            .iter()
            .filter(|payload| payload.contains("\"adapterChanged\""))
            .count(),
        1,
        "atteso un solo adapterChanged: {published:?}"
    );

    let agents = administration::agents(&admin.adapters().expect("adapter"));
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].name, administration::REFERENCE_ADAPTER);
    assert!(agents[0].configured);
    assert!(!agents[0].detected, "il programma di prova non esiste");
    assert!(!agents[0].linked && !agents[0].controllable);
}

/// AD-054: la disabilitazione è l'inverso dell'abilitazione — nessuna conferma,
/// la voce esce dal documento, un solo `adapterChanged` con la revisione
/// avanzata — e ripeterla non cambia nulla.
#[test]
fn adapter_removal_takes_the_entry_out_and_publishes_adapter_changed_once() {
    let scratch = Scratch::new();
    let program = scratch.0.join("reference-adapter");
    let adapters_path = scratch.0.join(administration::ADAPTERS_FILE);

    let shared = shared_root(&scratch.0);
    let (mut journal, _) = Journal::open(shared.clone()).expect("journal");
    let admin = Administration::open(&shared).expect("amministrazione");
    admin
        .enable_adapter(
            administration::REFERENCE_ADAPTER,
            program.to_str().expect("percorso UTF-8"),
            &[],
            Confirmation::Confirmed,
            &mut journal,
        )
        .expect("abilitazione confermata");

    // Un nome fuori dalla tabella non si disabilita, come non si abilita.
    assert!(matches!(
        admin.disable_adapter("other", &mut journal),
        Err(AdminError::Adapters { .. })
    ));

    let removed = admin
        .disable_adapter(administration::REFERENCE_ADAPTER, &mut journal)
        .expect("disabilitazione");
    assert!(removed.change.changed);
    assert_eq!(removed.change.revision, 2);
    assert!(removed.durability.is_some());
    assert!(removed.event_seq.is_some());
    let document = std::fs::read_to_string(&adapters_path).expect("adapters.json");
    assert!(
        document.contains("\"adapters\":[]"),
        "la voce è uscita dal documento: {document}"
    );
    assert!(
        admin.adapters().expect("adapter").entries().is_empty(),
        "nessun adapter abilitato"
    );

    // Una voce già tolta non cambia nulla e non pubblica un secondo evento.
    let again = admin
        .disable_adapter(administration::REFERENCE_ADAPTER, &mut journal)
        .expect("voce già tolta");
    assert!(!again.change.changed);
    assert!(again.durability.is_none());
    assert!(again.event_seq.is_none());

    let published = payloads(&events(&journal));
    let changed: Vec<&String> = published
        .iter()
        .filter(|payload| payload.contains("\"adapterChanged\""))
        .collect();
    assert_eq!(changed.len(), 2, "attesi due adapterChanged: {published:?}");
    assert!(
        changed[1].contains("\"revision\":2"),
        "la rimozione porta la revisione avanzata: {}",
        changed[1]
    );
    assert!(
        changed[1].contains("\"change\":\"removed\"") && !changed[0].contains("\"change\""),
        "soltanto la rimozione porta change=removed: {changed:?}"
    );
}

#[test]
fn doctor_reports_without_creating_files() {
    let scratch = Scratch::new();
    let verified = platform::prepare_root(&scratch.0).expect("radice verificata");
    let before = entries(&scratch.0);
    let report = doctor::diagnose(&verified);
    assert_eq!(entries(&scratch.0), before, "doctor non deve scrivere");

    assert_ne!(report.level(), Level::Failure);
    let named = |name: &str| {
        report
            .checks()
            .iter()
            .find(|check| check.name == name)
            .unwrap_or_else(|| panic!("controllo {name} assente"))
    };
    assert_eq!(named("radice: modo").level, Level::Ok);
    assert_eq!(named("controllers.json").level, Level::Note);
    assert_eq!(named("journal.redb").level, Level::Note);
    assert_eq!(named("log").level, Level::Ok);
    assert_eq!(named("keys.json: modo").level, Level::Note);
    // D11: il referto nomina l'archivio delle chiavi, assente in una radice
    // mai avviata, senza presentarlo come errore.
    assert!(
        report
            .checks()
            .iter()
            .any(|check| check.name == "keys.json" && check.detail.contains("prima esecuzione")),
        "atteso il controllo dell'archivio delle chiavi"
    );
}

fn entries(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(root)
        .expect("radice leggibile")
        .map(|entry| {
            entry
                .expect("voce")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}
