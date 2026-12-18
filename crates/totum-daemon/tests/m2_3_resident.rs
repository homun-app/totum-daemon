//! Prove di accettazione di M2.3 sul binario reale: il daemon residente legge
//! `adapters.json`, avvia l'hub in un thread, supervisiona l'adapter e
//! riporta il riepilogo `hub` in `statusReport` e in `totum status`.
//! Specifica: `docs/m2-hub.md`, sezione M2.3.
//!
//! Richiedono la build del workspace (`cargo test --workspace`): usano `totum`
//! e `totum-reference-adapter` compilati accanto a `totum-daemon`.
//! L'host avvia l'adapter con l'ambiente vuoto; lo schema 1 di `adapters.json`
//! non porta argomenti, mentre lo schema 2 (M7.1) li passa verbatim. Dove
//! serve una modalità o un guasto, il programma dell'adapter è uno script
//! `/bin/sh` scritto dalla prova, con percorsi assoluti e soli comandi interni
//! della shell ed `exec`.
//!
//! Le prove di M7.1 aggiungono casi in fondo al file; una prova che sembra
//! sbagliata si segnala nella PR.

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const PATIENCE: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(50);

static NEXT: AtomicU32 = AtomicU32::new(0);

// --- attrezzatura -----------------------------------------------------------

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-cli-m23");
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

    fn base(&self) -> &Path {
        &self.path
    }

    /// Radice di stato per account sotto la base di prova.
    fn state(&self) -> PathBuf {
        #[cfg(target_os = "macos")]
        {
            self.path.join("Library/Application Support/Totum")
        }
        #[cfg(target_os = "linux")]
        {
            self.path.join("state/totum")
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    /// Script `/bin/sh` eseguibile usato come programma dell'adapter.
    fn script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.file(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("script scritto");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("script eseguibile");
        path
    }

    fn totum(&self) -> Command {
        let mut command = Command::new(sibling_binary("totum"));
        environment(&mut command, &self.path);
        command
    }

    /// Abilita l'adapter di riferimento con il programma indicato, a daemon
    /// fermo, come l'amministrazione locale di D10. L'amministrazione richiede
    /// uno stato già inizializzato: il daemon viene avviato e fermato una volta
    /// prima, senza adapter.
    fn enable_adapter(&self, program: &Path) {
        let mut first = Running::spawn(self);
        first.wait_ready();
        first.stop();
        let program = program.to_str().expect("percorso UTF-8");
        let output = self
            .totum()
            .args(["agents", "--enable-adapter", program, "--confirm"])
            .output()
            .expect("totum eseguito");
        assert_eq!(
            output.status.code(),
            Some(0),
            "enable-adapter: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Variabili d'ambiente che spostano radice di stato e configurazione sotto la
/// base di prova. Nessuna prova tocca il profilo reale.
fn environment(command: &mut Command, base: &Path) {
    command.env("HOME", base);
    #[cfg(target_os = "linux")]
    {
        command.env("XDG_STATE_HOME", base.join("state"));
        command.env("XDG_CONFIG_HOME", base.join("config"));
    }
}

fn sibling_binary(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_totum-daemon")).with_file_name(name);
    assert!(
        path.is_file(),
        "binario {} assente: esegui `cargo test --workspace` per compilare anche {name}",
        path.display()
    );
    path
}

fn reference_adapter() -> PathBuf {
    sibling_binary("totum-reference-adapter")
}

/// Testo di un percorso fra apici singoli nello script; i percorsi di prova
/// non contengono apici.
fn quoted(path: &Path) -> String {
    let text = path.to_str().expect("percorso UTF-8");
    assert!(
        !text.contains('\''),
        "percorso di prova senza apici: {text}"
    );
    format!("'{text}'")
}

struct Running {
    child: Child,
    stderr: PathBuf,
}

impl Running {
    fn spawn(scratch: &Scratch) -> Self {
        let stderr = scratch.file(&format!(
            "daemon-{}.err",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut command = Command::new(env!("CARGO_BIN_EXE_totum-daemon"));
        environment(&mut command, scratch.base());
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

    fn stderr(&self) -> String {
        fs::read_to_string(&self.stderr).unwrap_or_default()
    }

    fn wait_ready(&mut self) -> String {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let stderr = self.stderr();
            // La lettura può avvenire a metà scrittura: la riga deve essere completa.
            if let Some(marker) = stderr.find(" pronto:")
                && stderr[marker..].contains('\n')
            {
                return stderr;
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

    /// Attende la fine del processo e ne restituisce il codice.
    fn wait_exit(&mut self) -> Option<i32> {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().expect("stato del figlio") {
                return status.code();
            }
            assert!(
                Instant::now() < deadline,
                "il daemon non termina entro {READY_TIMEOUT:?}\nstderr:\n{}",
                self.stderr()
            );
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
    line.strip_prefix("totum-daemon ")
        .and_then(|rest| rest.split(' ').next())
        .unwrap_or_else(|| panic!("riga di prontezza inattesa:\n{line}"))
        .to_owned()
}

/// `statusReport` letto dal socket amministrativo, come documento JSON.
fn status_report(scratch: &Scratch) -> Value {
    let mut stream =
        UnixStream::connect(scratch.state().join("admin.sock")).expect("connessione ad admin.sock");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("scadenza di lettura");
    let request = r#"{"surface":"admin","version":{"major":1,"minor":0},"id":"m2-3.status","type":"getStatus"}"#;
    let mut frame = (request.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(request.as_bytes());
    stream.write_all(&frame).expect("richiesta scritta");
    let mut header = [0u8; 4];
    stream.read_exact(&mut header).expect("intestazione");
    let mut document = vec![0u8; u32::from_be_bytes(header) as usize];
    stream.read_exact(&mut document).expect("corpo");
    let report: Value = serde_json::from_slice(&document).expect("rapporto JSON");
    assert_eq!(report["type"], json!("statusReport"), "{report}");
    report
}

/// Riepilogo `hub` del rapporto: il daemon di M2.3 lo scrive sempre.
fn hub(scratch: &Scratch) -> Value {
    let report = status_report(scratch);
    let hub = report
        .get("hub")
        .unwrap_or_else(|| panic!("the M2.3 daemon always reports `hub`: {report}"));
    hub.clone()
}

fn adapter(hub: &Value) -> &Value {
    let adapters = hub["adapters"].as_array().expect("adapters");
    assert_eq!(adapters.len(), 1, "one configured adapter: {hub}");
    assert_eq!(adapters[0]["name"], json!("reference"), "{hub}");
    &adapters[0]
}

fn count_in(hub: &Value, state: &str) -> u64 {
    hub["sessions"]["byState"]
        .as_array()
        .expect("byState")
        .iter()
        .find(|entry| entry["state"] == json!(state))
        .map_or(0, |entry| entry["count"].as_u64().expect("count"))
}

/// Interroga lo stato finché il riepilogo soddisfa la condizione; ogni
/// riepilogo letto passa anche a `seen`.
fn wait_for_hub(
    scratch: &Scratch,
    what: &str,
    mut seen: impl FnMut(&Value),
    done: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let hub = hub(scratch);
        seen(&hub);
        if done(&hub) {
            return hub;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}; last summary: {hub}"
        );
        std::thread::sleep(POLL);
    }
}

fn ready_with_three_sessions(hub: &Value) -> bool {
    hub["adapters"][0]["state"] == json!("ready") && hub["sessions"]["total"] == json!(3)
}

// --- prove ------------------------------------------------------------------

#[test]
fn m2_3_p01_the_enabled_adapter_sessions_are_in_the_summary() {
    let scratch = Scratch::new("p01");
    scratch.enable_adapter(&reference_adapter());
    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();

    let hub = wait_for_hub(
        &scratch,
        "the adapter to be ready",
        |_| {},
        ready_with_three_sessions,
    );
    assert_eq!(hub["state"], json!("running"));
    let adapter = adapter(&hub);
    assert_eq!(adapter["generation"], json!(1), "{hub}");
    assert_eq!(adapter["consecutiveFailures"], json!(0), "{hub}");
    assert_eq!(hub["sessions"]["ended"], json!(0), "{hub}");
    assert_eq!(
        hub["sessions"]["byState"],
        json!([{ "state": "input", "count": 3 }]),
        "the three reference sessions after attach"
    );
    daemon.stop();
}

#[test]
fn m2_3_p02_a_daemon_without_adapters_reports_an_empty_hub() {
    let scratch = Scratch::new("p02");
    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();
    let hub = hub(&scratch);
    assert_eq!(
        hub,
        json!({
            "state": "running",
            "adapters": [],
            "sessions": { "total": 0, "ended": 0, "byState": [] }
        })
    );
    daemon.stop();
}

#[test]
fn m2_3_p03_a_restarted_daemon_rebuilds_the_catalog_with_unknown_sessions() {
    let scratch = Scratch::new("p03");
    let marker = scratch.file("fail.marker");
    let program = scratch.script(
        "adapter.sh",
        &format!(
            "if [ -e {} ]; then exit 1; fi\nexec {}",
            quoted(&marker),
            quoted(&reference_adapter())
        ),
    );
    scratch.enable_adapter(&program);

    let mut first = Running::spawn(&scratch);
    first.wait_ready();
    wait_for_hub(
        &scratch,
        "the first run to see the sessions",
        |_| {},
        ready_with_three_sessions,
    );
    first.stop();

    // Da qui l'adapter non parte più: il catalogo viene soltanto dal journal.
    fs::write(&marker, b"").expect("marcatore scritto");
    let mut second = Running::spawn(&scratch);
    second.wait_ready();

    let at_ready = hub(&scratch);
    assert_eq!(at_ready["sessions"]["total"], json!(3), "{at_ready}");
    assert_eq!(
        at_ready["sessions"]["byState"],
        json!([{ "state": "unknown", "count": 3 }]),
        "the journaled state of a previous run is not current: {at_ready}"
    );

    let hub = wait_for_hub(
        &scratch,
        "the failing adapter to be in backoff",
        |_| {},
        |hub| {
            hub["adapters"][0]["state"] == json!("backoff")
                && hub["adapters"][0]["consecutiveFailures"]
                    .as_u64()
                    .is_some_and(|failures| failures >= 1)
        },
    );
    assert_eq!(hub["sessions"]["total"], json!(3), "{hub}");
    assert_eq!(count_in(&hub, "unknown"), 3, "{hub}");
    second.stop();
}

#[test]
fn m2_3_p04_a_lost_adapter_goes_unknown_then_comes_back_in_a_new_generation() {
    let scratch = Scratch::new("p04");
    let marker = scratch.file("exit-once.marker");
    let program = scratch.script(
        "adapter.sh",
        &format!(
            "exec {} exit-once {}",
            quoted(&reference_adapter()),
            quoted(&marker)
        ),
    );
    scratch.enable_adapter(&program);

    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();

    let mut saw_unknown = false;
    let hub = wait_for_hub(
        &scratch,
        "the second generation to be ready",
        |hub| {
            if count_in(hub, "unknown") == 3 && hub["sessions"]["total"] == json!(3) {
                saw_unknown = true;
            }
        },
        |hub| ready_with_three_sessions(hub) && hub["adapters"][0]["generation"] == json!(2),
    );
    assert!(
        marker.exists(),
        "the first generation ran in exit-once mode"
    );
    assert!(
        saw_unknown,
        "between the loss and the restart the three sessions are unknown"
    );
    assert_eq!(
        hub["sessions"]["byState"],
        json!([{ "state": "input", "count": 3 }]),
        "the same three sessions are back, none duplicated: {hub}"
    );
    assert_eq!(
        adapter(&hub)["consecutiveFailures"],
        json!(1),
        "one loss, not yet stable for 60 seconds: {hub}"
    );
    daemon.stop();
}

#[test]
fn m2_3_p05_a_missing_adapter_program_does_not_block_readiness() {
    let scratch = Scratch::new("p05");
    scratch.enable_adapter(&scratch.file("no-such-adapter"));
    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();

    let hub = wait_for_hub(
        &scratch,
        "a second failed attempt",
        |_| {},
        |hub| {
            hub["adapters"][0]["consecutiveFailures"]
                .as_u64()
                .is_some_and(|failures| failures >= 2)
        },
    );
    let adapter = adapter(&hub);
    assert!(
        adapter["generation"]
            .as_u64()
            .is_some_and(|generation| generation >= 2),
        "every attempt is a generation: {hub}"
    );
    assert_ne!(adapter["state"], json!("ready"), "{hub}");
    assert_eq!(hub["sessions"]["total"], json!(0), "{hub}");
    assert!(
        matches!(daemon.child.try_wait(), Ok(None)),
        "the daemon keeps running"
    );
    daemon.stop();
}

#[test]
fn m2_3_p06_a_malformed_adapters_file_fails_the_startup() {
    let scratch = Scratch::new("p06");
    // Prima un avvio senza adapter, perché la radice sia completa; poi il file
    // malformato con le protezioni che il daemon esige (0600), così il rifiuto
    // viene dal contenuto e non dai permessi.
    let mut first = Running::spawn(&scratch);
    first.wait_ready();
    first.stop();
    let adapters = scratch.state().join("adapters.json");
    fs::write(&adapters, br#"{"schemaVersion":1,"adapters":["#).expect("adapters.json malformato");
    fs::set_permissions(&adapters, fs::Permissions::from_mode(0o600))
        .expect("permessi di adapters.json");
    let mut daemon = Running::spawn(&scratch);
    let code = daemon.wait_exit();
    let stderr = daemon.stderr();
    assert_eq!(code, Some(1), "stderr:\n{stderr}");
    assert!(!stderr.contains(" pronto:"), "no readiness:\n{stderr}");
    assert!(
        stderr.contains("adapters.json"),
        "the diagnosis names the file:\n{stderr}"
    );
}

#[test]
fn m2_3_p07_totum_status_prints_the_summary() {
    let scratch = Scratch::new("p07");
    scratch.enable_adapter(&reference_adapter());
    let mut daemon = Running::spawn(&scratch);
    let stderr = daemon.wait_ready();
    let version = daemon_version(&stderr);
    wait_for_hub(
        &scratch,
        "the adapter to be ready",
        |_| {},
        ready_with_three_sessions,
    );

    let output: Output = scratch.totum().arg("status").output().expect("totum");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("stdout UTF-8");
    // D11: la prima esecuzione genera la chiave dell'hub, quindi l'impronta è
    // presente ma casuale; il resto del riepilogo resta esatto.
    let prefix = format!(
        "Daemon: raggiungibile\n\
         Versione del daemon: {version}\n\
         Identità: presente, impronta "
    );
    let rest = stdout
        .strip_prefix(&prefix)
        .unwrap_or_else(|| panic!("intestazione inattesa:\n{stdout}"));
    let (fingerprint, tail) = rest
        .split_once('\n')
        .unwrap_or_else(|| panic!("impronta senza fine riga:\n{stdout}"));
    assert_eq!(fingerprint.len(), 16, "impronta: {fingerprint}");
    assert!(
        fingerprint
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "impronta non esadecimale minuscola: {fingerprint}"
    );
    let expected_tail = "Hub: attivo\n\
         Adapter reference: pronto, generazione 1, fallimenti consecutivi 0\n\
         Sessioni: 3, concluse 0\n\
         Sessioni input: 3\n\
         Canale del controller: spento\n";
    assert_eq!(tail, expected_tail);
    daemon.stop();
}

/// M7.1: una voce dello schema 2 avvia un adapter di prodotto con gli
/// argomenti del file, spazi compresi, e il prodotto e la superficie della
/// voce. Lo script registra gli argomenti ricevuti e poi esegue il riferimento
/// in modalità `declared`, che li dichiara nell'hello.
#[test]
fn m7_1_p01_a_schema_2_adapter_starts_with_verbatim_arguments() {
    let scratch = Scratch::new("m71p01");
    let recorded = scratch.file("arguments.txt");
    let program = scratch.script(
        "adapter.sh",
        &format!(
            "printf '%s\\n' \"$@\" > {}\nexec {} declared claude-code cli",
            quoted(&recorded),
            quoted(&reference_adapter())
        ),
    );

    let mut first = Running::spawn(&scratch);
    first.wait_ready();
    first.stop();

    let arguments = [
        "--claude",
        "/opt/totum test/claude",
        "--observe-root",
        "/opt/totum test/project",
    ];
    let mut command = scratch.totum();
    command.args([
        "agents",
        "enable",
        "claude-code",
        "--program",
        program.to_str().expect("percorso UTF-8"),
        "--product",
        "claude-code",
        "--surface",
        "cli",
    ]);
    for argument in arguments {
        command.args(["--arg", argument]);
    }
    command.arg("--confirm");
    let output = command.output().expect("totum eseguito");
    assert_eq!(
        output.status.code(),
        Some(0),
        "enable: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("stdout UTF-8");
    assert!(stdout.contains("Adapter claude-code abilitato"), "{stdout}");

    // La voce elencata porta prodotto, superficie e numero di argomenti.
    let output = scratch.totum().arg("agents").output().expect("totum");
    let listing = String::from_utf8(output.stdout).expect("stdout UTF-8");
    assert!(
        listing.contains("claude-code detected, configured")
            && listing.contains("product=claude-code")
            && listing.contains("surface=cli")
            && listing.contains("arguments=4"),
        "{listing}"
    );

    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();
    let hub = wait_for_hub(
        &scratch,
        "the declared adapter to be ready",
        |_| {},
        |hub| hub["adapters"][0]["state"] == json!("ready"),
    );
    assert_eq!(hub["adapters"][0]["name"], json!("claude-code"), "{hub}");

    let received = fs::read_to_string(&recorded).expect("argomenti registrati");
    let expected: String = arguments
        .iter()
        .map(|argument| format!("{argument}\n"))
        .collect();
    assert_eq!(received, expected, "gli argomenti arrivano verbatim");

    daemon.stop();
}
