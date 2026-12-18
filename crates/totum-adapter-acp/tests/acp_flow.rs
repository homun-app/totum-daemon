//! Prove d'integrazione dell'adapter ACP contro l'agente finto
//! `totum-acp-fake-agent`, sulla superficie C reale.
//!
//! Ogni prova avvia un adapter in una radice temporanea con l'agente finto
//! come figlio, fa l'handshake con l'hub come farebbe il daemon e legge il
//! registro dell'agente per verificare ciò che l'adapter gli ha scritto. Non
//! c'è rete e nessun agente reale: la prova dal vivo è in `live.rs` ed è
//! ignorata.

use std::fs;
use std::io::BufReader;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use totum_contract::envelope::{ApiSurface, Envelope};
use totum_contract::error::{ErrorCode, ProtocolError};
use totum_contract::frame::write_frame;
use totum_contract::ids::{CapabilityId, DiscoveryId, MessageId, OperationId, SessionId};
use totum_contract::limits::MAX_REPLY_TEXT_CHARS;
use totum_contract::message::{AdapterMessage, Body, Message};
use totum_contract::surface_b::{RequestKind, RiskClass};
use totum_contract::surface_c::{
    AdapterHello, Attach, Discover, DiscoveryResult, Health, HealthState, Operation, OperationBody,
    OperationOutcome, RequestRaised, RequestResolution, RuntimeState, SessionDescriptor,
    SessionEventKind, SessionMode, SessionState, Shutdown, ShutdownReason,
    UnavailableCapabilityReason, UnknownOutcomeReason,
};
use totum_contract::version::{ADAPTER_SUPPORTED_RANGE, ADAPTER_SURFACE_VERSION};

const WAIT: Duration = Duration::from_secs(5);
/// L'hello dell'adapter: generoso, perché su una macchina carica la prima
/// esecuzione di un binario appena costruito può essere lenta.
const WAIT_HELLO: Duration = Duration::from_secs(15);
const SETTLE: Duration = Duration::from_millis(400);

/// Le sessioni che l'agente finto elenca dentro la radice, nell'ordine delle
/// due pagine.
const LISTED: [&str; 10] = [
    "s-alpha",
    "s-beta",
    "s-gamma",
    "s-expire",
    "s-stop",
    "s-hang",
    "s-plain",
    "s-error",
    "s-auth",
    "s-refuses",
];

/// Parole che l'agente finto mette nei titoli delle sessioni, nei messaggi,
/// nei pensieri, nelle opzioni, nei comandi, nel contenuto e nelle posizioni
/// delle chiamate di strumento: non devono mai arrivare all'hub. Il `title`
/// della chiamata di strumento, invece, arriva: è l'unico testo dell'agente
/// che l'adapter mostra a chi approva, neutralizzato.
const SECRETS: [&str; 7] = [
    "TITLE-SECRET",
    "CHUNK-SECRET",
    "SECRET-CMD",
    "REPLAY-SECRET",
    "NAME-SECRET",
    "CONTENT-SECRET",
    "LOCATION-SECRET",
];

const ADAPTER_CAPABILITIES: [&str; 7] = [
    "discoverSessions",
    "readStatus",
    "receiveApproval",
    "decideApproval",
    "receiveInput",
    "reply",
    "stop",
];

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

const NOT_IMPLEMENTED: [&str; 7] = [
    "readTimeline",
    "readFiles",
    "readDiff",
    "startTask",
    "pause",
    "resume",
    "retry",
];

static DIRECTORIES: AtomicU64 = AtomicU64::new(0);

/// Radice temporanea di una prova, rimossa quando la prova finisce.
struct TempRoot(PathBuf);

