//! Prove di processo N2 dei comandi di `totum`: l'elenco dei progetti
//! consentiti (`totum projects`) e l'opzione `--actions` dei grant (AD-059).
//!
//! Ogni prova usa una HOME temporanea sotto `/tmp`: nessun comando tocca il
//! profilo reale. `projects list` non richiede il lock; `projects add` e
//! `projects remove` lo acquisiscono e pubblicano `projectChanged` nel journal
//! della stessa radice. Le prove sono scritte prima dell'implementazione e non
//! si toccano; una prova che sembra sbagliata si segnala nella PR.

#![cfg(unix)]

use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use totum_daemon::administration::PROJECTS_FILE;
use totum_daemon::identity;
use totum_daemon::journal::Journal;
use totum_daemon::platform;
use totum_daemon::streaming::{self, Decoded};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-cli-n2");
        fs::create_dir_all(base).expect("directory base creabile");
        let path = base.join(format!(
            "{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).expect("directory di prova creabile");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
            .expect("permessi della directory di prova");
        Scratch { path }
    }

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

    fn create_state(&self) -> PathBuf {
        let state = self.state();
        fs::create_dir_all(&state).expect("radice di prova creabile");
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700))
            .expect("permessi della radice di prova");
        state
    }

    fn initialize(&self) -> PathBuf {
        let state = self.create_state();
        let verified = platform::prepare_root(&state).expect("radice verificata");
        let mut locked = platform::lock(verified).expect("lock della radice");
        identity::initialize(&mut locked).expect("identità inizializzata");
        state
    }

    /// Una cartella di progetto esistente sotto la HOME di prova.
    fn folder(&self, name: &str) -> PathBuf {
        let path = self.path.join(name);
        fs::create_dir(&path).expect("cartella di prova creata");
        path
    }

    /// Registro schema 3 di D13 P2: una voce attiva senza azioni, che in quello
    /// schema non esistono.
    fn seed_registry(&self, state: &Path) {
        let json = concat!(
            r#"{"schemaVersion":3,"grantRevision":1,"controllers":[{"id":"ctrl-1","#,
            r#""name":"Telefono","state":"active","revision":1,"grants":{"maxClass":"medium","#,
            r#""destinations":[{"kind":"hub"}],"kinds":["approval","input"]}}]}"#
        );
        let verified = platform::prepare_root(state).expect("radice verificata");
        let _ = fs::remove_file(state.join("controllers.json"));
        let mut file = verified
            .create_file(OsStr::new("controllers.json"))
            .expect("registro di prova");
        file.write_all(json.as_bytes()).expect("scrittura registro");
    }

    fn totum(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_totum"));
        command.env("HOME", &self.path);
        if cfg!(not(target_os = "macos")) {
            command.env("XDG_STATE_HOME", self.path.join("state"));
            command.env("XDG_CONFIG_HOME", self.path.join("config"));
        }
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.totum().args(args).output().expect("totum eseguito")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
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

fn text(path: &Path) -> String {
    path.to_str().expect("percorso UTF-8").to_owned()
}

/// L'identificativo che `totum projects add` ha stampato: `Progetto <id> …`.
fn added_id(output: &Output) -> String {
    let listing = stdout(output);
    let id = listing
        .strip_prefix("Progetto ")
        .and_then(|rest| rest.split(' ').next())
        .unwrap_or_else(|| panic!("riga dell'aggiunta inattesa: {listing}"));
    assert!(
        id.strip_prefix("prj.").is_some_and(|hex| hex.len() == 16),
        "identificativo fuori formato: {id}"
    );
    id.to_owned()
}

fn entries(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(root)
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

/// Payload degli eventi del flusso presenti nel journal della radice.
fn journal_events(state: &Path) -> Vec<String> {
    let verified = platform::prepare_root(state).expect("radice verificata");
    let locked = platform::lock(verified).expect("lock della radice");
    let shared = locked.share();
    let (journal, _) = Journal::open(shared).expect("journal");
    journal
        .read_after(0, 16)
        .expect("lettura del journal")
        .iter()
        .filter_map(|event| match streaming::decode(&event.payload) {
            Ok(Decoded::Event(event)) => Some(event.payload),
            Ok(Decoded::Foreign) => None,
            Err(error) => panic!("evento del flusso non valido: {error}"),
        })
        .collect()
}

#[test]
fn projects_list_add_and_remove_follow_the_rule_of_d10() {
    let scratch = Scratch::new("projects");
    let state = scratch.initialize();
    let folder = scratch.folder("totum-daemon");
    let canonical = folder.canonicalize().expect("percorso canonico");
    let label = "Totum daemon";
    let projects = state.join(PROJECTS_FILE);

    let output = scratch.run(&["projects"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("Nessun progetto configurato."));
    assert!(!projects.exists(), "la lettura non crea nulla");
    let output = scratch.run(&["projects", "list"]);
    assert_eq!(code(&output), 0);
    assert!(stdout(&output).contains("Nessun progetto configurato."));

    // Senza conferma l'aggiunta esce con 1 e non scrive nulla.
    let add = ["projects", "add", &text(&folder), "--label", label];
    let output = scratch.run(&add);
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("conferma esplicita richiesta"));
    assert!(!projects.exists(), "un rifiuto non crea projects.json");
    assert!(journal_events(&state).is_empty(), "un rifiuto non journala");
    assert!(
        !stdout(&output).contains("Progetto"),
        "nessun esito sulla riga di un rifiuto: {}",
        stdout(&output)
    );

    let mut confirmed = add.to_vec();
    confirmed.push("--confirm");
    let output = scratch.run(&confirmed);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let id = added_id(&output);
    assert!(
        stdout(&output).contains(&format!("Progetto {id} aggiunto, revisione 1")),
        "{}",
        stdout(&output)
    );
    assert!(
        stdout(&output).contains("dal prossimo avvio"),
        "la modifica vale dal riavvio: {}",
        stdout(&output)
    );
    let document = fs::read_to_string(&projects).expect("projects.json");
    assert!(
        document.contains("\"schemaVersion\":1") && document.contains("\"revision\":1"),
        "{document}"
    );
    assert!(
        document.contains(&id) && document.contains(&text(&canonical)),
        "{document}"
    );
    assert!(
        document.contains(&format!("\"label\":\"{label}\"")),
        "{document}"
    );
    assert_eq!(
        fs::metadata(&projects)
            .expect("protezioni")
            .permissions()
            .mode()
            & 0o777,
        0o600,
        "come ogni documento della radice"
    );

    let published = journal_events(&state);
    assert!(
        published.iter().any(|payload| {
            payload.contains("\"projectChanged\"")
                && payload.contains(&format!("\"project\":\"{id}\""))
                && payload.contains("\"change\":\"added\"")
        }),
        "atteso projectChanged: {published:?}"
    );
    for payload in &published {
        assert!(
            !payload.contains(&text(&canonical)) && !payload.contains(label),
            "il percorso e l'etichetta non entrano nel journal: {payload}"
        );
    }

    // L'elenco, con e senza `list`, mostra identificativo, etichetta e percorso.
    for args in [vec!["projects"], vec!["projects", "list"]] {
        let output = scratch.run(&args);
        assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
        let listing = stdout(&output);
        assert!(
            listing.contains(&format!("{id} label={label} path={}", text(&canonical))),
            "{listing}"
        );
    }

    // La stessa cartella, con un'altra grafia: nulla cambia.
    let before = fs::read(&projects).expect("elenco");
    let again = format!("{}/.", text(&folder));
    let output = scratch.run(&["projects", "add", &again, "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains(&format!("Progetto {id} già presente.")));
    assert_eq!(fs::read(&projects).expect("elenco"), before);
    assert_eq!(
        journal_events(&state).len(),
        published.len(),
        "nessun evento nuovo"
    );

    // Togliere non richiede conferma; ripeterlo non è un errore.
    let output = scratch.run(&["projects", "remove", &id]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(
        stdout(&output).contains(&format!("Progetto {id} rimosso, revisione 2")),
        "{}",
        stdout(&output)
    );
    let document = fs::read_to_string(&projects).expect("projects.json");
    assert!(document.contains("\"revision\":2") && document.contains("\"projects\":[]"));
    let published = journal_events(&state);
    assert!(
        published.iter().any(|payload| {
            payload.contains("\"projectChanged\"")
                && payload.contains(&format!("\"project\":\"{id}\""))
                && payload.contains("\"change\":\"removed\"")
        }),
        "atteso projectChanged removed: {published:?}"
    );
    let output = scratch.run(&["projects", "remove", &id]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(
        stdout(&output).contains(&format!("Progetto {id} non era configurato.")),
        "{}",
        stdout(&output)
    );
    assert_eq!(journal_events(&state).len(), published.len());
    let output = scratch.run(&["projects"]);
    assert!(stdout(&output).contains("Nessun progetto configurato."));

    // Il log della radice porta le due modifiche con il solo identificativo.
    let output = scratch.run(&["log"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let log = stdout(&output);
    let changes: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("admin.changed"))
        .collect();
    assert_eq!(changes.len(), 2, "{log}");
    assert!(
        changes
            .iter()
            .all(|line| line.contains(&format!("project={id}"))),
        "{log}"
    );
    assert!(
        !log.contains(&text(&canonical)) && !log.contains(label),
        "il percorso e l'etichetta non entrano nel log: {log}"
    );
}

#[test]
fn projects_add_requires_an_existing_absolute_folder_and_a_valid_label() {
    let scratch = Scratch::new("add-refusals");
    let state = scratch.initialize();
    let projects = state.join(PROJECTS_FILE);
    let folder = scratch.folder("totum-daemon");
    let canonical = text(&folder.canonicalize().expect("percorso canonico"));
    let missing = scratch.path.join("missing");

    for (args, needle) in [
        (
            vec!["projects", "add", "totum-daemon", "--confirm"],
            "assoluto",
        ),
        (
            vec!["projects", "add", &text(&missing), "--confirm"],
            "missing",
        ),
        (vec!["projects", "add", "", "--confirm"], "percorso"),
    ] {
        let output = scratch.run(&args);
        assert_eq!(code(&output), 1, "{args:?}: stderr: {}", stderr(&output));
        assert!(
            stderr(&output).contains(needle),
            "{args:?}: {}",
            stderr(&output)
        );
        assert!(!projects.exists(), "{args:?}: un rifiuto non scrive");
        assert!(journal_events(&state).is_empty());
    }

    let file = scratch.path.join("file");
    fs::write(&file, b"").expect("file di prova");
    let output = scratch.run(&["projects", "add", &text(&file), "--confirm"]);
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("cartella"), "{}", stderr(&output));
    assert!(!projects.exists());

    // Un'etichetta vuota o oltre 256 caratteri è rifiutata; una di 256 passa.
    let output = scratch.run(&["projects", "add", &canonical, "--label", "", "--confirm"]);
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("etichetta"));
    let long = "é".repeat(257);
    let output = scratch.run(&["projects", "add", &canonical, "--label", &long, "--confirm"]);
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("etichetta"));
    let control = format!("Totum{}", '\u{7f}');
    let output = scratch.run(&[
        "projects",
        "add",
        &canonical,
        "--label",
        &control,
        "--confirm",
    ]);
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("etichetta"));
    assert!(!projects.exists());

    let limit = "é".repeat(256);
    let output = scratch.run(&[
        "projects",
        "add",
        &canonical,
        "--label",
        &limit,
        "--confirm",
    ]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(projects.exists());
}

/// La regola di D10: con `state.lock` detenuto da un altro processo le
/// modifiche sono rifiutate senza attendere, mentre la lettura funziona.
#[test]
fn projects_changes_are_refused_while_the_lock_is_held() {
    let scratch = Scratch::new("lock");
    let state = scratch.initialize();
    let folder = scratch.folder("totum-daemon");
    let other = scratch.folder("altro");
    let projects = state.join(PROJECTS_FILE);

    let output = scratch.run(&["projects", "add", &text(&folder), "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let id = added_id(&output);
    let before = fs::read(&projects).expect("elenco");

    let verified = platform::prepare_root(&state).expect("radice verificata");
    let held = platform::lock(verified).expect("lock della radice");
    for args in [
        vec!["projects", "add", &text(&other), "--confirm"],
        vec!["projects", "remove", &id],
    ] {
        let output = scratch.run(&args);
        assert_eq!(code(&output), 1, "{args:?}: stderr: {}", stderr(&output));
        assert!(
            stderr(&output).contains("radice non disponibile"),
            "{args:?}: {}",
            stderr(&output)
        );
    }
    assert_eq!(fs::read(&projects).expect("elenco intatto"), before);
    let output = scratch.run(&["projects"]);
    assert_eq!(code(&output), 0, "la lettura non acquisisce il lock");
    assert!(stdout(&output).contains(&id));
    drop(held);

    let output = scratch.run(&["projects", "remove", &id]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains(&format!("Progetto {id} rimosso")));
}

/// `--actions` è un ampliamento: senza `--confirm` esce con 1 senza scrivere;
/// con `--confirm` il registro schema 3 è riscritto in schema 4 con l'azione,
/// che `totum controllers` elenca. Toglierla è una riduzione e non chiede
/// conferma.
#[test]
fn actions_require_confirmation_and_are_listed() {
    let scratch = Scratch::new("actions");
    let state = scratch.initialize();
    scratch.seed_registry(&state);
    let registry = state.join("controllers.json");
    let seeded = fs::read(&registry).expect("registro seminato");
    assert!(
        String::from_utf8_lossy(&seeded).contains("\"schemaVersion\":3"),
        "il registro di prova è schema 3"
    );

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
    let output = scratch.run(&grants);
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("conferma esplicita richiesta"));
    assert_eq!(fs::read(&registry).expect("registro intatto"), seeded);
    assert!(journal_events(&state).is_empty());

    let mut confirmed = grants.to_vec();
    confirmed.push("--confirm");
    let output = scratch.run(&confirmed);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("grant: controller ctrl-1 con revisione 2."));
    let document = fs::read_to_string(&registry).expect("registro aggiornato");
    assert!(
        document.contains("\"schemaVersion\":4")
            && document.contains("\"actions\":[\"startSession\"]")
            && document.contains("\"maxClass\":\"medium\""),
        "{document}"
    );
    assert!(
        journal_events(&state)
            .iter()
            .any(|payload| payload.contains("\"controllerChanged\"")
                && payload.contains("\"grantsChanged\"")),
        "un ampliamento pubblica controllerChanged"
    );

    let output = scratch.run(&["controllers"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let listing = stdout(&output);
    assert!(
        listing.contains("kinds=approval,input actions=startSession destinations=hub"),
        "{listing}"
    );

    // La stessa richiesta, già applicata, non chiede più conferma.
    let output = scratch.run(&grants);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("nessuna modifica"));

    // Togliere l'azione è una riduzione: nessuna conferma.
    let output = scratch.run(&grants[..grants.len() - 2]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let document = fs::read_to_string(&registry).expect("registro aggiornato");
    assert!(!document.contains("\"actions\""), "{document}");
    let output = scratch.run(&["controllers"]);
    assert!(
        !stdout(&output).contains("actions="),
        "nessuna azione, nessun campo: {}",
        stdout(&output)
    );
}

/// I grant fissi di `local-test` non cambiano: abilitarlo non concede l'azione
/// e `--actions` sulla voce è rifiutata come ogni altro cambio di grant.
#[test]
fn local_test_keeps_its_fixed_grants() {
    let scratch = Scratch::new("local-test");
    let state = scratch.initialize();
    let registry = state.join("controllers.json");

    let output = scratch.run(&["controllers", "local-test", "enable", "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let document = fs::read_to_string(&registry).expect("registro");
    assert!(
        document.contains("\"schemaVersion\":4") && !document.contains("\"actions\""),
        "la voce nasce senza azioni: {document}"
    );
    let output = scratch.run(&["controllers"]);
    assert_eq!(code(&output), 0);
    let listing = stdout(&output);
    assert!(listing.contains("local-test "), "{listing}");
    assert!(!listing.contains("actions="), "{listing}");

    let before = fs::read(&registry).expect("registro");
    let output = scratch.run(&[
        "controllers",
        "grants",
        "local-test",
        "--max-class",
        "high",
        "--destinations",
        "hub",
        "--kinds",
        "approval,input",
        "--actions",
        "startSession",
        "--confirm",
    ]);
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("fissi"), "{}", stderr(&output));
    assert_eq!(fs::read(&registry).expect("registro intatto"), before);
}

/// Gli argomenti sono decisi prima di qualunque accesso allo stato.
#[test]
fn projects_arguments_are_decided_before_the_state() {
    let scratch = Scratch::new("usage");
    let state = scratch.initialize();
    let folder = scratch.folder("totum-daemon");
    let canonical = text(&folder.canonicalize().expect("percorso canonico"));
    let before = entries(&state);

    for args in [
        vec!["projects", "bogus"],
        vec!["projects", "list", "extra"],
        vec!["projects", "add"],
        vec!["projects", "add", &canonical, "--bogus", "x", "--confirm"],
        vec!["projects", "add", &canonical, "--label"],
        vec!["projects", "remove"],
        vec!["projects", "remove", "not-an-identifier"],
        vec!["projects", "remove", "prj.0123456789abcdef", "--confirm"],
        vec!["projects", "list", "--confirm"],
    ] {
        let output = scratch.run(&args);
        assert_eq!(code(&output), 2, "argomenti {args:?}: {}", stderr(&output));
    }
    assert_eq!(entries(&state), before, "nessun accesso allo stato");
    assert!(!state.join(PROJECTS_FILE).exists());

    // Un'azione sconosciuta è un uso non valido, deciso prima dello stato.
    let output = scratch.run(&[
        "controllers",
        "grants",
        "ctrl-1",
        "--max-class",
        "high",
        "--actions",
        "stopSession",
        "--confirm",
    ]);
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("stopSession"),
        "{}",
        stderr(&output)
    );
    assert_eq!(entries(&state), before);
}

#[test]
fn projects_without_a_state_root_report_the_first_run() {
    let scratch = Scratch::new("absent");
    let output = scratch.run(&["projects"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("Nessuno stato: prima esecuzione."));
    assert!(!scratch.state().exists(), "la lettura non crea la radice");
}
