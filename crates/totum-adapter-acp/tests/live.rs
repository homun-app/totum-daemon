//! Prove dal vivo contro un agente ACP reale — Gemini CLI — in una radice
//! temporanea. Sono ignorate e le esegue a mano il proprietario.
//!
//! Leggono soltanto percorsi e opzioni dalle variabili d'ambiente; non
//! leggono, non stampano e non passano chiavi API né credenziali: l'agente
//! trova da sé, nel `HOME` che riceve, quelle che il proprietario ha già
//! salvato.
//!
//! - `TOTUM_ACP_AGENT` (obbligatoria): eseguibile dell'agente, con percorso
//!   assoluto (`gemini` oppure `node`);
//! - `TOTUM_ACP_AGENT_ARGS`: argomenti dell'agente, separati da spazi, prima
//!   di quelli del profilo (per `node`: il percorso di `gemini.js`);
//! - `TOTUM_ACP_OBSERVE_ROOT` (obbligatoria): radice osservata, una directory
//!   temporanea;
//! - `TOTUM_ACP_HOME`: `HOME` del figlio;
//! - `TOTUM_ACP_PATH`: `PATH` del figlio (a `gemini` serve la directory di
//!   `node`);
//! - `TOTUM_ACP_PROMPT`: se impostata, la prima prova risponde con questo
//!   testo al primo input; per la seconda, l'avvio di una sessione (N4), è
//!   obbligatoria ed è il primo prompt della sessione nuova. Le approvazioni
//!   si decidono secondo `TOTUM_ACP_DECISION` (`approve` oppure `reject`,
//!   predefinito `reject`).
//!
//! `live_acp_session_start` (N4, AD-059) avvia una sessione nuova con un
//! `sessionStart` sul canale dell'adapter, con `cwd` nella radice osservata —
//! che deve essere una cartella temporanea —, ne attende l'esito e, se la
//! sessione nasce, la collega e ne segue il turno come la prima prova.

use std::io::BufReader;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use totum_contract::ids::{OperationId, ProjectId};
use totum_contract::message::{AdapterMessage, Body, Message};
use totum_contract::surface_b::RequestKind;
use totum_contract::surface_c::{
    Attach, DiscoveryResult, OperationAccepted, OperationBody, OperationOutcome, OperationRejected,
    RequestRaised, SessionStart, SessionStartOutcome, SessionStartResult,
};

struct Harness {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<AdapterMessage>,
    next: u64,
}