impl TempRoot {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos())
            .unwrap_or_default();
        let path = std::env::temp_dir().join(format!(
            "totum-acp-{tag}-{}-{nanos}-{}",
            std::process::id(),
            DIRECTORIES.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("directory della prova");
        Self(path)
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
                 messaggi finora ricevuti: {:?}",
                status,
                self.stderr(),
                self.history
            )
        })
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

    fn health_reports(&self) -> Vec<Health> {
        self.history
            .iter()
            .filter_map(|message| match message {
                AdapterMessage::Health(health) => Some(health.clone()),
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

    /// Il registro dell'agente finto: direzione o evento, e la riga.
    fn fake_log(&self) -> Vec<(String, String)> {
        fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .map(|(kind, text)| (kind.to_string(), text.to_string()))
            .collect()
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

/// Una prova: la radice temporanea e l'adapter già avviato, con l'agente finto
/// come figlio. `adapter_args` sono argomenti dell'adapter e `agent_args` i
/// valori, uno per `--agent-arg`, dell'agente.
struct Scene {
    _root: TempRoot,
    observe: PathBuf,
    harness: Harness,
}

fn start(tag: &str, adapter_args: &[&str], agent_args: &[&str]) -> Scene {
    warm_up();
    let root = TempRoot::new(tag);
    let observe = root.0.join("work");
    fs::create_dir_all(&observe).expect("radice osservata");
    let observe = observe.canonicalize().unwrap_or(observe);
    let log = root.0.join("fake.log");
    let stderr = root.0.join("adapter.err");
    let mut command = Command::new(env!("CARGO_BIN_EXE_totum-adapter-acp"));
    command
        .args([
            "--profile",
            "gemini",
            "--agent",
            env!("CARGO_BIN_EXE_totum-acp-fake-agent"),
            "--observe-root",
        ])
        .arg(&observe)
        .args(adapter_args);
    let agent_values = [
        ("--root", observe.to_string_lossy().into_owned()),
        ("--log", log.to_string_lossy().into_owned()),
    ];
    for (flag, value) in agent_values {
        command.arg("--agent-arg").arg(flag);
        command.arg("--agent-arg").arg(value);
    }
    for value in agent_args {
        command.arg("--agent-arg").arg(value);
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(
            fs::File::create(&stderr).expect("file di standard error"),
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
    Scene {
        _root: root,
        observe,
        harness: Harness {
            adapter,
            stdin,
            rx,
            next: 0,
            pending: Vec::new(),
            history: Vec::new(),
            transcript,
            stderr,
            log,
        },
    }
}

// --- Ausili delle prove ------------------------------------------------------

/// Esegue una volta ciascun binario della prova. La prima esecuzione di un
/// binario appena costruito può costare secondi (verifica all'avvio, cache
/// fredda): la si paga qui, fuori dai tempi delle prove, così l'handshake
/// dell'hub e la discovery non la pagano.
fn warm_up() {
    for binary in [
        env!("CARGO_BIN_EXE_totum-adapter-acp"),
        env!("CARGO_BIN_EXE_totum-acp-fake-agent"),
    ] {
        let _ = Command::new(binary)
            .arg("--warm-up")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn totum_id(key: &str) -> SessionId {
    SessionId::new(format!("acp:{key}")).expect("id")
}

fn strings(values: &[CapabilityId]) -> Vec<&str> {
    values.iter().map(|value| value.as_str()).collect()
}

fn session_of<'a>(result: &'a DiscoveryResult, key: &str) -> &'a SessionDescriptor {
    result
        .sessions
        .iter()
        .find(|session| session.session_id.as_str() == format!("acp:{key}"))
        .unwrap_or_else(|| panic!("la sessione {key} non è dichiarata"))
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
/// attende l'avviso dell'adapter e la ripete, come farebbe l'hub.
fn discover_sessions(h: &mut Harness, label: &str) -> DiscoveryResult {
    for attempt in 0..3 {
        let result = discover(h, &format!("{label}-{attempt}"));
        if !result.sessions.is_empty() {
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

fn wait_state(h: &mut Harness, what: &str, session: &SessionId, state: SessionState) {
    h.expect(
        &format!("stato {what}"),
        WAIT,
        |message| {
            matches!(message, AdapterMessage::SessionEvent(event)
                if &event.session_id == session
                    && matches!(event.event, SessionEventKind::Updated { state: found, .. } if found == state))
        },
    );
}

fn wait_request(
    h: &mut Harness,
    what: &str,
    session: &SessionId,
    kind: RequestKind,
) -> RequestRaised {
    let message = h.expect(
        &format!("richiesta {what}"),
        WAIT,
        |message| {
            matches!(message, AdapterMessage::RequestRaised(raised) if &raised.session_id == session && raised.kind == kind)
        },
    );
    let AdapterMessage::RequestRaised(raised) = message else {
        unreachable!("richiesta");
    };
    raised
}

fn wait_resolved(
    h: &mut Harness,
    what: &str,
    raised: &RequestRaised,
    resolution: RequestResolution,
) {
    h.expect(
        &format!("chiusura della richiesta {what}"),
        WAIT,
        |message| {
            matches!(message, AdapterMessage::RequestResolved(resolved)
                if resolved.request_id == raised.request_id && resolved.resolution == resolution)
        },
    );
}

/// Attende un aggiornamento di salute del runtime con lo stato indicato e un
/// dettaglio che contiene `part`, oppure senza dettaglio se `part` è `None`.
fn wait_health(h: &mut Harness, what: &str, state: HealthState, part: Option<&str>) {
    h.expect(&format!("stato di salute {what}"), WAIT, |message| {
        matches!(message, AdapterMessage::Health(health) if health.state == state
        && match part {
            Some(part) => health.detail.as_deref().is_some_and(|detail| detail.contains(part)),
            None => health.detail.is_none(),
        })
    });
}

fn ping(h: &mut Harness) {
    h.send(AdapterMessage::Ping(totum_contract::surface_c::Ping {
        nonce: 4242,
    }));
    h.expect(
        "pong",
        WAIT,
        |message| matches!(message, AdapterMessage::Pong(pong) if pong.nonce == 4242),
    );
}

enum Operated {
    Done(OperationOutcome),
    Rejected(ProtocolError),
}

fn operate(
    h: &mut Harness,
    label: &str,
    session: &SessionId,
    operation: OperationBody,
) -> Operated {
    let operation_id = OperationId::new(format!("op-{label}")).expect("id");
    h.send(AdapterMessage::Operation(Operation {
        operation_id: operation_id.clone(),
        session_id: session.clone(),
        expires_at_unix_ms: None,
        operation,
    }));
    let is_about = |message: &AdapterMessage| match message {
        AdapterMessage::OperationAccepted(accepted) => accepted.operation_id == operation_id,
        AdapterMessage::OperationRejected(rejected) => rejected.operation_id == operation_id,
        AdapterMessage::OperationResult(result) => result.operation_id == operation_id,
        _ => false,
    };
    let first = h.expect(&format!("operazione {label}"), WAIT, is_about);
    match first {
        AdapterMessage::OperationRejected(rejected) => Operated::Rejected(rejected.error),
        AdapterMessage::OperationAccepted(_) => {
            let message = h.expect(
                &format!("esito dell'operazione {label}"),
                WAIT,
                |message| {
                    matches!(message, AdapterMessage::OperationResult(result) if result.operation_id == operation_id)
                },
            );
            let AdapterMessage::OperationResult(result) = message else {
                unreachable!("esito");
            };
            Operated::Done(result.outcome)
        }
        other => panic!("esito prima dell'accettazione: {other:?}"),
    }
}

fn done(operated: Operated) -> OperationOutcome {
    match operated {
        Operated::Done(outcome) => outcome,
        Operated::Rejected(error) => panic!("operazione rifiutata: {error}"),
    }
}

fn rejected(operated: Operated) -> ProtocolError {
    match operated {
        Operated::Done(outcome) => panic!("operazione riuscita: {outcome:?}"),
        Operated::Rejected(error) => error,
    }
}

fn reply(
    h: &mut Harness,
    label: &str,
    session: &SessionId,
    input: &RequestRaised,
    text: &str,
) -> Operated {
    operate(
        h,
        label,
        session,
        OperationBody::Reply {
            request_id: input.request_id.clone(),
            text: text.to_string(),
        },
    )
}

fn stop(h: &mut Harness, label: &str, session: &SessionId) -> Operated {
    operate(h, label, session, OperationBody::Stop)
}

fn shutdown(h: &mut Harness) -> ExitStatus {
    h.send(AdapterMessage::Shutdown(Shutdown {
        reason: ShutdownReason::Requested,
    }));
    h.wait_exit(WAIT)
}

/// Le richieste ricevute dall'agente finto, con i loro parametri.
fn fake_requests(h: &Harness, method: &str) -> Vec<Value> {
    let prefix = format!("request {method} ");
    h.fake_log()
        .iter()
        .filter_map(|(kind, text)| {
            (kind == "EVT")
                .then(|| text.strip_prefix(&prefix))
                .flatten()
                .map(|params| serde_json::from_str(params).expect("parametri JSON"))
        })
        .collect()
}

/// Gli eventi interni dell'agente finto che iniziano con `prefix`.
fn fake_events(h: &Harness, prefix: &str) -> Vec<String> {
    h.fake_log()
        .iter()
        .filter(|(kind, text)| kind == "EVT" && text.starts_with(prefix))
        .map(|(_, text)| text.clone())
        .collect()
}

fn fake_count(h: &Harness, kind: &str, needle: &str) -> usize {
    h.fake_log()
        .iter()
        .filter(|(entry, text)| entry == kind && text.contains(needle))
        .count()
}

/// Attende che una lettura del registro dell'agente finto dia il valore
/// atteso. L'adapter scrive all'agente e risponde all'hub senza attendere che
/// l'agente abbia letto: subito dopo una risposta all'hub il registro può
/// restare indietro di un istante, e una lettura immediata è una corsa.
fn wait_log<T: PartialEq + std::fmt::Debug>(
    h: &mut Harness,
    what: &str,
    read: impl Fn(&Harness) -> T,
    expected: T,
) {
    let deadline = Instant::now() + WAIT;
    loop {
        let found = read(h);
        if found == expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{what}: {found:?}, atteso {expected:?}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn assert_no_secrets(h: &Harness) {
    let transcript = h.transcript();
    for secret in SECRETS {
        assert!(
            !transcript.contains(secret),
            "{secret} è arrivato all'hub:\n{transcript}"
        );
    }
    assert!(!transcript.contains("s-outside") && !transcript.contains("s-relative"));
    // Nessun carattere ingannevole viaggia verso l'hub: la neutralizzazione
    // precede la codifica. (`serde_json` lascia questi caratteri così come
    // sono, quindi se partissero si vedrebbero.)
    assert!(
        !transcript.chars().any(|ch| {
            matches!(
                ch,
                '\u{061C}'
                    | '\u{200B}'..='\u{200F}'
                    | '\u{2028}'..='\u{202E}'
                    | '\u{2060}'..='\u{2069}'
                    | '\u{FEFF}'
                    | '\u{00AD}'
            )
        }),
        "un carattere ingannevole è arrivato all'hub:\n{transcript}"
    );
}

/// L'agente finto non è più in esecuzione: l'adapter l'ha chiuso e ne ha
/// raccolto l'uscita. Si controlla solo dove c'è `kill`.
#[cfg(unix)]
fn assert_fake_agent_gone(h: &Harness) {
    let pid = fake_events(h, "pid ")
        .first()
        .and_then(|event| event.strip_prefix("pid "))
        .expect("il pid dell'agente finto")
        .to_string();
    let deadline = Instant::now() + WAIT;
    loop {
        let alive = Command::new("kill")
            .args(["-0", &pid])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if !alive {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "l'agente finto è ancora in esecuzione"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(not(unix))]
fn assert_fake_agent_gone(_h: &Harness) {}

// --- Prove -------------------------------------------------------------------

#[test]
fn discovery_pages_the_listing_and_filters_the_root() {
    let mut scene = start("discovery", &[], &[]);
    let h = &mut scene.harness;
    let hello = handshake(h);
    assert_eq!(hello.product_id.as_str(), "gemini-cli");
    assert_eq!(hello.technical_surface_id.as_str(), "acp");
    assert_eq!(strings(&hello.declared_capabilities), ADAPTER_CAPABILITIES);

    let result = discover_sessions(h, "one");
    let runtime = &result.runtimes[0];
    assert_eq!(runtime.runtime_id.as_str(), "gemini-cli.acp");
    assert_eq!(runtime.product_id.as_str(), "gemini-cli");
    assert_eq!(runtime.technical_surface_id.as_str(), "acp");
    assert_eq!(runtime.runtime_version, "0.0.7");
    assert_eq!(runtime.state, RuntimeState::Available);
    assert_eq!(
        strings(&runtime.declared_capabilities),
        ADAPTER_CAPABILITIES
    );

    let mut declared: Vec<String> = result
        .sessions
        .iter()
        .map(|session| session.session_id.as_str().to_string())
        .collect();
    declared.sort_unstable();
    let mut expected: Vec<String> = LISTED.iter().map(|key| format!("acp:{key}")).collect();
    expected.sort_unstable();
    assert_eq!(declared, expected);
    for key in LISTED {
        let session = session_of(&result, key);
        assert_eq!(session.state, SessionState::Unknown, "{key}");
        assert_eq!(session.mode, SessionMode::Observed, "{key}");
        assert_eq!(
            strings(&session.declared_capabilities),
            SESSION_CAPABILITIES
        );
        assert_eq!(
            unavailable(session),
            NOT_IMPLEMENTED
                .iter()
                .map(|capability| (*capability, UnavailableCapabilityReason::NotImplemented))
                .collect::<Vec<_>>(),
            "{key}"
        );
        assert_eq!(
            session.conversation.conversation_id.as_str(),
            format!("acp.c.{key}")
        );
        assert_eq!(
            session.execution.execution_id.as_str(),
            format!("acp.e.{}.{key}", h.adapter.id())
        );
        assert_eq!(session.runtime_id, runtime.runtime_id);
    }
    // Una directory di lavoro, un progetto.
    let mut projects: Vec<&str> = result
        .projects
        .iter()
        .map(|project| project.project_id.as_str())
        .collect();
    projects.sort_unstable();
    projects.dedup();
    assert_eq!(projects.len(), LISTED.len());
    let labels: Vec<&str> = result
        .projects
        .iter()
        .filter_map(|project| project.label.as_deref())
        .collect();
    for label in [
        "alpha", "sub", "expire", "stop", "hang", "plain", "error", "auth", "refuses",
    ] {
        assert!(
            labels.contains(&label),
            "manca l'etichetta {label}: {labels:?}"
        );
    }
    assert!(labels.contains(&"work"), "{labels:?}");

    // L'handshake con l'agente e le due pagine.
    let initialize = &fake_requests(h, "initialize")[0];
    assert_eq!(initialize["protocolVersion"], 1);
    assert_eq!(initialize["clientCapabilities"], serde_json::json!({}));
    assert_eq!(initialize["clientInfo"]["name"], "totum");
    let lists = fake_requests(h, "session/list");
    assert_eq!(lists.len(), 2);
    assert_eq!(
        lists[0]["cwd"].as_str().map(str::to_owned),
        Some(scene.observe.to_string_lossy().into_owned())
    );
    assert!(lists[0].get("cursor").is_none());
    assert_eq!(lists[1]["cursor"], "p2");
    assert_no_secrets(h);

    // Il collegamento passa da `session/resume`, senza replica.
    let session = attach(h, "s-alpha");
    wait_state(h, "alpha appena collegata", &session, SessionState::Unknown);
    wait_state(h, "alpha collegata", &session, SessionState::Input);
    let input = wait_request(h, "input di alpha", &session, RequestKind::Input);
    assert_eq!(
        input.action.description,
        "Scrivi un messaggio a questa sessione"
    );
    assert!(input.reported_risk.is_none());
    assert_eq!(input.action.digest.as_str().len(), 64);
    let resumes = fake_requests(h, "session/resume");
    assert_eq!(resumes.len(), 1);
    assert_eq!(resumes[0]["sessionId"], "s-alpha");
    assert_eq!(resumes[0]["mcpServers"], serde_json::json!([]));
    assert!(fake_requests(h, "session/load").is_empty());

    // Una discovery successiva trova la sessione collegata e in attesa.
    let result = discover(h, "two");
    let alpha = session_of(&result, "s-alpha");
    assert_eq!(alpha.state, SessionState::Input);
    assert_eq!(alpha.mode, SessionMode::Prepared);

    ping(h);
    assert_no_secrets(h);
    assert!(shutdown(h).success());
    assert_fake_agent_gone(h);
}

#[test]
fn attach_uses_load_and_ignores_the_replay() {
    let mut scene = start("load", &[], &["--no-resume"]);
    let h = &mut scene.harness;
    handshake(h);
    discover_sessions(h, "one");
    let session = attach(h, "s-plain");
    wait_state(h, "collegata con load", &session, SessionState::Input);
    h.settle();
    // La replica della storia non è attività: dalla sessione appena
    // collegata si passa direttamente all'attesa di un prompt.
    assert_eq!(
        h.states(&session),
        vec![SessionState::Unknown, SessionState::Input]
    );
    let loads = fake_requests(h, "session/load");
    assert_eq!(loads.len(), 1);
    assert_eq!(loads[0]["sessionId"], "s-plain");
    assert!(fake_requests(h, "session/resume").is_empty());
    assert_no_secrets(h);
    wait_request(h, "input", &session, RequestKind::Input);
    assert!(shutdown(h).success());
}

#[test]
fn approvals_use_single_use_options() {
    let mut scene = start("approvals", &[], &[]);
    let h = &mut scene.harness;
    handshake(h);
    discover_sessions(h, "one");

    // `s-alpha`: «approva» sceglie la prima opzione `allow_once`, mai
    // `allow_always`.
    let alpha = attach(h, "s-alpha");
    wait_state(h, "alpha in attesa", &alpha, SessionState::Input);
    let input = wait_request(h, "input di alpha", &alpha, RequestKind::Input);
    assert_eq!(
        done(reply(h, "alpha", &alpha, &input, "ciao")),
        OperationOutcome::OutcomeUnknown {
            reason: UnknownOutcomeReason::RuntimeUnobservable
        }
    );
    wait_state(h, "alpha al lavoro", &alpha, SessionState::Working);
    wait_resolved(h, "input di alpha", &input, RequestResolution::Applied);
    wait_state(h, "alpha in approvazione", &alpha, SessionState::Approval);
    let approval = wait_request(h, "approvazione di alpha", &alpha, RequestKind::Approval);
    assert_eq!(approval.reported_risk, Some(RiskClass::High));
    // Chi approva legge la categoria e poi il titolo che l'agente ha dato
    // alla chiamata. L'input grezzo, il contenuto e le posizioni della stessa
    // chiamata non arrivano: li cerca `assert_no_secrets`.
    assert_eq!(
        approval.action.description,
        "Esecuzione di un comando o di codice: shell: rm -rf /tmp/build"
    );
    assert_eq!(approval.action.digest.as_str().len(), 64);
    assert!(approval.expires_at_unix_ms.is_some());
    // L'agente continua a lavorare mentre il permesso è aperto: la sessione
    // resta in approvazione finché la decisione non arriva.
    h.settle();
    assert_eq!(
        h.states(&alpha),
        vec![
            SessionState::Unknown,
            SessionState::Input,
            SessionState::Working,
            SessionState::Approval,
        ]
    );
    let prompts = fake_requests(h, "session/prompt");
    assert_eq!(prompts.len(), 1);
    assert_eq!(
        prompts[0]["prompt"],
        serde_json::json!([{"type": "text", "text": "ciao"}])
    );
    assert_eq!(
        done(operate(
            h,
            "approve-alpha",
            &alpha,
            OperationBody::Approve {
                request_id: approval.request_id.clone(),
                request_revision: 1,
            }
        )),
        OperationOutcome::Succeeded { summary: None }
    );
    wait_resolved(
        h,
        "approvazione di alpha",
        &approval,
        RequestResolution::Applied,
    );
    wait_log(
        h,
        "permesso di alpha",
        |h| fake_events(h, "permission s-alpha "),
        vec!["permission s-alpha {\"optionId\":\"allow\",\"outcome\":\"selected\"}".to_string()],
    );
    wait_state(h, "alpha di nuovo al lavoro", &alpha, SessionState::Working);
    wait_state(h, "alpha a fine turno", &alpha, SessionState::Input);
    let next_input = wait_request(h, "nuovo input di alpha", &alpha, RequestKind::Input);
    assert_ne!(next_input.request_id, input.request_id);
    assert_eq!(
        h.states(&alpha),
        vec![
            SessionState::Unknown,
            SessionState::Input,
            SessionState::Working,
            SessionState::Approval,
            SessionState::Working,
            SessionState::Input,
        ]
    );

    // `s-beta`: senza `allow_once` l'approvazione è rifiutata e la richiesta
    // resta aperta; il rifiuto sceglie `reject_once`.
    let beta = attach(h, "s-beta");
    let input = wait_request(h, "input di beta", &beta, RequestKind::Input);
    done(reply(h, "beta", &beta, &input, "ciao"));
    let approval = wait_request(h, "approvazione di beta", &beta, RequestKind::Approval);
    // Senza `title` resta il solo titolo neutro.
    assert_eq!(
        approval.action.description,
        "Esecuzione di un comando o di codice"
    );
    let error = rejected(operate(
        h,
        "approve-beta",
        &beta,
        OperationBody::Approve {
            request_id: approval.request_id.clone(),
            request_revision: 1,
        },
    ));
    assert_eq!(error.code, ErrorCode::UnsupportedCapability);
    h.settle();
    assert!(
        !h.history.iter().any(|message| matches!(
            message,
            AdapterMessage::RequestResolved(resolved) if resolved.request_id == approval.request_id
        )),
        "una richiesta rifiutata solo come operazione resta aperta"
    );
    wait_state(
        h,
        "beta ancora in approvazione",
        &beta,
        SessionState::Approval,
    );
    assert_eq!(
        done(operate(
            h,
            "reject-beta",
            &beta,
            OperationBody::Reject {
                request_id: approval.request_id.clone(),
                request_revision: 1,
                reason: None,
            }
        )),
        OperationOutcome::Succeeded { summary: None }
    );
    wait_resolved(
        h,
        "approvazione di beta",
        &approval,
        RequestResolution::Applied,
    );
    wait_log(
        h,
        "permesso di beta",
        |h| fake_events(h, "permission s-beta "),
        vec!["permission s-beta {\"optionId\":\"reject\",\"outcome\":\"selected\"}".to_string()],
    );

    // `s-gamma`: senza `reject_once` il rifiuto è `cancelled`.
    let gamma = attach(h, "s-gamma");
    let input = wait_request(h, "input di gamma", &gamma, RequestKind::Input);
    done(reply(h, "gamma", &gamma, &input, "ciao"));
    let approval = wait_request(h, "approvazione di gamma", &gamma, RequestKind::Approval);
    // Un titolo ingannevole arriva neutralizzato: controlli bidirezionali e
    // di riga tolti, spazi compressi, su una riga sola.
    assert_eq!(
        approval.action.description,
        "Esecuzione di un comando o di codice: Run shell command rm -rf /tmp/build"
    );
    assert_eq!(
        done(operate(
            h,
            "reject-gamma",
            &gamma,
            OperationBody::Reject {
                request_id: approval.request_id.clone(),
                request_revision: 1,
                reason: None,
            }
        )),
        OperationOutcome::Succeeded { summary: None }
    );
    wait_log(
        h,
        "permesso di gamma",
        |h| fake_events(h, "permission s-gamma "),
        vec!["permission s-gamma {\"outcome\":\"cancelled\"}".to_string()],
    );

    // In tutto il registro `allow_always` e `reject_always` non sono mai
    // stati scelti.
    assert_eq!(fake_count(h, "IN", "\"optionId\":\"always\""), 0);
    assert_eq!(fake_count(h, "IN", "\"optionId\":\"never\""), 0);

    // Una decisione su una richiesta ignota è rifiutata.
    let unknown = rejected(operate(
        h,
        "approve-unknown",
        &gamma,
        OperationBody::Approve {
            request_id: totum_contract::ids::RequestId::new("acp.r.1.99999").expect("id"),
            request_revision: 1,
        },
    ));
    assert_eq!(unknown.code, ErrorCode::AlreadyResolved);
    assert_no_secrets(h);
    assert!(shutdown(h).success());
}

#[test]
fn an_undecided_approval_expires_as_a_rejection() {
    let mut scene = start("expire-approval", &["--decision-timeout-ms", "1000"], &[]);
    let h = &mut scene.harness;
    handshake(h);
    discover_sessions(h, "one");
    let session = attach(h, "s-expire");
    let input = wait_request(h, "input", &session, RequestKind::Input);
    done(reply(h, "expire", &session, &input, "ciao"));
    let approval = wait_request(h, "approvazione", &session, RequestKind::Approval);
    // Un titolo lungo è troncato: la descrizione resta entro i 256 caratteri
    // del contratto, con la categoria in testa e, in coda, un'ellisse e gli
    // ultimi 65 caratteri del titolo, come nell'adapter di Claude Code.
    let description = approval.action.description.as_str();
    assert_eq!(description.chars().count(), 256);
    assert!(
        description.starts_with("Esecuzione di un comando o di codice: Run shell command: "),
        "{description}"
    );
    assert!(
        description.ends_with(&format!("…{}", "x".repeat(65))),
        "{description}"
    );
    let expires_at = approval.expires_at_unix_ms.expect("scadenza dichiarata");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("orologio")
        .as_millis() as u64;
    assert!(
        expires_at > now && expires_at <= now + 2_000,
        "{expires_at} {now}"
    );
    // Nessuna decisione: alla scadenza l'agente riceve `reject_once` e l'hub
    // la chiusura con esito incerto.
    wait_resolved(
        h,
        "approvazione scaduta",
        &approval,
        RequestResolution::OutcomeUnknown,
    );
    wait_log(
        h,
        "permesso scaduto",
        |h| fake_events(h, "permission s-expire "),
        vec!["permission s-expire {\"optionId\":\"reject\",\"outcome\":\"selected\"}".to_string()],
    );
    wait_state(h, "di nuovo al lavoro", &session, SessionState::Working);
    assert_no_secrets(h);
    assert!(shutdown(h).success());
}

#[test]
fn an_undecided_input_expires_and_is_raised_again() {
    let mut scene = start("expire-input", &["--decision-timeout-ms", "1000"], &[]);
    let h = &mut scene.harness;
    handshake(h);
    discover_sessions(h, "one");
    let session = attach(h, "s-plain");
    let input = wait_request(h, "input", &session, RequestKind::Input);
    wait_resolved(
        h,
        "input scaduto",
        &input,
        RequestResolution::OutcomeUnknown,
    );
    let again = wait_request(h, "nuovo input", &session, RequestKind::Input);
    assert_ne!(again.request_id, input.request_id);
    assert!(fake_requests(h, "session/prompt").is_empty());
    assert!(shutdown(h).success());
}

#[test]
fn stop_cancels_pending_permissions_and_observes_cancelled() {
    let mut scene = start("stop", &[], &[]);
    let h = &mut scene.harness;
    handshake(h);
    discover_sessions(h, "one");
    let session = attach(h, "s-stop");
    let input = wait_request(h, "input", &session, RequestKind::Input);
    done(reply(h, "stop", &session, &input, "fermati"));
    let approval = wait_request(h, "approvazione", &session, RequestKind::Approval);
    assert_eq!(
        done(stop(h, "stop", &session)),
        OperationOutcome::Succeeded { summary: None }
    );
    wait_resolved(
        h,
        "approvazione annullata",
        &approval,
        RequestResolution::OutcomeUnknown,
    );
    wait_log(
        h,
        "permesso annullato",
        |h| fake_events(h, "permission s-stop "),
        vec!["permission s-stop {\"outcome\":\"cancelled\"}".to_string()],
    );
    wait_log(
        h,
        "annullamento del turno",
        |h| fake_events(h, "cancel s-stop"),
        vec!["cancel s-stop".to_string()],
    );
    wait_state(h, "in pausa", &session, SessionState::Paused);
    assert_eq!(
        h.states(&session),
        vec![
            SessionState::Unknown,
            SessionState::Input,
            SessionState::Working,
            SessionState::Approval,
            SessionState::Working,
            SessionState::Paused,
        ]
    );
    // L'approvazione è stata annullata prima di `session/cancel`.
    let log = h.fake_log();
    let cancelled_at = log
        .iter()
        .position(|(kind, text)| kind == "IN" && text.contains("\"outcome\":\"cancelled\""))
        .expect("risposta cancelled");
    let cancel_at = log
        .iter()
        .position(|(kind, text)| kind == "IN" && text.contains("\"method\":\"session/cancel\""))
        .expect("notifica di cancel");
    assert!(cancelled_at < cancel_at);
    assert_no_secrets(h);
    assert!(shutdown(h).success());
}

#[test]
fn stop_is_unknown_without_a_running_turn_or_without_an_answer() {
    let mut scene = start("stop-unknown", &[], &[]);
    let h = &mut scene.harness;
    handshake(h);
    discover_sessions(h, "one");

    // Senza un turno in corso il `session/cancel` parte lo stesso, ma non
    // c'è nulla da osservare: l'esito resta incerto subito, senza attendere
    // la scadenza dell'operazione.
    let plain = attach(h, "s-plain");
    wait_request(h, "input", &plain, RequestKind::Input);
    let started = Instant::now();
    assert_eq!(
        done(stop(h, "idle", &plain)),
        OperationOutcome::OutcomeUnknown {
            reason: UnknownOutcomeReason::RuntimeUnobservable
        }
    );
    assert!(
        started.elapsed() < Duration::from_millis(900),
        "l'esito incerto non attende la scadenza: {:?}",
        started.elapsed()
    );
    wait_log(
        h,
        "annullamento su sessione ferma",
        |h| fake_count(h, "IN", "\"method\":\"session/cancel\""),
        1,
    );

    // Con un turno che non risponde, l'esito è incerto dopo la scadenza
    // dell'operazione.
    let hang = attach(h, "s-hang");
    let input = wait_request(h, "input di hang", &hang, RequestKind::Input);
    done(reply(h, "hang", &hang, &input, "ciao"));
    let approval = wait_request(h, "approvazione di hang", &hang, RequestKind::Approval);
    let started = Instant::now();
    assert_eq!(
        done(stop(h, "hang", &hang)),
        OperationOutcome::OutcomeUnknown {
            reason: UnknownOutcomeReason::NoAcknowledgement
        }
    );
    assert!(
        started.elapsed() >= Duration::from_millis(1_100),
        "l'esito incerto arriva alla scadenza: {:?}",
        started.elapsed()
    );
    wait_resolved(
        h,
        "approvazione annullata",
        &approval,
        RequestResolution::OutcomeUnknown,
    );
    assert_eq!(fake_events(h, "cancel s-hang"), Vec::<String>::new());
    assert!(shutdown(h).success());
}

#[test]
fn a_failed_turn_is_an_error() {
    let mut scene = start("error", &[], &[]);
    let h = &mut scene.harness;
    handshake(h);
    discover_sessions(h, "one");
    let session = attach(h, "s-error");
    let input = wait_request(h, "input", &session, RequestKind::Input);
    done(reply(h, "error", &session, &input, "ciao"));
    wait_state(h, "in errore", &session, SessionState::Error);
    wait_resolved(
        h,
        "input rifiutato",
        &input,
        RequestResolution::OutcomeUnknown,
    );
    assert_eq!(
        h.states(&session),
        vec![
            SessionState::Unknown,
            SessionState::Input,
            SessionState::Error
        ]
    );
    assert!(shutdown(h).success());
}

#[test]
fn a_protocol_fault_degrades_the_runtime_until_it_is_reported() {
    let mut scene = start("garbage", &[], &["--garbage"]);
    let h = &mut scene.harness;
    handshake(h);
    // Una riga non JSON e una oltre il limite: due difetti, una segnalazione,
    // che arriva appena l'adapter ha letto le righe.
    wait_health(
        h,
        "degradato",
        HealthState::Degraded,
        Some("not valid JSON"),
    );
    let first = discover(h, "one");
    assert_eq!(first.runtimes[0].state, RuntimeState::Degraded);
    h.settle();
    assert_eq!(
        h.health_reports()
            .iter()
            .filter(|health| health.state == HealthState::Degraded)
            .count(),
        1,
        "{:?}",
        h.health_reports()
    );

    // La richiesta `fs/read_text_file` riceve «method not found»; la notifica
    // sconosciuta e la sessione ignota non fanno nulla.
    assert_eq!(fake_count(h, "IN", "\"id\":\"req-1\""), 1);
    assert_eq!(fake_count(h, "IN", "-32601"), 1);

    // Riportato il difetto, il runtime torna disponibile finché l'agente non
    // ne combina un altro; l'adapter non è caduto.
    let second = discover_sessions(h, "two");
    assert_eq!(second.sessions.len(), LISTED.len());
    assert_eq!(second.runtimes[0].state, RuntimeState::Available);
    wait_health(h, "di nuovo disponibile", HealthState::Healthy, None);
    let session = attach(h, "s-alpha");
    wait_request(h, "input", &session, RequestKind::Input);
    ping(h);
    assert_no_secrets(h);
    assert!(shutdown(h).success());
}

#[test]
fn a_slow_agent_defers_the_discovery_and_hints() {
    let mut scene = start("slow", &[], &["--slow-init-ms", "1500"]);
    let h = &mut scene.harness;
    handshake(h);
    // L'agente non ha ancora risposto a `initialize`: la discovery riceve una
    // risposta vuota entro il suo budget, non oltre l'attesa dell'hub.
    let started = Instant::now();
    let first = discover(h, "one");
    let elapsed = started.elapsed();
    assert!(first.sessions.is_empty(), "nessuna sessione ancora");
    assert!(
        elapsed >= Duration::from_millis(1_100) && elapsed < Duration::from_millis(2_400),
        "{elapsed:?}"
    );
    assert_eq!(first.runtimes[0].state, RuntimeState::Available);
    // Quando l'agente è pronto l'elenco finisce in background e l'adapter
    // avvisa l'hub.
    let hint = h.expect("avviso di discovery", WAIT, |message| {
        matches!(message, AdapterMessage::DiscoveryHint(_))
    });
    let AdapterMessage::DiscoveryHint(hint) = hint else {
        unreachable!("avviso");
    };
    assert!(
        hint.session_ids
            .iter()
            .any(|id| id.as_str() == "acp:s-alpha"),
        "{hint:?}"
    );
    assert_eq!(fake_requests(h, "session/list").len(), 2);
    let second = discover(h, "two");
    assert_eq!(second.sessions.len(), LISTED.len());
    assert_eq!(fake_requests(h, "session/list").len(), 4);
    assert_no_secrets(h);
    assert!(shutdown(h).success());
}

#[test]
fn an_agent_without_list_declares_discover_sessions_absent() {
    let mut scene = start("no-list", &[], &["--no-list"]);
    let h = &mut scene.harness;
    handshake(h);
    // Si attende che l'agente sia pronto: prima di allora la discovery non
    // può sapere cosa l'agente annuncia.
    wait_health(
        h,
        "dell'agente senza session/list",
        HealthState::Healthy,
        Some("session/list"),
    );
    let result = discover(h, "one");
    let runtime = &result.runtimes[0];
    assert!(result.sessions.is_empty() && result.projects.is_empty());
    assert_eq!(
        strings(&runtime.declared_capabilities),
        SESSION_CAPABILITIES
    );
    assert_eq!(runtime.state, RuntimeState::Available);
    assert!(fake_requests(h, "session/list").is_empty());
    assert!(shutdown(h).success());
}

#[test]
fn an_agent_that_cannot_link_declares_it() {
    let mut scene = start("no-link", &[], &["--no-resume", "--no-load"]);
    let h = &mut scene.harness;
    handshake(h);
    let result = discover_sessions(h, "one");
    assert_eq!(result.sessions.len(), LISTED.len());
    for key in LISTED {
        let session = session_of(&result, key);
        assert_eq!(
            strings(&session.declared_capabilities),
            ["readStatus"],
            "{key}"
        );
        assert_eq!(session.mode, SessionMode::Observed, "{key}");
        for capability in [
            "receiveApproval",
            "decideApproval",
            "receiveInput",
            "reply",
            "stop",
        ] {
            assert!(
                unavailable(session).contains(&(
                    capability,
                    UnavailableCapabilityReason::RuntimeVersionUnsupported
                )),
                "{key}: {capability}"
            );
        }
    }
    // L'attach è rifiutato: la sessione resta `unknown` e non riceve richieste.
    let session = attach(h, "s-alpha");
    wait_state(h, "alpha collegata", &session, SessionState::Unknown);
    h.settle();
    assert!(
        h.history
            .iter()
            .all(|message| !matches!(message, AdapterMessage::RequestRaised(_)))
    );
    assert!(fake_requests(h, "session/resume").is_empty());
    assert!(fake_requests(h, "session/load").is_empty());
    let error = rejected(stop(h, "stop", &session));
    assert_eq!(error.code, ErrorCode::TargetUnavailable);
    assert!(shutdown(h).success());
}

#[test]
fn a_refused_link_leaves_the_session_unusable() {
    let mut scene = start("refused", &[], &["--refuse", "s-refuses"]);
    let h = &mut scene.harness;
    handshake(h);
    discover_sessions(h, "one");
    let session = attach(h, "s-refuses");
    wait_state(h, "collegata", &session, SessionState::Unknown);
    h.settle();
    assert_eq!(fake_requests(h, "session/resume").len(), 1);
    let error = rejected(stop(h, "stop", &session));
    assert_eq!(error.code, ErrorCode::TargetUnavailable);
    assert!(fake_requests(h, "session/prompt").is_empty());
    // La discovery successiva non promette più alcuna operazione su di essa.
    let result = discover(h, "two");
    let refused = session_of(&result, "s-refuses");
    assert_eq!(strings(&refused.declared_capabilities), ["readStatus"]);
    assert_eq!(refused.state, SessionState::Unknown);
    assert_eq!(refused.mode, SessionMode::Observed);
    assert_eq!(
        unavailable(refused)
            .iter()
            .find(|(capability, _)| *capability == "reply")
            .copied(),
        Some(("reply", UnavailableCapabilityReason::SessionNotPrepared))
    );
    // Le altre sessioni restano collegabili.
    assert_eq!(
        strings(&session_of(&result, "s-alpha").declared_capabilities),
        SESSION_CAPABILITIES
    );
    assert!(shutdown(h).success());
}

#[test]
fn authentication_required_degrades_the_runtime() {
    let mut scene = start("auth", &[], &["--auth-required"]);
    let h = &mut scene.harness;
    handshake(h);
    // Il runtime si degrada appena l'agente rifiuta la prima pagina; una
    // discovery rispota prima di allora era ancora ottimista.
    let mut result = discover(h, "one");
    for attempt in 0..3 {
        if result.runtimes[0].state == RuntimeState::Degraded {
            break;
        }
        h.settle();
        result = discover(h, &format!("one-again-{attempt}"));
    }
    assert!(result.sessions.is_empty());
    assert_eq!(result.runtimes[0].state, RuntimeState::Degraded);
    wait_health(
        h,
        "con autenticazione richiesta",
        HealthState::Degraded,
        Some("authentication"),
    );
    // L'adapter non autentica mai: nessun metodo `authenticate` è partito.
    assert!(fake_count(h, "IN", "\"method\":\"authenticate\"") == 0);
    ping(h);
    assert!(shutdown(h).success());
}

#[test]
fn a_child_exit_closes_open_requests() {
    let mut scene = start("child-exit", &[], &["--exit-on-prompt"]);
    let h = &mut scene.harness;
    handshake(h);
    discover_sessions(h, "one");
    let session = attach(h, "s-plain");
    let input = wait_request(h, "input", &session, RequestKind::Input);
    done(reply(h, "reply", &session, &input, "ciao"));
    // L'agente termina: la richiesta aperta si chiude, la sessione passa a
    // `unknown` e il runtime a `unavailable`.
    wait_resolved(h, "input", &input, RequestResolution::OutcomeUnknown);
    wait_state(h, "sessione senza agente", &session, SessionState::Unknown);
    wait_health(
        h,
        "dell'agente perso",
        HealthState::Unavailable,
        Some("exited"),
    );
    let result = discover(h, "two");
    assert_eq!(result.runtimes[0].state, RuntimeState::Unavailable);
    assert_eq!(result.runtimes[0].runtime_version, "0.0.7");
    let error = rejected(stop(h, "stop", &session));
    assert_eq!(error.code, ErrorCode::TargetUnavailable);
    // L'adapter resta sulla superficie C.
    ping(h);
    assert!(shutdown(h).success());
}

#[test]
fn a_protocol_version_mismatch_exits_in_order() {
    let mut scene = start("mismatch", &[], &["--protocol-version", "2"]);
    let h = &mut scene.harness;
    handshake(h);
    let status = h.wait_exit(WAIT);
    assert_eq!(status.code(), Some(0), "uscita ordinata");
    assert!(h.stderr().contains("protocol version 2"), "{}", h.stderr());
    // Il runtime è stato dichiarato `unavailable` con il suo motivo e
    // l'agente è stato chiuso.
    wait_health(
        h,
        "della versione non supportata",
        HealthState::Unavailable,
        Some("ACP version"),
    );
    assert_fake_agent_gone(h);
}

#[test]
fn an_invalid_reply_is_rejected_without_a_prompt() {
    let mut scene = start("invalid-reply", &[], &[]);
    let h = &mut scene.harness;
    handshake(h);
    discover_sessions(h, "one");
    let session = attach(h, "s-plain");
    let input = wait_request(h, "input", &session, RequestKind::Input);

    // Il contratto accetta un testo di soli spazi; l'adapter no.
    let error = rejected(reply(h, "spaces", &session, &input, " \n\t "));
    assert_eq!(error.code, ErrorCode::InvalidPayload);
    // Un testo oltre il limite del contratto non passa la decodifica: riceve
    // comunque un rifiuto esplicito, invece della caduta del canale.
    let document = format!(
        "{{\"surface\":\"adapter\",\"version\":{{\"major\":1,\"minor\":0}},\"id\":\"raw-1\",\"type\":\"operation\",\"operationId\":\"op-raw\",\"sessionId\":\"{}\",\"operation\":{{\"kind\":\"reply\",\"requestId\":\"{}\",\"text\":\"{}\"}}}}",
        session,
        input.request_id,
        "a".repeat(MAX_REPLY_TEXT_CHARS + 1)
    );
    write_frame(&mut h.stdin, document.as_bytes()).expect("frame grezzo");
    let message = h.expect(
        "rifiuto dell'operazione fuori contratto",
        WAIT,
        |message| matches!(message, AdapterMessage::OperationRejected(rejected) if rejected.operation_id.as_str() == "op-raw"),
    );
    let AdapterMessage::OperationRejected(rejected) = message else {
        unreachable!("rifiuto");
    };
    assert_eq!(rejected.error.code, ErrorCode::InvalidPayload);

    // La richiesta è ancora aperta e una risposta valida passa.
    assert!(fake_requests(h, "session/prompt").is_empty());
    ping(h);
    done(reply(h, "valid", &session, &input, "ciao"));
    wait_log(
        h,
        "prompt della risposta valida",
        |h| fake_requests(h, "session/prompt").len(),
        1,
    );
    assert!(shutdown(h).success());
}

#[test]
fn usage_and_startup_errors_exit_with_two_and_one() {
    // Percorsi assoluti validi su ogni piattaforma.
    let base = std::env::temp_dir();
    let observe_root = base.to_string_lossy().into_owned();
    let missing = base
        .join("totum-acp-no-such-agent")
        .to_string_lossy()
        .into_owned();
    for args in [
        vec![
            "--profile",
            "nope",
            "--agent",
            missing.as_str(),
            "--observe-root",
            observe_root.as_str(),
        ],
        vec![
            "--profile",
            "gemini",
            "--observe-root",
            observe_root.as_str(),
        ],
        vec![
            "--profile",
            "gemini",
            "--agent",
            "relative",
            "--observe-root",
            observe_root.as_str(),
        ],
        vec![
            "--profile",
            "gemini",
            "--agent",
            missing.as_str(),
            "--observe-root",
            observe_root.as_str(),
            "--decision-timeout-ms",
            "999",
        ],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_totum-adapter-acp"))
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .output()
            .expect("l'adapter parte");
        assert_eq!(output.status.code(), Some(2), "{args:?}");
    }
    // Un agente che non si avvia è un errore operativo.
    let output = Command::new(env!("CARGO_BIN_EXE_totum-adapter-acp"))
        .args([
            "--profile",
            "gemini",
            "--agent",
            missing.as_str(),
            "--observe-root",
            observe_root.as_str(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
        .expect("l'adapter parte");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("could not start the agent"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
