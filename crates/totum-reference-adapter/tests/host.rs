//! Prove di processo dell'host D6 con l'adapter di riferimento.
//!
//! Ogni prova avvia un processo reale del binario `totum-reference-adapter`
//! con una modalità deterministica, senza agenti, credenziali o rete. I
//! limiti di tempo coincidono con quelli dichiarati in AD-017.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use totum_contract::ids::{
    DiscoveryId, OperationId, ProductId, RequestId, SessionId, TechnicalSurfaceId,
};
use totum_contract::surface_c::{OperationBody, OperationOutcome, SessionEventKind, SessionState};
use totum_daemon::adapter_host::{
    AdapterHost, HostConfig, HostError, HostState, MAX_STDERR_BYTES, OperationResolution,
    SHUTDOWN_GRACE,
};

fn executable() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_totum-reference-adapter"))
}

fn config(mode: &str) -> HostConfig {
    let mut config = HostConfig::new(
        executable(),
        ProductId::new("reference").expect("prodotto sintetico"),
        TechnicalSurfaceId::new("synthetic").expect("superficie sintetica"),
    )
    .expect("configurazione dell'host");
    if mode != "normal" {
        config.arguments.push(mode.into());
    }
    config
}

fn start(mode: &str) -> AdapterHost {
    let mut host = AdapterHost::new(config(mode));
    host.start().expect("avvio dell'adapter di riferimento");
    host
}

fn session(value: &str) -> SessionId {
    value.parse().expect("identificatore di sessione")
}

fn discovery_id(value: &str) -> DiscoveryId {
    value.parse().expect("identificatore di discovery")
}

fn operation_id(value: &str) -> OperationId {
    value.parse().expect("identificatore di operazione")
}

fn reply(text: &str) -> OperationBody {
    OperationBody::Reply {
        request_id: RequestId::new("req.synthetic").expect("richiesta sintetica"),
        text: text.to_owned(),
    }
}

#[test]
fn c01_round_trip_discovers_attaches_delivers_events_and_detaches() {
    let mut host = start("normal");
    let result = host
        .discover(discovery_id("disc.one"))
        .expect("discovery riuscita");

    assert_eq!(result.runtimes.len(), 2);
    assert_eq!(result.projects.len(), 2);
    assert_eq!(result.sessions.len(), 3);
    let shared: Vec<_> = result
        .sessions
        .iter()
        .filter(|session| session.conversation.conversation_id.as_str() == "conv.shared")
        .collect();
    assert_eq!(shared.len(), 2, "due esecuzioni della stessa conversazione");
    assert_ne!(
        shared[0].execution.execution_id, shared[1].execution.execution_id,
        "le due esecuzioni restano distinte"
    );

    host.attach(&session("sess.one")).expect("attach");
    host.attach(&session("sess.one"))
        .expect("attach idempotente");
    let event = host
        .next_event(Duration::from_secs(1))
        .expect("evento dopo l'attach");
    assert_eq!(event.session_id, session("sess.one"));
    assert_eq!(event.revision, 1);

    host.detach(&session("sess.one")).expect("detach");
    assert!(matches!(
        host.next_event(Duration::from_millis(200)),
        Err(HostError::Timeout { .. })
    ));
    host.ping(17).expect("pong con lo stesso nonce");
    host.stop().expect("arresto cooperativo");
    assert_eq!(host.state(), HostState::Stopped);
}

#[test]
fn c01b_accepted_operation_reports_a_distinct_result() {
    let mut host = start("normal");
    host.discover(discovery_id("disc.one")).expect("discovery");
    host.attach(&session("sess.two")).expect("attach");
    let resolution = host
        .operation(
            &session("sess.two"),
            operation_id("op.one"),
            reply("synthetic reply"),
        )
        .expect("operazione inviata");
    assert_eq!(resolution, OperationResolution::Accepted);
    let outcome = host
        .operation_result(&operation_id("op.one"))
        .expect("esito");
    assert!(matches!(outcome, OperationOutcome::Succeeded { .. }));
    host.stop().expect("arresto");
}

