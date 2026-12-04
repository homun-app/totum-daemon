//! Prove supplementari di M3.1 sul controller di prova locale, aggiunte
//! dall'implementatore a completamento delle quattro di accettazione di
//! `m3_1_local_test.rs`: gli usi errati, che escono con 2 prima di toccare lo
//! stato, la revoca di una voce assente, il rifiuto dei grant prima della
//! conferma e il conteggio degli eventi letti con il limite di pagina del
//! journal, che è di 16 record.
//!
//! Ogni prova usa una HOME temporanea sotto `/tmp`: nessun comando tocca il
//! profilo reale.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use totum_daemon::identity;
use totum_daemon::journal::Journal;
use totum_daemon::platform;
use totum_daemon::streaming::{self, Decoded};

/// Limite di una pagina del journal: il massimo che `read_after` accetta.
const JOURNAL_PAGE: usize = 16;

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-cli-m31-rules");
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

    /// Radice inizializzata come dopo il primo avvio del daemon.
    fn initialize(&self) -> PathBuf {
        let state = self.state();
        fs::create_dir_all(&state).expect("radice di prova creabile");
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700))
            .expect("permessi della radice di prova");
        let verified = platform::prepare_root(&state).expect("radice verificata");
        let mut locked = platform::lock(verified).expect("lock della radice");
        identity::initialize(&mut locked).expect("identità inizializzata");
        state
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_totum"));
        command.env("HOME", &self.path);
        if cfg!(not(target_os = "macos")) {
            command.env("XDG_STATE_HOME", self.path.join("state"));
            command.env("XDG_CONFIG_HOME", self.path.join("config"));
        }
        command.args(args).output().expect("totum eseguito")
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

/// Quanti eventi `controllerChanged` di `local-test` portano il tipo indicato.
fn controller_changes(state: &Path, change: &str) -> usize {
    let verified = platform::prepare_root(state).expect("radice verificata");
    let locked = platform::lock(verified).expect("lock della radice");
    let (journal, _) = Journal::open(locked.share()).expect("journal");
    journal
        .read_after(0, JOURNAL_PAGE)
        .expect("lettura del journal")
        .iter()
        .filter_map(|event| match streaming::decode(&event.payload) {
            Ok(Decoded::Event(event)) => Some(event.payload),
            Ok(Decoded::Foreign) => None,
            Err(error) => panic!("evento del flusso non valido: {error}"),
        })
        .filter(|payload| {
            payload.contains("\"controllerChanged\"")
                && payload.contains("\"local-test\"")
                && payload.contains(&format!("\"{change}\""))
        })
        .count()
}

#[test]
fn usage_errors_exit_two_before_touching_the_state() {
    let scratch = Scratch::new("usage");
    let state = scratch.initialize();
    let before = entries(&state);

    for args in [
        vec!["controllers", "local-test"],
        vec!["controllers", "local-test", "frobnicate"],
        vec!["controllers", "local-test", "disable", "--confirm"],
        vec!["controllers", "local-test", "enable", "--bogus", "x"],
        vec!["controllers", "local-test", "enable", "extra"],
    ] {
        let output = scratch.run(&args);
        assert_eq!(code(&output), 2, "argomenti {args:?}: {}", stderr(&output));
        assert!(stdout(&output).is_empty(), "{args:?}");
        assert!(stderr(&output).contains("Uso: totum"), "{args:?}");
        assert!(
            stderr(&output).contains("controllers local-test enable"),
            "{args:?}"
        );
    }
    assert_eq!(entries(&state), before, "nessun accesso allo stato");
    assert!(!before.contains(&"journal.redb".to_owned()));
}

