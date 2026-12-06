//! Prove dell'adapter di riferimento per M5.1: le modalità `late-prepared` e
//! `late-prepared-silent` dichiarano una sola sessione che diventa pronta dopo
//! il collegamento, e soltanto la prima lo annuncia all'hub con un
//! `discoveryHint`; le modalità supplementari `hint-before-pong` e
//! `hint-on-operation` servono alle prove dell'hub e del supervisore.
//! Specifica: `docs/m5-1-discovery-hint.md`.
//!
//! La prova parla con il processo direttamente, con la cornice della superficie
//! C e documenti JSON scritti a mano, così non dipende dall'host del daemon.

use std::io::{BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use totum_contract::frame::{read_frame, write_frame};

const TIMEOUT: Duration = Duration::from_secs(10);
const DIGEST_CHARS: usize = 64;
const HINTS_BEFORE_PONG: usize = 3;

struct Adapter {
    child: Child,
    input: BufWriter<ChildStdin>,
    frames: Receiver<Value>,
    next_id: u64,
}

impl Adapter {
    fn spawn(mode: &str) -> Self {
        let mut child = Command::new(PathBuf::from(env!("CARGO_BIN_EXE_totum-reference-adapter")))
            .arg(mode)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("adapter di riferimento avviato");
        let input = BufWriter::new(child.stdin.take().expect("stdin"));
        let mut output = BufReader::new(child.stdout.take().expect("stdout"));
        let (sender, frames) = mpsc::channel();
        thread::spawn(move || {
            while let Ok(frame) = read_frame(&mut output) {
                let value: Value = serde_json::from_slice(&frame).expect("frame JSON");
                if sender.send(value).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            input,
            frames,
            next_id: 0,
        }
    }

    fn send(&mut self, message_type: &str, payload: Value) {
        self.next_id += 1;
        let mut document = json!({
            "surface": "adapter",
            "version": { "major": 1, "minor": 0 },
            "id": format!("hub-{}", self.next_id),
            "type": message_type,
        });
        for (key, value) in payload.as_object().expect("payload object") {
            document[key] = value.clone();
        }
        write_frame(
            &mut self.input,
            &serde_json::to_vec(&document).expect("serialize"),
        )
        .expect("frame inviato");
        self.input.flush().expect("flush");
    }

    fn receive(&self) -> Value {
        self.frames
            .recv_timeout(TIMEOUT)
            .expect("the adapter must answer within the timeout")
    }

    /// Riceve fino al primo messaggio del tipo indicato e restituisce anche
    /// quelli precedenti, nell'ordine di arrivo.
    fn receive_until(&self, message_type: &str) -> (Vec<Value>, Value) {
        let mut before = Vec::new();
        loop {
            let frame = self.receive();
            if frame["type"] == json!(message_type) {
                return (before, frame);
            }
            before.push(frame);
        }
    }

    /// Handshake e discovery; restituisce l'`adapterHello`.
    fn open(&mut self) -> Value {
        let hello = self.receive();
        assert_eq!(hello["type"], json!("adapterHello"));
        let capabilities = hello["declaredCapabilities"].clone();
        self.send(
            "hubHello",
            json!({
                "selectedVersion": { "major": 1, "minor": 0 },
                "hubSupported": {
                    "min": { "major": 1, "minor": 0 },
                    "max": { "major": 1, "minor": 0 }
                },
                "recognizedCapabilities": capabilities,
            }),
        );
        hello
    }

    fn discover(&mut self, discovery_id: &str) -> Value {
        self.send("discover", json!({ "discoveryId": discovery_id }));
        let (before, discovery) = self.receive_until("discoveryResult");
        assert!(before.is_empty(), "unexpected messages: {before:?}");
        assert_eq!(discovery["discoveryId"], json!(discovery_id));
        discovery
    }

    fn attach(&mut self, session: &str) {
        self.send("attach", json!({ "sessionId": session }));
    }

    /// Verifica che il prossimo messaggio sia la risposta a un ping: prova che
    /// l'adapter non ha inviato altro nel frattempo.
    fn assert_nothing_pending(&mut self, nonce: u64) {
        self.send("ping", json!({ "nonce": nonce }));
        let next = self.receive();
        assert_eq!(next["type"], json!("pong"), "unexpected message: {next}");
        assert_eq!(next["nonce"], json!(nonce));
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn declared(hello: &Value) -> Vec<String> {
    hello["declaredCapabilities"]
        .as_array()
        .expect("capabilities")
        .iter()
        .map(|value| value.as_str().expect("capability").to_owned())
        .collect()
}

fn capabilities(session: &Value) -> Vec<String> {
    session["declaredCapabilities"]
        .as_array()
        .expect("declared capabilities")
        .iter()
        .map(|value| value.as_str().expect("capability").to_owned())
        .collect()
}

fn assert_digest(value: &Value) {
    let digest = value.as_str().expect("digest");
    assert_eq!(digest.len(), DIGEST_CHARS, "{digest}");
    assert!(digest.bytes().all(|byte| byte.is_ascii_hexdigit()));
}

fn late_request(value: &Value) {
    assert_eq!(value["type"], json!("requestRaised"));
    assert_eq!(value["sessionId"], json!("sess.late"));
    assert_eq!(value["requestId"], json!("req.late.one"));
    assert_eq!(value["kind"], json!("approval"));
    assert_eq!(value["sessionRevision"], json!(1));
    assert_eq!(value["reportedRisk"], json!("low"));
    assert!(
        !value["action"]["description"]
            .as_str()
            .expect("description")
            .is_empty()
    );
    assert_digest(&value["action"]["digest"]);
}

#[test]
fn m5_1_r01_late_prepared_declares_its_capabilities_and_an_unprepared_session() {
    for mode in ["late-prepared", "late-prepared-silent"] {
        let mut adapter = Adapter::spawn(mode);
        let hello = adapter.open();
        assert_eq!(declared(&hello).len(), 4, "{mode}: {hello}");
        for capability in [
            "discoverSessions",
            "readStatus",
            "receiveApproval",
            "decideApproval",
        ] {
            assert!(
                declared(&hello).contains(&capability.to_owned()),
                "{mode}: {capability}"
            );
        }

        // Prima del collegamento la sessione non sa ricevere né decidere
        // approvazioni, e lo dichiara con il motivo.
        let discovery = adapter.discover("m5-1-first");
        let sessions = discovery["sessions"].as_array().expect("sessions");
        assert_eq!(sessions.len(), 1, "{mode}: one session, {discovery}");
        let session = &sessions[0];
        assert_eq!(session["sessionId"], json!("sess.late"));
        assert_eq!(session["mode"], json!("observed"));
        assert!(!capabilities(session).contains(&"receiveApproval".to_owned()));
        assert!(
            !capabilities(session).contains(&"decideApproval".to_owned()),
            "{mode}: {session}"
        );
        assert_eq!(
            session["unavailableCapabilities"],
            json!([
                { "capability": "receiveApproval", "reason": "sessionNotPrepared" },
                { "capability": "decideApproval", "reason": "sessionNotPrepared" }
            ]),
            "{mode}: {session}"
        );
    }
}

#[test]
fn m5_1_r02_late_prepared_hints_at_attach_and_raises_the_request_after_the_next_discovery() {
    let mut adapter = Adapter::spawn("late-prepared");
    adapter.open();
    adapter.discover("m5-1-first");

    // Al collegamento: prima l'evento che porta la sessione in `approval`,
    // poi l'avviso, e nient'altro.
    adapter.attach("sess.late");
    let (before, hint) = adapter.receive_until("discoveryHint");
    assert_eq!(
        before.len(),
        1,
        "exactly one session event first: {before:?}"
    );
    assert_eq!(before[0]["type"], json!("sessionEvent"));
    assert_eq!(before[0]["sessionId"], json!("sess.late"));
    assert_eq!(before[0]["revision"], json!(1));
    assert_eq!(before[0]["event"]["state"], json!("approval"));
    assert_eq!(hint["type"], json!("discoveryHint"));
    assert_eq!(hint["sessionIds"], json!(["sess.late"]));
    assert!(hint.get("correlationId").is_none(), "{hint}");
    adapter.assert_nothing_pending(1);

    // La discovery successiva dichiara le due capability, e subito dopo il suo
    // risultato arriva la richiesta.
    adapter.send("discover", json!({ "discoveryId": "m5-1-second" }));
    let (before, discovery) = adapter.receive_until("discoveryResult");
    assert!(before.is_empty(), "unexpected messages: {before:?}");
    let session = &discovery["sessions"][0];
    assert_eq!(session["state"], json!("approval"));
    for capability in ["receiveApproval", "decideApproval"] {
        assert!(
            capabilities(session).contains(&capability.to_owned()),
            "{session}"
        );
    }
    assert!(
        session.get("unavailableCapabilities").is_none(),
        "no unavailable entry once prepared: {session}"
    );
    late_request(&adapter.receive());
    adapter.assert_nothing_pending(2);

    // Una sola volta per processo: le discovery successive non la ripetono.
    adapter.discover("m5-1-third");
    adapter.assert_nothing_pending(3);
}

#[test]
fn m5_1_r03_late_prepared_silent_never_hints() {
    let mut adapter = Adapter::spawn("late-prepared-silent");
    adapter.open();
    adapter.discover("m5-1-first");

    // Al collegamento soltanto l'evento: nessun avviso segue.
    adapter.attach("sess.late");
    let (before, event) = adapter.receive_until("sessionEvent");
    assert!(before.is_empty(), "unexpected messages: {before:?}");
    assert_eq!(event["event"]["state"], json!("approval"));
    adapter.assert_nothing_pending(1);

    // Senza avviso la richiesta aspetta una discovery dell'hub, che nella
    // pratica è quella periodica.
    adapter.send("discover", json!({ "discoveryId": "m5-1-second" }));
    let (before, discovery) = adapter.receive_until("discoveryResult");
    assert!(before.is_empty(), "unexpected messages: {before:?}");
    let session = &discovery["sessions"][0];
    assert!(capabilities(session).contains(&"receiveApproval".to_owned()));
    late_request(&adapter.receive());
    adapter.assert_nothing_pending(2);
}

#[test]
fn m5_1_r04_hint_before_pong_answers_every_ping_with_a_burst_and_changes_the_catalog() {
    // Un adapter che avvisa senza sosta: tre avvisi prima di ogni pong e,
    // dopo la prima, una discovery che cambia il catalogo.
    let mut adapter = Adapter::spawn("hint-before-pong");
    adapter.open();
    let first = adapter.discover("m5-1-first");
    assert_eq!(
        first["projects"][0]["label"],
        json!("Synthetic One"),
        "{first}"
    );

    adapter.send("ping", json!({ "nonce": 7 }));
    for _ in 0..HINTS_BEFORE_PONG {
        let (before, hint) = adapter.receive_until("discoveryHint");
        assert!(before.is_empty(), "unexpected messages: {before:?}");
        assert_eq!(hint["type"], json!("discoveryHint"));
        assert_eq!(hint["sessionIds"], json!(["sess.one"]));
    }
    let pong = adapter.receive();
    assert_eq!(pong["type"], json!("pong"), "{pong}");

    let second = adapter.discover("m5-1-second");
    assert_eq!(
        second["projects"][0]["label"],
        json!("Synthetic One 2"),
        "{second}"
    );
    let third = adapter.discover("m5-1-third");
    assert_eq!(third["projects"][0]["label"], json!("Synthetic One 3"));
}

#[test]
fn m5_1_r05_hint_on_operation_hints_before_answering() {
    let mut adapter = Adapter::spawn("hint-on-operation");
    let hello = adapter.open();
    assert!(
        declared(&hello).contains(&"receiveInput".to_owned()),
        "identica a `requests`: {hello}"
    );
    adapter.discover("m5-1-first");
    adapter.attach("sess.one");
    let (before, request) = adapter.receive_until("requestRaised");
    assert_eq!(before.len(), 1, "{before:?}");
    assert_eq!(request["requestId"], json!("req.approval.one"));

    // Prima di rispondere all'operazione l'adapter avvisa per una sessione che
    // la discovery non dichiara; l'operazione poi procede come in `requests`.
    adapter.send(
        "operation",
        json!({
            "operationId": "op.m5-1",
            "sessionId": "sess.one",
            "operation": {
                "kind": "approve",
                "requestId": "req.approval.one",
                "requestRevision": 1
            }
        }),
    );
    let (before, accepted) = adapter.receive_until("operationAccepted");
    assert_eq!(before.len(), 1, "exactly one hint first: {before:?}");
    assert_eq!(before[0]["type"], json!("discoveryHint"));
    assert_eq!(before[0]["sessionIds"], json!(["sess.ghost"]));
    assert_eq!(accepted["operationId"], json!("op.m5-1"));
    let result = adapter.receive();
    assert_eq!(result["type"], json!("operationResult"));
    assert_eq!(result["outcome"]["outcome"], json!("succeeded"));
    adapter.assert_nothing_pending(1);
}
