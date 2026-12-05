//! Prove di accettazione di M3.2: endpoint del controller `local-test` e
//! comandi `totum watch`, `totum decide`, `totum reply` su un daemon reale con
//! l'adapter di riferimento in modalità `requests`.
//! Specifica: `docs/m3-controller.md`, sezione M3.2.
//!
//! Ogni prova usa una HOME temporanea sotto `/tmp`: nessun processo tocca il
//! profilo reale. Il rifiuto di un peer di un altro account non si prova qui
//! (TB-08, soltanto in CI). L'implementatore non modifica questo file; una
//! prova che sembra sbagliata si segnala nella PR.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const PATIENCE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(100);
const MAX_CONTROLLER_CONNECTIONS: usize = 4;

const APPROVAL: &str = "req.approval.one";
const INPUT: &str = "req.input.two";

static NEXT: AtomicU32 = AtomicU32::new(0);

// --- attrezzatura -----------------------------------------------------------

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-m32");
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

    fn socket(&self) -> PathBuf {
        self.state().join("controller.sock")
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

    /// Stato inizializzato, adapter di riferimento in modalità `requests` e,
    /// se richiesto, `local-test` abilitato: tutto a daemon fermo.
    fn prepare(&self, local_test: bool) {
        let mut first = Running::spawn(self);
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
        if local_test {
            self.admin(&["controllers", "local-test", "enable", "--confirm"]);
        }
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

/// Daemon pronto con l'adapter e `local-test` abilitato.
fn started(label: &str) -> (Scratch, Running) {
    let scratch = Scratch::new(label);
    scratch.prepare(true);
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
    done: impl Fn(&BTreeMap<String, Value>) -> bool,
) -> BTreeMap<String, Value> {
    let deadline = Instant::now() + PATIENCE;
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

fn both_pending(requests: &BTreeMap<String, Value>) -> bool {
    state_of(requests, APPROVAL).as_deref() == Some("pending")
        && state_of(requests, INPUT).as_deref() == Some("pending")
}

fn session_of(requests: &BTreeMap<String, Value>, id: &str) -> String {
    requests[id]["request"]["sessionId"]
        .as_str()
        .expect("sessionId")
        .to_owned()
}

/// Processo `totum watch` in esecuzione, con le righe di stdout su un canale.
struct Watch {
    child: Child,
    lines: Receiver<String>,
}

impl Watch {
    fn spawn(scratch: &Scratch, args: &[&str]) -> Self {
        let mut child = scratch
            .totum()
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("watch avviato");
        let out: ChildStdout = child.stdout.take().expect("stdout");
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines() {
                let Ok(line) = line else { break };
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Watch { child, lines }
    }

    /// Prossima riga JSON che soddisfa la condizione, entro `patience`.
    fn next_matching(
        &self,
        patience: Duration,
        what: &str,
        done: impl Fn(&Value) -> bool,
    ) -> Value {
        let deadline = Instant::now() + patience;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => {
                    let value: Value = serde_json::from_str(&line)
                        .unwrap_or_else(|error| panic!("not JSON ({error}): {line}"));
                    if done(&value) {
                        return value;
                    }
                }
                Err(_) => panic!("timed out waiting for {what}"),
            }
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn is_final_snapshot(value: &Value) -> bool {
    value["type"] == json!("streamSnapshot") && value["final"] == json!(true)
}

// --- socket grezzo ----------------------------------------------------------

fn frame(document: &Value) -> Vec<u8> {
    let text = serde_json::to_vec(document).expect("documento");
    let mut frame = u32::try_from(text.len())
        .expect("lunghezza")
        .to_be_bytes()
        .to_vec();
    frame.extend_from_slice(&text);
    frame
}

fn controller_message(id: &str, message_type: &str) -> Value {
    json!({
        "surface": "controller",
        "version": { "major": 1, "minor": 0 },
        "id": id,
        "type": message_type,
    })
}

/// Legge un frame; `None` se la connessione si chiude o non risponde entro
/// cinque secondi.
fn read_frame(stream: &mut UnixStream) -> Option<Value> {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("scadenza");
    let mut header = [0u8; 4];
    stream.read_exact(&mut header).ok()?;
    let mut document = vec![0u8; u32::from_be_bytes(header) as usize];
    stream.read_exact(&mut document).ok()?;
    Some(serde_json::from_slice(&document).expect("documento JSON"))
}

fn open_raw(scratch: &Scratch, id: &str) -> (UnixStream, Option<Value>) {
    let mut stream = UnixStream::connect(scratch.socket()).expect("connessione a controller.sock");
    stream
        .write_all(&frame(&controller_message(id, "streamOpen")))
        .expect("streamOpen scritto");
    let first = read_frame(&mut stream);
    (stream, first)
}

// --- prove ------------------------------------------------------------------

#[test]
fn m3_2_w01_without_local_test_there_is_no_endpoint() {
    let scratch = Scratch::new("w01");
    scratch.prepare(false);
    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();
    assert!(
        !scratch.socket().exists(),
        "no controller.sock without local-test"
    );

    for args in [
        vec!["watch", "--once"],
        vec!["decide", "sess.x", APPROVAL, "approve", "--confirm"],
        vec!["reply", "sess.x", INPUT, "testo", "--confirm"],
    ] {
        let output = scratch.run(&args);
        assert_eq!(code(&output), 3, "{args:?}: {}", stderr(&output));
        assert!(
            stderr(&output).contains("local-test"),
            "{args:?}: the diagnosis names local-test: {}",
            stderr(&output)
        );
    }
}

#[test]
fn m3_2_w02_the_snapshot_arrives_in_correlated_parts_with_a_final_cursor() {
    let (scratch, _daemon) = started("w02");
    let metadata = fs::symlink_metadata(scratch.socket()).expect("controller.sock");
    assert!(
        metadata.file_type().is_socket(),
        "controller.sock is a socket"
    );
    assert!(
        scratch.state().join("controller.sock.evidence").is_file(),
        "the creation evidence exists"
    );

    let requests = wait_for_requests(&scratch, "two pending requests", both_pending);
    assert_eq!(requests[APPROVAL]["request"]["kind"], json!("approval"));
    assert_eq!(requests[APPROVAL]["request"]["risk"], json!("high"));
    assert_eq!(requests[INPUT]["request"]["kind"], json!("input"));

    let lines = watch_once_json(&scratch);
    assert!(!lines.is_empty());
    let correlation = lines[0]["correlationId"].clone();
    assert!(
        correlation.is_string(),
        "parts are correlated: {}",
        lines[0]
    );
    for (index, line) in lines.iter().enumerate() {
        assert_eq!(
            line["type"],
            json!("streamSnapshot"),
            "only the snapshot: {line}"
        );
        assert_eq!(
            line["correlationId"], correlation,
            "same correlation: {line}"
        );
        assert!(line["events"].as_array().expect("events").len() <= 32);
        let last = index + 1 == lines.len();
        assert_eq!(line["final"], json!(last), "only the last part is final");
        assert_eq!(
            line.get("cursor").is_some(),
            last,
            "cursor only in the final part"
        );
    }
    let sessions: std::collections::BTreeSet<_> = snapshot_documents(&lines)
        .iter()
        .filter(|document| document["type"] == json!("sessionUpdate"))
        .map(|document| document["session"]["sessionId"].clone().to_string())
        .collect();
    assert_eq!(sessions.len(), 3, "three sessions of the reference adapter");
}

#[test]
fn m3_2_w03_the_text_snapshot_has_one_line_per_session_and_open_request() {
    let (scratch, _daemon) = started("w03");
    wait_for_requests(&scratch, "two pending requests", both_pending);

    let output = scratch.run(&["watch", "--once"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let text = stdout(&output);
    let sessions = text
        .lines()
        .filter(|line| line.starts_with("sessione "))
        .count();
    let requests: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("richiesta "))
        .collect();
    assert_eq!(sessions, 3, "{text}");
    assert_eq!(requests.len(), 2, "{text}");
    assert!(
        requests
            .iter()
            .any(|line| line.contains(APPROVAL) && line.contains(" approval high pending rev=")),
        "{text}"
    );
    assert!(
        requests
            .iter()
            .any(|line| line.contains(INPUT) && line.contains(" input ")),
        "{text}"
    );
    assert_eq!(
        text.lines().last(),
        Some("Snapshot: 3 sessioni, 2 richieste aperte"),
        "{text}"
    );
}

#[test]
fn m3_2_w04_a_high_request_is_not_sent_without_confirmation() {
    let (scratch, _daemon) = started("w04");
    let requests = wait_for_requests(&scratch, "two pending requests", both_pending);
    let session = session_of(&requests, APPROVAL);

    let output = scratch.run(&["decide", &session, APPROVAL, "approve"]);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("conferma esplicita richiesta"),
        "{}",
        stderr(&output)
    );
    assert!(!stdout(&output).contains("Comando"), "nothing was sent");

    let requests = latest_requests(&snapshot_documents(&watch_once_json(&scratch)));
    assert_eq!(state_of(&requests, APPROVAL).as_deref(), Some("pending"));
}

#[test]
fn m3_2_w05_an_approval_is_applied_and_cannot_be_decided_again() {
    let (scratch, _daemon) = started("w05");
    let requests = wait_for_requests(&scratch, "two pending requests", both_pending);
    let session = session_of(&requests, APPROVAL);

    let output = scratch.run(&["decide", &session, APPROVAL, "approve", "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let line = stdout(&output);
    assert!(
        line.starts_with("Comando cmd-") && line.contains(": succeeded"),
        "{line}"
    );

    wait_for_requests(&scratch, "the approval applied", |requests| {
        state_of(requests, APPROVAL).as_deref() == Some("applied")
    });
    let output = scratch.run(&["decide", &session, APPROVAL, "reject", "--confirm"]);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("non è più decidibile"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn m3_2_w06_a_reply_answers_an_input_request() {
    let (scratch, _daemon) = started("w06");
    let requests = wait_for_requests(&scratch, "two pending requests", both_pending);
    let session = session_of(&requests, INPUT);

    let output = scratch.run(&["reply", &session, INPUT, "risposta sintetica", "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(
        stdout(&output).contains(": succeeded"),
        "{}",
        stdout(&output)
    );
    wait_for_requests(&scratch, "the input applied", |requests| {
        state_of(requests, INPUT).as_deref() == Some("applied")
    });
}

#[test]
fn m3_2_w07_cli_errors_are_decided_before_sending() {
    let (scratch, _daemon) = started("w07");
    let requests = wait_for_requests(&scratch, "two pending requests", both_pending);
    let one = session_of(&requests, APPROVAL);
    let two = session_of(&requests, INPUT);

    for (args, expected) in [
        (
            vec!["decide", one.as_str(), "req.nope", "approve", "--confirm"],
            "richiesta sconosciuta",
        ),
        (
            vec!["decide", two.as_str(), INPUT, "approve", "--confirm"],
            "tipo di richiesta",
        ),
        (
            vec!["reply", one.as_str(), APPROVAL, "testo", "--confirm"],
            "tipo di richiesta",
        ),
    ] {
        let output = scratch.run(&args);
        assert_eq!(code(&output), 1, "{args:?}: {}", stderr(&output));
        assert!(
            stderr(&output).contains(expected),
            "{args:?}: {}",
            stderr(&output)
        );
    }
    for args in [
        vec!["decide", one.as_str()],
        vec!["decide", one.as_str(), APPROVAL, "maybe"],
        vec!["reply", one.as_str(), INPUT],
        vec!["watch", "--bogus"],
    ] {
        let output = scratch.run(&args);
        assert_eq!(
            code(&output),
            2,
            "{args:?}: usage error: {}",
            stderr(&output)
        );
    }

    let requests = latest_requests(&snapshot_documents(&watch_once_json(&scratch)));
    assert!(
        both_pending(&requests),
        "no command reached the hub: {requests:?}"
    );
}

#[test]
fn m3_2_w08_a_live_watch_receives_heartbeats_and_deliveries() {
    let (scratch, _daemon) = started("w08");
    let requests = wait_for_requests(&scratch, "two pending requests", both_pending);
    let session = session_of(&requests, APPROVAL);

    let watch = Watch::spawn(&scratch, &["watch", "--json"]);
    let snapshot = watch.next_matching(PATIENCE, "the final snapshot", is_final_snapshot);
    let cursor = snapshot["cursor"].clone();

    let beat = watch.next_matching(Duration::from_secs(15), "a heartbeat", |value| {
        value["type"] == json!("heartbeat")
    });
    assert_eq!(
        beat["cursor"], cursor,
        "the heartbeat repeats the cursor: {beat}"
    );
    assert_eq!(beat["upToDate"], json!(true), "{beat}");

    let output = scratch.run(&["decide", &session, APPROVAL, "approve", "--confirm"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));

    let seen = std::cell::Cell::new(0_u64);
    let applied = watch.next_matching(PATIENCE, "the applied delivery", |value| {
        if value["type"] != json!("streamDelivery") {
            return false;
        }
        let seq = value["seq"].as_u64().expect("seq");
        assert!(seq > seen.get(), "seq grows from 1: {value}");
        seen.set(seq);
        let message = &value["message"];
        message["type"] == json!("requestUpdate")
            && message["request"]["requestId"] == json!(APPROVAL)
            && message["state"] == json!("applied")
    });
    assert!(applied["cursor"].is_string(), "{applied}");
}

#[test]
fn m3_2_w09_a_watch_resynchronizes_after_a_daemon_restart() {
    let (scratch, daemon) = started("w09");
    wait_for_requests(&scratch, "two pending requests", both_pending);

    let watch = Watch::spawn(&scratch, &["watch", "--json"]);
    watch.next_matching(PATIENCE, "the first snapshot", is_final_snapshot);

    daemon.stop();
    let mut restarted = Running::spawn(&scratch);
    restarted.wait_ready();

    let resync = watch.next_matching(Duration::from_secs(45), "resyncRequired", |value| {
        value["type"] == json!("resyncRequired")
    });
    assert_eq!(
        resync["reason"],
        json!("invalidCursor"),
        "cursors do not survive a restart: {resync}"
    );
    watch.next_matching(PATIENCE, "a new snapshot", is_final_snapshot);
}

#[test]
fn m3_2_w10_connections_are_limited_and_must_start_with_stream_open() {
    let (scratch, _daemon) = started("w10");
    wait_for_requests(&scratch, "two pending requests", both_pending);

    let mut held = Vec::new();
    for index in 0..MAX_CONTROLLER_CONNECTIONS {
        let (stream, first) = open_raw(&scratch, &format!("m3-2.open.{index}"));
        let first = first.unwrap_or_else(|| panic!("connection {index} is served"));
        assert_eq!(first["type"], json!("streamSnapshot"), "{first}");
        held.push(stream);
    }
    let (_extra, first) = open_raw(&scratch, "m3-2.open.extra");
    assert!(
        first.is_none(),
        "a connection over the limit is closed: {first:?}"
    );

    held.pop();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (_stream, first) = open_raw(&scratch, "m3-2.open.again");
        if first.is_some_and(|value| value["type"] == json!("streamSnapshot")) {
            break;
        }
        assert!(Instant::now() < deadline, "a freed slot is served again");
        std::thread::sleep(POLL);
    }
    drop(held);

    let mut stream = UnixStream::connect(scratch.socket()).expect("connessione");
    let mut lookup = controller_message("m3-2.lookup", "commandLookup");
    lookup["commandId"] = json!("cmd-1");
    stream.write_all(&frame(&lookup)).expect("scritto");
    assert!(
        read_frame(&mut stream).is_none(),
        "a first message other than streamOpen closes the connection"
    );
}

#[test]
fn m3_2_w11_altered_local_test_grants_disable_the_endpoint_until_repaired() {
    let scratch = Scratch::new("w11");
    scratch.prepare(true);
    let registry = scratch.state().join("controllers.json");
    let mut document: Value =
        serde_json::from_slice(&fs::read(&registry).expect("registro")).expect("registro JSON");
    let entry = document["controllers"]
        .as_array_mut()
        .expect("controllers")
        .iter_mut()
        .find(|entry| entry["id"] == json!("local-test"))
        .expect("local-test entry");
    entry["grants"]["maxClass"] = json!("low");
    let mut bytes = serde_json::to_vec(&document).expect("registro");
    bytes.push(b'\n');
    fs::write(&registry, bytes).expect("registro scritto");
    fs::set_permissions(&registry, fs::Permissions::from_mode(0o600)).expect("permessi");

    let mut daemon = Running::spawn(&scratch);
    let log = daemon.wait_ready();
    assert!(
        log.lines()
            .any(|line| line.contains("local-test")
                && line.contains("grant diversi da quelli fissi")),
        "{log}"
    );
    assert!(
        !scratch.socket().exists(),
        "no endpoint with altered grants"
    );
    let output = scratch.run(&["watch", "--once"]);
    assert_eq!(code(&output), 3, "{}", stderr(&output));
    let listing = stdout(&scratch.run(&["controllers"]));
    assert!(
        listing.lines().any(|line| line.starts_with("local-test ")
            && line.contains("(grant diversi da quelli fissi: riabilita con --confirm)")),
        "{listing}"
    );
    daemon.stop();

    scratch.admin(&["controllers", "local-test", "enable", "--confirm"]);
    let listing = stdout(&scratch.run(&["controllers"]));
    assert!(!listing.contains("grant diversi"), "{listing}");

    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();
    assert!(
        scratch.socket().exists(),
        "the repaired entry enables the endpoint"
    );
    let output = scratch.run(&["watch", "--once"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
}
