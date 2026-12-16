//! Prove di processo di `totum status` contro un daemon reale e contro server
//! finti (D5.1 su macOS, D5.2 su Linux).
//!
//! Il daemon reale è il binario compilato accanto a `totum`: la prova richiede
//! la build del workspace (`cargo test --workspace`), non solo del pacchetto
//! CLI. `HOME` (macOS) o `XDG_STATE_HOME` (Linux) è reindirizzato sotto una base
//! breve in `/tmp`, perché il percorso di `admin.sock` deve stare entro
//! `sun_path`. Nessuna prova tocca il profilo reale.

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

const SOCKET_FILE: &str = "admin.sock";
const EVIDENCE_FILE: &str = "admin.sock.evidence";
const READY_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(10);

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-cli-st");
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
        Scratch { path }
    }

    fn base(&self) -> &Path {
        &self.path
    }

    fn state(&self) -> PathBuf {
        state_under(&self.path)
    }

    fn create_state(&self) -> PathBuf {
        let state = self.state();
        fs::create_dir_all(&state).expect("radice creabile");
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700))
            .expect("permessi della radice");
        state
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Radice di stato per account sotto una base di prova.
fn state_under(base: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        base.join("Library/Application Support/Totum")
    }
    #[cfg(target_os = "linux")]
    {
        base.join("state/totum")
    }
}

/// Variabili d'ambiente che spostano la radice di stato sotto la base di prova.
fn state_environment(command: &mut Command, base: &Path) {
    command.env("HOME", base);
    #[cfg(target_os = "linux")]
    command.env("XDG_STATE_HOME", base.join("state"));
}

fn totum(base: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_totum"));
    state_environment(&mut command, base);
    command
}

fn run_status(base: &Path) -> Output {
    totum(base).arg("status").output().expect("totum eseguito")
}

