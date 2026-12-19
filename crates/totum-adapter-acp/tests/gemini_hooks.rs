//! Prove d'integrazione degli hook di Gemini CLI (AD-057): adapter ACP reale
//! con `--hook-socket` in una radice temporanea, eseguibile
//! `totum-gemini-hook` reale alimentato con payload sintetici — dalla shell,
//! come fa Gemini CLI — e superficie C letta come farebbe l'hub.
//!
//! Non c'è rete e nessun agente reale: l'agente ACP è il finto
//! `totum-acp-fake-agent`; il processo delle sessioni del terminale è quello
//! della prova, perché è lei a invocare l'hook. Un segnale con un altro PID
//! si scrive direttamente sul socket. Il peer di un altro account non si può
//! provare in CI e resta alle prove TB-08. La prova dal vivo, ignorata, è in
//! fondo al file.

#![cfg(unix)]

use std::fs;
use std::io::{BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use totum_adapter_acp::extension;
use totum_adapter_acp::hook::{self, SignalFrame};
use totum_contract::envelope::{ApiSurface, Envelope};
use totum_contract::error::ErrorCode;
use totum_contract::frame::write_frame;
use totum_contract::ids::{CapabilityId, DiscoveryId, MessageId, OperationId, SessionId};
use totum_contract::message::{AdapterMessage, Body, Message};
use totum_contract::surface_b::RequestKind;
use totum_contract::surface_c::{
    AdapterHello, Attach, Discover, DiscoveryResult, HealthState, Operation, OperationBody,
    RuntimeState, SessionDescriptor, SessionEventKind, SessionMode, SessionState, Shutdown,
    ShutdownReason, UnavailableCapabilityReason,
};
use totum_contract::version::{ADAPTER_SUPPORTED_RANGE, ADAPTER_SURFACE_VERSION};

/// L'eseguibile dell'hook, come lo invoca l'estensione.
const HOOK: &str = env!("CARGO_BIN_EXE_totum-gemini-hook");
const ADAPTER: &str = env!("CARGO_BIN_EXE_totum-adapter-acp");
const FAKE_AGENT: &str = env!("CARGO_BIN_EXE_totum-acp-fake-agent");

const WAIT: Duration = Duration::from_secs(5);
/// L'hello dell'adapter: generoso, perché su una macchina carica la prima
/// esecuzione di un binario appena costruito può essere lenta.
const WAIT_HELLO: Duration = Duration::from_secs(15);
const SETTLE: Duration = Duration::from_millis(400);
/// Il controllo sulla vita dei processi osservati, con ampio margine per un
/// hub carico.
const WAIT_LIVENESS: Duration = Duration::from_secs(8);
/// Oltre l'intervallo di due secondi con cui l'adapter controlla la vita del
/// processo di una sessione osservata.
const PAST_LIVENESS: Duration = Duration::from_millis(2_600);

/// Sessioni di Gemini CLI del terminale: identificativi come quelli reali.
const G1: &str = "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01";
const G2: &str = "5d2e8f14-3a6b-4c7d-8e9f-0a1b2c3d4e02";
const G3: &str = "9a8b7c6d-5e4f-4321-8a9b-0c1d2e3f4a05";
const G4: &str = "1f2e3d4c-5b6a-4978-8769-5a4b3c2d1e0f";
const G5: &str = "a1b2c3d4-e5f6-4a5b-8c9d-0e1f2a3b4c5d";
const G6: &str = "c0ffee00-1234-4abc-9def-00112233aabb";

/// Le capacità di una sessione collegata all'agente: quelle dell'adapter
/// senza `discoverSessions`.
const SESSION_CAPABILITIES: [&str; 6] = [
    "readStatus",
    "receiveApproval",
    "decideApproval",
    "receiveInput",
    "reply",
    "stop",
];

/// Le operazioni che mancano a una sessione osservata dal terminale.
const OPERATIONS: [&str; 5] = [
    "receiveApproval",
    "decideApproval",
    "receiveInput",
    "reply",
    "stop",
];

/// Parole che il payload porta nei campi che non devono mai attraversare il
/// socket né arrivare all'hub.
const SECRETS: [&str; 7] = [
    "PROMPT-SECRET",
    "RESPONSE-SECRET",
    "TOOL-INPUT-SECRET",
    "TOOL-RESPONSE-SECRET",
    "MESSAGE-SECRET",
    "DETAILS-SECRET",
    "TRANSCRIPT-SECRET",
];

static DIRECTORIES: AtomicU64 = AtomicU64::new(0);

/// Radice temporanea di una prova, rimossa quando la prova finisce.
struct TempRoot(PathBuf);

impl TempRoot {
    /// Il nome resta corto: su macOS un percorso di socket non supera 103
    /// byte, e queste prove ne hanno uno con spazi e `$` nel mezzo.
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "totum-gh-{tag}-{}-{}",
            std::process::id(),
            DIRECTORIES.fetch_add(1, Ordering::Relaxed)
        ));
        // Una radice rimasta da una prova interrotta non deve confondere
        // questa: la si rimuove prima di usarla.
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("directory della prova");
        Self(path)
    }

    /// Una sotto-directory chiusa a gruppo e altri.
    fn private(&self, name: &str) -> PathBuf {
        let dir = self.0.join(name);
        fs::create_dir_all(&dir).expect("directory della prova");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("0700");
        dir
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Harness {
    adapter: Child,
    stdin: ChildStdin,
    rx: Receiver<AdapterMessage>,
    next: u64,
    /// Messaggi arrivati e non ancora consumati da un'attesa.
    pending: Vec<AdapterMessage>,
    /// Tutto ciò che è arrivato dall'adapter, nell'ordine di arrivo.
    history: Vec<AdapterMessage>,
    /// I documenti grezzi arrivati dall'adapter, per cercare ciò che non
    /// deve esserci.
    transcript: Arc<Mutex<Vec<String>>>,
    stderr: PathBuf,
    /// Il registro dell'agente finto, da cui si legge il PID del figlio.
    log: PathBuf,
}

impl Harness {
    fn send(&mut self, body: AdapterMessage) {
        self.next += 1;
        let id = MessageId::new(format!("test-{}", self.next)).expect("id");
        let message = Message {
            envelope: Envelope::new(
                ApiSurface::Adapter,
                ADAPTER_SURFACE_VERSION,
                id,
                body.message_type(),
            ),
            body: Body::Adapter(body),
        };
        let document = totum_contract::encode(&message).expect("messaggio codificabile");
        write_frame(&mut self.stdin, document.as_bytes()).expect("scrittura verso l'adapter");
    }

    fn wait_for(
        &mut self,
        timeout: Duration,
        predicate: impl Fn(&AdapterMessage) -> bool,
    ) -> Option<AdapterMessage> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(position) = self.pending.iter().position(&predicate) {
                return Some(self.pending.remove(position));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            match self.rx.recv_timeout(remaining) {
                Ok(message) => {
                    self.history.push(message.clone());
                    self.pending.push(message);
                }
                Err(_) => return None,
            }
        }
    }

    fn expect(
        &mut self,
        what: &str,
        timeout: Duration,
        predicate: impl Fn(&AdapterMessage) -> bool,
    ) -> AdapterMessage {
        self.wait_for(timeout, predicate).unwrap_or_else(|| {
            let status = self.adapter.try_wait().expect("stato dell'adapter");
            panic!(
                "{what} non arrivato; adapter: {:?}; standard error: {:?}; \
                 messaggi finora ricevuti: {:#?}",
                status,
                self.stderr(),
                self.brief()
            )
        })
    }

    /// Ciò che è arrivato, in breve, per i messaggi d'errore delle prove.
    fn brief(&self) -> Vec<String> {
        self.history
            .iter()
            .map(|message| match message {
                AdapterMessage::AdapterHello(_) => "adapterHello".to_owned(),
                AdapterMessage::DiscoveryResult(result) => format!(
                    "discoveryResult {}: [{}]",
                    result.discovery_id,
                    result
                        .sessions
                        .iter()
                        .map(|session| format!("{} {:?}", session.session_id, session.state))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                AdapterMessage::DiscoveryHint(hint) => format!(
                    "discoveryHint {:?}",
                    hint.session_ids
                        .iter()
                        .map(|id| id.as_str())
                        .collect::<Vec<_>>()
                ),
                AdapterMessage::SessionEvent(event) => {
                    format!(
                        "sessionEvent {} r{} {:?}",
                        event.session_id, event.revision, event.event
                    )
                }
                AdapterMessage::RequestRaised(raised) => {
                    format!("requestRaised {:?} {}", raised.kind, raised.session_id)
                }
                AdapterMessage::RequestResolved(resolved) => {
                    format!(
                        "requestResolved {} {:?}",
                        resolved.session_id, resolved.resolution
                    )
                }
                AdapterMessage::OperationAccepted(accepted) => {
                    format!("operationAccepted {}", accepted.operation_id)
                }
                AdapterMessage::OperationRejected(rejected) => format!(
                    "operationRejected {} {:?} {:?}",
                    rejected.operation_id, rejected.error.code, rejected.error.detail
                ),
                AdapterMessage::OperationResult(result) => format!(
                    "operationResult {} {:?}",
                    result.operation_id, result.outcome
                ),
                AdapterMessage::Health(health) => {
                    format!("health {:?} {:?}", health.state, health.detail)
                }
                AdapterMessage::Pong(_) => "pong".to_owned(),
                other => other.message_type().wire_name().to_owned(),
            })
            .collect()
    }

    /// Lascia passare un poco di tempo raccogliendo ciò che arriva.
    fn settle(&mut self) {
        let _ = self.wait_for(SETTLE, |_| false);
    }

    /// Lo stato di una sessione per ogni evento ricevuto finora.
    fn states(&self, session: &SessionId) -> Vec<SessionState> {
        self.history
            .iter()
            .filter_map(|message| match message {
                AdapterMessage::SessionEvent(event) if &event.session_id == session => {
                    match event.event {
                        SessionEventKind::Updated { state, .. } => Some(state),
                        SessionEventKind::Ended { .. } => None,
                    }
                }
                _ => None,
            })
            .collect()
    }

    /// Gli avvisi di discovery ricevuti finora, ciascuno con gli
    /// identificativi che nomina.
    fn hints(&self) -> Vec<Vec<SessionId>> {
        self.history
            .iter()
            .filter_map(|message| match message {
                AdapterMessage::DiscoveryHint(hint) => Some(hint.session_ids.clone()),
                _ => None,
            })
            .collect()
    }

    fn stderr(&self) -> String {
        fs::read_to_string(&self.stderr).unwrap_or_default()
    }

    fn transcript(&self) -> String {
        self.transcript.lock().expect("trascrizione").join("\n")
    }

    fn fake_log(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn wait_exit(&mut self, timeout: Duration) -> ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.adapter.try_wait().expect("stato dell'adapter") {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "l'adapter non è terminato entro {timeout:?}"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.adapter.kill();
        let _ = self.adapter.wait();
    }
}

/// Una prova: la radice temporanea, il socket degli hook e l'adapter già
/// avviato con l'agente finto come figlio.
struct Scene {
    root: TempRoot,
    /// La radice osservata.
    observe: PathBuf,
    /// Il socket degli hook, in una directory dell'account a 0700.
    socket: PathBuf,
    h: Harness,
}

/// Avvia l'adapter con il socket degli hook dato e l'agente finto, con
/// `agent_args` come valori, uno per `--agent-arg`.
fn launch(root: TempRoot, socket: &Path, agent_args: &[&str]) -> Scene {
    launch_with_agent(root, socket, Path::new(FAKE_AGENT), agent_args)
}

/// Come `launch`, con l'eseguibile dell'agente dato — anche uno che non
/// esiste. Gli argomenti dell'agente finto (`--root`, `--log`) si passano
/// lo stesso: a un agente che non li legge non fanno nulla.
fn launch_with_agent(root: TempRoot, socket: &Path, agent: &Path, agent_args: &[&str]) -> Scene {
    warm_up();
    let observe = root.0.join("work");
    fs::create_dir_all(&observe).expect("radice osservata");
    let observe = observe.canonicalize().unwrap_or(observe);
    let log = root.0.join("fake.log");
    let stderr = root.0.join("adapter.err");
    let mut command = Command::new(ADAPTER);
    command.args(["--profile", "gemini", "--agent"]).arg(agent);
    command.arg("--observe-root").arg(&observe);
    command.arg("--hook-socket").arg(socket);
    for (flag, value) in [
        ("--root", observe.to_string_lossy().into_owned()),
        ("--log", log.to_string_lossy().into_owned()),
    ] {
        command.arg("--agent-arg").arg(flag);
        command.arg("--agent-arg").arg(value);
    }
    for value in agent_args {
        command.arg("--agent-arg").arg(value);
    }
    let h = harness(&mut command, &stderr, log);
    Scene {
        root,
        observe,
        socket: socket.to_path_buf(),
        h,
    }
}

/// Avvia il processo dell'adapter con la superficie C incanalata e un thread
/// che ne legge i messaggi; lo standard error va in `stderr`.
fn harness(command: &mut Command, stderr: &Path, log: PathBuf) -> Harness {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(
            fs::File::create(stderr).expect("file di standard error"),
        ));
    let mut adapter = command.spawn().expect("l'adapter parte");
    let stdin = adapter.stdin.take().expect("stdin");
    let stdout = adapter.stdout.take().expect("stdout");
    let (tx, rx) = mpsc::channel();
    let transcript = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&transcript);
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        while let Ok(frame) = totum_contract::frame::read_frame(&mut reader) {
            sink.lock()
                .expect("trascrizione")
                .push(String::from_utf8_lossy(&frame).into_owned());
            let Ok(message) = totum_contract::decode(&frame) else {
                break;
            };
            let Body::Adapter(adapter_message) = message.body else {
                break;
            };
            if tx.send(adapter_message).is_err() {
                break;
            }
        }
    });
    Harness {
        adapter,
        stdin,
        rx,
        next: 0,
        pending: Vec::new(),
        history: Vec::new(),
        transcript,
        stderr: stderr.to_path_buf(),
        log,
    }
}