impl Harness {
    /// Avvia l'adapter; `None` se l'ambiente non dichiara un agente reale.
    fn start() -> Option<Self> {
        let agent = std::env::var("TOTUM_ACP_AGENT").ok()?;
        let root = std::env::var("TOTUM_ACP_OBSERVE_ROOT").ok()?;
        let mut command = Command::new(env!("CARGO_BIN_EXE_totum-adapter-acp"));
        command.args([
            "--profile",
            "gemini",
            "--agent",
            &agent,
            "--observe-root",
            &root,
        ]);
        if let Ok(args) = std::env::var("TOTUM_ACP_AGENT_ARGS") {
            for value in args.split_whitespace() {
                command.args(["--agent-arg", value]);
            }
        }
        if let Some(home) = std::env::var_os("TOTUM_ACP_HOME") {
            command.arg("--home").arg(home);
        }
        if let Some(path) = std::env::var_os("TOTUM_ACP_PATH") {
            command.arg("--path").arg(path);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("l'adapter parte");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            while let Ok(frame) = totum_contract::frame::read_frame(&mut reader) {
                let message = totum_contract::decode(&frame).expect("messaggio del contratto");
                let Body::Adapter(adapter_message) = message.body else {
                    break;
                };
                if tx.send(adapter_message).is_err() {
                    break;
                }
            }
        });
        Some(Self {
            child,
            stdin,
            rx,
            next: 0,
        })
    }

    fn send(&mut self, body: AdapterMessage) {
        self.next += 1;
        let id = totum_contract::ids::MessageId::new(format!("live-{}", self.next)).expect("id");
        let message = Message {
            envelope: totum_contract::envelope::Envelope::new(
                totum_contract::envelope::ApiSurface::Adapter,
                totum_contract::version::ADAPTER_SURFACE_VERSION,
                id,
                body.message_type(),
            ),
            body: Body::Adapter(body),
        };
        let document = totum_contract::encode(&message).expect("codificabile");
        totum_contract::frame::write_frame(&mut self.stdin, document.as_bytes())
            .expect("scrittura");
    }

    fn recv(&mut self, timeout: Duration) -> Option<AdapterMessage> {
        self.rx.recv_timeout(timeout).ok()
    }

    fn wait_for(
        &mut self,
        timeout: Duration,
        mut pick: impl FnMut(&AdapterMessage) -> bool,
    ) -> Option<AdapterMessage> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let message = self.recv(remaining)?;
            if pick(&message) {
                return Some(message);
            }
            // Ciò che non si attendeva si racconta, senza contenuto.
            match &message {
                AdapterMessage::SessionEvent(event) => eprintln!("evento: {event:?}"),
                AdapterMessage::Health(health) => eprintln!("salute: {health:?}"),
                AdapterMessage::RequestResolved(resolved) => eprintln!("chiusura: {resolved:?}"),
                AdapterMessage::OperationResult(result) => eprintln!("esito: {:?}", result.outcome),
                _ => {}
            }
        }
        None
    }

    /// Invia un avvio di sessione e attende l'accettazione o il rifiuto
    /// dell'adapter (N4), entro i due secondi che l'hub concede.
    fn session_start(
        &mut self,
        cwd: &str,
        prompt: &str,
    ) -> Result<OperationAccepted, OperationRejected> {
        let operation_id = OperationId::new("totum.op.live-start-1").expect("id");
        self.send(AdapterMessage::SessionStart(SessionStart {
            operation_id: operation_id.clone(),
            // Un identificativo dell'elenco locale: la prova non ha un elenco,
            // e l'adapter non lo verifica.
            project_id: ProjectId::new("prj.livesession00001").expect("id"),
            cwd: cwd.to_owned(),
            prompt: prompt.to_owned(),
            expires_at_unix_ms: None,
        }));
        self.wait_for(Duration::from_secs(5), |message| {
            matches!(message, AdapterMessage::OperationAccepted(accepted) if accepted.operation_id == operation_id)
                || matches!(message, AdapterMessage::OperationRejected(rejected) if rejected.operation_id == operation_id)
        })
        .map(|message| match message {
            AdapterMessage::OperationAccepted(accepted) => Ok(accepted),
            AdapterMessage::OperationRejected(rejected) => Err(rejected),
            _ => unreachable!(),
        })
        .unwrap_or_else(|| panic!("l'avvio non ha avuto accettazione né rifiuto"))
    }

    /// Invia un'operazione e ne restituisce l'esito.
    fn operate(
        &mut self,
        label: &str,
        session: &totum_contract::ids::SessionId,
        body: OperationBody,
    ) -> OperationOutcome {
        let operation_id =
            totum_contract::ids::OperationId::new(format!("live-op-{label}")).expect("id");
        self.send(AdapterMessage::Operation(
            totum_contract::surface_c::Operation {
                operation_id: operation_id.clone(),
                session_id: session.clone(),
                expires_at_unix_ms: None,
                operation: body,
            },
        ));
        self.wait_for(Duration::from_secs(5), |message| {
            matches!(message, AdapterMessage::OperationResult(result) if result.operation_id == operation_id)
                || matches!(message, AdapterMessage::OperationRejected(rejected) if rejected.operation_id == operation_id)
        })
        .map(|message| match message {
            AdapterMessage::OperationResult(result) => result.outcome,
            AdapterMessage::OperationRejected(rejected) => {
                panic!("operazione {label} rifiutata: {}", rejected.error)
            }
            _ => unreachable!(),
        })
        .unwrap_or_else(|| panic!("operazione {label} senza esito"))
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
#[ignore = "richiede un agente ACP reale (Gemini CLI) in variabili d'ambiente"]
fn live_acp_discovery_and_turn() {
    let Some(mut harness) = Harness::start() else {
        eprintln!("prova dal vivo saltata: variabili d'ambiente assenti");
        return;
    };
    let Some(AdapterMessage::AdapterHello(hello)) = harness.recv(Duration::from_secs(10)) else {
        panic!("adapterHello mancante");
    };
    eprintln!(
        "hello: prodotto {} superficie {} capacità {:?}",
        hello.product_id,
        hello.technical_surface_id,
        hello
            .declared_capabilities
            .iter()
            .map(|capability| capability.as_str())
            .collect::<Vec<_>>()
    );
    let hub_hello = totum_contract::surface_c::negotiate_adapter_handshake(
        &hello,
        totum_contract::version::ADAPTER_SUPPORTED_RANGE,
    )
    .expect("hub hello");
    harness.send(AdapterMessage::HubHello(hub_hello));

    harness.send(AdapterMessage::Discover(
        totum_contract::surface_c::Discover {
            discovery_id: totum_contract::ids::DiscoveryId::new("live-d1").expect("id"),
        },
    ));
    let discovery = harness
        .wait_for(Duration::from_secs(20), |message| {
            matches!(message, AdapterMessage::DiscoveryResult(_))
        })
        .expect("discovery result");
    let AdapterMessage::DiscoveryResult(DiscoveryResult {
        runtimes,
        projects,
        sessions,
        ..
    }) = discovery
    else {
        unreachable!()
    };
    for runtime in &runtimes {
        eprintln!(
            "runtime {} versione {} stato {:?} capacità {:?}",
            runtime.runtime_id,
            runtime.runtime_version,
            runtime.state,
            runtime
                .declared_capabilities
                .iter()
                .map(|capability| capability.as_str())
                .collect::<Vec<_>>()
        );
    }
    eprintln!(
        "discovery: {} progetti, {} sessioni",
        projects.len(),
        sessions.len()
    );
    for session in &sessions {
        eprintln!(
            "sessione {} stato {:?} modalità {:?} capacità {:?}",
            session.session_id,
            session.state,
            session.mode,
            session
                .declared_capabilities
                .iter()
                .map(|capability| capability.as_str())
                .collect::<Vec<_>>()
        );
    }
    if sessions.is_empty() {
        // Un agente che non annuncia `session/list` (Gemini CLI oggi) non ha
        // sessioni da scoprire: la discovery vuota è l'esito atteso.
        eprintln!("nessuna sessione: la prova termina alla discovery");
        return;
    }

    let session = sessions[0].session_id.clone();
    harness.send(AdapterMessage::Attach(totum_contract::surface_c::Attach {
        session_id: session.clone(),
    }));
    let Some(AdapterMessage::RequestRaised(input)) =
        harness.wait_for(Duration::from_secs(15), |message| {
            matches!(message, AdapterMessage::RequestRaised(raised)
            if raised.session_id == session && raised.kind == RequestKind::Input)
        })
    else {
        eprintln!("nessuna richiesta di input: la prova termina al collegamento");
        return;
    };
    let prompt = std::env::var("TOTUM_ACP_PROMPT").unwrap_or_default();
    if prompt.is_empty() {
        eprintln!("richiesta di input arrivata: {}", input.action.description);
        return;
    }
    let outcome = harness.operate(
        "reply",
        &session,
        OperationBody::Reply {
            request_id: input.request_id.clone(),
            text: prompt,
        },
    );
    eprintln!("risposta all'input: {outcome:?}");

    // Le approvazioni del turno si decidono come chiede il proprietario; il
    // rifiuto è il predefinito, perché un'approvazione esegue davvero lo
    // strumento sulla macchina.
    let approve = std::env::var("TOTUM_ACP_DECISION").is_ok_and(|value| value == "approve");
    let deadline = Instant::now() + Duration::from_secs(180);
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let Some(message) = harness.recv(remaining) else {
            break;
        };
        match message {
            AdapterMessage::RequestRaised(raised) if raised.kind == RequestKind::Approval => {
                let RequestRaised {
                    request_id,
                    reported_risk,
                    action,
                    ..
                } = raised;
                eprintln!(
                    "approvazione: {} rischio {:?}",
                    action.description, reported_risk
                );
                let body = if approve {
                    OperationBody::Approve {
                        request_id,
                        request_revision: 1,
                    }
                } else {
                    OperationBody::Reject {
                        request_id,
                        request_revision: 1,
                        reason: None,
                    }
                };
                eprintln!(
                    "decisione: {:?}",
                    harness.operate("decision", &session, body)
                );
            }
            AdapterMessage::SessionEvent(event) => {
                eprintln!("stato: {:?}", event.event);
            }
            other => eprintln!("altro: {other:?}"),
        }
    }
}

