//! Prove di processo delle voci D11 di `totum`: `identity status` e
//! `identity reset --confirm`.
//!
//! Ogni prova usa una HOME temporanea sotto `/tmp`: nessun comando tocca il
//! profilo reale. Lo stato è in sola lettura e non crea la radice; il reset
//! richiede la conferma esplicita e il lock esclusivo.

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

/// Un figlio forchettato da un'altra prova eredita il descrittore del lock
/// nella finestra prima di `exec`: le prove si serializzano per non aprire
/// quella finestra fra il rilascio e la riacquisizione del lock.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-cli-d11");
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

    /// Radice inizializzata come al primo avvio del daemon: archivio,
    /// identità schema 2 e registro canonico.
    fn initialize(&self) -> PathBuf {
        let state = self.create_state();
        let verified = platform::prepare_root(&state).expect("radice verificata");
        let mut locked = platform::lock(verified).expect("lock della radice");
        identity::initialize(&mut locked).expect("identità inizializzata");
        state
    }

    /// Registro schema 2 con un controller attivo, da revocare.
    fn seed_registry(&self, state: &Path) {
        let json = concat!(
            r#"{"schemaVersion":2,"grantRevision":1,"controllers":[{"id":"ctrl-1","#,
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

/// Impronta stampata in una riga `prefisso<impronta>`.
fn fingerprint_after<'a>(text: &'a str, prefix: &str) -> &'a str {
    let line = text
        .lines()
        .find(|line| line.starts_with(prefix))
        .unwrap_or_else(|| panic!("riga `{prefix}` assente:\n{text}"));
    let fingerprint = line.strip_prefix(prefix).expect("prefisso verificato");
    assert_eq!(fingerprint.len(), 16, "impronta: {fingerprint}");
    assert!(
        fingerprint
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "impronta non esadecimale minuscola: {fingerprint}"
    );
    fingerprint
}

#[test]
fn identity_status_does_not_create_the_state_root() {
    let _serial = serial();
    let scratch = Scratch::new("absent");
    let output = scratch.run(&["identity", "status"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "Identità: non inizializzata (radice di stato assente)\n"
    );
    assert!(
        !scratch.state().exists(),
        "la lettura non crea la radice di stato"
    );
}

#[test]
fn identity_status_reports_the_archive_and_the_reduced_protection() {
    let _serial = serial();
    let scratch = Scratch::new("status");
    scratch.initialize();
    let output = scratch.run(&["identity", "status"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(output.stderr.is_empty(), "stderr vuoto");
    let text = stdout(&output);
    assert!(text.starts_with("Identità: inizializzata\n"), "{text}");
    let archive = fingerprint_after(&text, "Archivio delle chiavi: presente, impronta ");
    assert_eq!(archive.len(), 16);
    assert!(
        text.contains("Protezione: ridotta (file 0600 dell'account, nessun keystore o TPM)"),
        "{text}"
    );
    // L'archivio letto è il documento versionato previsto, non un file nuovo.
    let key =
        fs::read(scratch.state().join(identity::KEY_ARCHIVE_FILE)).expect("archivio delle chiavi");
    let document = String::from_utf8(key).expect("archivio UTF-8");
    assert!(
        document.starts_with("{\"schemaVersion\":1,\"hubKey\":\""),
        "{document}"
    );
}

#[test]
fn identity_reset_requires_confirmation_and_changes_nothing() {
    let _serial = serial();
    let scratch = Scratch::new("reset-without-confirm");
    let state = scratch.initialize();
    let before = fs::read(state.join(identity::KEY_ARCHIVE_FILE)).expect("archivio");
    let output = scratch.run(&["identity", "reset"]);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("conferma esplicita (--confirm)"),
        "stderr: {}",
        stderr(&output)
    );
    assert_eq!(
        fs::read(state.join(identity::KEY_ARCHIVE_FILE)).expect("archivio"),
        before,
        "senza conferma la chiave non cambia"
    );
}

#[test]
fn identity_reset_replaces_the_key_and_revokes_every_controller() {
    let _serial = serial();
    let scratch = Scratch::new("reset");
    let state = scratch.initialize();
    scratch.seed_registry(&state);
    let before_key = fs::read(state.join(identity::KEY_ARCHIVE_FILE)).expect("archivio");
    let status = scratch.run(&["identity", "status"]);
    let previous = fingerprint_after(
        &stdout(&status),
        "Archivio delle chiavi: presente, impronta ",
    )
    .to_owned();

    let output = scratch.run(&["identity", "reset", "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(
        text.contains(&format!("Identità precedente: impronta {previous}")),
        "{text}"
    );
    let new = fingerprint_after(&text, "Identità nuova: impronta ");
    assert_ne!(new, previous, "la chiave nuova è un'identità diversa");
    assert!(text.contains("Journal: epoca "), "{text}");
    assert!(text.contains("Log cancellati: "), "{text}");
    assert!(
        text.contains("Ogni associazione precedente dei controller è revocata."),
        "{text}"
    );

    let after_key = fs::read(state.join(identity::KEY_ARCHIVE_FILE)).expect("archivio");
    assert_ne!(after_key, before_key, "l'archivio è stato sostituito");
    assert_eq!(
        fs::read(state.join(identity::CONTROLLERS_FILE)).expect("registro"),
        b"{\"schemaVersion\":1,\"grantRevision\":0,\"controllers\":[]}\n",
        "il registro torna al contenitore canonico vuoto"
    );
}

#[test]
fn identity_reset_is_refused_while_the_root_is_locked() {
    let _serial = serial();
    let scratch = Scratch::new("reset-locked");
    let state = scratch.initialize();
    let before = fs::read(state.join(identity::KEY_ARCHIVE_FILE)).expect("archivio");

    // Il daemon residente detiene il lock: la CLI non attende e non tocca nulla.
    let verified = platform::prepare_root(&state).expect("radice verificata");
    let _locked = platform::lock(verified).expect("lock della radice");
    let output = scratch.run(&["identity", "reset", "--confirm"]);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("radice non disponibile"),
        "stderr: {}",
        stderr(&output)
    );
    assert_eq!(
        fs::read(state.join(identity::KEY_ARCHIVE_FILE)).expect("archivio"),
        before,
        "il lock impedisce qualunque scrittura"
    );
}

#[test]
fn identity_reset_refuses_a_never_initialized_root_and_creates_no_files() {
    let _serial = serial();
    let scratch = Scratch::new("reset-uninitialized");
    let state = scratch.create_state();
    let output = scratch.run(&["identity", "reset", "--confirm"]);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("identità mai inizializzata"),
        "stderr: {}",
        stderr(&output)
    );
    assert!(!state.join(identity::IDENTITY_FILE).exists());
    assert!(!state.join(identity::KEY_ARCHIVE_FILE).exists());
    assert!(!state.join(identity::CONTROLLERS_FILE).exists());
}
