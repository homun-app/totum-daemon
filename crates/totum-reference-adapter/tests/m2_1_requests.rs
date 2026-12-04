//! Prove di accettazione di M2.1 sull'adapter di riferimento: le modalità
//! `requests` e `local-decision` emettono `requestRaised` e `requestResolved`;
//! la modalità `normal` resta invariata. Specifica: `docs/m2-hub.md`.
//!
//! La prova parla con il processo direttamente, con la cornice della
//! superficie C e documenti JSON scritti a mano, così non dipende dall'host
//! del daemon. L'implementatore non modifica questo file.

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
        self.send("discover", json!({ "discoveryId": "m2-1-discovery" }));
        let (_, discovery) = self.receive_until("discoveryResult");
        assert_eq!(discovery["sessions"].as_array().expect("sessions").len(), 3);
        hello
    }

    fn attach(&mut self, session: &str) {
        self.send("attach", json!({ "sessionId": session }));
    }

    /// Verifica che il prossimo messaggio sia la risposta a un ping: prova che
    /// l'adapter non ha inviato altro nel frattempo.
    fn assert_nothing_pending(&mut self) {
        self.send("ping", json!({ "nonce": 4242 }));
        let next = self.receive();
        assert_eq!(next["type"], json!("pong"), "unexpected message: {next}");
        assert_eq!(next["nonce"], json!(4242));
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

fn assert_digest(value: &Value) {
    let digest = value.as_str().expect("digest");
    assert_eq!(digest.len(), DIGEST_CHARS, "{digest}");
    assert!(digest.bytes().all(|byte| byte.is_ascii_hexdigit()));
}

#[test]
fn m2_1_r01_normal_mode_is_unchanged() {
    let mut adapter = Adapter::spawn("normal");
    let hello = adapter.open();
    assert!(!declared(&hello).contains(&"receiveInput".to_owned()));
    adapter.attach("sess.one");
    let (before, event) = adapter.receive_until("sessionEvent");
    assert!(before.is_empty(), "unexpected messages: {before:?}");
    assert_eq!(event["event"]["state"], json!("input"));
    adapter.assert_nothing_pending();
}

#[test]
fn m2_1_r02_requests_mode_raises_an_approval_after_the_session_event() {
    let mut adapter = Adapter::spawn("requests");
    let hello = adapter.open();
    let capabilities = declared(&hello);
    for capability in ["receiveApproval", "decideApproval", "receiveInput", "reply"] {
        assert!(
            capabilities.contains(&capability.to_owned()),
            "{capability}"
        );
    }

    adapter.attach("sess.one");
    let (before, request) = adapter.receive_until("requestRaised");
    assert_eq!(
        before.len(),
        1,
        "exactly one session event first: {before:?}"
    );
    assert_eq!(before[0]["type"], json!("sessionEvent"));
    assert_eq!(before[0]["revision"], json!(1));
    assert_eq!(before[0]["event"]["state"], json!("approval"));

    assert_eq!(request["sessionId"], json!("sess.one"));
    assert_eq!(request["sessionRevision"], json!(1));
    assert_eq!(request["requestId"], json!("req.approval.one"));
    assert_eq!(request["kind"], json!("approval"));
    assert_eq!(request["reportedRisk"], json!("low"));
    assert!(
        !request["action"]["description"]
            .as_str()
            .expect("description")
            .is_empty()
    );
    assert_digest(&request["action"]["digest"]);
    adapter.assert_nothing_pending();
}

#[test]
fn m2_1_r03_requests_mode_raises_an_input_request_on_the_second_session() {
    let mut adapter = Adapter::spawn("requests");
    adapter.open();
    adapter.attach("sess.two");
    let (before, request) = adapter.receive_until("requestRaised");
    assert_eq!(before.len(), 1);
    assert_eq!(before[0]["event"]["state"], json!("input"));
    assert_eq!(request["sessionId"], json!("sess.two"));
    assert_eq!(request["requestId"], json!("req.input.two"));
    assert_eq!(request["kind"], json!("input"));
    assert_eq!(request["sessionRevision"], json!(1));
    adapter.assert_nothing_pending();
}

#[test]
fn m2_1_r04_the_third_session_raises_nothing() {
    let mut adapter = Adapter::spawn("requests");
    adapter.open();
    adapter.attach("sess.three");
    let (before, _event) = adapter.receive_until("sessionEvent");
    assert!(before.is_empty());
    adapter.assert_nothing_pending();
}

#[test]
fn m2_1_r05_an_approval_operation_still_succeeds_in_requests_mode() {
    let mut adapter = Adapter::spawn("requests");
    adapter.open();
    adapter.attach("sess.one");
    let (_, request) = adapter.receive_until("requestRaised");
    adapter.send(
        "operation",
        json!({
            "operationId": "op.m2-1",
            "sessionId": "sess.one",
            "operation": {
                "kind": "approve",
                "requestId": request["requestId"],
                "requestRevision": 1
            }
        }),
    );
    assert_eq!(adapter.receive()["type"], json!("operationAccepted"));
    let result = adapter.receive();
    assert_eq!(result["type"], json!("operationResult"));
    assert_eq!(result["outcome"]["outcome"], json!("succeeded"));
    adapter.assert_nothing_pending();
}

#[test]
fn m2_1_r06_local_decision_mode_resolves_the_approval_on_its_own() {
    let mut adapter = Adapter::spawn("local-decision");
    adapter.open();
    adapter.attach("sess.one");
    let (_, request) = adapter.receive_until("requestRaised");
    let resolved = adapter.receive();
    assert_eq!(resolved["type"], json!("requestResolved"));
    assert_eq!(resolved["sessionId"], request["sessionId"]);
    assert_eq!(resolved["requestId"], request["requestId"]);
    assert_eq!(resolved["resolution"], json!("applied"));
    adapter.assert_nothing_pending();
}