/// Una prova con il socket degli hook nella radice temporanea.
fn start(tag: &str, agent_args: &[&str]) -> Scene {
    start_with_agent(tag, Path::new(FAKE_AGENT), agent_args)
}

/// Come `start`, con l'eseguibile dell'agente dato.
fn start_with_agent(tag: &str, agent: &Path, agent_args: &[&str]) -> Scene {
    let root = TempRoot::new(tag);
    let socket = root.private("s").join("h.sock");
    launch_with_agent(root, &socket, agent, agent_args)
}

/// Esegue una volta ciascun binario della prova. La prima esecuzione di un
/// binario appena costruito può costare secondi (verifica all'avvio, cache
/// fredda): la si paga qui, fuori dai tempi delle prove.
fn warm_up() {
    let _ = Command::new(HOOK)
        .arg("--warm-up")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    for binary in [ADAPTER, FAKE_AGENT] {
        let _ = Command::new(binary)
            .arg("--warm-up")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

// --- Ausili delle prove ------------------------------------------------------

fn totum_id(key: &str) -> SessionId {
    SessionId::new(format!("acp:{key}")).expect("id")
}

fn strings(values: &[CapabilityId]) -> Vec<&str> {
    values.iter().map(|value| value.as_str()).collect()
}

fn session_of<'a>(result: &'a DiscoveryResult, key: &str) -> Option<&'a SessionDescriptor> {
    result
        .sessions
        .iter()
        .find(|session| session.session_id.as_str() == format!("acp:{key}"))
}

fn session<'a>(result: &'a DiscoveryResult, key: &str) -> &'a SessionDescriptor {
    session_of(result, key).unwrap_or_else(|| panic!("la sessione {key} non è dichiarata"))
}

fn unavailable(session: &SessionDescriptor) -> Vec<(&str, UnavailableCapabilityReason)> {
    session
        .unavailable_capabilities
        .iter()
        .map(|entry| (entry.capability.as_str(), entry.reason))
        .collect()
}

fn handshake(h: &mut Harness) -> AdapterHello {
    let message = h.expect("adapter hello", WAIT_HELLO, |message| {
        matches!(message, AdapterMessage::AdapterHello(_))
    });
    let AdapterMessage::AdapterHello(hello) = message else {
        unreachable!("adapter hello");
    };
    let hub_hello =
        totum_contract::surface_c::negotiate_adapter_handshake(&hello, ADAPTER_SUPPORTED_RANGE)
            .expect("hub hello negoziable");
    h.send(AdapterMessage::HubHello(hub_hello));
    hello
}

fn discover(h: &mut Harness, label: &str) -> DiscoveryResult {
    let discovery_id = DiscoveryId::new(format!("disc-{label}")).expect("id");
    h.send(AdapterMessage::Discover(Discover {
        discovery_id: discovery_id.clone(),
    }));
    let message = h.expect(
        &format!("discovery result {label}"),
        WAIT,
        |message| {
            matches!(message, AdapterMessage::DiscoveryResult(result) if result.discovery_id == discovery_id)
        },
    );
    let AdapterMessage::DiscoveryResult(result) = message else {
        unreachable!("discovery result");
    };
    result
}

/// Una discovery che dichiara le sessioni dell'agente finto. Se un avvio
/// lento del figlio fa rispondere la prima con l'elenco di riserva, la prova
/// attende l'avviso dell'adapter e la ripete, come farebbe l'hub. Poi lascia
/// arrivare ciò che segue, così da qui gli avvisi sono soltanto degli hook.
fn discover_sessions(h: &mut Harness, label: &str) -> DiscoveryResult {
    for attempt in 0..3 {
        let result = discover(h, &format!("{label}-{attempt}"));
        if !result.sessions.is_empty() {
            h.settle();
            return result;
        }
        h.expect(
            "avviso di discovery dopo una risposta vuota",
            WAIT,
            |message| matches!(message, AdapterMessage::DiscoveryHint(_)),
        );
    }
    panic!("la discovery non dichiara le sessioni dell'agente finto");
}

