//! Prove di accettazione di M5.1: l'avviso `discoveryHint` fa rifare subito
//! la discovery dell'adapter, così una richiesta segnalata dopo che le
//! capability della sessione sono cambiate si apre senza attendere il giro
//! periodico di 30 secondi e senza sospendere l'adapter.
//! Specifica: `docs/m5-1-discovery-hint.md`.
//!
//! Ogni prova usa una HOME temporanea sotto `/tmp`: nessun processo tocca il
//! profilo reale. L'implementatore non modifica questo file; una prova che
//! sembra sbagliata si segnala nella PR.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const PATIENCE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);

/// Entro quanto la richiesta deve aprirsi dopo la prontezza: ben sotto
/// l'intervallo della discovery periodica (30 secondi).
const PROMPT: Duration = Duration::from_secs(10);

/// Finestra in cui, senza avviso, la richiesta non deve aprirsi.
const QUIET: Duration = Duration::from_secs(5);

const LATE: &str = "req.late.one";

static NEXT: AtomicU32 = AtomicU32::new(0);

// --- attrezzatura -----------------------------------------------------------

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-m51");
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

    fn totum(&self) -> Command {
        let mut command = Command::new(sibling_binary("totum"));
        environment(&mut command, &self.path);
        command
    }

    /// Esegue `totum` con una scadenza, così una prova non resta appesa.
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
                    "totum {args:?} does not end within {PATIENCE:?}\nstdout:\n{}\nstderr:\n{}",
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

    /// Stato inizializzato, adapter di riferimento nella modalità indicata e
    /// `local-test` abilitato: tutto a daemon fermo.
    fn prepare(&self, mode: &str) {
        let mut first = Running::spawn(self);
        first.wait_ready();
        first.stop();
        let program = self.file("adapter.sh");
        fs::write(
            &program,
            format!("#!/bin/sh\nexec {} {mode}\n", quoted(&reference_adapter())),
        )
        .expect("script scritto");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700))
            .expect("script eseguibile");
        let program = program.to_str().expect("percorso UTF-8");
        self.admin(&["agents", "--enable-adapter", program, "--confirm"]);
        self.admin(&["controllers", "local-test", "enable", "--confirm"]);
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
        "binario {} assente: esegui `cargo test --workspace` per compilare anche {name}",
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
        environment(&mut command, &scratch.path);
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(File::create(&stderr).expect("log")))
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
            if let Some(marker) = stderr.find(" pronto:")
                && stderr[marker..].contains('\n')
            {
                return stderr;
            }
            if let Some(status) = self.child.try_wait().expect("stato del figlio") {
                panic!("daemon ended before readiness: {status}\nstderr:\n{stderr}");
            }
            assert!(
                Instant::now() < deadline,
                "daemon not ready within {READY_TIMEOUT:?}\nstderr:\n{stderr}"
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

/// Daemon pronto con l'adapter nella modalità indicata e `local-test`
/// abilitato.
fn started(label: &str, mode: &str) -> (Scratch, Running) {
    let scratch = Scratch::new(label);
    scratch.prepare(mode);
    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();
    (scratch, daemon)
}

fn parse_lines(text: &str) -> Vec<Value> {
    text.lines()
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|error| panic!("not JSON ({error}): {line}"))
        })
        .collect()
}

/// Documenti dello snapshot, nell'ordine delle parti.
fn snapshot_documents(lines: &[Value]) -> Vec<Value> {
    lines
        .iter()
        .filter(|line| line["type"] == json!("streamSnapshot"))
        .flat_map(|line| line["events"].as_array().expect("events").clone())
        .collect()
}

/// Ultimo `requestUpdate` di ogni richiesta, per identificativo.
fn latest_requests(documents: &[Value]) -> BTreeMap<String, Value> {
    let mut latest = BTreeMap::new();
    for document in documents {
        if document["type"] == json!("requestUpdate") {
            let id = document["request"]["requestId"]
                .as_str()
                .expect("requestId")
                .to_owned();
            latest.insert(id, document.clone());
        }
    }
    latest
}

fn watch_once_json(scratch: &Scratch) -> Vec<Value> {
    let output = scratch.run(&["watch", "--once", "--json"]);
    assert_eq!(code(&output), 0, "watch --once --json: {}", stderr(&output));
    parse_lines(&stdout(&output))
}