#[test]
fn c02_incompatible_or_foreign_handshakes_are_refused_before_discovery() {
    let mut host = AdapterHost::new(config("incompatible-major"));
    assert!(matches!(host.start(), Err(HostError::Handshake(_))));
    assert_ne!(host.state(), HostState::Ready);

    let mut host = AdapterHost::new(config("foreign-product"));
    assert!(matches!(
        host.start(),
        Err(HostError::UnexpectedProduct { .. })
    ));
    assert_ne!(host.state(), HostState::Ready);
}

#[test]
fn c03_hostile_frames_are_refused_without_escaping_the_host() {
    for mode in ["garbage", "oversized", "truncated"] {
        let mut host = AdapterHost::new(config(mode));
        match host.start() {
            Err(HostError::Frame { .. }) => {}
            other => panic!("{mode}: atteso un rifiuto di cornice, trovato {other:?}"),
        }
    }
}

#[test]
fn c04_an_admin_surface_message_is_refused_on_the_adapter_channel() {
    let mut host = AdapterHost::new(config("admin-message"));
    assert!(matches!(
        host.start(),
        Err(HostError::UnexpectedMessage { .. })
    ));
}

#[test]
fn c05_missing_capability_and_unknown_result_are_refused() {
    let mut host = start("normal");
    host.discover(discovery_id("disc.one")).expect("discovery");
    host.attach(&session("sess.three")).expect("attach");
    assert!(matches!(
        host.operation(
            &session("sess.three"),
            operation_id("op.cap"),
            reply("must not be sent"),
        ),
        Err(HostError::UnsupportedCapability { .. })
    ));
    host.stop().expect("arresto");

    let mut host = start("unknown-operation-result");
    host.discover(discovery_id("disc.two")).expect("discovery");
    host.attach(&session("sess.one")).expect("attach");
    let resolution = host
        .operation(
            &session("sess.one"),
            operation_id("op.request"),
            OperationBody::Stop,
        )
        .expect("operazione inviata");
    assert_eq!(resolution, OperationResolution::Accepted);
    assert!(matches!(
        host.operation_result(&operation_id("op.request")),
        Err(HostError::UnknownOperationResult { .. })
    ));
}

#[test]
fn c06_unattached_unknown_and_regressive_events_quarantine_the_generation() {
    let mut host = start("event-before-attach");
    host.discover(discovery_id("disc.a")).expect("discovery");
    assert!(matches!(
        host.next_event(Duration::from_secs(1)),
        Err(HostError::EventForUnattachedSession { .. })
    ));
    assert_eq!(host.state(), HostState::Quarantined);

    let mut host = start("unknown-event");
    host.discover(discovery_id("disc.b")).expect("discovery");
    host.attach(&session("sess.one")).expect("attach");
    assert!(matches!(
        host.next_event(Duration::from_secs(1)),
        Err(HostError::EventForUnattachedSession { .. })
    ));
    assert_eq!(host.state(), HostState::Quarantined);

    let mut host = start("stale-revision");
    host.discover(discovery_id("disc.c")).expect("discovery");
    host.attach(&session("sess.one")).expect("attach");
    let event = host
        .next_event(Duration::from_secs(1))
        .expect("evento con revisione 2");
    assert_eq!(event.revision, 2);
    assert!(matches!(
        host.next_event(Duration::from_secs(1)),
        Err(HostError::RegressiveRevision { .. })
    ));
    assert_eq!(host.state(), HostState::Quarantined);
}

#[test]
fn c08_loss_after_acceptance_yields_an_unknown_outcome_and_no_retry() {
    let mut host = start("crash-after-ack");
    host.discover(discovery_id("disc.one")).expect("discovery");
    host.attach(&session("sess.two")).expect("attach");
    let resolution = host
        .operation(
            &session("sess.two"),
            operation_id("op.lost"),
            reply("accepted, then the process dies"),
        )
        .expect("accettazione");
    assert_eq!(resolution, OperationResolution::Accepted);
    assert!(matches!(
        host.operation_result(&operation_id("op.lost")),
        Err(HostError::OutcomeUnknown { .. })
    ));
}