fn attach(h: &mut Harness, key: &str) -> SessionId {
    let session = totum_id(key);
    h.send(AdapterMessage::Attach(Attach {
        session_id: session.clone(),
    }));
    session
}

fn is_state(message: &AdapterMessage, session: &SessionId, state: SessionState) -> bool {
    matches!(message, AdapterMessage::SessionEvent(event)
        if &event.session_id == session
            && matches!(event.event, SessionEventKind::Updated { state: found, .. } if found == state))
}

fn wait_state(h: &mut Harness, what: &str, session: &SessionId, state: SessionState) {
    h.expect(&format!("stato {what}"), WAIT, |message| {
        is_state(message, session, state)
    });
}

/// L'avviso di discovery che segue un segnale degli hook: arriva entro un
/// giro dell'adapter e nomina, o non nomina, la sessione data.
fn wait_hint(h: &mut Harness, what: &str, timeout: Duration, key: &str, named: bool) {
    let session = totum_id(key);
    h.expect(&format!("avviso di discovery {what}"), timeout, |message| {
        matches!(message, AdapterMessage::DiscoveryHint(hint)
            if hint.session_ids.contains(&session) == named)
    });
}

/// Il payload di un evento di Gemini CLI, con tutti i campi che non devono
/// mai attraversare il socket.
fn payload(event: &str, session_id: &str, cwd: &Path, detail: Option<&str>) -> Vec<u8> {
    let mut value = json!({
        "hook_event_name": event,
        "session_id": session_id,
        "cwd": cwd.to_string_lossy(),
        "timestamp": "2026-12-18T10:00:00.000Z",
        "transcript_path": "/nonexistent/TRANSCRIPT-SECRET.json",
        "prompt": "PROMPT-SECRET",
        "prompt_response": "RESPONSE-SECRET",
        "tool_name": "run_shell_command",
        "tool_input": {"command": "TOOL-INPUT-SECRET"},
        "tool_response": {"llmContent": "TOOL-RESPONSE-SECRET"},
        "mcp_context": {"server": "MCP-SECRET"},
        "message": "MESSAGE-SECRET",
        "details": {"file": "DETAILS-SECRET"},
    });
    if let Some(detail) = detail {
        let key = match event {
            hook::NOTIFICATION => "notification_type",
            hook::SESSION_START => "source",
            hook::SESSION_END => "reason",
            _ => unreachable!("nessun dettaglio per {event}"),
        };
        value[key] = Value::String(detail.to_owned());
    }
    value.to_string().into_bytes()
}

/// Scrive il payload su stdin di un processo dell'hook, come fa Gemini CLI,
/// e ne attende l'uscita. Il payload può superare la capienza della pipe: si
/// scrive da un thread e si chiude subito.
fn feed(mut child: Child, payload: &[u8]) -> Output {
    {
        let mut stdin = child.stdin.take().expect("stdin dell'hook");
        let payload = payload.to_vec();
        thread::spawn(move || {
            let _ = stdin.write_all(&payload);
        });
    }
    child.wait_with_output().expect("uscita dell'hook")
}

/// Avvia un processo dell'hook con stdin, stdout e stderr incanalati, in
/// una directory qualunque: il percorso del socket è assoluto.
fn hook_process(command: &mut Command) -> Child {
    command
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("l'hook parte")
}

/// Esegue l'hook come fa Gemini CLI: `/bin/sh -c "<comando>"` con il payload
/// su stdin.
fn fire(line: &str, payload: &[u8]) -> Output {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", line]);
    feed(hook_process(&mut command), payload)
}

/// Esegue l'eseguibile dell'hook direttamente, con i suoi argomenti.
fn run_hook_binary(args: &[&str], payload: &[u8]) -> Output {
    let mut command = Command::new(HOOK);
    command.args(args);
    feed(hook_process(&mut command), payload)
}

/// Il comando dell'hook di `event`, letto da un'estensione composta in una
/// radice di prova con i percorsi dati.
fn hook_command(event: &str, hook_binary: &Path, socket: &Path) -> String {
    let root = TempRoot::new("cmd");
    let dir = root.0.join("ext");
    extension::compose(&dir, hook_binary, socket).expect("estensione");
    let hooks: Value = serde_json::from_slice(
        &fs::read(dir.join("hooks").join("hooks.json")).expect("hooks.json"),
    )
    .expect("json valido");
    hooks["hooks"][event]["hooks"][0]["command"]
        .as_str()
        .expect("comando")
        .to_owned()
}

fn framed(document: &[u8]) -> Vec<u8> {
    let mut bytes = (document.len() as u32).to_be_bytes().to_vec();
    bytes.extend_from_slice(document);
    bytes
}

/// Scrive una cornice direttamente sul socket, come farebbe un peer dello
/// stesso account con un PID a piacere.
fn send_frame(socket: &Path, frame: &SignalFrame) {
    let mut stream = UnixStream::connect(socket).expect("connessione");
    write_frame(&mut stream, &frame.encode().expect("cornice")).expect("cornice");
}

fn send_raw(socket: &Path, bytes: &[u8]) {
    let mut stream = UnixStream::connect(socket).expect("connessione");
    stream.write_all(bytes).expect("scrittura");
}

fn frame(event: &str, session_id: &str, pid: u32, cwd: &Path, detail: Option<&str>) -> SignalFrame {
    SignalFrame::new(event, session_id, pid, &cwd.to_string_lossy(), detail).expect("cornice")
}

