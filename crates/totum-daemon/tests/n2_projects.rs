//! Prove d'integrazione N2 (AD-059): l'elenco dei progetti consentiti in
//! `administration`, il registro dei controller allo schema 4 con le azioni e
//! il residente che legge `projects.json` all'avvio.
//!
//! Ogni prova usa radici temporanee sotto `/tmp` — corte, perché `sun_path` su
//! macOS è di 103 byte — e non tocca il profilo reale. Le prove di processo
//! richiedono la build del workspace (`cargo test --workspace`): usano
//! `totum` e `totum-daemon` compilati accanto. Le prove sono scritte prima
//! dell'implementazione e non si toccano; una prova che sembra sbagliata si
//! segnala nella PR.

#![cfg(unix)]

#[path = "support/harness.rs"]
mod harness;

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use totum_contract::ProjectId;
use totum_daemon::administration::{
    self, AdminError, Administration, Confirmation, MAX_PROJECTS, PROJECTS_FILE, ProjectChangeKind,
    load_projects, project_id_for, resolve_directory,
};
use totum_daemon::controller_registry::{CONTROLLERS_FILE, ControllerGrants};
use totum_daemon::diagnostics::events as log_events;
use totum_daemon::journal::Journal;
use totum_daemon::platform::{self, SharedRoot};
use totum_daemon::streaming::{self, Decoded, Destination, StreamEvent};

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(50);

static NEXT: AtomicU32 = AtomicU32::new(0);