/// Attende che lo snapshot soddisfi la condizione e restituisce le ultime
/// viste delle richieste.
fn wait_for_requests(
    scratch: &Scratch,
    what: &str,
    patience: Duration,
    done: impl Fn(&BTreeMap<String, Value>) -> bool,
) -> BTreeMap<String, Value> {
    let deadline = Instant::now() + patience;
    loop {
        let requests = latest_requests(&snapshot_documents(&watch_once_json(scratch)));
        if done(&requests) {
            return requests;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}; last requests: {requests:?}"
        );
        std::thread::sleep(POLL);
    }
}

fn state_of(requests: &BTreeMap<String, Value>, id: &str) -> Option<String> {
    requests
        .get(id)
        .and_then(|request| request["state"].as_str())
        .map(str::to_owned)
}

fn session_of(requests: &BTreeMap<String, Value>, id: &str) -> String {
    requests[id]["request"]["sessionId"]
        .as_str()
        .expect("sessionId")
        .to_owned()
}

/// Ultima vista di ogni sessione, per identificativo Totum.
fn latest_sessions(documents: &[Value]) -> BTreeMap<String, Value> {
    let mut latest = BTreeMap::new();
    for document in documents {
        if document["type"] == json!("sessionUpdate") {
            let id = document["session"]["sessionId"]
                .as_str()
                .expect("sessionId")
                .to_owned();
            latest.insert(id, document["session"].clone());
        }
    }
    latest
}

fn has_capability(session: &Value, capability: &str) -> bool {
    session["capabilities"]
        .as_array()
        .is_some_and(|list| list.contains(&json!(capability)))
}

fn late_pending(requests: &BTreeMap<String, Value>) -> bool {
    state_of(requests, LATE).as_deref() == Some("pending")
}

// --- prove -------------------------------------------------------------------

#[test]
fn m5_1_h01_a_hint_opens_the_late_request_promptly() {
    let (scratch, _daemon) = started("h01", "late-prepared");
    let requests = wait_for_requests(&scratch, "the late request pending", PROMPT, late_pending);
    assert_eq!(
        requests[LATE]["request"]["kind"],
        json!("approval"),
        "{requests:?}"
    );
    let session = session_of(&requests, LATE);
    let sessions = latest_sessions(&snapshot_documents(&watch_once_json(&scratch)));
    let view = &sessions[&session];
    assert!(
        has_capability(view, "receiveApproval") && has_capability(view, "decideApproval"),
        "after the hint the session declares the approval capabilities: {view}"
    );
}

#[test]
fn m5_1_h02_the_late_request_is_decided_without_suspending_the_adapter() {
    let (scratch, _daemon) = started("h02", "late-prepared");
    let requests = wait_for_requests(&scratch, "the late request pending", PROMPT, late_pending);
    let session = session_of(&requests, LATE);

    let output = scratch.run(&["decide", &session, LATE, "approve", "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let line = stdout(&output);
    assert!(
        line.starts_with("Comando cmd-") && line.contains(": succeeded"),
        "{line}"
    );
    wait_for_requests(&scratch, "the late request applied", PATIENCE, |requests| {
        state_of(requests, LATE).as_deref() == Some("applied")
    });
}

#[test]
fn m5_1_h03_without_a_hint_the_request_waits_for_the_periodic_discovery() {
    let (scratch, _daemon) = started("h03", "late-prepared-silent");
    let deadline = Instant::now() + QUIET;
    let mut seen_unprepared = false;
    while Instant::now() < deadline {
        let documents = snapshot_documents(&watch_once_json(&scratch));
        let requests = latest_requests(&documents);
        assert!(
            !requests.contains_key(LATE),
            "without a hint the request must not open before the periodic discovery: {requests:?}"
        );
        // L'adapter è vivo e la sessione è visibile, ma non ancora pronta.
        seen_unprepared |= latest_sessions(&documents).values().any(|session| {
            !has_capability(session, "receiveApproval")
                && session["unavailableCapabilities"]
                    .as_array()
                    .is_some_and(|list| {
                        list.contains(&json!({
                            "capability": "receiveApproval",
                            "reason": "sessionNotPrepared"
                        }))
                    })
        });
        std::thread::sleep(Duration::from_millis(250));
    }
    assert!(
        seen_unprepared,
        "the late session must be visible with receiveApproval unavailable (sessionNotPrepared)"
    );
}
