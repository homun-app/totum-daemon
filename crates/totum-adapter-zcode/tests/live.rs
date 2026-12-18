//! Prova dal vivo contro ZCode app-server in un ambiente temporaneo.
//!
//! Richiede credenziali e un `HOME` ZCode usa-e-getta in variabili d'ambiente;
//! non legge né stampa credenziali, chiavi o configurazioni del provider.

use std::io::BufReader;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use totum_contract::Message;
use totum_contract::envelope::{ApiSurface, Envelope};
use totum_contract::frame::{read_frame, write_frame};
use totum_contract::ids::{CorrelationId, DiscoveryId, MessageId, OperationId, SessionId};
use totum_contract::message::{AdapterMessage, Body};
use totum_contract::surface_c::{
    Attach, Discover, DiscoveryResult, HubHello, Operation, OperationBody, OperationOutcome,
    OperationResult, RequestRaised,
};
use totum_contract::version::{ADAPTER_SUPPORTED_RANGE, ADAPTER_SURFACE_VERSION, Version};

struct Harness {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Message>,
    next: u64,
    seen_requests: Vec<RequestRaised>,
}

impl Harness {
    fn start() -> Option<Self> {
        let node = std::env::var("TOTUM_ZCODE_NODE").ok()?;
        let entry = std::env::var("TOTUM_ZCODE_ENTRY").ok()?;
        let root = std::env::var("TOTUM_ZCODE_OBSERVE_ROOT").ok()?;
        let home = std::env::var("TOTUM_ZCODE_HOME").ok()?;
        let credentials = std::env::var("TOTUM_ZCODE_CREDENTIALS").ok()?;
        let builtin = std::env::var("TOTUM_ZCODE_BUILTIN_PROVIDER").ok()?;
        let personal = std::env::var("TOTUM_ZCODE_PERSONAL_PROVIDER").ok()?;
        let mut child = Command::new(env!("CARGO_BIN_EXE_totum-adapter-zcode"))
            .arg("--node")
            .arg(node)
            .arg("--zcode")
            .arg(entry)
            .arg("--observe-root")
            .arg(root)
            .arg("--home")
            .arg(home)
            .arg("--credentials")
            .arg(credentials)
            .arg("--builtin-provider")
            .arg(builtin)
            .arg("--personal-provider")
            .arg(personal)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("adapter starts");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            while let Ok(frame) = read_frame(&mut reader) {
                let message = totum_contract::decode(&frame).expect("contract message");
                if tx.send(message).is_err() {
                    break;
                }
            }
        });
        Some(Self {
            child,
            stdin,
            rx,
            next: 0,
            seen_requests: Vec::new(),
        })
    }

    fn send(&mut self, body: AdapterMessage) {
        self.next += 1;
        let id = MessageId::new(format!("live-{}", self.next)).expect("id");
        let message = Message {
            envelope: Envelope::new(
                ApiSurface::Adapter,
                ADAPTER_SURFACE_VERSION,
                id,
                body.message_type(),
            ),
            body: Body::Adapter(body),
        };
        let document = totum_contract::encode(&message).expect("encode");
        write_frame(&mut self.stdin, document.as_bytes()).expect("write");
    }

    fn wait_operation_result(
        &mut self,
        operation_id: &OperationId,
        timeout: Duration,
    ) -> OperationResult {
        let deadline = Instant::now() + timeout;
        let mut accepted = false;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "operation result missing");
            let Some(message) = self.recv(remaining) else {
                panic!("operation result missing");
            };
            match message {
                AdapterMessage::OperationAccepted(a) if &a.operation_id == operation_id => {
                    accepted = true;
                }
                AdapterMessage::OperationResult(r) if &r.operation_id == operation_id => {
                    assert!(accepted, "operationResult before operationAccepted");
                    return r;
                }
                AdapterMessage::RequestRaised(raised) => {
                    eprintln!(
                        "request raised: kind={:?} description={:?}",
                        raised.kind, raised.action.description
                    );
                    self.seen_requests.push(raised);
                }
                _ => {}
            }
        }
    }

    fn recv(&mut self, timeout: Duration) -> Option<AdapterMessage> {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            match self.rx.recv_timeout(remaining) {
                Ok(message) => {
                    if let Body::Adapter(adapter) = message.body {
                        return Some(adapter);
                    }
                }
                Err(_) => return None,
            }
        }
    }

    fn wait_for<F>(&mut self, timeout: Duration, mut pick: F) -> Option<AdapterMessage>
    where
        F: FnMut(&AdapterMessage) -> bool,
    {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let message = self.recv(remaining)?;
            if pick(&message) {
                return Some(message);
            }
            if let AdapterMessage::RequestRaised(raised) = &message {
                eprintln!(
                    "request raised: kind={:?} description={:?} risk={:?}",
                    raised.kind, raised.action.description, raised.reported_risk
                );
                self.seen_requests.push(raised.clone());
            }
        }
        None
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
#[ignore = "richiede un ambiente ZCode reale in variabili d'ambiente"]
fn live_zcode_discovery_reply_and_approval() {
    let Some(mut harness) = Harness::start() else {
        eprintln!("skipping live test: ZCode environment variables not set");
        return;
    };
    let Some(AdapterMessage::AdapterHello(hello)) = harness.recv(Duration::from_secs(10)) else {
        panic!("adapterHello missing");
    };
    assert_eq!(hello.product_id.as_str(), "zcode");
    assert_eq!(hello.technical_surface_id.as_str(), "app-server");
    harness.send(AdapterMessage::HubHello(HubHello {
        selected_version: Version::new(1, 0),
        hub_supported: ADAPTER_SUPPORTED_RANGE,
        recognized_capabilities: hello.declared_capabilities.clone(),
    }));

    harness.send(AdapterMessage::Discover(Discover {
        discovery_id: DiscoveryId::new("live-d1").expect("id"),
    }));
    let discovery = harness
        .wait_for(Duration::from_secs(20), |message| {
            matches!(message, AdapterMessage::DiscoveryResult(_))
        })
        .expect("discovery result");
    let AdapterMessage::DiscoveryResult(DiscoveryResult {
        sessions, projects, ..
    }) = discovery
    else {
        unreachable!();
    };
    eprintln!(
        "discovered {} sessions in {} projects",
        sessions.len(),
        projects.len()
    );
    assert!(!sessions.is_empty(), "expected at least one ZCode session");
    let session_id: SessionId = sessions[0].session_id.clone();
    harness.send(AdapterMessage::Attach(Attach {
        session_id: session_id.clone(),
    }));

    let prompt = std::env::var("TOTUM_ZCODE_PROMPT").unwrap_or_default();
    if prompt.is_empty() {
        // Only discovery/attach check.
        let raised = harness
            .wait_for(Duration::from_secs(10), |message| {
                matches!(
                    message,
                    AdapterMessage::RequestRaised(_) | AdapterMessage::SessionEvent(_)
                )
            })
            .expect("attach event or input request");
        eprintln!("attach produced {raised:?}");
        return;
    }

    // Wait for the synthetic input request on this session, then reply with
    // the prompt. The session may first emit its attach state event.
    let deadline = Instant::now() + Duration::from_secs(10);
    let input_request = loop {
        if let Some(found) = harness.seen_requests.iter().find(|request| {
            request.session_id == session_id
                && request.kind == totum_contract::surface_b::RequestKind::Input
        }) {
            break found.clone();
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "no synthetic input request");
        let Some(message) = harness.recv(remaining) else {
            panic!("no synthetic input request");
        };
        if let AdapterMessage::RequestRaised(raised) = &message {
            eprintln!(
                "request raised: kind={:?} description={:?}",
                raised.kind, raised.action.description
            );
            harness.seen_requests.push(raised.clone());
        }
    };
    let operation_id = OperationId::new("live-op-reply").expect("op");
    harness.send(AdapterMessage::Operation(Operation {
        operation_id: operation_id.clone(),
        session_id: session_id.clone(),
        expires_at_unix_ms: None,
        operation: OperationBody::Reply {
            request_id: input_request.request_id.clone(),
            text: prompt,
        },
    }));
    let result = harness.wait_operation_result(&operation_id, Duration::from_secs(5));
    eprintln!("reply result: {result:?}");

    // Now wait for a permission request raised by the running turn.
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut approvals_checked = 0;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "expected a permission request");
        let approval = {
            let mut found = None;
            // Check already seen requests first (excluding the synthetic one).
            for (index, request) in harness.seen_requests.iter().enumerate() {
                if request.kind == totum_contract::surface_b::RequestKind::Approval
                    && request.session_id == session_id
                    && index >= approvals_checked
                {
                    approvals_checked = index + 1;
                    found = Some(request.clone());
                    break;
                }
            }
            found
        };
        if let Some(approval) = approval {
            eprintln!("approval: {:?}", approval.action.description);
            let approve_id =
                OperationId::new(format!("live-op-approve-{approvals_checked}")).expect("op");
            harness.send(AdapterMessage::Operation(Operation {
                operation_id: approve_id.clone(),
                session_id: session_id.clone(),
                expires_at_unix_ms: None,
                operation: OperationBody::Approve {
                    request_id: approval.request_id.clone(),
                    request_revision: 1,
                },
            }));
            let result = harness.wait_operation_result(&approve_id, Duration::from_secs(5));
            eprintln!("approval result: {result:?}");
            // After the first approval, wait a bit for the file to appear and
            // break; the test prompt creates a marker file.
            let marker = std::env::var("TOTUM_ZCODE_EXPECT_FILE").ok();
            if let Some(marker) = marker {
                let deadline = Instant::now() + Duration::from_secs(20);
                while !std::path::Path::new(&marker).exists() && Instant::now() < deadline {
                    // Keep draining messages so permission.resolved and new
                    // requests are processed.
                    if let Some(AdapterMessage::RequestRaised(raised)) =
                        harness.recv(Duration::from_millis(200))
                    {
                        eprintln!("extra request: {:?}", raised.action.description);
                        harness.seen_requests.push(raised.clone());
                    }
                }
                assert!(
                    std::path::Path::new(&marker).exists(),
                    "expected marker file {marker}"
                );
            }
            break;
        }
        if let Some(message) = harness.recv(remaining.min(Duration::from_secs(2))) {
            if let AdapterMessage::RequestRaised(raised) = &message {
                eprintln!(
                    "request raised: kind={:?} description={:?}",
                    raised.kind, raised.action.description
                );
                harness.seen_requests.push(raised.clone());
            }
            if let AdapterMessage::OperationResult(OperationResult {
                outcome: OperationOutcome::Failed { error },
                ..
            }) = &message
            {
                eprintln!("operation failed: {error:?}");
            }
        }
    }
    let _ = CorrelationId::new("x");
}
