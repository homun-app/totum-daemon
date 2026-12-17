//! Prove del client di prova D13 contro il processo residente.
//!
//! La prova avvia il binario `totum-daemon` con una HOME temporanea, abilita
//! l'adapter di riferimento in modalita `requests`, provvisiona il registro
//! schema 3 con le chiavi generate dal probe e accende il canale. Il probe
//! esegue la stessa matrice TB/N20 del collaudo fra due host; la riduzione dei
//! grant di TB-24 e sostituita da un aggancio che riscrive il registro come
//! farebbe l'operatore su host A.
//!
//! Nessun processo tocca il profilo reale e la directory temporanea viene
//! rimossa alla fine. Come le prove di processo di P5, questa prova e Unix.

#![cfg(unix)]

#[path = "support/channel_loopback.rs"]
mod channel_loopback;
#[path = "support/channel_probe.rs"]
mod probe;

use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use totum_daemon::channel::{self, cert::HUB_CERT_FILE};
use totum_daemon::controller_registry::CONTROLLERS_FILE;

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const PATIENCE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-probe");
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
        fs::create_dir_all(&state).expect("radice creabile");
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700))
            .expect("permessi della radice");
        scratch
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

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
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

    fn hub_pin(&self) -> [u8; 32] {
        Sha256::digest(self.read_document(HUB_CERT_FILE)).into()
    }

    fn totum(&self) -> Command {
        let mut command = Command::new(sibling_binary("totum"));
        environment(&mut command, &self.path);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut child = self
            .totum()
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("totum avviato");
        let deadline = Instant::now() + PATIENCE;
        loop {
            if child.try_wait().expect("stato del figlio").is_some() {
                return child.wait_with_output().expect("uscita di totum");
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let output = child.wait_with_output().expect("uscita di totum");
                panic!(
                    "totum {args:?} non termina entro {PATIENCE:?}\nstdout:\n{}\nstderr:\n{}",
                    stdout(&output),
                    stderr(&output)
                );
            }
            std::thread::sleep(POLL);
        }
    }

    fn admin(&self, args: &[&str]) {
        let output = self.run(args);
        assert_eq!(code(&output), 0, "{args:?}: {}", stderr(&output));
    }

    fn prepare(&self) {
        let mut first = Daemon::spawn(self);
        first.wait_ready();
        first.stop();
        let program = self.file("adapter.sh");
        fs::write(
            &program,
            format!(
                "#!/bin/sh\nexec {} requests\n",
                quoted(&reference_adapter())
            ),
        )
        .expect("script scritto");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700))
            .expect("script eseguibile");
        let program = program.to_str().expect("percorso UTF-8");
        self.admin(&["agents", "--enable-adapter", program, "--confirm"]);
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn environment(command: &mut Command, base: &Path) {
    command.env("HOME", base);
    if cfg!(not(target_os = "macos")) {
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

fn reference_adapter() -> PathBuf {
    sibling_binary("totum-reference-adapter")
}

fn quoted(path: &Path) -> String {
    let text = path.to_str().expect("percorso UTF-8");
    assert!(!text.contains('\''), "percorso senza apici: {text}");
    format!("'{text}'")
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

enum Wait {
    Ready(String),
    Exited(String),
}

struct Daemon {
    child: Child,
    stderr: PathBuf,
    ready: String,
}

impl Daemon {
    fn spawn(scratch: &Scratch) -> Self {
        let stderr = scratch.file(&format!(
            "daemon-{}.err",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut command = Command::new(env!("CARGO_BIN_EXE_totum-daemon"));
        environment(&mut command, &scratch.path);
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(File::create(&stderr).expect("log")))
            .spawn()
            .expect("daemon avviato");
        Daemon {
            child,
            stderr,
            ready: String::new(),
        }
    }

    fn stderr(&self) -> String {
        fs::read_to_string(&self.stderr).unwrap_or_default()
    }

    fn attempt_ready(&mut self) -> Wait {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let text = self.stderr();
            if let Some(marker) = text.find(" pronto:")
                && text[marker..].contains('\n')
            {
                self.ready = text;
                return Wait::Ready(self.ready.clone());
            }
            if let Some(status) = self.child.try_wait().expect("stato del figlio") {
                return Wait::Exited(format!("{status}\n{text}"));
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                panic!("daemon non pronto entro {READY_TIMEOUT:?}\nstderr:\n{text}");
            }
            std::thread::sleep(POLL);
        }
    }

    fn wait_ready(&mut self) -> String {
        match self.attempt_ready() {
            Wait::Ready(line) => line,
            Wait::Exited(detail) => panic!("daemon terminato prima della prontezza: {detail}"),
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

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("porta effimera");
    listener.local_addr().expect("indirizzo").port()
}

fn channel_document(port: u16) -> Vec<u8> {
    format!("{{\"schemaVersion\":1,\"enabled\":true,\"port\":{port}}}\n").into_bytes()
}

fn started(scratch: &Scratch, registry: &[u8]) -> (Daemon, u16) {
    scratch.write_document(CONTROLLERS_FILE, registry);
    let mut last = String::new();
    for _ in 0..5 {
        let port = free_port();
        scratch.write_document(channel::CHANNEL_FILE, &channel_document(port));
        let mut daemon = Daemon::spawn(scratch);
        match daemon.attempt_ready() {
            Wait::Ready(_) => return (daemon, port),
            Wait::Exited(detail) => {
                assert!(
                    detail.contains("non aperto"),
                    "avvio non riuscito:\n{detail}"
                );
                last = detail;
            }
        }
    }
    panic!("canale non aperto dopo cinque porte diverse:\n{last}");
}

#[test]
fn identities_are_private_loadable_and_not_overwritten() {
    let scratch = Scratch::new("probe-keys");
    let keys = scratch.file("keys");
    let original = probe::generate_identities().expect("identita generate");
    probe::save_identities(&keys, &original).expect("identita salvate");
    for label in ["alice", "bob", "revoked", "stranger"] {
        for suffix in ["crt.der", "key.der"] {
            let path = keys.join(format!("{label}.{suffix}"));
            let mode = fs::metadata(&path)
                .expect("file dell'identita")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "{}", path.display());
        }
    }
    let directory_mode = fs::metadata(&keys)
        .expect("directory delle chiavi")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(directory_mode, 0o700);
    let loaded = probe::load_identities(&keys).expect("identita lette");
    assert_eq!(loaded.alice.spki_hex(), original.alice.spki_hex());
    assert_eq!(loaded.bob.spki_hex(), original.bob.spki_hex());
    assert_eq!(loaded.revoked.spki_hex(), original.revoked.spki_hex());
    assert_eq!(loaded.stranger.spki_hex(), original.stranger.spki_hex());
    assert!(
        probe::save_identities(&keys, &original).is_err(),
        "un secondo salvataggio non sovrascrive le chiavi"
    );
}

#[test]
fn probe_passes_against_the_resident_daemon() {
    let scratch = Scratch::new("probe");
    scratch.prepare();
    let identities = probe::generate_identities().expect("identita generate");
    let registry = probe::registry_document(&identities, probe::RegistryMode::Full)
        .expect("registro schema 3");
    let (daemon, port) = started(&scratch, registry.as_bytes());
    let pin = scratch.hub_pin();
    let hook_identities = identities.clone();
    let state_root = scratch.state();
    let next_document = scratch.file("controllers.next");
    let mut hook = || -> Result<(), String> {
        let reduced = probe::registry_document(&hook_identities, probe::RegistryMode::Reduced)?;
        fs::write(&next_document, reduced.as_bytes())
            .map_err(|error| format!("scrittura del registro ridotto: {error}"))?;
        fs::set_permissions(&next_document, fs::Permissions::from_mode(0o600))
            .map_err(|error| format!("protezione del registro ridotto: {error}"))?;
        fs::rename(&next_document, state_root.join(CONTROLLERS_FILE))
            .map_err(|error| format!("sostituzione del registro: {error}"))?;
        Ok(())
    };
    let mut config = probe::Config::new(channel_loopback::loopback_host(), port, pin, identities);
    config.daemon_log = Some(daemon.stderr.clone());
    let mut output = Vec::new();
    let report = probe::execute(&config, &mut output, &mut hook).expect("probe eseguito");
    let text = String::from_utf8_lossy(&output);
    let log = daemon.stderr();
    assert_eq!(
        report.failed, 0,
        "probe fallito:\n{text}\nlog del daemon:\n{log}"
    );
    assert!(report.success());
    assert_eq!(report.passed, 10, "{text}");
    drop(daemon);
}
