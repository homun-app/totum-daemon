//! Prove di processo di `totum status` su Windows (D5.3) contro il daemon reale
//! e di `totum doctor` (D10): il referto sulla radice che il daemon sta usando
//! e, senza radice, le righe delle named pipe, che derivano dal SID.
//!
//! `LOCALAPPDATA` è reindirizzata sotto una base temporanea e i due binari sono
//! adiacenti, come nell'installazione: il client verifica il processo server
//! reale e la pipe derivata dal SID. Il nome della pipe è per account, quindi
//! le prove che avviano il daemon si escludono con un mutex. Nessuna prova
//! tocca il profilo reale.

#![cfg(target_os = "windows")]

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::{Duration, Instant};

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(10);

/// Il nome della pipe deriva dall'account: due daemon non possono vivi insieme.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        // La base vive nell'albero di lavoro posseduto dall'account di prova:
        // il profilo dell'utente che ha avviato il processo può non essere
        // scrivibile da quell'account.
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/status-windows-tests");
        fs::create_dir_all(&base).expect("directory base creabile");
        let path = base.join(format!("run-{}-{label}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).expect("directory di prova creabile");
        Scratch { path }
    }

    fn local_app_data(&self) -> PathBuf {
        self.path.join("localappdata")
    }

    fn state(&self) -> PathBuf {
        self.local_app_data().join("TotumDaemon")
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

fn run(scratch: &Scratch, args: &[&str]) -> Output {
    totum(scratch)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("totum avviato")
        .wait_with_output()
        .expect("uscita di totum")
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

/// Radice annunciata dal daemon nella riga di prontezza, fra `radice di stato`
/// e il punto e virgola che apre l'endpoint.
fn announced_root(stderr: &str) -> String {
    const MARK: &str = "radice di stato ";
    const END: &str = "; endpoint";
    let line = stderr
        .lines()
        .find(|line| line.contains(" pronto:"))
        .unwrap_or_else(|| panic!("riga di prontezza assente:\n{stderr}"));
    let start = line
        .find(MARK)
        .unwrap_or_else(|| panic!("la prontezza non nomina la radice:\n{line}"))
        + MARK.len();
    let end = start + line[start..].find(END).unwrap_or(line.len() - start);
    line[start..end].to_owned()
}

/// La forma con cui il daemon nomina la radice e `totum doctor` la riporta:
/// il percorso nominale ricostruito dai suoi componenti (`platform`), quindi
/// con i separatori di sistema e senza prefisso verbatim.
///
/// Un `PathBuf` ottenuto con `join` conserva le barre dei percorsi aggiunti —
/// qui `target/status-windows-tests` —: le due forme indicano la stessa radice,
/// e come `Path` sono uguali perché il confronto è per componenti, ma il loro
/// testo non coincide. Confrontare il referto con `display` del percorso della
/// prova falliva per questo.
fn daemon_form(path: &Path) -> String {
    use std::path::{Component, Prefix};

    let mut text = String::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                assert!(
                    matches!(prefix.kind(), Prefix::Disk(_)),
                    "soltanto volumi locali: {prefix:?}"
                );
                text.push_str(&prefix.as_os_str().to_string_lossy());
            }
            Component::RootDir => text.push('\\'),
            Component::Normal(name) => {
                if !text.ends_with('\\') {
                    text.push('\\');
                }
                text.push_str(&name.to_string_lossy());
            }
            Component::CurDir | Component::ParentDir => {
                panic!("componente non ammesso: {}", path.display())
            }
        }
    }
    text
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
    let _serial = serial();
    let scratch = Scratch::new("status");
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
        // D11: la prima esecuzione genera la chiave, quindi l'impronta è
        // presente ma casuale.
        let prefix = format!(
            "Daemon: raggiungibile\nVersione del daemon: {version}\nIdentità: presente, impronta "
        );
        let rest = stdout
            .strip_prefix(&prefix)
            .unwrap_or_else(|| panic!("intestazione inattesa:\n{stdout}"));
        let (fingerprint, tail) = rest
            .split_once('\n')
            .unwrap_or_else(|| panic!("impronta senza fine riga:\n{stdout}"));
        assert_eq!(fingerprint.len(), 16, "impronta: {fingerprint}");
        assert_eq!(
            tail,
            "Hub: attivo\nSessioni: 0, concluse 0\nCanale del controller: spento\n"
        );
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

/// `doctor` è in sola lettura e lavora sulla stessa radice del daemon: con il
/// daemon in esecuzione la apre senza crearla e la diagnostica — anche il
/// journal che il daemon trattiene — senza modificare nulla. Senza radice non
/// si ferma alla prima riga: le named pipe derivano dal SID del token, non
/// dalla radice, e sono nominate fin dalla prima esecuzione.
///
/// La riga della radice è confrontata con la forma documentata — il percorso
/// nominale ricostruito dai suoi componenti ([`daemon_form`]) — e con la
/// radice che il daemon stesso annuncia: [`announced_root`].
#[test]
fn doctor_diagnoses_the_root_in_use_and_names_the_pipes_without_a_root() {
    let _serial = serial();
    let scratch = Scratch::new("doctor");
    let state = scratch.state();
    let admin_pipe = r"canale amministrativo: named pipe \\.\pipe\totum-admin-S-1-5-";
    let controller_pipe = r"endpoint del controller: named pipe \\.\pipe\totum-controller-S-1-5-";

    // Prima esecuzione: la radice manca e non viene creata.
    let output = run(&scratch, &["doctor"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "senza radice il referto è una nota:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = String::from_utf8(output.stdout).expect("stdout UTF-8");
    assert!(
        report.contains("[nota] radice: assente, prima esecuzione"),
        "{report}"
    );
    assert!(report.contains(admin_pipe), "{report}");
    assert!(report.contains(controller_pipe), "{report}");
    assert!(!state.exists(), "doctor non crea la radice");

    // Con il daemon in esecuzione la radice è aperta in sola lettura e
    // diagnosticata, e nulla cambia.
    let mut daemon = Running::spawn(&scratch);
    let stderr = daemon.wait_ready();
    let before = snapshot(&state);
    let output = run(&scratch, &["doctor"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "nessun controllo in errore:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = String::from_utf8(output.stdout).expect("stdout UTF-8");

    // `doctor` nomina la radice nella forma del daemon: lo stesso percorso che
    // la prontezza annuncia, con i separatori di sistema e senza prefisso
    // verbatim.
    let root = daemon_form(&state);
    assert!(
        !root.contains('/'),
        "soltanto separatori di sistema: {root}"
    );
    assert!(
        !root.starts_with("\\\\?\\"),
        "nessun prefisso verbatim: {root}"
    );
    assert_eq!(
        announced_root(&stderr),
        root,
        "il daemon annuncia la radice nella forma documentata:\n{stderr}"
    );
    assert!(
        report.contains(&format!("[ok] radice: {root}")),
        "la radice è quella che il daemon sta usando: {report}"
    );
    assert!(report.contains("[ok] journal.redb: "), "{report}");
    assert!(report.contains("[ok] controllers.json: "), "{report}");
    assert!(report.contains(admin_pipe), "{report}");
    assert!(report.contains(controller_pipe), "{report}");
    assert_eq!(
        snapshot(&state),
        before,
        "doctor non modifica documenti, journal o lock"
    );
    daemon.stop();
}