#[test]
fn c09_stderr_flood_is_bounded_and_fails_before_the_hello_deadline() {
    let began = Instant::now();
    let mut host = AdapterHost::new(config("stderr-flood"));
    match host.start() {
        Err(HostError::StderrOverflow { .. }) => {}
        other => panic!("atteso StderrOverflow, trovato {other:?}"),
    }
    assert!(began.elapsed() < Duration::from_secs(3));
    assert!(host.stderr_bytes() > MAX_STDERR_BYTES);
    assert!(host.stderr_truncated());
}

#[test]
fn c10_repeated_crashes_quarantine_at_the_declared_limit() {
    let mut host = AdapterHost::new(config("crash-before-hello"));
    for attempt in 0..5 {
        assert!(host.start().is_err(), "tentativo {attempt} fallito");
    }
    assert_eq!(host.state(), HostState::Quarantined);
    assert!(matches!(host.start(), Err(HostError::Quarantined)));

    let mut host = start("ignore-shutdown");
    let began = Instant::now();
    host.stop().expect("arresto forzato dopo il rifiuto");
    assert!(began.elapsed() < SHUTDOWN_GRACE + Duration::from_secs(3));
    assert_eq!(host.state(), HostState::Stopped);
}

#[test]
fn c11_restart_creates_a_new_generation_with_a_clean_discovery() {
    let mut host = start("normal");
    let first_generation = host.generation();
    host.discover(discovery_id("disc.one")).expect("discovery");
    host.restart().expect("riavvio");
    assert_eq!(host.generation(), first_generation + 1);
    let result = host
        .discover(discovery_id("disc.two"))
        .expect("nuova discovery");
    assert_eq!(result.sessions.len(), 3);
    host.stop().expect("arresto");
}

#[test]
fn c07_content_the_contract_cannot_represent_never_becomes_a_remote_decision() {
    let mut host = start("unrepresented-event");
    host.discover(discovery_id("disc.one")).expect("discovery");
    host.attach(&session("sess.one")).expect("attach");
    let event = host
        .next_event(Duration::from_secs(2))
        .expect("evento con contenuto non rappresentabile");
    assert_eq!(event.revision, 1);
    assert!(matches!(
        event.event,
        SessionEventKind::Updated {
            state: SessionState::Approval,
            ..
        }
    ));
    assert!(
        matches!(
            host.operation_result(&operation_id("op.remote")),
            Err(HostError::UnknownOperationResult { .. })
        ),
        "nessuna decisione remota e' stata registrata"
    );
}

#[cfg(unix)]
fn process_with_marker(marker: &str) -> bool {
    let output = std::process::Command::new("ps")
        .args(["-ax", "-o", "command"])
        .output()
        .expect("elenco dei processi");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(|line| line.contains(marker))
}

#[test]
fn c12_stopping_the_daemon_during_a_live_connection_leaves_no_child() {
    let marker = format!("c12-marker-{}", std::process::id());
    let mut configured = config("normal");
    configured.arguments.push("normal".into());
    configured.arguments.push(marker.clone().into());
    let mut host = AdapterHost::new(configured);
    host.start().expect("avvio");
    host.discover(discovery_id("disc.one")).expect("discovery");
    host.attach(&session("sess.one")).expect("attach");
    host.next_event(Duration::from_secs(2))
        .expect("connessione attiva");
    #[cfg(unix)]
    assert!(process_with_marker(&marker), "il figlio era vivo");

    host.stop().expect("arresto durante la connessione");
    assert_eq!(host.state(), HostState::Stopped);
    #[cfg(unix)]
    assert!(!process_with_marker(&marker), "nessun processo residuo");
    assert!(matches!(host.ping(1), Err(HostError::NotRunning)));
    host.stop().expect("arresto idempotente");

    host.start().expect("nuova generazione");
    assert_eq!(host.generation(), 2);
    host.discover(discovery_id("disc.two"))
        .expect("discovery pulita dopo l'arresto");
    host.stop().expect("arresto finale");
}