#[test]
fn revoking_an_absent_local_test_changes_nothing() {
    let scratch = Scratch::new("absent");
    let state = scratch.initialize();
    let registry = state.join("controllers.json");
    let before = fs::read(&registry).expect("registro iniziale");

    // `revoke local-test` equivale a `disable`: senza voce non cambia nulla.
    let output = scratch.run(&["controllers", "revoke", "local-test"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(
        stdout(&output).contains("nessuna modifica"),
        "{}",
        stdout(&output)
    );
    let output = scratch.run(&["controllers", "local-test", "disable"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(
        stdout(&output).contains("nessuna modifica"),
        "{}",
        stdout(&output)
    );
    assert_eq!(fs::read(&registry).expect("registro"), before);
    assert_eq!(controller_changes(&state, "revoked"), 0);

    let listing = scratch.run(&["controllers"]);
    assert_eq!(code(&listing), 0);
    assert!(stdout(&listing).contains("Nessun controller registrato."));
}

#[test]
fn fixed_grants_are_refused_before_the_confirmation() {
    let scratch = Scratch::new("fixed");
    let state = scratch.initialize();

    // Un ampliamento senza conferma, su una voce che non esiste ancora: vince
    // il rifiuto dei grant fissi, non la richiesta di conferma.
    let output = scratch.run(&[
        "controllers",
        "grants",
        "local-test",
        "--max-class",
        "high",
        "--destinations",
        "hub,project:p.one",
    ]);
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("i grant di local-test sono fissi"),
        "{}",
        stderr(&output)
    );
    assert!(!stderr(&output).contains("conferma esplicita richiesta"));

    let output = scratch.run(&["controllers", "local-test", "enable", "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let registry = state.join("controllers.json");
    let before = fs::read(&registry).expect("registro");
    for args in [
        vec!["controllers", "grants", "local-test", "--max-class", "high"],
        vec![
            "controllers",
            "grants",
            "local-test",
            "--max-class",
            "high",
            "--confirm",
        ],
        vec!["controllers", "rename", "local-test", "Prova locale"],
    ] {
        let output = scratch.run(&args);
        assert_eq!(code(&output), 1, "{args:?}: {}", stderr(&output));
        assert!(stderr(&output).contains("local-test"), "{args:?}");
        assert!(
            stderr(&output).contains("fissi"),
            "{args:?}: {}",
            stderr(&output)
        );
    }
    assert_eq!(fs::read(&registry).expect("registro"), before);
    assert_eq!(controller_changes(&state, "grantsChanged"), 0);
    assert_eq!(controller_changes(&state, "renamed"), 0);
}

#[test]
fn enable_disable_and_enable_again_publish_one_event_per_change() {
    let scratch = Scratch::new("events");
    let state = scratch.initialize();

    let output = scratch.run(&["controllers", "local-test", "enable"]);
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert_eq!(
        controller_changes(&state, "enabled"),
        0,
        "nessun evento senza conferma"
    );

    let output = scratch.run(&["controllers", "local-test", "enable", "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("abilitazione: controller local-test con revisione 1."));
    assert_eq!(controller_changes(&state, "enabled"), 1);

    // Già attiva: nessuna modifica, anche senza conferma.
    let output = scratch.run(&["controllers", "local-test", "enable"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(
        stdout(&output).contains("nessuna modifica"),
        "{}",
        stdout(&output)
    );
    assert_eq!(controller_changes(&state, "enabled"), 1);

    let output = scratch.run(&["controllers", "local-test", "disable"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("disabilitazione: controller local-test con revisione 2."));
    assert_eq!(controller_changes(&state, "revoked"), 1);
    let output = scratch.run(&["controllers", "local-test", "disable"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(
        stdout(&output).contains("nessuna modifica"),
        "{}",
        stdout(&output)
    );
    assert_eq!(controller_changes(&state, "revoked"), 1);

    let output = scratch.run(&["controllers", "local-test", "enable", "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("abilitazione: controller local-test con revisione 3."));
    assert_eq!(controller_changes(&state, "enabled"), 2);

    let output = scratch.run(&["controllers", "revoke", "local-test"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("revoca: controller local-test con revisione 4."));
    assert_eq!(controller_changes(&state, "revoked"), 2);
}