fn daemon_binary() -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_totum")).with_file_name("totum-daemon");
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
    fn spawn(base: &Path) -> Self {
        let stderr = base.join("daemon.err");
        let mut command = Command::new(daemon_binary());
        state_environment(&mut command, base);
        let child = command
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
            // La lettura può avvenire a metà scrittura: la riga deve essere completa.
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

fn framed(document: &str) -> Vec<u8> {
    let mut frame = Vec::with_capacity(4 + document.len());
    frame.extend_from_slice(&(document.len() as u32).to_be_bytes());
    frame.extend_from_slice(document.as_bytes());
    frame
}

fn read_frame(stream: &mut UnixStream) -> Vec<u8> {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("scadenza di lettura");
    let mut header = [0u8; 4];
    stream
        .read_exact(&mut header)
        .expect("intestazione richiesta");
    let length = u32::from_be_bytes(header) as usize;
    let mut document = vec![0u8; length];
    stream.read_exact(&mut document).expect("corpo richiesta");
    document
}

fn write_frame(stream: &mut UnixStream, document: &str) {
    stream
        .write_all(&framed(document))
        .expect("risposta scritta");
}

fn status_report(correlation: &str, major: u16) -> String {
    format!(
        r#"{{"surface":"admin","version":{{"major":{major},"minor":0}},"id":"reply.1","type":"statusReport","correlationId":"{correlation}","hubVersion":"9.9.9","identity":{{"state":"notInitialized"}}}}"#
    )
}

#[test]
fn status_reports_the_real_daemon_and_leaves_state_unchanged() {
    let scratch = Scratch::new("real");
    let mut daemon = Running::spawn(scratch.base());
    let stderr = daemon.wait_ready();
    let version = daemon_version(&stderr);
    let state = scratch.state();

    let before = snapshot(&state);
    for _ in 0..2 {
        let output = run_status(scratch.base());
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
        "la CLI non modifica documenti, journal, lock o endpoint"
    );

    daemon.stop();
    let output = run_status(scratch.base());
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

#[test]
fn status_after_a_forced_kill_answers_from_the_restarted_daemon() {
    let scratch = Scratch::new("forced-kill");
    let mut first = Running::spawn(scratch.base());
    first.wait_ready();
    let output = run_status(scratch.base());
    assert_eq!(output.status.code(), Some(0), "primo daemon interrogabile");

    // `stop` invia SIGKILL: il socket e l'evidenza restano nel filesystem.
    first.stop();
    let output = run_status(scratch.base());
    assert_eq!(output.status.code(), Some(1));
    assert!(
        output.stdout.is_empty(),
        "nessuno stato raggiungibile presunto"
    );

    let mut second = Running::spawn(scratch.base());
    let stderr = second.wait_ready();
    assert!(
        stderr.contains("endpoint amministrativo residuo rimosso"),
        "il recupero del residuo è dichiarato:\n{stderr}"
    );

    let output = run_status(scratch.base());
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("stdout UTF-8");
    assert!(
        stdout.contains("Daemon: raggiungibile"),
        "risposta reale:\n{stdout}"
    );
    assert!(
        stdout.contains("Identità: presente, impronta "),
        "identità reale:\n{stdout}"
    );
    second.stop();
}

#[test]
fn status_answers_after_a_restart_with_a_valid_orphan_evidence() {
    let scratch = Scratch::new("orphan-evidence");
    let mut first = Running::spawn(scratch.base());
    first.wait_ready();
    let output = run_status(scratch.base());
    assert_eq!(output.status.code(), Some(0), "primo daemon interrogabile");

    // `stop` invia SIGKILL: socket ed evidenza restano. La prova rimuove il
    // solo socket, lasciando un'evidenza orfana ma valida: il riavvio la
    // riconosce, la rimuove e ricrea l'endpoint.
    first.stop();
    let state = scratch.state();
    let endpoint = state.join(SOCKET_FILE);
    let evidence = state.join(EVIDENCE_FILE);
    assert!(
        evidence.exists(),
        "l'evidenza della creazione sopravvive alla terminazione"
    );
    fs::remove_file(&endpoint).expect("socket residuo rimosso dalla prova");

    let mut second = Running::spawn(scratch.base());
    let stderr = second.wait_ready();
    assert!(
        !stderr.contains("endpoint amministrativo residuo rimosso"),
        "senza socket non c'è un residuo da recuperare:\n{stderr}"
    );
    assert!(
        evidence.exists(),
        "la nuova istanza persiste un'evidenza per il socket ricreato"
    );

    let output = run_status(scratch.base());
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("stdout UTF-8");
    assert!(
        stdout.contains("Daemon: raggiungibile"),
        "risposta reale:\n{stdout}"
    );
    assert!(
        stdout.contains("Identità: presente, impronta "),
        "identità reale:\n{stdout}"
    );
    second.stop();
}

#[test]
fn status_refuses_a_server_with_a_wrong_correlation_or_version() {
    for (label, reply, fragment) in [
        (
            "correlation",
            status_report("other.message", 1),
            "correlazione della risposta assente o diversa",
        ),
        (
            "version",
            status_report("req", 2),
            "versione del protocollo incompatibile",
        ),
    ] {
        let scratch = Scratch::new(label);
        let state = scratch.create_state();
        let endpoint = state.join(SOCKET_FILE);
        let listener = UnixListener::bind(&endpoint).expect("server finto in ascolto");
        let server = std::thread::spawn(move || {
            let (mut stream, _address) = listener.accept().expect("connessione accettata");
            let request = read_frame(&mut stream);
            assert!(!request.is_empty(), "richiesta non vuota");
            write_frame(&mut stream, &reply);
            drop(stream);
        });

        let output = run_status(scratch.base());
        server.join().expect("server finto terminato");
        assert_eq!(
            output.status.code(),
            Some(1),
            "stderr:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            output.stdout.is_empty(),
            "nessuno stato raggiungibile dichiarato per {label}"
        );
        let stderr = String::from_utf8(output.stderr).expect("stderr UTF-8");
        assert!(
            stderr.contains(fragment),
            "atteso {fragment:?} in stderr:\n{stderr}"
        );
    }
}

#[test]
fn status_times_out_when_the_server_never_replies() {
    let scratch = Scratch::new("timeout");
    let state = scratch.create_state();
    let endpoint = state.join(SOCKET_FILE);
    let listener = UnixListener::bind(&endpoint).expect("server finto in ascolto");
    let server = std::thread::spawn(move || {
        let (mut stream, _address) = listener.accept().expect("connessione accettata");
        let _request = read_frame(&mut stream);
        std::thread::sleep(Duration::from_secs(8));
        drop(stream);
    });

    let started = Instant::now();
    let output = run_status(scratch.base());
    let elapsed = started.elapsed();
    server.join().expect("server finto terminato");
    assert_eq!(
        output.status.code(),
        Some(1),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stdout.is_empty(),
        "nessuno stato raggiungibile presunto"
    );
    let stderr = String::from_utf8(output.stderr).expect("stderr UTF-8");
    assert!(
        stderr.contains("entro 5 secondi"),
        "la diagnosi dichiara la scadenza:\n{stderr}"
    );
    assert!(
        elapsed >= Duration::from_secs(4) && elapsed < Duration::from_secs(7),
        "la CLI rispetta il limite complessivo: {elapsed:?}"
    );
}

type Snapshot = Vec<(String, u64, u32, Option<Vec<u8>>)>;

fn snapshot(directory: &Path) -> Snapshot {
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
            let metadata = fs::symlink_metadata(directory.join(&name)).expect("metadati");
            let bytes = if metadata.is_file() {
                Some(fs::read(directory.join(&name)).expect("contenuto leggibile"))
            } else {
                None
            };
            (
                name,
                std::os::unix::fs::MetadataExt::ino(&metadata),
                std::os::unix::fs::MetadataExt::mode(&metadata),
                bytes,
            )
        })
        .collect()
}
