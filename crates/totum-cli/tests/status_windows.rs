//! Prove di processo di `totum status` su Windows (D5.3) contro il daemon reale.
//!
//! `LOCALAPPDATA` è reindirizzata sotto una base temporanea e i due binari sono
//! adiacenti, come nell'installazione: il client verifica il processo server
//! reale e la pipe derivata dal SID. Nessuna prova tocca il profilo reale.

#![cfg(target_os = "windows")]

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(10);

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        // La base vive nell'albero di lavoro posseduto dall'account di prova:
        // il profilo dell'utente che ha avviato il processo può non essere
        // scrivibile da quell'account.
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/status-windows-tests");
        fs::create_dir_all(&base).expect("directory base creabile");
        let path = base.join(format!("run-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).expect("directory di prova creabile");
        Scratch { path }
    }

    fn local_app_data(&self) -> PathBuf {
        self.path.join("localappdata")
    }

    fn state(&self) -> PathBuf {
        self.local_app_data().join("Totum")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn totum(scratch: &Scratch) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_totum"));
    command.env("LOCALAPPDATA", scratch.local_app_data());
    command
}

fn run_status(scratch: &Scratch) -> Output {
    totum(scratch)
        .arg("status")
        .output()
        .expect("totum eseguito")
}

fn daemon_binary() -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_totum")).with_file_name("totum-daemon.exe");
    assert!(
        path.is_file(),
        "binario {} assente: esegui `cargo test --workspace` per compilare anche il daemon",
        path.display()
    );
    path
}

struct Running {
    child: Child,
    stderr: PathBuf,
}

impl Running {
    fn spawn(scratch: &Scratch) -> Self {
        let stderr = scratch.path.join("daemon.err");
        let child = Command::new(daemon_binary())
            .env("LOCALAPPDATA", scratch.local_app_data())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(
                File::create(&stderr).expect("log standard error"),
            ))
            .spawn()
            .expect("daemon avviato");
        Running { child, stderr }
    }

    fn wait_ready(&mut self) -> String {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let stderr = fs::read_to_string(&self.stderr).unwrap_or_default();
            if let Some(marker) = stderr.find(" pronto:")
                && stderr[marker..].contains('\n')
            {
                return stderr;
            }
            if let Some(status) = self.child.try_wait().expect("stato del figlio") {
                panic!("il daemon è terminato prima della prontezza: {status}\nstderr:\n{stderr}");
            }
            if Instant::now() >= deadline {
                panic!("il daemon non è pronto entro {READY_TIMEOUT:?}\nstderr:\n{stderr}");
            }
            std::thread::sleep(POLL);
        }
    }

    fn stop(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn daemon_version(stderr: &str) -> String {
    let line = stderr
        .lines()
        .find(|line| line.contains(" pronto:"))
        .unwrap_or_else(|| panic!("riga di prontezza assente:\n{stderr}"));
    let rest = line
        .strip_prefix("totum-daemon ")
        .unwrap_or_else(|| panic!("prefisso inatteso nella riga di prontezza:\n{line}"));
    rest.split(' ')
        .next()
        .expect("versione nella riga di prontezza")
        .to_owned()
}

fn snapshot(directory: &Path) -> Vec<(String, Option<Vec<u8>>)> {
    let mut names: Vec<String> = fs::read_dir(directory)
        .expect("directory leggibile")
        .map(|entry| {
            entry
                .expect("voce leggibile")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let path = directory.join(&name);
            let bytes = fs::read(&path).ok();
            (name, bytes)
        })
        .collect()
}

#[test]
fn status_reports_the_real_daemon_and_leaves_state_unchanged() {
    let scratch = Scratch::new();
    let mut daemon = Running::spawn(&scratch);
    let stderr = daemon.wait_ready();
    let version = daemon_version(&stderr);
    assert!(
        stderr.contains(r"endpoint amministrativo \\.\pipe\totum-admin-S-1-5-"),
        "la prontezza dichiara la named pipe:\n{stderr}"
    );
    let state = scratch.state();

    let before = snapshot(&state);
    for _ in 0..2 {
        let output = run_status(&scratch);
        assert_eq!(
            output.status.code(),
            Some(0),
            "stderr:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).expect("stdout UTF-8");
        let expected = format!(
            "Daemon: raggiungibile\nVersione del daemon: {version}\nIdentità: non inizializzata\nHub: attivo\nSessioni: 0, concluse 0\n"
        );
        assert_eq!(stdout, expected, "la risposta è quella del daemon reale");
        assert!(output.stderr.is_empty(), "stderr vuoto");
    }
    assert_eq!(
        snapshot(&state),
        before,
        "la CLI non modifica documenti, journal, lock o pipe"
    );

    daemon.stop();
    let output = run_status(&scratch);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        output.stdout.is_empty(),
        "nessuno stato raggiungibile presunto"
    );
    let stderr = String::from_utf8(output.stderr).expect("stderr UTF-8");
    assert!(
        stderr.contains("totum: stato non disponibile"),
        "diagnosi redatta:\n{stderr}"
    );
    assert!(
        stderr.contains("endpoint amministrativo assente o non in ascolto"),
        "la causa è il daemon non in ascolto:\n{stderr}"
    );
}