/// Avvio di una sessione dal canale dell'adapter (N4, AD-059), con Gemini CLI
/// reale: `session/new`, il primo prompt, l'esito, poi il turno.
#[test]
#[ignore = "richiede un agente ACP reale (Gemini CLI), una radice temporanea e TOTUM_ACP_PROMPT"]
fn live_acp_session_start() {
    let Some(mut harness) = Harness::start() else {
        eprintln!("prova dal vivo saltata: variabili d'ambiente assenti");
        return;
    };
    let Ok(root) = std::env::var("TOTUM_ACP_OBSERVE_ROOT") else {
        unreachable!("richiesta da Harness::start")
    };
    let Ok(prompt) = std::env::var("TOTUM_ACP_PROMPT") else {
        eprintln!("prova dal vivo saltata: manca TOTUM_ACP_PROMPT, il primo prompt");
        return;
    };
    let Some(AdapterMessage::AdapterHello(hello)) = harness.recv(Duration::from_secs(10)) else {
        panic!("adapterHello mancato");
    };
    let hub_hello = totum_contract::surface_c::negotiate_adapter_handshake(
        &hello,
        totum_contract::version::ADAPTER_SUPPORTED_RANGE,
    )
    .expect("hub hello");
    harness.send(AdapterMessage::HubHello(hub_hello));
    // L'agente vero può impiegare qualche secondo a rispondere a
    // `initialize`: l'avvio passa soltanto quando il runtime dichiara
    // `startTask`, quindi si ripete la discovery finché non lo dichiara.
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut attempt = 0;
    loop {
        attempt += 1;
        harness.send(AdapterMessage::Discover(
            totum_contract::surface_c::Discover {
                discovery_id: totum_contract::ids::DiscoveryId::new(format!(
                    "live-start-d{attempt}"
                ))
                .expect("id"),
            },
        ));
        let discovery = harness
            .wait_for(Duration::from_secs(20), |message| {
                matches!(message, AdapterMessage::DiscoveryResult(_))
            })
            .unwrap_or_else(|| panic!("discovery result {} mancato", attempt));
        let AdapterMessage::DiscoveryResult(DiscoveryResult { runtimes, .. }) = discovery else {
            unreachable!()
        };
        let mut ready = false;
        for runtime in &runtimes {
            let starts = runtime
                .declared_capabilities
                .iter()
                .any(|capability| capability.as_str() == "startTask");
            ready |= starts;
            eprintln!(
                "runtime {} stato {:?}: {}avvia sessioni",
                runtime.runtime_id,
                runtime.state,
                if starts { "" } else { "non " }
            );
        }
        if ready || Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_secs(1));
    }

    // L'avvio: accettazione entro due secondi, poi l'esito senza attesa
    // dell'hub. Il prompt non si stampa.
    let accepted = harness.session_start(&root, &prompt);
    let accepted = match accepted {
        Ok(accepted) => accepted,
        Err(rejected) => panic!("avvio rifiutato: {}", rejected.error),
    };
    eprintln!("avvio accettato: {}", accepted.operation_id);
    let result = harness
        .wait_for(Duration::from_secs(40), |message| {
            matches!(message, AdapterMessage::SessionStartResult(_))
        })
        .expect("sessionStartResult mancato");
    let AdapterMessage::SessionStartResult(SessionStartResult {
        operation_id,
        outcome,
        session,
    }) = result
    else {
        unreachable!()
    };
    match &outcome {
        SessionStartOutcome::Started => eprintln!("esito: started"),
        SessionStartOutcome::Failed { error } => eprintln!("esito: failed, {error}"),
        SessionStartOutcome::OutcomeUnknown { reason } => {
            eprintln!("esito: outcomeUnknown, {reason:?}")
        }
    }
    let Some(session) = session else {
        eprintln!("nessuna sessione dichiarata dall'esito {operation_id}");
        return;
    };
    let session_id = session.session_id.clone();
    eprintln!(
        "sessione nata: progetto {} modalità {:?} stato {:?}",
        session.project_id, session.mode, session.state
    );
    harness.send(AdapterMessage::Attach(Attach {
        session_id: session_id.clone(),
    }));

    // Il turno della sessione nuova: le approvazioni si decidono come chiede
    // il proprietario; il rifiuto è il predefinito, perché un'approvazione
    // esegue davvero lo strumento sulla macchina.
    let approve = std::env::var("TOTUM_ACP_DECISION").is_ok_and(|value| value == "approve");
    let deadline = Instant::now() + Duration::from_secs(180);
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let Some(message) = harness.recv(remaining) else {
            break;
        };
        match message {
            AdapterMessage::RequestRaised(raised) if raised.kind == RequestKind::Approval => {
                let RequestRaised {
                    request_id, action, ..
                } = raised;
                eprintln!("approvazione: {}", action.description);
                let body = if approve {
                    OperationBody::Approve {
                        request_id,
                        request_revision: 1,
                    }
                } else {
                    OperationBody::Reject {
                        request_id,
                        request_revision: 1,
                        reason: None,
                    }
                };
                eprintln!(
                    "decisione: {:?}",
                    harness.operate("decision-born", &session_id, body)
                );
            }
            AdapterMessage::SessionEvent(event) => eprintln!("stato: {:?}", event.event),
            AdapterMessage::RequestRaised(raised) => {
                eprintln!("richiesta: {:?}", raised.kind)
            }
            other => eprintln!("altro: {other:?}"),
        }
    }
}