// --- attrezzatura -----------------------------------------------------------

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-n2");
        fs::create_dir_all(base).expect("directory base creabile");
        let base = base.canonicalize().expect("base canonica");
        let path = base.join(format!(
            "{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).expect("directory di prova creabile");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
            .expect("permessi della directory di prova");
        let scratch = Scratch { path };
        let state = scratch.state();
        fs::create_dir_all(&state).expect("radice creata");
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700))
            .expect("permessi della radice");
        scratch
    }

    /// Radice di stato per account sotto la base di prova.
    fn state(&self) -> PathBuf {
        #[cfg(target_os = "macos")]
        {
            self.path.join("Library/Application Support/Totum")
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.path.join("state/totum")
        }
    }

    /// Una cartella di progetto esistente sotto la base di prova.
    fn folder(&self, name: &str) -> PathBuf {
        let path = self.path.join(name);
        fs::create_dir(&path).expect("cartella di prova creata");
        path
    }

    fn shared(&self) -> SharedRoot {
        let verified = platform::prepare_root(&self.state()).expect("radice verificata");
        harness::lock(verified).expect("lock della radice").share()
    }

    fn write_document(&self, name: &str, bytes: &[u8]) {
        let path = self.state().join(name);
        fs::write(&path, bytes).expect("documento scritto");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
            .expect("protezione del documento");
    }

    fn read_document(&self, name: &str) -> Vec<u8> {
        fs::read(self.state().join(name)).expect("documento letto")
    }

    fn document_exists(&self, name: &str) -> bool {
        self.state().join(name).exists()
    }

    fn totum(&self) -> Command {
        let mut command = Command::new(sibling_binary("totum"));
        environment(&mut command, &self.path);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        harness::output(self.totum().args(args)).expect("totum eseguito")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn environment(command: &mut Command, base: &Path) {
    command.env("HOME", base);
    #[cfg(not(target_os = "macos"))]
    {
        command.env("XDG_STATE_HOME", base.join("state"));
        command.env("XDG_CONFIG_HOME", base.join("config"));
    }
}

fn sibling_binary(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_totum-daemon")).with_file_name(name);
    assert!(
        path.is_file(),
        "binario {} assente: esegui `cargo test --workspace` per compilarlo",
        path.display()
    );
    path
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("uscita con codice")
}

fn text(path: &Path) -> &str {
    path.to_str().expect("percorso UTF-8")
}

/// La radice verificata della prova, per i lettori che non passano da
/// un'amministrazione aperta.
fn verified(scratch: &Scratch) -> platform::VerifiedRoot {
    platform::prepare_root(&scratch.state()).expect("radice verificata")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// L'identificativo che la specifica fissa, calcolato qui per conto suo.
fn expected_id(canonical_path: &str) -> String {
    format!(
        "prj.{}",
        hex(&Sha256::digest(canonical_path.as_bytes())[..8])
    )
}

/// Tutti i record del journal di ogni dominio, letti a pagine: il payload
/// com'è scritto.
fn journal_payloads(journal: &Journal) -> Vec<Vec<u8>> {
    const PAGE: usize = 16;
    let mut payloads = Vec::new();
    let mut after = 0;
    loop {
        let page = journal
            .read_after(after, PAGE)
            .expect("lettura del journal");
        let full = page.len() == PAGE;
        if let Some(last) = page.last() {
            after = last.sequence;
        }
        payloads.extend(page.into_iter().map(|event| event.payload));
        if !full {
            return payloads;
        }
    }
}

fn stream_events(journal: &Journal) -> Vec<StreamEvent> {
    journal_payloads(journal)
        .into_iter()
        .filter_map(|payload| match streaming::decode(&payload) {
            Ok(Decoded::Event(event)) => Some(event),
            Ok(Decoded::Foreign) => None,
            Err(error) => panic!("evento del flusso non valido: {error}"),
        })
        .collect()
}

/// I record `admin.changed` del log della radice, come documenti redatti.
fn admin_changed(shared: &SharedRoot) -> Vec<(Vec<String>, String)> {
    let records =
        log_events::read_locked(shared, 200, log_events::LogMinLevel::Info).expect("log letto");
    records
        .records
        .iter()
        .filter(|record| record.code == log_events::Event::ADMIN_CHANGED)
        .map(|record| {
            let identifiers = [
                &record.session,
                &record.request,
                &record.controller,
                &record.adapter,
                &record.project,
            ]
            .into_iter()
            .flatten()
            .cloned()
            .collect();
            (
                identifiers,
                serde_json::to_string(record).expect("record JSON"),
            )
        })
        .collect()
}

struct Daemon {
    child: Child,
    stderr: PathBuf,
}

impl Daemon {
    fn spawn(scratch: &Scratch) -> Self {
        let stderr = scratch.path.join(format!(
            "daemon-{}.err",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut command = Command::new(env!("CARGO_BIN_EXE_totum-daemon"));
        environment(&mut command, &scratch.path);
        let child = harness::spawn(command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(
            Stdio::from(File::create(&stderr).expect("log standard error")),
        ))
        .expect("daemon avviato");
        Daemon { child, stderr }
    }

    fn stderr(&self) -> String {
        fs::read_to_string(&self.stderr).unwrap_or_default()
    }

    fn wait_ready(&mut self) {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let stderr = self.stderr();
            // La lettura può avvenire a metà scrittura: la riga deve essere completa.
            if let Some(marker) = stderr.find(" pronto:")
                && stderr[marker..].contains('\n')
            {
                return;
            }
            if let Some(status) = self.child.try_wait().expect("stato del figlio") {
                panic!("il daemon è terminato prima della prontezza: {status}\nstderr:\n{stderr}");
            }
            assert!(
                Instant::now() < deadline,
                "il daemon non è pronto entro {READY_TIMEOUT:?}\nstderr:\n{stderr}"
            );
            std::thread::sleep(POLL);
        }
    }

    fn stop(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Avvia il daemon e attende la prontezza.
fn ready(scratch: &Scratch) -> Daemon {
    let mut daemon = Daemon::spawn(scratch);
    daemon.wait_ready();
    daemon
}

/// Un messaggio del canale amministrativo e la sua risposta, come documento.
fn admin_exchange(state: &Path, request: &str) -> serde_json::Value {
    let mut stream =
        UnixStream::connect(state.join("admin.sock")).expect("connessione ad admin.sock");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("scadenza di lettura");
    let mut frame = (request.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(request.as_bytes());
    stream.write_all(&frame).expect("richiesta scritta");
    let mut header = [0u8; 4];
    stream.read_exact(&mut header).expect("intestazione");
    let mut document = vec![0u8; u32::from_be_bytes(header) as usize];
    stream.read_exact(&mut document).expect("corpo");
    serde_json::from_slice(&document).expect("risposta JSON")
}

// --- progetti consentiti ----------------------------------------------------

/// L'identificativo è `prj.` più i primi 8 byte di `SHA-256` del percorso
/// canonico; la cartella dev'essere assoluta ed esistente, e un collegamento
/// o una grafia non canonica risolvono alla stessa cartella.
#[test]
fn the_identifier_follows_the_canonical_path_and_the_folder_must_exist() {
    let scratch = Scratch::new("identifier");
    let real = scratch.folder("totum-daemon");
    let alias = scratch.path.join("alias");
    std::os::unix::fs::symlink(&real, &alias).expect("collegamento simbolico");
    let canonical = real.canonicalize().expect("percorso canonico");
    let id = expected_id(text(&canonical));

    assert_eq!(project_id_for(text(&canonical)), id);
    assert!(id.starts_with("prj.") && id.len() == 20, "{id}");
    assert!(
        id[4..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f')),
        "16 esadecimali minuscoli: {id}"
    );
    // Un percorso diverso ha un identificativo diverso.
    assert_ne!(project_id_for("/Users/x/altro"), id);

    let project = resolve_directory(text(&alias), Some("Totum daemon")).expect("cartella risolta");
    assert_eq!(project.project_id, id);
    assert_eq!(project.path, text(&canonical), "il collegamento è risolto");
    assert_eq!(project.label.as_deref(), Some("Totum daemon"));
    assert_eq!(project.label(), "Totum daemon");

    let unlabelled = resolve_directory(text(&alias), None).expect("cartella risolta");
    assert!(
        unlabelled.label.is_none(),
        "l'etichetta facoltativa non si scrive"
    );
    assert_eq!(
        unlabelled.label(),
        "totum-daemon",
        "vale il nome della cartella"
    );
    let spelled = format!("{}/./", text(&alias));
    assert_eq!(
        resolve_directory(&spelled, None)
            .expect("grafia")
            .project_id,
        id
    );

    let relative = resolve_directory("totum-daemon", None).expect_err("percorso relativo");
    assert!(
        matches!(&relative, AdminError::Projects { detail } if detail.contains("assoluto")),
        "{relative}"
    );
    let missing = scratch.path.join("missing");
    assert!(
        matches!(
            resolve_directory(text(&missing), None),
            Err(AdminError::Io { .. })
        ),
        "una cartella che non c'è non si registra"
    );
    let file = scratch.path.join("file");
    fs::write(&file, b"").expect("file di prova");
    let not_a_folder = resolve_directory(text(&file), None).expect_err("non è una cartella");
    assert!(
        matches!(&not_a_folder, AdminError::Projects { detail } if detail.contains("cartella")),
        "{not_a_folder}"
    );
    let long = format!("/{}", "a".repeat(4096));
    assert!(resolve_directory(&long, None).is_err(), "oltre 4096 byte");
    assert!(
        resolve_directory(text(&alias), Some(&"é".repeat(257))).is_err(),
        "etichetta oltre 256 caratteri"
    );
}

/// Aggiungere è un ampliamento: senza conferma nulla è scritto; con conferma
/// il documento nasce alla revisione 1, l'evento `projectChanged` è pubblicato
/// con la destinazione del progetto e il log riceve `admin.changed` col solo
/// identificativo. Percorso ed etichetta non raggiungono mai journal e log.
#[test]
fn adding_a_project_requires_confirmation_and_publishes_project_changed() {
    let scratch = Scratch::new("add");
    let folder = scratch.folder("totum daemon");
    let label = "Totum daemon";
    let shared = scratch.shared();
    let (mut journal, _) = Journal::open(shared.clone()).expect("journal");
    let admin = Administration::open(&shared).expect("amministrazione");
    let canonical = folder.canonicalize().expect("percorso canonico");
    let id = expected_id(text(&canonical));

    let listed = admin.projects().expect("elenco");
    assert!(listed.entries().is_empty(), "file assente: nessun progetto");
    assert!(
        !scratch.document_exists(PROJECTS_FILE),
        "la lettura non crea nulla"
    );

    let refused = admin.add_project(
        text(&folder),
        Some(label),
        Confirmation::Missing,
        &mut journal,
    );
    assert!(
        matches!(refused, Err(AdminError::ConfirmationRequired { .. })),
        "senza conferma l'aggiunta è rifiutata"
    );
    assert!(
        !scratch.document_exists(PROJECTS_FILE),
        "un rifiuto non scrive"
    );
    assert!(
        journal_payloads(&journal).is_empty(),
        "un rifiuto non journala"
    );

    let applied = admin
        .add_project(
            text(&folder),
            Some(label),
            Confirmation::Confirmed,
            &mut journal,
        )
        .expect("aggiunta confermata");
    assert!(applied.change.changed);
    assert_eq!(applied.change.kind, ProjectChangeKind::Added);
    assert_eq!(applied.change.project_id, id);
    assert_eq!(applied.change.revision, 1);
    assert!(applied.durability.is_some());
    assert!(applied.event_seq.is_some());

    // La stessa cartella — con un'altra grafia e un'altra etichetta — non
    // cambia nulla: né revisione, né evento, né traccia nel log.
    let again = admin
        .add_project(
            &format!("{}/.", text(&folder)),
            Some("Altro"),
            Confirmation::Missing,
            &mut journal,
        )
        .expect("aggiunta identica");
    assert!(!again.change.changed);
    assert_eq!(again.change.revision, 1);
    assert!(again.durability.is_none());
    assert!(again.event_seq.is_none());
    assert_eq!(
        admin
            .projects()
            .expect("elenco")
            .get(&id)
            .map(|project| project.label()),
        Some(label),
        "l'etichetta non cambia con una seconda aggiunta"
    );

    let document = String::from_utf8(scratch.read_document(PROJECTS_FILE)).expect("UTF-8");
    assert!(
        document.starts_with("{\"schemaVersion\":1,\"revision\":1,\"projects\":[{"),
        "{document}"
    );
    assert!(
        document.ends_with("}\n"),
        "un solo a capo finale: {document:?}"
    );
    let listed = admin.projects().expect("elenco");
    assert_eq!(listed.revision(), 1);
    assert_eq!(listed.entries().len(), 1);
    assert_eq!(listed.entries()[0].path, text(&canonical));

    let events = stream_events(&journal);
    let changed: Vec<&StreamEvent> = events
        .iter()
        .filter(|event| event.payload.contains("\"projectChanged\""))
        .collect();
    assert_eq!(
        changed.len(),
        1,
        "atteso un solo projectChanged: {events:?}"
    );
    assert_eq!(
        changed[0].destination,
        Destination::project(ProjectId::new(id.clone()).expect("identificativo")),
        "la destinazione è il progetto, coperta da `hub` o `project:<id>`"
    );
    assert_eq!(
        changed[0].project.as_ref().map(ProjectId::as_str),
        Some(id.as_str())
    );
    let payload = &changed[0].payload;
    assert_eq!(
        payload,
        &format!(
            "{{\"schemaVersion\":1,\"kind\":\"projectChanged\",\"project\":\"{id}\",\"change\":\"added\"}}"
        )
    );

    for payload in journal_payloads(&journal) {
        let payload = String::from_utf8_lossy(&payload);
        assert!(
            !payload.contains(text(&canonical)) && !payload.contains(label),
            "il percorso e l'etichetta non entrano nel journal: {payload}"
        );
    }
    let noted = admin_changed(&shared);
    assert_eq!(noted.len(), 1, "una sola modifica applicata: {noted:?}");
    assert_eq!(noted[0].0, vec![id.clone()]);
    assert!(
        !noted[0].1.contains(text(&canonical)) && !noted[0].1.contains(label),
        "il percorso e l'etichetta non entrano nel log: {}",
        noted[0].1
    );
}

/// Togliere non richiede conferma, pubblica un solo `projectChanged` con
/// `removed` e lascia il documento con l'elenco vuoto; ripeterlo non cambia
/// nulla. Una cartella tolta e riaggiunta riprende lo stesso identificativo.
#[test]
fn removing_a_project_publishes_project_changed_once_and_is_idempotent() {
    let scratch = Scratch::new("remove");
    let folder = scratch.folder("totum-daemon");
    let shared = scratch.shared();
    let (mut journal, _) = Journal::open(shared.clone()).expect("journal");
    let admin = Administration::open(&shared).expect("amministrazione");
    let canonical = folder.canonicalize().expect("percorso canonico");
    let id = expected_id(text(&canonical));

    // Un identificativo fuori formato non è una rimozione.
    assert!(
        matches!(
            admin.remove_project("prj.XYZ", &mut journal),
            Err(AdminError::Projects { .. })
        ),
        "fuori formato"
    );
    let absent = admin
        .remove_project(&id, &mut journal)
        .expect("voce assente");
    assert!(!absent.change.changed);
    assert_eq!(absent.change.kind, ProjectChangeKind::Removed);
    assert!(!scratch.document_exists(PROJECTS_FILE), "nulla è scritto");

    admin
        .add_project(text(&folder), None, Confirmation::Confirmed, &mut journal)
        .expect("aggiunta");
    let removed = admin.remove_project(&id, &mut journal).expect("rimozione");
    assert!(removed.change.changed);
    assert_eq!(removed.change.kind, ProjectChangeKind::Removed);
    assert_eq!(removed.change.revision, 2);
    assert!(removed.durability.is_some());
    assert!(removed.event_seq.is_some());
    let document = String::from_utf8(scratch.read_document(PROJECTS_FILE)).expect("UTF-8");
    assert_eq!(
        document, "{\"schemaVersion\":1,\"revision\":2,\"projects\":[]}\n",
        "l'elenco vuoto resta nel documento"
    );
    assert!(admin.projects().expect("elenco").entries().is_empty());

    let again = admin
        .remove_project(&id, &mut journal)
        .expect("seconda rimozione");
    assert!(!again.change.changed);
    assert!(again.event_seq.is_none());
    let readded = admin
        .add_project(text(&folder), None, Confirmation::Confirmed, &mut journal)
        .expect("riaggiunta");
    assert_eq!(readded.change.project_id, id, "lo stesso identificativo");
    assert_eq!(readded.change.revision, 3);

    let published: Vec<String> = stream_events(&journal)
        .iter()
        .filter(|event| event.payload.contains("\"projectChanged\""))
        .map(|event| event.payload.clone())
        .collect();
    assert_eq!(
        published.len(),
        3,
        "aggiunta, rimozione e riaggiunta: {published:?}"
    );
    assert!(
        published[1].contains("\"change\":\"removed\"") && published[1].contains(&id),
        "{}",
        published[1]
    );
    assert_eq!(
        admin_changed(&shared).len(),
        3,
        "una traccia per modifica applicata"
    );
}

/// Il documento è letto con rigore: campi esatti, identificativi coerenti col
/// percorso, forme canoniche, revisione e limiti. Un documento inutilizzabile
/// o di schema futuro è un rifiuto che nomina il file, mai una riparazione.
#[test]
fn a_projects_document_is_read_strictly_and_never_repaired() {
    let scratch = Scratch::new("strict");
    // Il lock resta qui: i lettori lavorano sulla radice sotto lo stesso lock
    // dell'amministrazione.
    let _shared = scratch.shared();
    let root = &verified(&scratch);
    let canonical = "/Users/x/totum-daemon";
    let id = project_id_for(canonical);
    let other = project_id_for("/Users/x/altro");
    let entry = format!(r#"{{"projectId":"{id}","path":"{canonical}"}}"#);

    assert!(
        load_projects(root)
            .expect("file assente")
            .entries()
            .is_empty(),
        "file assente significa nessun progetto"
    );

    let valid = format!(r#"{{"schemaVersion":1,"revision":3,"projects":[{entry}]}}"#);
    scratch.write_document(PROJECTS_FILE, valid.as_bytes());
    let listed = load_projects(root).expect("documento valido");
    assert_eq!(listed.revision(), 3);
    assert_eq!(listed.entries().len(), 1);
    assert_eq!(listed.entries()[0].project_id, id);
    assert_eq!(listed.entries()[0].label(), "totum-daemon");
    assert_eq!(
        String::from_utf8_lossy(&scratch.read_document(PROJECTS_FILE)),
        valid,
        "la lettura non riscrive"
    );

    for (what, document) in [
        (
            "campo sconosciuto",
            format!(r#"{{"schemaVersion":1,"revision":3,"projects":[{entry}],"extra":1}}"#),
        ),
        (
            "campo sconosciuto in una voce",
            format!(
                r#"{{"schemaVersion":1,"revision":3,"projects":[{{"projectId":"{id}","path":"{canonical}","cwd":"/Users/x"}}]}}"#
            ),
        ),
        (
            "revisione nulla",
            format!(r#"{{"schemaVersion":1,"revision":0,"projects":[{entry}]}}"#),
        ),
        (
            "identificativo non corrispondente al percorso",
            format!(
                r#"{{"schemaVersion":1,"revision":3,"projects":[{{"projectId":"{other}","path":"{canonical}"}}]}}"#
            ),
        ),
        (
            "identificativo fuori formato",
            r#"{"schemaVersion":1,"revision":3,"projects":[{"projectId":"prj.ZZZZ","path":"/Users/x/totum-daemon"}]}"#.to_owned(),
        ),
        (
            "percorso relativo",
            r#"{"schemaVersion":1,"revision":3,"projects":[{"projectId":"prj.0123456789abcdef","path":"totum-daemon"}]}"#.to_owned(),
        ),
        (
            "percorso con `..`",
            r#"{"schemaVersion":1,"revision":3,"projects":[{"projectId":"prj.0123456789abcdef","path":"/Users/x/../x/totum-daemon"}]}"#.to_owned(),
        ),
        (
            "percorso con NUL",
            r#"{"schemaVersion":1,"revision":3,"projects":[{"projectId":"prj.0123456789abcdef","path":"/Users/x/\u0000"}]}"#.to_owned(),
        ),
        (
            "etichetta vuota",
            format!(
                r#"{{"schemaVersion":1,"revision":3,"projects":[{{"projectId":"{id}","path":"{canonical}","label":""}}]}}"#
            ),
        ),
        (
            "etichetta oltre 256 caratteri",
            format!(
                r#"{{"schemaVersion":1,"revision":3,"projects":[{{"projectId":"{id}","path":"{canonical}","label":"{}"}}]}}"#,
                "a".repeat(257)
            ),
        ),
        (
            "documento troncato",
            r#"{"schemaVersion":1,"revision":3,"projects":["#.to_owned(),
        ),
        (
            "non un oggetto",
            r#"[]"#.to_owned(),
        ),
    ] {
        scratch.write_document(PROJECTS_FILE, document.as_bytes());
        let refused = load_projects(root).expect_err(what);
        assert!(
            matches!(&refused, AdminError::Projects { .. }),
            "{what}: {refused}"
        );
        assert!(
            !refused.to_string().contains("/Users/x/totum-daemon"),
            "{what}: il dettaglio non nomina il percorso: {refused}"
        );
        assert_eq!(
            scratch.read_document(PROJECTS_FILE),
            document.as_bytes(),
            "{what}: il documento non viene riparato"
        );
    }

    // Un identificativo che nomina un altro percorso: rifiuto.
    let twice = format!(
        r#"{{"schemaVersion":1,"revision":3,"projects":[{entry},{{"projectId":"{id}","path":"/Users/x/altro"}}]}}"#
    );
    scratch.write_document(PROJECTS_FILE, twice.as_bytes());
    assert!(
        load_projects(root).is_err(),
        "identificativo ripetuto per due percorsi"
    );

    let too_many = {
        let mut entries = Vec::new();
        for index in 0..=MAX_PROJECTS {
            let path = format!("/Users/x/p{index:03}");
            entries.push(format!(
                r#"{{"projectId":"{}","path":"{path}"}}"#,
                project_id_for(&path)
            ));
        }
        format!(
            r#"{{"schemaVersion":1,"revision":1,"projects":[{}]}}"#,
            entries.join(",")
        )
    };
    scratch.write_document(PROJECTS_FILE, too_many.as_bytes());
    assert!(
        matches!(
            load_projects(root),
            Err(AdminError::Projects { detail }) if detail.contains("64")
        ),
        "oltre 64 progetti"
    );

    scratch.write_document(
        PROJECTS_FILE,
        br#"{"schemaVersion":2,"revision":1,"projects":[]}"#,
    );
    assert!(
        matches!(
            load_projects(root),
            Err(AdminError::UnsupportedSchema { file, schema_version })
                if file == PROJECTS_FILE && schema_version == 2
        ),
        "schema futuro"
    );
    assert_eq!(
        scratch.read_document(PROJECTS_FILE),
        br#"{"schemaVersion":2,"revision":1,"projects":[]}"#,
        "lo schema futuro resta com'è"
    );

    // Protezioni errate: la lettura è rifiutata dalla piattaforma, senza riparare.
    fs::set_permissions(
        scratch.state().join(PROJECTS_FILE),
        fs::Permissions::from_mode(0o644),
    )
    .expect("protezione errata");
    let refused = load_projects(root).expect_err("protezioni errate");
    assert!(matches!(refused, AdminError::Platform(_)), "{refused}");
    assert!(refused.to_string().contains(PROJECTS_FILE), "{refused}");
    assert!(
        matches!(
            fs::metadata(scratch.state().join(PROJECTS_FILE))
                .expect("documento")
                .permissions()
                .mode()
                & 0o777,
            0o644
        ),
        "la lettura non corregge le protezioni"
    );
}

// --- registro dei controller, schema 4 --------------------------------------

const SCHEMA_3: &[u8] = br#"{"schemaVersion":3,"grantRevision":2,"controllers":[{"id":"ctrl-1","name":"Telefono","state":"active","revision":1,"grants":{"maxClass":"medium","destinations":[{"kind":"hub"}],"kinds":["approval","input"]}},{"id":"ctrl-2","name":"Tablet","state":"active","revision":2,"grants":{"maxClass":"high","destinations":[],"kinds":[]},"publicKey":"021111111111111111111111111111111111111111111111111111111111111111","firstContact":1765800000000,"relayCredential":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}]}"#;

/// Un registro schema 3 — e uno schema 2 — è letto con `actions` vuoto e
/// riscritto in schema 4 all'avvio sotto lock e alla prima modifica; il
/// contenitore iniziale e gli schemi futuri restano come sono, e un documento
/// schema 3 che portasse `actions` è un rifiuto.
#[test]
fn a_schema_3_registry_is_read_with_empty_actions_and_rewritten_in_schema_4() {
    let scratch = Scratch::new("registry");

    for (label, document) in [
        ("schema 3", SCHEMA_3),
        (
            "schema 2",
            br#"{"schemaVersion":2,"grantRevision":1,"controllers":[{"id":"ctrl-1","name":"Telefono","state":"active","revision":1,"grants":{"maxClass":"medium","destinations":[{"kind":"hub"}],"kinds":["approval","input"]}}]}"#.as_slice(),
        ),
    ] {
        scratch.write_document(CONTROLLERS_FILE, document);
        let shared = scratch.shared();
        let registry = administration::load_registry(&verified(&scratch)).expect(label);
        assert!(
            registry
                .controllers()
                .iter()
                .all(|controller| controller.grants.actions.is_empty()),
            "{label}: nessuna azione nei documenti precedenti"
        );
        assert_eq!(
            scratch.read_document(CONTROLLERS_FILE),
            document,
            "{label}: la lettura non riscrive"
        );

        let upgrade = administration::upgrade_registry(&shared, 0).expect("migrazione");
        assert!(upgrade.migrated, "{label}");
        assert!(upgrade.durability.is_some(), "{label}");
        let rewritten = String::from_utf8(scratch.read_document(CONTROLLERS_FILE)).expect("UTF-8");
        assert!(rewritten.contains("\"schemaVersion\":5"), "{label}: {rewritten}");
        assert!(!rewritten.contains("\"actions\""), "{label}: {rewritten}");
        assert!(rewritten.contains("\"id\":\"ctrl-1\"") && rewritten.contains("\"name\":\"Telefono\""));
        assert!(rewritten.contains("\"maxClass\":\"medium\"") && rewritten.contains("\"kinds\":[\"approval\",\"input\"]"));

        let second = administration::upgrade_registry(&shared, 0).expect("seconda apertura");
        assert!(!second.migrated);
        assert_eq!(second.durability, None);
        assert_eq!(
            scratch.read_document(CONTROLLERS_FILE),
            rewritten.as_bytes(),
            "{label}: la seconda chiamata è identica"
        );
    }

    // Contenuti conservati per intero: la chiave, il primo contatto e la
    // credenziale dello schema 3 restano dove erano. Il lock è rilasciato
    // prima del ciclo seguente, che lo prende di nuovo.
    {
        scratch.write_document(CONTROLLERS_FILE, SCHEMA_3);
        let shared = scratch.shared();
        administration::upgrade_registry(&shared, 0).expect("migrazione");
        let registry = administration::load_registry(&verified(&scratch)).expect("registro");
        assert_eq!(registry.grant_revision(), 2);
        assert_eq!(registry.controllers().len(), 2);
        let tablet = registry.get("ctrl-2").expect("voce");
        assert_eq!(tablet.first_contact, Some(1_765_800_000_000));
        assert!(tablet.public_key.is_some() && tablet.relay_credential.is_some());
    }

    // Un documento schema 3 non può portare `actions`: è un rifiuto, non una
    // migrazione implicita.
    let smuggled = br#"{"schemaVersion":3,"grantRevision":1,"controllers":[{"id":"ctrl-1","name":"Telefono","state":"active","revision":1,"grants":{"maxClass":"high","destinations":[],"kinds":[],"actions":["startSession"]}}]}"#;
    scratch.write_document(CONTROLLERS_FILE, smuggled);
    assert!(
        administration::load_registry(&verified(&scratch)).is_err(),
        "uno schema 3 con actions è un rifiuto"
    );

    for untouched in [
        br#"{"schemaVersion":1,"grantRevision":0,"controllers":[]}"#.as_slice(),
        br#"{"schemaVersion":5,"grantRevision":0,"controllers":[]}"#.as_slice(),
    ] {
        scratch.write_document(CONTROLLERS_FILE, untouched);
        let shared = scratch.shared();
        let upgrade = administration::upgrade_registry(&shared, 0).expect("lettura");
        assert!(!upgrade.migrated, "nessuna riscrittura: {untouched:?}");
        assert_eq!(upgrade.durability, None);
        assert_eq!(
            scratch.read_document(CONTROLLERS_FILE),
            untouched,
            "il documento resta identico"
        );
    }
}

/// All'ultima voce si arriva con 64 progetti e non oltre: la sessantacinquesima
/// è rifiutata senza scrivere.
#[test]
fn the_list_holds_at_most_sixty_four_projects() {
    let scratch = Scratch::new("limit");
    let shared = scratch.shared();
    let (mut journal, _) = Journal::open(shared.clone()).expect("journal");
    let admin = Administration::open(&shared).expect("amministrazione");
    for index in 0..MAX_PROJECTS {
        let folder = scratch.folder(&format!("p{index:03}"));
        admin
            .add_project(text(&folder), None, Confirmation::Confirmed, &mut journal)
            .expect("aggiunta");
    }
    let before = scratch.read_document(PROJECTS_FILE);
    assert_eq!(
        admin.projects().expect("elenco").entries().len(),
        MAX_PROJECTS
    );
    let overflow = scratch.folder("overflow");
    let refused = admin
        .add_project(text(&overflow), None, Confirmation::Confirmed, &mut journal)
        .expect_err("oltre il limite");
    assert!(
        matches!(&refused, AdminError::Projects { detail } if detail.contains("64")),
        "{refused}"
    );
    assert_eq!(
        scratch.read_document(PROJECTS_FILE),
        before,
        "il rifiuto non scrive"
    );
    // Le voci sono in ordine di identificativo; tolta la prima, c'è posto.
    let listed = admin.projects().expect("elenco");
    let ids: Vec<&str> = listed
        .entries()
        .iter()
        .map(|project| project.project_id.as_str())
        .collect();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(ids, sorted);
    admin
        .remove_project(ids[0], &mut journal)
        .expect("rimozione");
    let again = admin
        .add_project(text(&overflow), None, Confirmation::Confirmed, &mut journal)
        .expect("c'è di nuovo posto");
    assert!(again.change.changed);
    assert_eq!(
        admin.projects().expect("elenco").entries().len(),
        MAX_PROJECTS
    );
}

// --- residente ---------------------------------------------------------------

/// Un `projects.json` presente ma inutilizzabile — malformato, di schema futuro
/// o con protezioni errate — ferma il residente con codice 1, un messaggio che
/// nomina il file e nessuna prontezza; il file non viene riparato. Un elenco
/// valido lascia partire il daemon.
#[test]
fn an_unusable_projects_file_stops_the_resident_with_code_1_naming_the_file() {
    let scratch = Scratch::new("resident");
    // Prima un avvio senza elenco, perché la radice sia completa.
    let first = ready(&scratch);
    assert!(!scratch.document_exists(PROJECTS_FILE));
    first.stop();

    for document in [
        b"{\"schemaVersion\":1,\"revision\":3,\"projects\":[".to_vec(),
        b"{\"schemaVersion\":2,\"revision\":1,\"projects\":[]}".to_vec(),
        b"{\"schemaVersion\":1,\"revision\":3,\"projects\":[{\"projectId\":\"prj.0123456789abcdef\",\"path\":\"relative\"}]}"
            .to_vec(),
    ] {
        scratch.write_document(PROJECTS_FILE, &document);
        let mut command = Command::new(env!("CARGO_BIN_EXE_totum-daemon"));
        environment(&mut command, &scratch.path);
        let output = harness::output(&mut command).expect("daemon eseguito");
        assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
        let reported = stderr(&output);
        assert!(reported.contains("avvio non riuscito"), "{reported}");
        assert!(reported.contains(PROJECTS_FILE), "{reported}");
        assert!(!reported.contains(" pronto:"), "{reported}");
        assert!(stdout(&output).is_empty(), "standard output vuoto");
        assert_eq!(
            scratch.read_document(PROJECTS_FILE),
            document,
            "il documento non viene riparato"
        );
    }

    scratch.write_document(
        PROJECTS_FILE,
        br#"{"schemaVersion":1,"revision":1,"projects":[]}"#,
    );
    fs::set_permissions(
        scratch.state().join(PROJECTS_FILE),
        fs::Permissions::from_mode(0o644),
    )
    .expect("protezione errata");
    let mut command = Command::new(env!("CARGO_BIN_EXE_totum-daemon"));
    environment(&mut command, &scratch.path);
    let output = harness::output(&mut command).expect("daemon eseguito");
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains(PROJECTS_FILE) && !stderr(&output).contains(" pronto:"),
        "{}",
        stderr(&output)
    );
    assert!(
        matches!(
            fs::metadata(scratch.state().join(PROJECTS_FILE))
                .expect("documento")
                .permissions()
                .mode()
                & 0o777,
            0o644
        ),
        "le protezioni non vengono riparate"
    );

    // Un elenco valido, con una cartella che c'è: il daemon parte.
    let folder = scratch.folder("totum-daemon");
    let canonical = folder.canonicalize().expect("percorso canonico");
    let document = format!(
        "{{\"schemaVersion\":1,\"revision\":1,\"projects\":[{{\"projectId\":\"{}\",\"path\":\"{}\"}}]}}\n",
        project_id_for(text(&canonical)),
        text(&canonical)
    );
    scratch.write_document(PROJECTS_FILE, document.as_bytes());
    let daemon = ready(&scratch);
    assert_eq!(
        scratch.read_document(PROJECTS_FILE),
        document.as_bytes(),
        "l'avvio non riscrive l'elenco"
    );
    daemon.stop();
}

/// Con il daemon vero: un registro schema 3 è riscritto in schema 4 all'avvio,
/// `--actions` concede `startSession` soltanto con `--confirm` e
/// `controllerList` porta `actions` soltanto per il controller che l'ha.
#[test]
fn controller_list_carries_actions_only_when_granted() {
    let scratch = Scratch::new("list-actions");
    // Prima un avvio senza registro, perché la radice sia completa.
    let first = ready(&scratch);
    first.stop();
    scratch.write_document(CONTROLLERS_FILE, SCHEMA_3);
    let daemon = ready(&scratch);
    let rewritten = String::from_utf8(scratch.read_document(CONTROLLERS_FILE)).expect("UTF-8");
    assert!(
        rewritten.contains("\"schemaVersion\":5") && !rewritten.contains("\"actions\""),
        "riscritto in schema 4 all'avvio, senza azioni: {rewritten}"
    );
    let list = admin_exchange(
        &scratch.state(),
        r#"{"surface":"admin","version":{"major":1,"minor":0},"id":"n2.list","type":"listControllers"}"#,
    );
    assert_eq!(list["type"], "controllerList", "{list}");
    assert_eq!(list["controllers"].as_array().expect("voci").len(), 2);
    for controller in list["controllers"].as_array().expect("voci") {
        assert!(
            controller.get("actions").is_none(),
            "nessuna azione concessa: {controller}"
        );
    }
    daemon.stop();

    let grants = [
        "controllers",
        "grants",
        "ctrl-1",
        "--max-class",
        "medium",
        "--destinations",
        "hub",
        "--kinds",
        "approval,input",
        "--actions",
        "startSession",
    ];
    let refused = scratch.run(&grants);
    assert_eq!(code(&refused), 1, "stderr: {}", stderr(&refused));
    assert!(stderr(&refused).contains("conferma esplicita richiesta"));
    assert_eq!(
        scratch.read_document(CONTROLLERS_FILE),
        rewritten.as_bytes(),
        "un rifiuto non riscrive"
    );

    let mut confirmed = grants.to_vec();
    confirmed.push("--confirm");
    let output = scratch.run(&confirmed);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let granted = String::from_utf8(scratch.read_document(CONTROLLERS_FILE)).expect("UTF-8");
    assert!(
        granted.contains("\"schemaVersion\":5")
            && granted.contains("\"actions\":[\"startSession\"]"),
        "{granted}"
    );

    let daemon = ready(&scratch);
    let list = admin_exchange(
        &scratch.state(),
        r#"{"surface":"admin","version":{"major":1,"minor":0},"id":"n2.list","type":"listControllers"}"#,
    );
    let phone = &list["controllers"][0];
    let tablet = &list["controllers"][1];
    assert_eq!(phone["controllerId"], "ctrl-1", "{list}");
    assert_eq!(phone["actions"], serde_json::json!(["startSession"]));
    assert!(tablet.get("actions").is_none(), "{list}");
    assert_eq!(
        phone["kinds"],
        serde_json::json!(["approval", "input"]),
        "i tipi di richiesta restano distinti dalle azioni"
    );
    daemon.stop();

    // Togliere l'azione è una riduzione: non richiede conferma.
    let reduced = scratch.run(&grants[..grants.len() - 2]);
    assert_eq!(code(&reduced), 0, "stderr: {}", stderr(&reduced));
    let reduced = String::from_utf8(scratch.read_document(CONTROLLERS_FILE)).expect("UTF-8");
    assert!(
        !reduced.contains("\"actions\""),
        "l'azione è tolta: {reduced}"
    );

    // I grant fissi di `local-test` non cambiano: l'azione non si concede.
    let enabled = scratch.run(&["controllers", "local-test", "enable", "--confirm"]);
    assert_eq!(code(&enabled), 0, "stderr: {}", stderr(&enabled));
    let before = scratch.read_document(CONTROLLERS_FILE);
    assert!(
        !String::from_utf8_lossy(&before).contains("\"actions\""),
        "abilitare local-test non concede azioni"
    );
    let mut with_action = grants.to_vec();
    with_action[2] = "local-test";
    with_action.push("--confirm");
    let output = scratch.run(&with_action);
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("fissi"), "{}", stderr(&output));
    assert_eq!(
        scratch.read_document(CONTROLLERS_FILE),
        before,
        "i grant fissi non cambiano"
    );
}

#[test]
fn the_fixed_grants_of_local_test_have_no_actions() {
    let grants = ControllerGrants::local_test();
    assert!(grants.actions.is_empty());
    assert!(ControllerGrants::none().actions.is_empty());
}
