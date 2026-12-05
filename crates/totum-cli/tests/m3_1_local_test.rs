//! Prove di accettazione di M3.1 sull'amministrazione locale: il controller
//! di prova `local-test` nel registro, abilitato e disabilitato da `totum`.
//! Specifica: `docs/m3-controller.md`, sezione M3.1.
//!
//! Ogni prova usa una HOME temporanea sotto `/tmp`: nessun comando tocca il
//! profilo reale. L'implementatore non modifica questo file; una prova che
//! sembra sbagliata si segnala nella PR.

#![cfg(unix)]

use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use totum_daemon::identity;
use totum_daemon::journal::Journal;
use totum_daemon::platform;
use totum_daemon::streaming::{self, Decoded};

const LOCAL_TEST_LINE: &str = "local-test \"Prova locale\" active";
const LOCAL_TEST_GRANTS: &str = "maxClass=high kinds=approval,input destinations=hub";
const READY_TIMEOUT: Duration = Duration::from_secs(30);

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-cli-m31");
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

    fn environment(&self, command: &mut Command) {
        command.env("HOME", &self.path);
        if cfg!(not(target_os = "macos")) {
            command.env("XDG_STATE_HOME", self.path.join("state"));
            command.env("XDG_CONFIG_HOME", self.path.join("config"));
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_totum"));
        self.environment(&mut command);
        command.args(args).output().expect("totum eseguito")
    }

    fn listing(&self) -> String {
        let output = self.run(&["controllers"]);
        assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
        stdout(&output)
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

/// Riga di `local-test` nell'elenco dei controller, se c'è.
fn local_test_line(listing: &str) -> Option<String> {
    listing
        .lines()
        .find(|line| line.starts_with("local-test "))
        .map(str::to_owned)
}

/// Revisione della voce nella riga dell'elenco (`rev=<n>`).
fn revision(line: &str) -> u64 {
    line.split_whitespace()
        .find_map(|token| token.strip_prefix("rev="))
        .unwrap_or_else(|| panic!("revisione assente: {line}"))
        .parse()
        .expect("revisione numerica")
}

/// Payload degli eventi del flusso presenti nel journal della radice.
fn journal_events(state: &Path) -> Vec<String> {
    let verified = platform::prepare_root(state).expect("radice verificata");
    let locked = platform::lock(verified).expect("lock della radice");
    let (journal, _) = Journal::open(locked.share()).expect("journal");
    // Il journal restituisce pagine da 1 a 16 record: si scorre fino in fondo.
    let mut payloads = Vec::new();
    let mut after = 0;
    loop {
        let page = journal.read_after(after, 16).expect("lettura del journal");
        let Some(last) = page.last() else { break };
        after = last.sequence;
        payloads.extend(
            page.iter()
                .filter_map(|event| match streaming::decode(&event.payload) {
                    Ok(Decoded::Event(event)) => Some(event.payload),
                    Ok(Decoded::Foreign) => None,
                    Err(error) => panic!("evento del flusso non valido: {error}"),
                }),
        );
    }
    payloads
}

fn controller_changes(state: &Path, change: &str) -> usize {
    journal_events(state)
        .iter()
        .filter(|payload| {
            payload.contains("\"controllerChanged\"")
                && payload.contains("\"local-test\"")
                && payload.contains(&format!("\"{change}\""))
        })
        .count()
}

#[test]
fn m3_1_l01_enabling_needs_confirmation_and_is_idempotent() {
    let scratch = Scratch::new("enable");
    let state = scratch.initialize();
    let registry = state.join("controllers.json");
    let before = fs::read(&registry).expect("registro iniziale");

    let output = scratch.run(&["controllers", "local-test", "enable"]);
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("conferma esplicita richiesta"),
        "{}",
        stderr(&output)
    );
    assert_eq!(fs::read(&registry).expect("registro"), before, "unchanged");
    assert!(local_test_line(&scratch.listing()).is_none());

    let output = scratch.run(&["controllers", "local-test", "enable", "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let line = local_test_line(&scratch.listing()).expect("local-test listed");
    assert!(line.starts_with(LOCAL_TEST_LINE), "{line}");
    assert!(line.ends_with(LOCAL_TEST_GRANTS), "{line}");
    assert_eq!(revision(&line), 1, "{line}");
    assert_eq!(controller_changes(&state, "enabled"), 1);

    let after = fs::read(&registry).expect("registro");
    let output = scratch.run(&["controllers", "local-test", "enable", "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(
        stdout(&output).contains("nessuna modifica"),
        "{}",
        stdout(&output)
    );
    assert_eq!(fs::read(&registry).expect("registro"), after, "idempotent");
    assert_eq!(controller_changes(&state, "enabled"), 1, "no second event");
}

#[test]
fn m3_1_l02_disabling_revokes_and_enabling_again_reactivates() {
    let scratch = Scratch::new("disable");
    let state = scratch.initialize();
    let output = scratch.run(&["controllers", "local-test", "enable", "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));

    let output = scratch.run(&["controllers", "local-test", "disable"]);
    assert_eq!(
        code(&output),
        0,
        "no confirmation needed: {}",
        stderr(&output)
    );
    let line = local_test_line(&scratch.listing()).expect("local-test still listed");
    assert!(line.contains(" revoked "), "{line}");
    let revoked_at = revision(&line);
    assert_eq!(controller_changes(&state, "revoked"), 1);

    let output = scratch.run(&["controllers", "local-test", "disable"]);
    assert_eq!(code(&output), 0, "disabling twice: {}", stderr(&output));
    assert_eq!(controller_changes(&state, "revoked"), 1, "no second event");

    let output = scratch.run(&["controllers", "local-test", "enable", "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let line = local_test_line(&scratch.listing()).expect("local-test listed");
    assert!(line.starts_with(LOCAL_TEST_LINE), "{line}");
    assert!(line.ends_with(LOCAL_TEST_GRANTS), "{line}");
    assert!(
        revision(&line) > revoked_at,
        "reactivation is a new revision: {line}"
    );
    assert_eq!(controller_changes(&state, "enabled"), 2);

    // `revoke` equivale a `disable`.
    let output = scratch.run(&["controllers", "revoke", "local-test"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let line = local_test_line(&scratch.listing()).expect("local-test listed");
    assert!(line.contains(" revoked "), "{line}");
}

#[test]
fn m3_1_l03_local_test_grants_and_name_are_fixed() {
    let scratch = Scratch::new("fixed");
    let state = scratch.initialize();
    let output = scratch.run(&["controllers", "local-test", "enable", "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let registry = state.join("controllers.json");
    let before = fs::read(&registry).expect("registro");

    for args in [
        vec![
            "controllers",
            "grants",
            "local-test",
            "--max-class",
            "low",
            "--confirm",
        ],
        vec!["controllers", "rename", "local-test", "Altro nome"],
    ] {
        let output = scratch.run(&args);
        assert_eq!(code(&output), 1, "{args:?}: {}", stderr(&output));
        assert!(
            stderr(&output).contains("local-test"),
            "{args:?}: the diagnosis names local-test: {}",
            stderr(&output)
        );
        assert_eq!(fs::read(&registry).expect("registro"), before, "{args:?}");
    }

    let output = scratch.run(&["controllers", "local-test", "frobnicate"]);
    assert_eq!(code(&output), 2, "usage error: {}", stderr(&output));
}

#[test]
fn m3_1_l04_changes_are_refused_while_the_daemon_runs() {
    let scratch = Scratch::new("running");
    let state = scratch.initialize();
    let daemon = Path::new(env!("CARGO_BIN_EXE_totum")).with_file_name("totum-daemon");
    assert!(
        daemon.is_file(),
        "binario {} assente: esegui `cargo test --workspace`",
        daemon.display()
    );
    let log = scratch.path.join("daemon.err");
    let mut command = Command::new(&daemon);
    scratch.environment(&mut command);
    let mut child: Child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(File::create(&log).expect("log")))
        .spawn()
        .expect("daemon avviato");
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        let text = fs::read_to_string(&log).unwrap_or_default();
        if text.contains(" pronto:") && text.ends_with('\n') {
            break;
        }
        if Instant::now() >= deadline || matches!(child.try_wait(), Ok(Some(_))) {
            let _ = child.kill();
            panic!("il daemon non è pronto:\n{text}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    let registry = state.join("controllers.json");
    let before = fs::read(&registry).expect("registro");
    let output = scratch.run(&["controllers", "local-test", "enable", "--confirm"]);
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert_eq!(fs::read(&registry).expect("registro"), before);
}