/// Il PID del figlio dell'adapter, dal registro dell'agente finto.
fn child_pid(h: &mut Harness) -> u32 {
    let deadline = Instant::now() + WAIT;
    loop {
        let found = h.fake_log().lines().find_map(|line| {
            line.strip_prefix("EVT\tpid ")
                .and_then(|pid| pid.parse().ok())
        });
        if let Some(pid) = found {
            return pid;
        }
        assert!(
            Instant::now() < deadline,
            "l'agente finto non ha scritto il suo PID"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

/// Il PID di un processo già terminato e raccolto.
fn dead_pid() -> u32 {
    let mut child = Command::new("true")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .expect("processo breve");
    let pid = child.id();
    child.wait().expect("attesa");
    pid
}

/// Il testo di un percorso di prova: è in UTF-8.
fn text(path: &Path) -> &str {
    path.to_str().expect("utf-8")
}

fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::MetadataExt;
    fs::symlink_metadata(path).expect("metadati").mode() & 0o777
}

// --- Prove -------------------------------------------------------------------

/// L'estensione composta da `extension::compose`, eseguita dalla shell come
/// fa Gemini CLI, con un eseguibile e un socket che hanno spazi e `$` nel
/// percorso: la sequenza della specifica arriva alla superficie C con gli
/// stati attesi e la sola lettura dello stato.
#[test]
fn the_extension_drives_the_sequence_through_the_shell() {
    let root = TempRoot::new("seq");
    // L'eseguibile dell'hook in un percorso con spazi e `$`, e il socket
    // pure: l'estensione deve quotarli per la shell.
    let hook_binary = root
        .private("bin dir")
        .join("totum$hook")
        .join("totum-gemini-hook");
    fs::create_dir_all(hook_binary.parent().expect("directory")).expect("directory");
    fs::copy(HOOK, &hook_binary).expect("copia dell'hook");
    fs::set_permissions(&hook_binary, fs::Permissions::from_mode(0o755)).expect("eseguibile");
    let socket = root.private("sock $dir").join("g.sock");
    let extension_dir = root.0.join("ext dir").join("totum");
    extension::compose(&extension_dir, &hook_binary, &socket).expect("estensione");
    let hooks: Value = serde_json::from_slice(
        &fs::read(extension_dir.join("hooks").join("hooks.json")).expect("hooks.json"),
    )
    .expect("json valido");
    let command_of = |event: &str| {
        hooks["hooks"][event]["hooks"][0]["command"]
            .as_str()
            .expect("comando")
            .to_owned()
    };

    let mut scene = launch(root, &socket, &[]);
    let h = &mut scene.h;
    handshake(h);
    // L'elenco dell'agente finto è completo: da qui gli avvisi sono degli
    // hook.
    discover_sessions(h, "seq");
    let cwd = scene.observe.clone();
    let seen = totum_id(G1);

    // `SessionStart`: sessione dichiarata, `unknown`, e avviso all'hub.
    let out = fire(
        &command_of(hook::SESSION_START),
        &payload(hook::SESSION_START, G1, &cwd, Some("startup")),
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "{}");
    wait_hint(h, "dopo SessionStart", WAIT, G1, true);
    let result = discover(h, "seq-start");
    let descriptor = session(&result, G1);
    assert_eq!(descriptor.state, SessionState::Unknown);
    assert_eq!(descriptor.mode, SessionMode::Observed);
    assert_eq!(strings(&descriptor.declared_capabilities), ["readStatus"]);
    let missing = unavailable(descriptor);
    // Le sei letture e le operazioni assenti: `startTask` non è più fra le
    // assenti, perché dal N4 è una capacità del runtime (AD-059).
    assert_eq!(missing.len(), 11);
    for capability in OPERATIONS {
        assert!(
            missing.contains(&(capability, UnavailableCapabilityReason::SessionNotPrepared)),
            "{capability}: {missing:?}"
        );
    }
    // Il progetto è la directory del processo.
    let project = result
        .projects
        .iter()
        .find(|project| project.project_id == descriptor.project_id)
        .expect("progetto della sessione");
    assert_eq!(project.label.as_deref(), Some("work"));

    // L'hub collega la sessione: l'evento porta modalità e stato.
    attach(h, G1);
    h.expect("evento di collegamento", WAIT, |message| {
        matches!(message, AdapterMessage::SessionEvent(event)
            if event.session_id == seen
                && matches!(event.event, SessionEventKind::Updated { state: SessionState::Unknown, mode: Some(SessionMode::Observed) }))
    });
    // Ogni evento si attende prima del seguente: l'ordine è quello della
    // specifica e non dipende dai tempi dell'adapter.
    for (event, detail, expected) in [
        (hook::BEFORE_AGENT, None, SessionState::Working),
        (
            hook::NOTIFICATION,
            Some(hook::TOOL_PERMISSION),
            SessionState::Approval,
        ),
        (hook::AFTER_TOOL, None, SessionState::Working),
        (hook::AFTER_AGENT, None, SessionState::Input),
    ] {
        let out = fire(&command_of(event), &payload(event, G1, &cwd, detail));
        assert!(out.status.success(), "{event}: {out:?}");
        wait_state(h, event, &seen, expected);
    }
    // Una discovery nel frattempo vede lo stato corrente, e sempre la sola
    // lettura.
    let result = discover(h, "seq-mid");
    assert_eq!(session(&result, G1).state, SessionState::Input);
    assert_eq!(
        strings(&session(&result, G1).declared_capabilities),
        ["readStatus"]
    );

    // `SessionEnd`: non più dichiarata; il catalogo la porta a `offline`.
    let out = fire(
        &command_of(hook::SESSION_END),
        &payload(hook::SESSION_END, G1, &cwd, Some("exit")),
    );
    assert!(out.status.success(), "{out:?}");
    wait_hint(h, "dopo SessionEnd", WAIT, G1, false);
    let result = discover(h, "seq-end");
    assert!(
        session_of(&result, G1).is_none(),
        "la sessione è ancora dichiarata"
    );
    assert_eq!(
        h.states(&seen),
        [
            SessionState::Unknown,
            SessionState::Working,
            SessionState::Approval,
            SessionState::Working,
            SessionState::Input
        ]
    );
    // Nessuna richiesta: l'approvazione resta nel terminale.
    assert!(
        !h.history.iter().any(|message| matches!(
            message,
            AdapterMessage::RequestRaised(raised) if raised.session_id == seen
        )),
        "una sessione del terminale non alza richieste"
    );
    // Nessun evento `ended`: la fine della sessione la dichiara la discovery.
    assert!(
        !h.history.iter().any(|message| matches!(
            message,
            AdapterMessage::SessionEvent(event)
                if event.session_id == seen && matches!(event.event, SessionEventKind::Ended { .. })
        )),
        "nessun evento `ended`"
    );
    // Nulla del payload è passato.
    let transcript = h.transcript();
    for secret in SECRETS {
        assert!(!transcript.contains(secret), "{secret} è arrivato all'hub");
    }
}

/// I segnali con la directory fuori dalla radice osservata e quelli del
/// figlio dell'adapter — che esegue gli hook perché parla Gemini CLI — non
/// dichiarano né cambiano nulla.
#[test]
fn signals_outside_the_root_and_from_the_adapter_child_are_ignored() {
    let mut scene = start("ign", &[]);
    let h = &mut scene.h;
    handshake(h);
    discover_sessions(h, "ign");
    let outside = scene.root.0.join("elsewhere");
    fs::create_dir_all(&outside).expect("directory fuori radice");
    let cwd = scene.observe.clone();
    let command = hook_command(hook::SESSION_START, Path::new(HOOK), &scene.socket);
    let hints_before = h.hints().len();

    // Fuori radice, dalla shell come farebbe un processo in un'altra
    // directory: nessun avviso.
    let out = fire(
        &command,
        &payload(hook::SESSION_START, G2, &outside, Some("startup")),
    );
    assert!(out.status.success(), "{out:?}");
    // Il figlio dell'adapter, con il suo PID vero.
    let child = child_pid(h);
    send_frame(
        &scene.socket,
        &frame(hook::SESSION_START, G3, child, &cwd, Some("startup")),
    );
    send_frame(
        &scene.socket,
        &frame(hook::BEFORE_AGENT, "s-alpha", child, &cwd, None),
    );
    h.settle();
    assert_eq!(
        h.hints().len(),
        hints_before,
        "nessun avviso per gli scarti"
    );

    let result = discover(h, "ign-after");
    assert!(session_of(&result, G2).is_none(), "fuori radice");
    assert!(session_of(&result, G3).is_none(), "il figlio dell'adapter");
    // La sessione elencata dall'agente resta una sessione dell'agente.
    let alpha = session(&result, "s-alpha");
    assert_eq!(alpha.state, SessionState::Unknown);
    assert_eq!(strings(&alpha.declared_capabilities), SESSION_CAPABILITIES);
    assert_eq!(unavailable(alpha).len(), 6);
    assert_eq!(alpha.mode, SessionMode::Observed);
}

/// Con un agente che non annuncia `session/list` — Gemini CLI oggi — la
/// discovery non è più vuota: dichiara le sessioni osservate dal terminale, e
/// la salute del runtime lo dice.
#[test]
fn without_session_list_the_discovery_holds_the_observed_sessions_only() {
    let mut scene = start("nolist", &["--no-list"]);
    let h = &mut scene.h;
    handshake(h);
    let message = h.expect("salute del runtime senza elenco", WAIT, |message| {
        matches!(message, AdapterMessage::Health(health)
            if health.state == HealthState::Healthy
                && health.detail.as_deref().is_some_and(|detail| detail.contains("observed from the terminal")))
    });
    let AdapterMessage::Health(health) = message else {
        unreachable!("salute");
    };
    assert!(
        health
            .detail
            .as_deref()
            .is_some_and(|detail| !detail.contains("stays empty"))
    );
    let empty = discover(h, "nolist-empty");
    assert!(empty.sessions.is_empty());
    assert!(!strings(&empty.runtimes[0].declared_capabilities).contains(&"discoverSessions"));
    h.settle();

    let cwd = scene.observe.clone();
    let command = hook_command(hook::SESSION_START, Path::new(HOOK), &scene.socket);
    let out = fire(
        &command,
        &payload(hook::SESSION_START, G1, &cwd, Some("startup")),
    );
    assert!(out.status.success(), "{out:?}");
    wait_hint(h, "dopo SessionStart", WAIT, G1, true);
    let result = discover(h, "nolist-seen");
    assert_eq!(result.sessions.len(), 1, "soltanto la sessione osservata");
    let descriptor = session(&result, G1);
    assert_eq!(descriptor.state, SessionState::Unknown);
    assert_eq!(strings(&descriptor.declared_capabilities), ["readStatus"]);
    assert!(!strings(&result.runtimes[0].declared_capabilities).contains(&"discoverSessions"));
    let seen = attach(h, G1);
    wait_state(h, "al collegamento", &seen, SessionState::Unknown);
    let turn = hook_command(hook::BEFORE_AGENT, Path::new(HOOK), &scene.socket);
    let out = fire(&turn, &payload(hook::BEFORE_AGENT, G1, &cwd, None));
    assert!(out.status.success(), "{out:?}");
    wait_state(h, "al lavoro", &seen, SessionState::Working);
}

/// Una sessione che l'agente elenca e che un processo del terminale ha
/// aperta è un solo descrittore, osservato: non si collega all'agente e non
/// riceve operazioni.
#[test]
fn a_session_listed_by_the_agent_and_seen_from_a_terminal_is_one_session() {
    let mut scene = start("both", &[]);
    let h = &mut scene.h;
    handshake(h);
    let listed = discover_sessions(h, "both");
    assert_eq!(
        strings(&session(&listed, "s-alpha").declared_capabilities),
        SESSION_CAPABILITIES
    );
    let cwd = scene.observe.clone();
    let command = hook_command(hook::BEFORE_AGENT, Path::new(HOOK), &scene.socket);

    let out = fire(
        &command,
        &payload(hook::BEFORE_AGENT, "s-alpha", &cwd, None),
    );
    assert!(out.status.success(), "{out:?}");
    wait_hint(h, "sessione elencata osservata", WAIT, "s-alpha", true);
    let result = discover(h, "both-seen");
    let descriptors: Vec<&SessionDescriptor> = result
        .sessions
        .iter()
        .filter(|session| session.session_id.as_str() == "acp:s-alpha")
        .collect();
    assert_eq!(descriptors.len(), 1, "un solo descrittore");
    let alpha = descriptors[0];
    assert_eq!(alpha.state, SessionState::Working);
    assert_eq!(alpha.mode, SessionMode::Observed);
    assert_eq!(strings(&alpha.declared_capabilities), ["readStatus"]);
    let missing = unavailable(alpha);
    for capability in ["reply", "stop", "decideApproval"] {
        assert!(
            missing.contains(&(capability, UnavailableCapabilityReason::SessionNotPrepared)),
            "{capability}: {missing:?}"
        );
    }

    // Il collegamento non chiede nulla all'agente, e un'operazione è
    // rifiutata: il processo vive nel terminale.
    let linked = attach(h, "s-alpha");
    wait_state(h, "al collegamento", &linked, SessionState::Working);
    h.settle();
    let log = h.fake_log();
    assert!(
        !log.lines()
            .any(|line| line.contains("session/load") || line.contains("session/resume")),
        "l'agente non deve collegare una sessione del terminale"
    );
    let operation_id = OperationId::new("op-stop").expect("id");
    h.send(AdapterMessage::Operation(Operation {
        operation_id: operation_id.clone(),
        session_id: linked.clone(),
        expires_at_unix_ms: None,
        operation: OperationBody::Stop,
    }));
    let message = h.expect("rifiuto dell'operazione", WAIT, |message| {
        matches!(message, AdapterMessage::OperationRejected(rejected) if rejected.operation_id == operation_id)
    });
    let AdapterMessage::OperationRejected(rejected) = message else {
        unreachable!("rifiuto");
    };
    assert_eq!(rejected.error.code, ErrorCode::TargetUnavailable);
    assert!(
        rejected
            .error
            .detail
            .as_deref()
            .is_some_and(|detail| detail.contains("terminal")),
        "{:?}",
        rejected.error.detail
    );

    // `SessionEnd`: torna una sessione dell'agente, di cui non si sa più
    // nulla, con le capacità dell'agente.
    let out = fire(
        &command,
        &payload(hook::SESSION_END, "s-alpha", &cwd, Some("exit")),
    );
    assert!(out.status.success(), "{out:?}");
    wait_hint(h, "fine dell'osservazione", WAIT, "s-alpha", true);
    let result = discover(h, "both-end");
    let alpha = session(&result, "s-alpha");
    assert_eq!(alpha.state, SessionState::Unknown);
    assert_eq!(strings(&alpha.declared_capabilities), SESSION_CAPABILITIES);
}

/// Un processo `gemini` che termina senza `SessionEnd`: al controllo
/// periodico la sessione esce dalla discovery.
#[test]
fn a_process_that_ends_without_session_end_leaves_the_discovery() {
    let mut scene = start("dead", &[]);
    let h = &mut scene.h;
    handshake(h);
    discover_sessions(h, "dead");
    let cwd = scene.observe.clone();
    let dead = dead_pid();
    send_frame(
        &scene.socket,
        &frame(hook::BEFORE_AGENT, G4, dead, &cwd, None),
    );
    wait_hint(h, "processo terminato dichiarato", WAIT, G4, true);
    let result = discover(h, "dead-before");
    assert_eq!(session(&result, G4).state, SessionState::Working);
    // Entro il controllo periodico sulla vita del processo.
    wait_hint(h, "processo terminato tolto", WAIT_LIVENESS, G4, false);
    let result = discover(h, "dead-after");
    assert!(
        session_of(&result, G4).is_none(),
        "la sessione di un processo terminato è ancora dichiarata"
    );
    assert!(
        scene.h.adapter.try_wait().expect("stato").is_none(),
        "l'adapter è vivo"
    );
}

/// Cornici non valide e una connessione muta non fermano l'adapter: il
/// segnale valido che segue viene servito.
#[test]
fn invalid_frames_and_a_mute_connection_do_not_stop_the_adapter() {
    let mut scene = start("junk", &[]);
    let h = &mut scene.h;
    handshake(h);
    discover_sessions(h, "junk");
    let socket = scene.socket.clone();
    let cwd = scene.observe.clone();
    let hints_before = h.hints().len();
    // Lunghezza oltre il limite, nulla o troncata; JSON non valido.
    let mut oversized = ((hook::MAX_FRAME_BYTES as u32 + 1).to_be_bytes()).to_vec();
    oversized.extend_from_slice(b"x");
    send_raw(&socket, &oversized);
    send_raw(&socket, &[0, 0, 0, 0]);
    send_raw(&socket, &[0, 0, 0, 10, b'{']);
    send_raw(&socket, &framed(b"{not json"));
    // Campi del payload, versione e PID non validi, dettaglio su un evento
    // che non lo prevede.
    for body in [
        &br#"{"v":1,"event":"BeforeAgent","sessionId":"g","pid":4242,"cwd":"/x","prompt":"x"}"#[..],
        &br#"{"v":2,"event":"BeforeAgent","sessionId":"g","pid":4242,"cwd":"/x"}"#[..],
        &br#"{"v":1,"event":"BeforeAgent","sessionId":"g","pid":0,"cwd":"/x"}"#[..],
        &br#"{"v":1,"event":"BeforeAgent","sessionId":"g","pid":4242,"cwd":"relative"}"#[..],
        &br#"{"v":1,"event":"BeforeAgent","sessionId":"g","pid":4242,"cwd":"/x","source":"startup"}"#[..],
    ] {
        send_raw(&socket, &framed(body));
    }
    h.settle();
    assert_eq!(
        h.hints().len(),
        hints_before,
        "gli scarti non dichiarano nulla"
    );
    // Una connessione muta occupa il ciclo al massimo fino alla sua scadenza
    // di lettura: il segnale valido, in coda dietro di lei, arriva lo stesso.
    let (_mute, _held) = (UnixStream::connect(&socket).expect("connessione"), ());
    send_frame(
        &socket,
        &frame(
            hook::SESSION_START,
            G5,
            std::process::id(),
            &cwd,
            Some("startup"),
        ),
    );
    wait_hint(h, "dopo gli scarti", WAIT, G5, true);
    let result = discover(h, "junk-after");
    assert_eq!(session(&result, G5).state, SessionState::Unknown);
    assert!(
        scene.h.adapter.try_wait().expect("stato").is_none(),
        "l'adapter è vivo"
    );
}

/// L'eseguibile dell'hook esce sempre con 0 e stampa soltanto `{}`: socket
/// assente, lento o rifiutato, payload non valido o oltre 1 MiB, argomenti
/// sbagliati. Entro 1 s in ogni caso.
#[test]
fn the_hook_binary_always_answers_nothing_and_exits_zero() {
    let root = TempRoot::new("hook");
    let dir = root.private("s");
    let socket = dir.join("h.sock");
    let valid = payload(hook::BEFORE_AGENT, G1, &root.0, None);
    let beyond = {
        let mut value = valid.clone();
        value.pop();
        value.extend(std::iter::repeat_n(b' ', 1024 * 1024 - value.len()));
        value.push(b'}');
        value
    };
    assert_eq!(beyond.len(), 1024 * 1024 + 1);
    let foreign = dir.join("file");
    fs::write(&foreign, "not a socket").expect("file");
    let missing = dir.join("none.sock");
    let (socket_text, foreign_text, missing_text) = (text(&socket), text(&foreign), text(&missing));
    let cases: Vec<(&str, Vec<&str>, Vec<u8>)> = vec![
        ("senza argomenti", vec![], valid.clone()),
        (
            "socket relativo",
            vec!["--socket", "relative.sock"],
            valid.clone(),
        ),
        (
            "argomento sconosciuto",
            vec!["--other", socket_text],
            valid.clone(),
        ),
        (
            "socket assente",
            vec!["--socket", missing_text],
            valid.clone(),
        ),
        (
            "file al posto del socket",
            vec!["--socket", foreign_text],
            valid.clone(),
        ),
        (
            "payload non valido",
            vec!["--socket", socket_text],
            b"not json".to_vec(),
        ),
        (
            "payload senza i campi obbligatori",
            vec!["--socket", socket_text],
            br#"{"session_id":"x","cwd":"/x"}"#.to_vec(),
        ),
        ("stdin oltre 1 MiB", vec!["--socket", socket_text], beyond),
    ];
    for (what, args, stdin) in cases {
        let (out, elapsed) = within_a_second(&args, &stdin, what);
        assert_eq!(out.status.code(), Some(0), "{what}: {:?}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "{}", "{what}");
        assert!(out.stderr.is_empty(), "{what}: {:?}", out.stderr);
        assert!(elapsed < Duration::from_secs(1), "{what}: {elapsed:?}");
    }
    // Un listener che non accetta mai: l'hook non attende risposta.
    let stalled = UnixListener::bind(&socket).expect("socket");
    let (out, elapsed) = within_a_second(&["--socket", socket_text], &valid, "lento");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "{}");
    assert!(out.stderr.is_empty(), "{:?}", out.stderr);
    assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
    drop(stalled);
}

/// Esegue l'hook e restituisce la sua uscita con il tempo preso. Il contratto
/// è «entro 1 s»: su una macchina carica l'avvio di un processo può tardare
/// per colpa dello scheduler, quindi si riprova fino a tre volte; se nessun
/// tentativo esce entro un secondo, l'ultimo fa fallire la prova.
fn within_a_second(args: &[&str], stdin: &[u8], what: &str) -> (Output, Duration) {
    let mut last = None;
    for attempt in 0..3 {
        let started = Instant::now();
        let out = run_hook_binary(args, stdin);
        let elapsed = started.elapsed();
        if elapsed < Duration::from_secs(1) {
            return (out, elapsed);
        }
        eprintln!("{what}: {elapsed:?} al tentativo {attempt}");
        last = Some((out, elapsed));
    }
    last.expect("almeno un tentativo")
}

/// Il socket degli hook è protetto: una directory aperta o un oggetto
/// estraneo fermano l'adapter prima dell'hello con uscita 2; il file ha
/// modalità 0600 e si rimuove all'uscita.
#[test]
fn the_socket_is_protected_and_removed_at_exit() {
    let root = TempRoot::new("prot");
    let observe = root.0.join("work");
    fs::create_dir_all(&observe).expect("radice osservata");
    let log = root.0.join("fake.log");
    let open = root.0.join("open");
    fs::create_dir_all(&open).expect("directory aperta");
    fs::set_permissions(&open, fs::Permissions::from_mode(0o755)).expect("0755");
    let adapter_with = |socket: &Path| {
        let mut command = Command::new(ADAPTER);
        command.args([
            "--profile",
            "gemini",
            "--agent",
            FAKE_AGENT,
            "--observe-root",
        ]);
        command.arg(&observe);
        command.arg("--hook-socket").arg(socket);
        command
            .arg("--agent-arg")
            .arg("--root")
            .arg("--agent-arg")
            .arg(&observe);
        command
            .arg("--agent-arg")
            .arg("--log")
            .arg("--agent-arg")
            .arg(&log);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .expect("l'adapter parte")
    };
    // Directory aperta a gruppo e altri.
    let out = adapter_with(&open.join("h.sock"));
    assert_eq!(out.status.code(), Some(2), "{:?}", out.stderr);
    assert!(String::from_utf8_lossy(&out.stderr).contains("0700"));
    assert!(out.stdout.is_empty(), "nessun hello");
    assert!(!open.join("h.sock").exists());
    // Un oggetto che non è un socket non viene sostituito.
    let private = root.private("s");
    let socket = private.join("h.sock");
    fs::write(&socket, "keep").expect("file");
    let out = adapter_with(&socket);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("socket"));
    assert_eq!(fs::read_to_string(&socket).expect("file intatto"), "keep");
    fs::remove_file(&socket).expect("file");

    // Avvio normale: socket a 0600 finché l'adapter vive, rimosso all'uscita.
    let mut scene = launch(root, &socket, &[]);
    handshake(&mut scene.h);
    assert!(socket.exists(), "il socket esiste mentre l'adapter vive");
    assert_eq!(mode_of(&socket), 0o600);
    scene.h.send(AdapterMessage::Shutdown(Shutdown {
        reason: ShutdownReason::Requested,
    }));
    let status = scene.h.wait_exit(WAIT);
    assert_eq!(status.code(), Some(0));
    assert!(!socket.exists(), "il socket si rimuove all'uscita");
}

/// La perdita dell'agente ACP non tocca le sessioni osservate dal terminale:
/// il loro stato è quello degli hook. Con il socket degli hook (AD-057) il
/// runtime resta sulla superficie C `degraded` — non `unavailable` — e le
/// sessioni ACP non sono più disponibili.
#[test]
fn the_observed_session_survives_the_loss_of_the_agent() {
    let mut scene = start("lost", &["--exit-on-prompt"]);
    let h = &mut scene.h;
    handshake(h);
    let listed = discover_sessions(h, "lost");
    assert!(session_of(&listed, "s-plain").is_some());
    let cwd = scene.observe.clone();
    let command = hook_command(hook::BEFORE_AGENT, Path::new(HOOK), &scene.socket);
    let out = fire(&command, &payload(hook::BEFORE_AGENT, G6, &cwd, None));
    assert!(out.status.success(), "{out:?}");
    wait_hint(h, "sessione osservata", WAIT, G6, true);
    let observed = attach(h, G6);
    wait_state(h, "al lavoro", &observed, SessionState::Working);

    // Un prompt fa terminare il figlio: l'agente è perso.
    let plain = attach(h, "s-plain");
    let message = h.expect("richiesta di input", WAIT, |message| {
        matches!(message, AdapterMessage::RequestRaised(raised)
            if raised.session_id == plain && raised.kind == RequestKind::Input)
    });
    let AdapterMessage::RequestRaised(raised) = message else {
        unreachable!("richiesta di input");
    };
    h.send(AdapterMessage::Operation(Operation {
        operation_id: OperationId::new("op-reply").expect("id"),
        session_id: plain.clone(),
        expires_at_unix_ms: None,
        operation: OperationBody::Reply {
            request_id: raised.request_id,
            text: "ciao".to_owned(),
        },
    }));
    // La salute dice `degraded`, con il motivo della perdita.
    let message = h.expect("salute: agente perso", WAIT, |message| {
        matches!(message, AdapterMessage::Health(health)
            if health.state == HealthState::Degraded
                && health.detail.as_deref().is_some_and(|detail| detail.contains("exited")))
    });
    let AdapterMessage::Health(_) = message else {
        unreachable!("salute");
    };
    // La sessione osservata non torna `unknown`: resta al lavoro.
    h.settle();
    assert_eq!(h.states(&observed), [SessionState::Working]);
    let result = discover(h, "lost-after");
    assert_eq!(session(&result, G6).state, SessionState::Working);
    assert_eq!(result.runtimes[0].state, RuntimeState::Degraded);
    // Le sole capacità che non dipendono dall'agente.
    assert_eq!(
        strings(&result.runtimes[0].declared_capabilities),
        ["discoverSessions", "readStatus"]
    );
    assert_eq!(
        strings(&session(&result, G6).declared_capabilities),
        ["readStatus"]
    );
    // Le sessioni ACP non sono più dichiarate né disponibili: un'operazione
    // su una di esse è rifiutata.
    assert!(
        session_of(&result, "s-plain").is_none() && result.sessions.len() == 1,
        "soltanto la sessione osservata: {:#?}",
        h.brief()
    );
    let operation_id = OperationId::new("op-stop").expect("id");
    h.send(AdapterMessage::Operation(Operation {
        operation_id: operation_id.clone(),
        session_id: plain.clone(),
        expires_at_unix_ms: None,
        operation: OperationBody::Stop,
    }));
    let message = h.expect("rifiuto su una sessione ACP", WAIT, |message| {
        matches!(message, AdapterMessage::OperationRejected(rejected) if rejected.operation_id == operation_id)
    });
    let AdapterMessage::OperationRejected(rejected) = message else {
        unreachable!("rifiuto");
    };
    assert_eq!(rejected.error.code, ErrorCode::TargetUnavailable);
    // Il socket degli hook serve ancora: un nuovo segnale cambia lo stato.
    let out = fire(&command, &payload(hook::AFTER_AGENT, G6, &cwd, None));
    assert!(out.status.success(), "{out:?}");
    wait_state(
        h,
        "a fine turno senza agente",
        &observed,
        SessionState::Input,
    );
}

/// Ciò che vale, con il socket degli hook, quando l'agente ACP manca (AD-057):
/// la salute dice `degraded` con il motivo `detail`, il runtime ha le sole
/// capacità che non dipendono dall'agente, nessuna sessione ACP è dichiarata,
/// i segnali degli hook arrivano comunque e l'adapter esce in ordine soltanto
/// quando l'hub lo chiede.
fn terminal_observed_without_agent(scene: &mut Scene, detail: &str) {
    let h = &mut scene.h;
    handshake(h);
    let message = h.expect("salute del runtime senza agente", WAIT, |message| {
        matches!(message, AdapterMessage::Health(health) if health.state == HealthState::Degraded)
    });
    let AdapterMessage::Health(health) = message else {
        unreachable!("salute");
    };
    assert!(
        health
            .detail
            .as_deref()
            .is_some_and(|found| found.contains(detail)),
        "{health:?}"
    );
    assert!(
        scene.socket.exists(),
        "il socket degli hook è ancora aperto"
    );
    assert_eq!(mode_of(&scene.socket), 0o600);

    // Nessuna sessione dell'agente: il runtime c'è, degradato, con le sole
    // capacità che non dipendono da lui.
    let empty = discover(h, "noagent-empty");
    assert!(empty.sessions.is_empty() && empty.projects.is_empty());
    let runtime = &empty.runtimes[0];
    assert_eq!(runtime.state, RuntimeState::Degraded);
    assert_eq!(runtime.runtime_version, "unknown");
    assert_eq!(
        strings(&runtime.declared_capabilities),
        ["discoverSessions", "readStatus"]
    );

    // I segnali degli hook arrivano comunque, dalla shell come fa Gemini CLI.
    let cwd = scene.observe.clone();
    let socket = scene.socket.clone();
    let command = |event: &str| hook_command(event, Path::new(HOOK), &socket);
    let out = fire(
        &command(hook::SESSION_START),
        &payload(hook::SESSION_START, G1, &cwd, Some("startup")),
    );
    assert!(out.status.success(), "{out:?}");
    wait_hint(h, "dopo SessionStart senza agente", WAIT, G1, true);
    let result = discover(h, "noagent-seen");
    assert_eq!(
        result.sessions.len(),
        1,
        "soltanto la sessione osservata: {:#?}",
        h.brief()
    );
    let descriptor = session(&result, G1);
    assert_eq!(descriptor.state, SessionState::Unknown);
    assert_eq!(descriptor.mode, SessionMode::Observed);
    assert_eq!(strings(&descriptor.declared_capabilities), ["readStatus"]);
    assert_eq!(unavailable(descriptor).len(), 11);
    let seen = attach(h, G1);
    wait_state(h, "al collegamento", &seen, SessionState::Unknown);
    for (event, detail, expected) in [
        (hook::BEFORE_AGENT, None, SessionState::Working),
        (
            hook::NOTIFICATION,
            Some(hook::TOOL_PERMISSION),
            SessionState::Approval,
        ),
        (hook::AFTER_TOOL, None, SessionState::Working),
        (hook::AFTER_AGENT, None, SessionState::Input),
    ] {
        let out = fire(&command(event), &payload(event, G1, &cwd, detail));
        assert!(out.status.success(), "{event}: {out:?}");
        wait_state(h, event, &seen, expected);
    }
    // Nessuna richiesta: l'approvazione resta nel terminale.
    assert!(
        !h.history
            .iter()
            .any(|message| matches!(message, AdapterMessage::RequestRaised(_))),
        "nessuna richiesta senza agente: {:#?}",
        h.brief()
    );

    // `SessionEnd` toglie la sessione; un secondo processo del terminale
    // dichiara la sua. Le connessioni si servono nell'ordine in cui
    // arrivano, quindi l'avviso della seconda dice anche che la fine della
    // prima è stata servita.
    let out = fire(
        &command(hook::SESSION_END),
        &payload(hook::SESSION_END, G1, &cwd, Some("exit")),
    );
    assert!(out.status.success(), "{out:?}");
    let out = fire(
        &command(hook::BEFORE_TOOL),
        &payload(hook::BEFORE_TOOL, G2, &cwd, None),
    );
    assert!(out.status.success(), "{out:?}");
    wait_hint(h, "seconda sessione osservata", WAIT, G2, true);
    let result = discover(h, "noagent-again");
    assert!(
        session_of(&result, G1).is_none() && result.sessions.len() == 1,
        "la sessione finita è ancora dichiarata: {:#?}",
        h.brief()
    );
    assert_eq!(session(&result, G2).state, SessionState::Working);
    assert_eq!(result.runtimes[0].state, RuntimeState::Degraded);

    // L'adapter è vivo e il socket serve ancora; esce in ordine soltanto
    // quando l'hub lo chiede.
    assert!(
        h.adapter.try_wait().expect("stato").is_none(),
        "l'adapter è vivo"
    );
    assert!(scene.socket.exists());
    h.send(AdapterMessage::Shutdown(Shutdown {
        reason: ShutdownReason::Requested,
    }));
    let status = h.wait_exit(WAIT);
    assert_eq!(status.code(), Some(0));
    assert!(!scene.socket.exists(), "il socket si rimuove all'uscita");
    // Nulla del payload è passato.
    let transcript = h.transcript();
    for secret in SECRETS {
        assert!(!transcript.contains(secret), "{secret} è arrivato all'hub");
    }
}

/// L'osservazione del terminale non dipende dall'agente ACP (AD-057): un
/// agente che non parte — un percorso inesistente — non è più un errore
/// operativo. Senza `--hook-socket` lo resta (vedi `acp_flow.rs`).
#[test]
fn an_agent_that_cannot_start_leaves_the_terminal_observed() {
    let missing =
        std::env::temp_dir().join(format!("totum-gh-no-such-agent-{}", std::process::id()));
    assert!(!missing.exists());
    let mut scene = start_with_agent("nostart", &missing, &[]);
    terminal_observed_without_agent(&mut scene, "could not be started");
    assert!(
        scene.h.stderr().contains("could not be started"),
        "{}",
        scene.h.stderr()
    );
}

/// Un agente che parte e termina prima di completare l'handshake: lo stesso,
/// con il motivo «the agent process has exited».
#[test]
fn an_agent_that_exits_before_the_handshake_leaves_the_terminal_observed() {
    let mut scene = start_with_agent("nohandshake", Path::new(FAKE_AGENT), &["--exit-at-start"]);
    terminal_observed_without_agent(&mut scene, "has exited");
}

/// Una sessione osservata dalla shell — come la osserva Gemini CLI — resta
/// dichiarata oltre il controllo periodico sulla vita del suo processo: il
/// processo che l'hook nomina è quello che ha fatto eseguire il comando alla
/// shell, qui la prova stessa, e non la shell, che termina insieme all'hook.
/// Su Debian e su Ubuntu `/bin/sh -c` non sostituisce se stessa col comando
/// (AD-057): senza la risalita degli antenati nell'hook la sessione
/// scomparirebbe entro due secondi dal segnale.
#[test]
fn a_session_observed_from_the_shell_survives_the_liveness_check() {
    let missing =
        std::env::temp_dir().join(format!("totum-gh-no-such-agent-{}", std::process::id()));
    assert!(!missing.exists());
    let mut scene = start_with_agent("stable", &missing, &[]);
    let h = &mut scene.h;
    handshake(h);
    let cwd = scene.observe.clone();
    let command = hook_command(hook::SESSION_START, Path::new(HOOK), &scene.socket);
    let out = fire(
        &command,
        &payload(hook::SESSION_START, G5, &cwd, Some("startup")),
    );
    assert!(out.status.success(), "{out:?}");
    wait_hint(h, "sessione osservata dalla shell", WAIT, G5, true);
    // Oltre il controllo periodico: l'elenco non è cambiato…
    thread::sleep(PAST_LIVENESS);
    h.settle();
    assert_eq!(h.hints(), [vec![totum_id(G5)]], "{:#?}", h.brief());
    // …e la sessione è ancora dichiarata, con lo stato del suo segnale.
    let result = discover(h, "stable-after");
    assert_eq!(result.sessions.len(), 1, "{:#?}", h.brief());
    assert_eq!(session(&result, G5).state, SessionState::Unknown);
}

/// Su Linux la shell che ha eseguito l'hook si scavalca anche quando è una
/// qualsiasi a restare viva fino alla fine dell'hook: con `<comando>; true`
/// l'hook non è l'ultimo comando e ogni `sh -c` lo esegue in un figlio che
/// attende, come `/bin/sh` fa sempre su Debian e su Ubuntu. Il processo della
/// sessione resta quello che ha fatto eseguire il comando alla shell.
#[cfg(target_os = "linux")]
#[test]
fn a_shell_that_waits_for_the_hook_is_not_the_process_of_the_session() {
    let missing =
        std::env::temp_dir().join(format!("totum-gh-no-such-agent-{}", std::process::id()));
    assert!(!missing.exists());
    let mut scene = start_with_agent("forking", &missing, &[]);
    let h = &mut scene.h;
    handshake(h);
    let cwd = scene.observe.clone();
    let command = hook_command(hook::SESSION_START, Path::new(HOOK), &scene.socket);
    let out = fire(
        &format!("{command}; true"),
        &payload(hook::SESSION_START, G5, &cwd, Some("startup")),
    );
    assert!(out.status.success(), "{out:?}");
    wait_hint(
        h,
        "sessione osservata da una shell che attende",
        WAIT,
        G5,
        true,
    );
    thread::sleep(PAST_LIVENESS);
    h.settle();
    let result = discover(h, "forking-after");
    assert_eq!(result.sessions.len(), 1, "{:#?}", h.brief());
    assert_eq!(session(&result, G5).state, SessionState::Unknown);
}

// --- Prova dal vivo ----------------------------------------------------------

/// Attese della prova dal vivo: l'avvio di Gemini CLI può richiedere diversi
/// secondi e un turno dipende dal modello.
const LIVE_START: Duration = Duration::from_secs(90);
const LIVE_TURN: Duration = Duration::from_secs(240);

/// Il prompt del turno innocuo della prova dal vivo: non deve mai arrivare
/// all'hub.
const PROMPT: &str = "Rispondi con la sola parola: ok";

/// Il comando di Gemini CLI: l'eseguibile da `TOTUM_GEMINI_CLI` e gli
/// argomenti da `TOTUM_GEMINI_CLI_ARGS`, separati da spazi, prima del resto
/// (per `node`: il percorso di `gemini.js`).
fn gemini() -> Command {
    let mut command = Command::new(std::env::var_os("TOTUM_GEMINI_CLI").expect("TOTUM_GEMINI_CLI"));
    if let Ok(args) = std::env::var("TOTUM_GEMINI_CLI_ARGS") {
        for value in args.split_whitespace() {
            command.arg(value);
        }
    }
    command
}

/// Prova dal vivo (AD-057): Gemini CLI reale con l'estensione di Totum
/// collegata, in un `HOME` temporaneo, mentre l'adapter ascolta il socket
/// degli hook. È ignorata e la esegue a mano il proprietario.
///
/// - `TOTUM_GEMINI_HOOKS_LIVE=1` la abilita (altrimenti è saltata in silenzio);
/// - `TOTUM_GEMINI_CLI` (obbligatoria): percorso assoluto di `gemini` oppure
///   di `node`; `TOTUM_GEMINI_CLI_ARGS`: argomenti che precedono il resto
///   (per `node`, il percorso di `gemini.js`); `TOTUM_GEMINI_PATH`: il `PATH`
///   del figlio dell'adapter (predefinito: quello della prova, dove sta
///   `node`).
///
/// La prova non legge, non stampa e non passa chiavi API: Gemini CLI trova
/// da sé le credenziali nell'ambiente — per esempio `GEMINI_API_KEY` — o in
/// nessun posto, perché il `HOME` è una directory temporanea con la sola
/// impostazione che accende gli hook. Al termine rimuove tutto.
///
/// Verifica che `gemini extensions link` accetti la cartella composta, che
/// l'avvio di un `gemini` dal terminale dichiari una sessione osservata —
/// una sola: i segnali del figlio `gemini --acp` dell'adapter si ignorano —,
/// che il turno la porti a `working` e che alla fine la sessione sparisca
/// dalla discovery. Usa il modello vero e la rete: il prompt è innocuo.
#[test]
#[ignore = "dal vivo: TOTUM_GEMINI_HOOKS_LIVE=1, un Gemini CLI reale e un turno a pagamento"]
fn live_gemini_cli_hooks_reach_the_adapter() {
    if std::env::var("TOTUM_GEMINI_HOOKS_LIVE").as_deref() != Ok("1")
        || std::env::var_os("TOTUM_GEMINI_CLI").is_none()
    {
        eprintln!("prova dal vivo saltata: TOTUM_GEMINI_HOOKS_LIVE=1 e TOTUM_GEMINI_CLI");
        return;
    }
    let root = TempRoot::new("live");
    let home = root.private("home");
    let work = root.0.join("work");
    fs::create_dir_all(&work).expect("radice osservata");
    let work = work.canonicalize().unwrap_or(work);
    let socket = root.private("s").join("h.sock");
    // L'impostazione che accende gli hook nelle versioni di Gemini CLI in cui
    // sono spenti per predefinito (dalla v0.15 alla v0.20); dove non esiste
    // più non serve, perché conta il consenso dato al collegamento. È il
    // controllo che il passo dell'installazione dovrà fare sulla versione
    // installata.
    let settings = home.join(".gemini");
    fs::create_dir_all(&settings).expect(".gemini");
    fs::write(
        settings.join("settings.json"),
        "{\"tools\": {\"enableHooks\": true}}\n",
    )
    .expect("settings.json");

    // L'estensione, collegata come farà il passo dell'installazione.
    let extension_dir = root.0.join("ext");
    extension::compose(&extension_dir, Path::new(HOOK), &socket).expect("estensione");
    let link = gemini()
        .args(["extensions", "link"])
        .arg(&extension_dir)
        .arg("--consent")
        .env("HOME", &home)
        .env("NO_COLOR", "1")
        .current_dir(&work)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("gemini extensions link");
    assert!(
        link.status.success(),
        "gemini extensions link: {}\n{}\n{}",
        link.status,
        String::from_utf8_lossy(&link.stdout),
        String::from_utf8_lossy(&link.stderr)
    );

    // L'adapter: anche il suo figlio carica l'estensione, dallo stesso HOME.
    let stderr = root.0.join("adapter.err");
    let mut command = Command::new(ADAPTER);
    command.args(["--profile", "gemini", "--agent"]);
    command.arg(std::env::var_os("TOTUM_GEMINI_CLI").expect("TOTUM_GEMINI_CLI"));
    if let Ok(args) = std::env::var("TOTUM_GEMINI_CLI_ARGS") {
        for value in args.split_whitespace() {
            command.args(["--agent-arg", value]);
        }
    }
    command.args(["--observe-root"]).arg(&work);
    command.args(["--home"]).arg(&home);
    let path = std::env::var_os("TOTUM_GEMINI_PATH")
        .or_else(|| std::env::var_os("PATH"))
        .expect("PATH");
    command.args(["--path"]).arg(path);
    command.args(["--hook-socket"]).arg(&socket);
    let mut h = harness(&mut command, &stderr, root.0.join("fake.log"));
    handshake(&mut h);

    // Un `gemini` avviato dal terminale, con un turno innocuo.
    let mut turn = gemini();
    turn.args(["--prompt", PROMPT])
        .env("HOME", &home)
        .env("NO_COLOR", "1")
        .current_dir(&work)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut gemini = turn.spawn().expect("gemini parte");
    let gemini_pid = gemini.id();

    // `SessionStart` dichiara la sessione: l'avviso arriva con l'avvio.
    let message = h
        .wait_for(LIVE_START, |message| {
            matches!(message, AdapterMessage::DiscoveryHint(_))
        })
        .unwrap_or_else(|| {
            panic!(
                "nessun avviso di discovery: i hook non sono arrivati; adapter: {:?}; \
             standard error: {:?}; messaggi: {:#?}",
                h.adapter.try_wait(),
                h.stderr(),
                h.brief()
            )
        });
    let AdapterMessage::DiscoveryHint(hint) = message else {
        unreachable!("avviso");
    };
    let result = discover(&mut h, "live-start");
    let observed: Vec<&SessionDescriptor> = result
        .sessions
        .iter()
        .filter(|session| hint.session_ids.contains(&session.session_id))
        .collect();
    assert_eq!(
        observed.len(),
        1,
        "una sola sessione del terminale: {:#?}",
        h.brief()
    );
    let session = &observed[0];
    assert_eq!(strings(&session.declared_capabilities), ["readStatus"]);
    assert_eq!(session.mode, SessionMode::Observed);
    eprintln!(
        "sessione {} stato {:?} capacità {:?}",
        session.session_id,
        session.state,
        strings(&session.declared_capabilities)
    );
    let seen = session.session_id.clone();
    h.send(AdapterMessage::Attach(Attach {
        session_id: seen.clone(),
    }));

    // Il turno porta la sessione a `working`, poi a `input` o alla fine.
    let deadline = Instant::now() + LIVE_TURN;
    let mut worked = false;
    let mut ended = false;
    while Instant::now() < deadline && !ended {
        let Some(message) = h.wait_for(Duration::from_millis(500), |message| {
            matches!(message, AdapterMessage::SessionEvent(event) if event.session_id == seen)
                || matches!(message, AdapterMessage::DiscoveryHint(_))
        }) else {
            continue;
        };
        match &message {
            AdapterMessage::SessionEvent(event) => {
                if let SessionEventKind::Updated { state, .. } = event.event {
                    eprintln!("stato: {state:?}");
                    worked |= state == SessionState::Working;
                }
            }
            AdapterMessage::DiscoveryHint(hint) if !hint.session_ids.contains(&seen) => {
                // `SessionEnd`, oppure il processo è terminato: la sessione
                // non è più dichiarata.
                let result = discover(&mut h, "live-end");
                if !result
                    .sessions
                    .iter()
                    .any(|session| session.session_id == seen)
                {
                    ended = true;
                }
            }
            _ => {}
        }
    }
    let _ = gemini.kill();
    let output = gemini.wait_with_output().expect("uscita di gemini");
    eprintln!(
        "gemini: {} (pid {}); standard error: {}",
        output.status,
        gemini_pid,
        String::from_utf8_lossy(&output.stderr)
    );
    eprintln!("messaggi: {:#?}", h.brief());
    // Il prompt del turno non attraversa il socket degli hook.
    let transcript = h.transcript();
    for text in [PROMPT, "Rispondi"] {
        assert!(!transcript.contains(text), "{text} è arrivato all'hub");
    }
    assert!(
        worked,
        "la sessione non è passata da working: {:#?}",
        h.brief()
    );
    assert!(
        ended,
        "la sessione non è uscita dalla discovery: {:#?}",
        h.brief()
    );
}
