//! Prove di processo delle voci D13 di `totum`: `channel`, `channel status`,
//! `channel enable --confirm` e `channel disable`.
//!
//! Ogni prova usa una HOME temporanea sotto `/tmp`: nessun comando tocca il
//! profilo reale. Lo stato è in sola lettura e non crea la radice; le modifiche
//! richiedono il lock esclusivo e quindi un daemon fermo.

#![cfg(unix)]

use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};

use totum_daemon::identity;
use totum_daemon::platform;

static NEXT: AtomicU32 = AtomicU32::new(0);

// Un figlio forchettato da un'altra prova eredita il descrittore di
// `state.lock` prima di `exec`: senza la serializzazione la prova del lock
// residente può vederlo ancora trattenuto.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-cli-d13");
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

    fn write_channel(&self, state: &Path, document: &str) {
        let verified = platform::prepare_root(state).expect("radice verificata");
        let _ = fs::remove_file(state.join("channel.json"));
        let mut file = verified
            .create_file(OsStr::new("channel.json"))
            .expect("documento di prova");
        file.write_all(document.as_bytes())
            .expect("scrittura documento");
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

#[test]
fn channel_status_on_an_absent_root_is_read_only() {
    let _serial = serial();
    let scratch = Scratch::new("absent");
    let output = scratch.run(&["channel"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("non configurato (radice di stato assente)"));
    assert!(
        !scratch.state().exists(),
        "lo stato non deve creare la radice"
    );

    let output = scratch.run(&["channel", "status"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
}

#[test]
fn channel_enable_requires_confirmation_and_writes_schema_1() {
    let _serial = serial();
    let scratch = Scratch::new("enable");
    let state = scratch.initialize();

    let output = scratch.run(&["channel", "status"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("spento (channel.json assente)"));

    let output = scratch.run(&["channel", "enable"]);
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("serve --confirm"));
    assert!(!state.join("channel.json").exists());

    let output = scratch.run(&["channel", "enable", "--port", "8443"]);
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(!state.join("channel.json").exists());

    let output = scratch.run(&["channel", "enable", "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("acceso, porta 7777"));
    assert!(stdout(&output).contains("ascolto dal prossimo avvio"));
    let document = fs::read(state.join("channel.json")).expect("channel.json scritto");
    assert_eq!(
        document,
        b"{\"schemaVersion\":1,\"enabled\":true,\"port\":7777}\n"
    );

    let output = scratch.run(&["channel", "status"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("acceso, porta 7777"));

    // Senza `--port` la porta corrente resta; una porta nuova la sostituisce.
    let output = scratch.run(&["channel", "enable", "--confirm", "--port", "8443"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("acceso, porta 8443"));
    let output = scratch.run(&["channel", "enable", "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("acceso, porta 8443"));

    let output = scratch.run(&["channel", "disable"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("spento dal prossimo avvio"));
    let document = fs::read(state.join("channel.json")).expect("channel.json aggiornato");
    assert_eq!(
        document,
        b"{\"schemaVersion\":1,\"enabled\":false,\"port\":8443}\n"
    );

    let output = scratch.run(&["channel", "status"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("spento, porta 8443"));
}

#[test]
fn channel_rejects_ports_outside_the_range_and_unknown_options() {
    let _serial = serial();
    let scratch = Scratch::new("refusals");
    let state = scratch.initialize();

    let output = scratch.run(&["channel", "enable", "--confirm", "--port", "abc"]);
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("porta non valida"));

    let output = scratch.run(&["channel", "enable", "--confirm", "--port", "80"]);
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("minimo 1024"));
    assert!(!state.join("channel.json").exists());

    let output = scratch.run(&["channel", "enable", "--confirm", "--bogus"]);
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));

    let output = scratch.run(&["channel", "disable", "--bogus"]);
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));

    let output = scratch.run(&["channel", "frobnicate"]);
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(!state.join("channel.json").exists());
}

#[test]
fn channel_change_is_refused_while_the_root_lock_is_held() {
    let _serial = serial();
    let scratch = Scratch::new("locked");
    let state = scratch.initialize();

    let verified = platform::prepare_root(&state).expect("radice verificata");
    let _locked = platform::lock(verified).expect("lock della radice");

    let output = scratch.run(&["channel", "enable", "--confirm"]);
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("radice non disponibile"));
    assert!(stderr(&output).contains("daemon è in esecuzione"));
    assert!(!state.join("channel.json").exists());

    // La lettura non richiede il lock e resta disponibile.
    let output = scratch.run(&["channel", "status"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("spento (channel.json assente)"));
}

#[test]
fn channel_refuses_a_future_or_invalid_document_without_overwriting_it() {
    let _serial = serial();
    let scratch = Scratch::new("future");
    let state = scratch.initialize();

    let future = b"{\"schemaVersion\":2,\"enabled\":true,\"port\":7777}\n";
    scratch.write_channel(&state, std::str::from_utf8(future).unwrap());
    let unreadable = b"{\"schemaVersion\":1,\"enabled\":true,\"port\":7777,\"extra\":0}\n";
    let invalid = b"{\"schemaVersion\":1,\"enabled\":true,\"port\":80}\n";

    for (document, needle) in [
        (
            future.as_slice(),
            "schema della configurazione del canale non compreso",
        ),
        (
            unreadable.as_slice(),
            "configurazione del canale non valida",
        ),
        (invalid.as_slice(), "minimo 1024"),
    ] {
        scratch.write_channel(&state, std::str::from_utf8(document).unwrap());
        let output = scratch.run(&["channel", "status"]);
        assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
        assert!(stderr(&output).contains(needle), "{}", stderr(&output));

        // Anche la modifica si ferma prima di sostituire il documento.
        let output = scratch.run(&["channel", "enable", "--confirm"]);
        assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
        assert_eq!(
            fs::read(state.join("channel.json")).expect("documento intatto"),
            document
        );
    }
}

#[test]
fn channel_changes_require_an_initialized_state() {
    let _serial = serial();
    let scratch = Scratch::new("uninitialized");
    let state = scratch.create_state();

    let output = scratch.run(&["channel", "enable", "--confirm"]);
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("stato non inizializzato"));
    assert!(!state.join("channel.json").exists());

    let names = entries(&state);
    assert!(
        !names.contains(&"channel.json".to_owned()),
        "nessun documento scritto: {names:?}"
    );
}
