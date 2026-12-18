//! Fixture sintetiche delle superfici A, B e C: i test verificano i valori
//! decodificati, gli errori strutturati e l'assenza di panici sugli input
//! esterni malformati.

use std::path::{Path, PathBuf};

use totum_contract::{
    ADAPTER_SUPPORTED_RANGE, ActionDigest, AdapterMessage, AdminMessage, ApiSurface, Body,
    CommandBody, CommandLookupOutcome, CommandState, CompletionReason, ControllerMessage,
    CorrelationId, DecodeError, EncodeError, ErrorCode, Fingerprint, IdentityState,
    MAX_MESSAGE_BYTES, Message, MessageId, MessageType, OperationBody, OperationOutcome,
    ProtocolRange, RequestId, RequestKind, RequestState, ResyncReason, RiskBasis, RiskClass,
    SessionEventKind, SessionMode, SessionState, StreamCursor, UnknownOutcomeReason,
    ValidationError, Version, decode, encode,
};

const FINGERPRINT: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

const DIGEST: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

const VALID_FIXTURES: [&str; 53] = [
    "valid/admin-get-status.json",
    "valid/admin-status-report.json",
    "valid/admin-get-hub-identity.json",
    "valid/admin-hub-identity-not-initialized.json",
    "valid/admin-shutdown.json",
    "valid/admin-shutdown-accepted.json",
    "valid/admin-read-log.json",
    "valid/admin-log-records.json",
    "valid/admin-log-error.json",
    "valid/admin-status-report-log.json",
    "valid/adapter-hello.json",
    "valid/hub-hello.json",
    "valid/discover.json",
    "valid/discovery-result.json",
    "valid/discovery-hint.json",
    "valid/attach.json",
    "valid/detach.json",
    "valid/session-event.json",
    "valid/operation-approve.json",
    "valid/operation-accepted.json",
    "valid/operation-rejected.json",
    "valid/operation-result-succeeded.json",
    "valid/operation-result-outcome-unknown.json",
    "valid/health.json",
    "valid/ping.json",
    "valid/pong.json",
    "valid/shutdown.json",
    "valid/error.json",
    "valid/session-update.json",
    "valid/session-update-ended.json",
    "valid/request-update.json",
    "valid/command-submit.json",
    "valid/command-receipt.json",
    "valid/command-receipt-rejected-confirmation-required.json",
    "valid/command-receipt-rejected-permission-denied.json",
    "valid/command-lookup.json",
    "valid/command-lookup-result.json",
    "valid/stream-open.json",
    "valid/stream-open-fresh.json",
    "valid/stream-snapshot.json",
    "valid/stream-snapshot-part.json",
    "valid/stream-resumed.json",
    "valid/resync-required.json",
    "valid/stream-delivery.json",
    "valid/heartbeat.json",
    "valid/start-session.json",
    "valid/list-projects.json",
    "valid/project-list.json",
    "valid/session-start.json",
    "valid/session-start-result-started.json",
    "valid/session-start-result-failed.json",
    "valid/session-start-result-outcome-unknown.json",
    "valid/command-receipt-start-session.json",
];

fn fixture_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(relative)
}

fn fixture_bytes(relative: &str) -> Vec<u8> {
    std::fs::read(fixture_path(relative))
        .unwrap_or_else(|error| panic!("cannot read fixture {relative}: {error}"))
}

fn decode_fixture(relative: &str) -> Message {
    decode(&fixture_bytes(relative))
        .unwrap_or_else(|error| panic!("fixture {relative} must decode: {error}"))
}

fn decode_error(relative: &str) -> DecodeError {
    match decode(&fixture_bytes(relative)) {
        Ok(message) => panic!("fixture {relative} must be refused, decoded {message:?}"),
        Err(error) => error,
    }
}

fn admin(message: &Message) -> &AdminMessage {
    match &message.body {
        Body::Admin(admin) => admin,
        Body::Controller(body) => {
            panic!("expected an admin body, found a controller one: {body:?}")
        }
        Body::Adapter(body) => panic!("expected an admin body, found an adapter one: {body:?}"),
    }
}

fn adapter(message: &Message) -> &AdapterMessage {
    match &message.body {
        Body::Adapter(adapter) => adapter,
        Body::Admin(body) => panic!("expected an adapter body, found an admin one: {body:?}"),
        Body::Controller(body) => {
            panic!("expected an adapter body, found a controller one: {body:?}")
        }
    }
}

fn controller(message: &Message) -> &ControllerMessage {
    match &message.body {
        Body::Controller(controller) => controller,
        Body::Admin(body) => panic!("expected a controller body, found an admin one: {body:?}"),
        Body::Adapter(body) => panic!("expected a controller body, found an adapter one: {body:?}"),
    }
}

fn identifier(value: &str) -> MessageId {
    MessageId::new(value).expect("synthetic fixture identifier must be valid")
}

#[test]
fn admin_fixtures_decode_with_expected_values() {
    let message = decode_fixture("valid/admin-get-status.json");
    assert_eq!(message.envelope.surface, ApiSurface::Admin);
    assert_eq!(message.envelope.version, Version::new(1, 0));
    assert_eq!(
        message.envelope.message_id,
        identifier("fixture-admin-request")
    );
    assert_eq!(message.envelope.message_type, MessageType::GetStatus);
    assert_eq!(message.envelope.correlation_id, None);
    assert!(matches!(admin(&message), AdminMessage::GetStatus(_)));

    let message = decode_fixture("valid/admin-status-report.json");
    assert_eq!(
        message
            .envelope
            .correlation_id
            .as_ref()
            .map(CorrelationId::as_str),
        Some("fixture-admin-request")
    );
    match admin(&message) {
        AdminMessage::StatusReport(report) => {
            assert_eq!(report.hub_version, "0.1.0");
            assert_eq!(
                report.identity,
                IdentityState::Present {
                    fingerprint: Fingerprint::new(FINGERPRINT).expect("fixture fingerprint")
                }
            );
        }
        other => panic!("expected a status report, found {other:?}"),
    }

    let message = decode_fixture("valid/admin-get-hub-identity.json");
    assert!(matches!(admin(&message), AdminMessage::GetHubIdentity(_)));

    let message = decode_fixture("valid/admin-hub-identity-not-initialized.json");
    match admin(&message) {
        AdminMessage::HubIdentityReport(report) => {
            assert_eq!(report.identity, IdentityState::NotInitialized);
        }
        other => panic!("expected a hub identity report, found {other:?}"),
    }
}

#[test]
fn adapter_handshake_fixtures_decode_with_expected_values() {
    let message = decode_fixture("valid/adapter-hello.json");
    assert_eq!(message.envelope.surface, ApiSurface::Adapter);
    match adapter(&message) {
        AdapterMessage::AdapterHello(hello) => {
            assert_eq!(hello.adapter_instance_id.as_str(), "adapter-1");
            assert_eq!(hello.product_id.as_str(), "example-product");
            assert_eq!(hello.technical_surface_id.as_str(), "example-surface");
            assert_eq!(hello.adapter_version, "0.3.0");
            assert_eq!(
                hello.supported_protocol,
                ProtocolRange::new(Version::new(1, 0), Version::new(1, 0))
            );
            assert_eq!(hello.declared_capabilities.len(), 8);
            let future = &hello.declared_capabilities[7];
            assert_eq!(future.as_str(), "futureCapability");
            assert!(!future.is_known());
        }
        other => panic!("expected an adapter hello, found {other:?}"),
    }

    let message = decode_fixture("valid/hub-hello.json");
    match adapter(&message) {
        AdapterMessage::HubHello(hello) => {
            assert_eq!(hello.selected_version, Version::new(1, 0));
            assert_eq!(
                hello.hub_supported,
                ProtocolRange::new(Version::new(1, 0), Version::new(1, 0))
            );
            assert_eq!(hello.recognized_capabilities.len(), 7);
        }
        other => panic!("expected a hub hello, found {other:?}"),
    }
}

#[test]
fn discovery_and_attachment_fixtures_decode_with_expected_values() {
    let message = decode_fixture("valid/discover.json");
    match adapter(&message) {
        AdapterMessage::Discover(discover) => {
            assert_eq!(discover.discovery_id.as_str(), "discovery-1");
        }
        other => panic!("expected a discover, found {other:?}"),
    }

    let message = decode_fixture("valid/discovery-result.json");
    match adapter(&message) {
        AdapterMessage::DiscoveryResult(result) => {
            assert_eq!(result.discovery_id.as_str(), "discovery-1");
            assert_eq!(result.runtimes.len(), 1);
            assert_eq!(result.runtimes[0].runtime_id.as_str(), "runtime-1");
            assert_eq!(result.runtimes[0].runtime_version, "1.4.2");
            assert_eq!(result.runtimes[0].declared_capabilities.len(), 2);
            assert_eq!(result.projects.len(), 1);
            assert_eq!(result.projects[0].label.as_deref(), Some("Alpha"));
            assert_eq!(result.sessions.len(), 1);
            let session = &result.sessions[0];
            assert_eq!(session.session_id.as_str(), "session-1");
            assert_eq!(session.mode, SessionMode::Managed);
            assert_eq!(session.state, SessionState::Approval);
            assert_eq!(
                session.conversation.conversation_id.as_str(),
                "conversation-1"
            );
            assert_eq!(session.execution.execution_id.as_str(), "execution-1");
            assert_eq!(session.declared_capabilities.len(), 3);
        }
        other => panic!("expected a discovery result, found {other:?}"),
    }

    for (fixture, expected) in [
        ("valid/attach.json", "session-1"),
        ("valid/detach.json", "session-1"),
    ] {
        let message = decode_fixture(fixture);
        match adapter(&message) {
            AdapterMessage::Attach(attach) => assert_eq!(attach.session_id.as_str(), expected),
            AdapterMessage::Detach(detach) => assert_eq!(detach.session_id.as_str(), expected),
            other => panic!("expected attach or detach, found {other:?}"),
        }
    }
}

#[test]
fn event_and_operation_fixtures_decode_with_expected_values() {
    let message = decode_fixture("valid/session-event.json");
    match adapter(&message) {
        AdapterMessage::SessionEvent(event) => {
            assert_eq!(event.session_id.as_str(), "session-1");
            assert_eq!(event.revision, 3);
            assert_eq!(
                event.event,
                SessionEventKind::Updated {
                    state: SessionState::Working,
                    mode: Some(SessionMode::Managed)
                }
            );
        }
        other => panic!("expected a session event, found {other:?}"),
    }

    let message = decode_fixture("valid/operation-approve.json");
    match adapter(&message) {
        AdapterMessage::Operation(operation) => {
            assert_eq!(operation.operation_id.as_str(), "operation-1");
            assert_eq!(operation.session_id.as_str(), "session-1");
            assert_eq!(operation.expires_at_unix_ms, Some(1_893_456_000_000));
            assert_eq!(
                operation.operation,
                OperationBody::Approve {
                    request_id: RequestId::new("request-1").expect("fixture request id"),
                    request_revision: 2
                }
            );
        }
        other => panic!("expected an operation, found {other:?}"),
    }

    let message = decode_fixture("valid/operation-accepted.json");
    match adapter(&message) {
        AdapterMessage::OperationAccepted(accepted) => {
            assert_eq!(accepted.operation_id.as_str(), "operation-1");
        }
        other => panic!("expected an accepted operation, found {other:?}"),
    }

    let message = decode_fixture("valid/operation-rejected.json");
    match adapter(&message) {
        AdapterMessage::OperationRejected(rejected) => {
            assert_eq!(rejected.operation_id.as_str(), "operation-2");
            assert_eq!(rejected.error.code, ErrorCode::TargetUnavailable);
            assert!(rejected.error.retryable);
            assert_eq!(
                rejected.error.detail.as_deref(),
                Some("runtime not reachable")
            );
        }
        other => panic!("expected a rejected operation, found {other:?}"),
    }

    let message = decode_fixture("valid/operation-result-succeeded.json");
    match adapter(&message) {
        AdapterMessage::OperationResult(result) => {
            assert_eq!(result.operation_id.as_str(), "operation-1");
            assert_eq!(
                result.outcome,
                OperationOutcome::Succeeded {
                    summary: Some("approval applied".to_string())
                }
            );
        }
        other => panic!("expected an operation result, found {other:?}"),
    }

    let message = decode_fixture("valid/operation-result-outcome-unknown.json");
    match adapter(&message) {
        AdapterMessage::OperationResult(result) => {
            assert_eq!(result.operation_id.as_str(), "operation-3");
            assert_eq!(
                result.outcome,
                OperationOutcome::OutcomeUnknown {
                    reason: UnknownOutcomeReason::NoAcknowledgement
                }
            );
        }
        other => panic!("expected an operation result, found {other:?}"),
    }
}

#[test]
fn liveness_and_error_fixtures_decode_with_expected_values() {
    let message = decode_fixture("valid/health.json");
    match adapter(&message) {
        AdapterMessage::Health(health) => {
            assert_eq!(health.state, totum_contract::HealthState::Degraded);
            assert_eq!(
                health.detail.as_deref(),
                Some("runtime reported a slow approval relay")
            );
        }
        other => panic!("expected health, found {other:?}"),
    }

    for fixture in ["valid/ping.json", "valid/pong.json"] {
        let message = decode_fixture(fixture);
        match adapter(&message) {
            AdapterMessage::Ping(ping) => assert_eq!(ping.nonce, 42),
            AdapterMessage::Pong(pong) => assert_eq!(pong.nonce, 42),
            other => panic!("expected ping or pong, found {other:?}"),
        }
    }

    let message = decode_fixture("valid/shutdown.json");
    match adapter(&message) {
        AdapterMessage::Shutdown(shutdown) => {
            assert_eq!(shutdown.reason, totum_contract::ShutdownReason::Restarting);
        }
        other => panic!("expected a shutdown, found {other:?}"),
    }

    let message = decode_fixture("valid/error.json");
    match adapter(&message) {
        AdapterMessage::Error(error) => {
            assert_eq!(error.error.code, ErrorCode::InvalidPayload);
            assert!(!error.error.retryable);
            assert_eq!(
                error.error.detail.as_deref(),
                Some("the operation does not match any request of the session")
            );
        }
        other => panic!("expected an error, found {other:?}"),
    }
}

#[test]
fn controller_fixtures_decode_with_expected_values() {
    let message = decode_fixture("valid/request-update.json");
    assert_eq!(message.envelope.surface, ApiSurface::Controller);
    assert_eq!(message.envelope.message_type, MessageType::RequestUpdate);
    match controller(&message) {
        ControllerMessage::RequestUpdate(update) => {
            let request = &update.request;
            assert_eq!(request.request_id.as_str(), "request-1");
            assert_eq!(request.session_id.as_str(), "session-1");
            assert_eq!(request.session_revision, 3);
            assert_eq!(request.kind, RequestKind::Approval);
            assert_eq!(request.action.description, "Run the project test suite");
            assert_eq!(request.action.digest.as_str(), DIGEST);
            assert_eq!(
                request.explanation.as_deref(),
                Some("The runtime needs permission to execute the test command")
            );
            assert_eq!(request.expires_at_unix_ms, Some(1_893_456_000_000));
            assert_eq!(request.risk, RiskClass::High);
            assert_eq!(request.risk_basis, RiskBasis::Policy);
            assert_eq!(request.reported_risk, Some(RiskClass::Medium));
            assert_eq!(update.state, RequestState::Pending);
            assert_eq!(update.revision, 1);
        }
        other => panic!("expected a request update, found {other:?}"),
    }

    let message = decode_fixture("valid/command-submit.json");
    match controller(&message) {
        ControllerMessage::CommandSubmit(submit) => {
            assert_eq!(submit.command_id.as_str(), "command-1");
            assert_eq!(submit.session_id.as_str(), "session-1");
            assert_eq!(submit.expires_at_unix_ms, Some(1_893_456_000_000));
            match &submit.command {
                CommandBody::Approve {
                    request_id,
                    request_revision,
                    action_digest,
                    confirmed,
                } => {
                    assert_eq!(request_id.as_str(), "request-1");
                    assert_eq!(*request_revision, 2);
                    assert_eq!(action_digest.as_str(), DIGEST);
                    assert!(confirmed);
                }
                other => panic!("expected an approval command, found {other:?}"),
            }
        }
        other => panic!("expected a command submit, found {other:?}"),
    }

    let message = decode_fixture("valid/command-receipt.json");
    match controller(&message) {
        ControllerMessage::CommandReceipt(receipt) => {
            assert_eq!(receipt.command_id.as_str(), "command-1");
            assert_eq!(receipt.state, CommandState::Succeeded);
            assert_eq!(
                receipt.outcome,
                Some(OperationOutcome::Succeeded {
                    summary: Some("approval applied".to_string())
                })
            );
            assert!(receipt.error.is_none());
        }
        other => panic!("expected a command receipt, found {other:?}"),
    }

    let message = decode_fixture("valid/command-lookup.json");
    match controller(&message) {
        ControllerMessage::CommandLookup(lookup) => {
            assert_eq!(lookup.command_id.as_str(), "command-2");
        }
        other => panic!("expected a command lookup, found {other:?}"),
    }

    let message = decode_fixture("valid/command-lookup-result.json");
    match controller(&message) {
        ControllerMessage::CommandLookupResult(result) => {
            assert_eq!(result.command_id.as_str(), "command-1");
            match &result.result {
                CommandLookupOutcome::Found { receipt } => {
                    assert_eq!(receipt.command_id.as_str(), "command-1");
                    assert_eq!(receipt.state, CommandState::Dispatched);
                }
                other => panic!("expected a found lookup, found {other:?}"),
            }
        }
        other => panic!("expected a command lookup result, found {other:?}"),
    }
}

#[test]
fn authorization_refusal_fixtures_decode_with_the_expected_codes() {
    // I due codici con cui l'hub rifiuta una decisione per autorizzazione
    // (M3.2, AD-032): la conferma mancante è riprovabile, il resto no.
    let message = decode_fixture("valid/command-receipt-rejected-confirmation-required.json");
    assert_eq!(message.envelope.message_type, MessageType::CommandReceipt);
    assert_eq!(message.envelope.correlation_id, None);
    match controller(&message) {
        ControllerMessage::CommandReceipt(receipt) => {
            assert_eq!(receipt.command_id.as_str(), "command-4");
            assert_eq!(receipt.state, CommandState::Rejected);
            assert!(receipt.outcome.is_none());
            let error = receipt.error.as_ref().expect("errore del rifiuto");
            assert_eq!(error.code, ErrorCode::ConfirmationRequired);
            assert_eq!(error.code.wire_name(), "confirmationRequired");
            assert!(error.retryable);
            assert_eq!(error.detail.as_deref(), Some("confirmationRequired"));
        }
        other => panic!("expected a command receipt, found {other:?}"),
    }

    let message = decode_fixture("valid/command-receipt-rejected-permission-denied.json");
    match controller(&message) {
        ControllerMessage::CommandReceipt(receipt) => {
            assert_eq!(receipt.command_id.as_str(), "command-5");
            assert_eq!(receipt.state, CommandState::Rejected);
            let error = receipt.error.as_ref().expect("errore del rifiuto");
            assert_eq!(error.code, ErrorCode::PermissionDenied);
            assert_eq!(error.code.wire_name(), "permissionDenied");
            assert!(!error.retryable);
            assert_eq!(error.detail.as_deref(), Some("sessionNotGranted"));
        }
        other => panic!("expected a command receipt, found {other:?}"),
    }
}

#[test]
fn session_update_fixtures_decode_with_expected_values() {
    let message = decode_fixture("valid/session-update.json");
    assert_eq!(message.envelope.surface, ApiSurface::Controller);
    assert_eq!(message.envelope.message_type, MessageType::SessionUpdate);
    match controller(&message) {
        ControllerMessage::SessionUpdate(update) => {
            let session = &update.session;
            assert_eq!(session.session_id.as_str(), "totum.session.1");
            assert_eq!(session.product_id.as_str(), "reference");
            assert_eq!(session.project_id.as_str(), "proj.alpha");
            assert_eq!(session.revision, 2);
            assert_eq!(session.mode, SessionMode::Observed);
            assert_eq!(session.state, SessionState::Approval);
            assert_eq!(session.capabilities.len(), 3);
            assert_eq!(session.capabilities[2].as_str(), "decideApproval");
            assert_eq!(session.unavailable_capabilities.len(), 1);
            assert_eq!(
                session.unavailable_capabilities[0].capability.as_str(),
                "reply"
            );
            assert_eq!(session.ended, None);
        }
        other => panic!("expected a session update, found {other:?}"),
    }

    let message = decode_fixture("valid/session-update-ended.json");
    match controller(&message) {
        ControllerMessage::SessionUpdate(update) => {
            let session = &update.session;
            assert_eq!(session.revision, 5);
            assert_eq!(session.mode, SessionMode::Ended);
            assert_eq!(session.state, SessionState::Completed);
            assert!(session.capabilities.is_empty());
            assert!(session.unavailable_capabilities.is_empty());
            assert_eq!(session.ended, Some(CompletionReason::Completed));
        }
        other => panic!("expected a session update, found {other:?}"),
    }
}

#[test]
fn stream_fixtures_decode_with_expected_values() {
    // I sei messaggi dello stream (M3.1) esistono soltanto sulla superficie del
    // controller; i documenti incorporati sono messaggi completi.
    let message = decode_fixture("valid/stream-open.json");
    assert_eq!(message.envelope.surface, ApiSurface::Controller);
    assert_eq!(message.envelope.message_type, MessageType::StreamOpen);
    assert_eq!(message.envelope.correlation_id, None);
    match controller(&message) {
        ControllerMessage::StreamOpen(open) => {
            assert_eq!(
                open.cursor.as_ref().map(StreamCursor::as_str),
                Some("c1.0123456789abcdef")
            );
        }
        other => panic!("expected a stream open, found {other:?}"),
    }

    let message = decode_fixture("valid/stream-snapshot.json");
    assert_eq!(
        message
            .envelope
            .correlation_id
            .as_ref()
            .map(CorrelationId::as_str),
        Some("fixture-stream-open"),
        "a snapshot part answers the streamOpen it names"
    );
    match controller(&message) {
        ControllerMessage::StreamSnapshot(snapshot) => {
            assert_eq!(snapshot.events.len(), 2);
            assert!(snapshot.is_final);
            assert_eq!(
                snapshot.cursor.as_ref().map(StreamCursor::as_str),
                Some("c1.0123456789abcdef")
            );
            assert_eq!(
                snapshot.events[0].message_type(),
                MessageType::SessionUpdate
            );
            assert_eq!(
                snapshot.events[0].envelope.message_id.as_str(),
                "fixture-session-update"
            );
            assert_eq!(
                snapshot.events[1].message_type(),
                MessageType::RequestUpdate
            );
            assert_eq!(
                snapshot.events[1].envelope.message_id.as_str(),
                "fixture-request-update"
            );
            assert_eq!(snapshot.events[1].envelope.correlation_id, None);
        }
        other => panic!("expected a stream snapshot, found {other:?}"),
    }

    let message = decode_fixture("valid/stream-delivery.json");
    assert_eq!(message.envelope.correlation_id, None);
    match controller(&message) {
        ControllerMessage::StreamDelivery(delivery) => {
            assert_eq!(delivery.seq, 3);
            assert_eq!(delivery.cursor.as_str(), "c1.0123456789abcdef");
            assert_eq!(delivery.message.message_type(), MessageType::SessionUpdate);
            assert_eq!(
                delivery.message.envelope.message_id.as_str(),
                "fixture-session-update"
            );
        }
        other => panic!("expected a stream delivery, found {other:?}"),
    }

    let message = decode_fixture("valid/heartbeat.json");
    match controller(&message) {
        ControllerMessage::Heartbeat(heartbeat) => {
            assert!(heartbeat.up_to_date);
            assert_eq!(
                heartbeat.cursor.as_ref().map(StreamCursor::as_str),
                Some("c1.0123456789abcdef")
            );
        }
        other => panic!("expected a heartbeat, found {other:?}"),
    }

    let message = decode_fixture("valid/stream-resumed.json");
    match controller(&message) {
        ControllerMessage::StreamResumed(resumed) => {
            assert!(!resumed.up_to_date);
            assert_eq!(resumed.cursor.as_str(), "c1.0123456789abcdef");
        }
        other => panic!("expected a resumed stream, found {other:?}"),
    }

    let message = decode_fixture("valid/resync-required.json");
    match controller(&message) {
        ControllerMessage::ResyncRequired(resync) => {
            assert_eq!(resync.reason, ResyncReason::InvalidCursor);
        }
        other => panic!("expected a resync request, found {other:?}"),
    }
}

#[test]
fn an_absent_risk_class_is_always_high() {
    let absent = r#"{"surface":"controller","version":{"major":1,"minor":0},"id":"fixture-absent-risk","type":"requestUpdate","request":{"requestId":"request-9","sessionId":"session-1","sessionRevision":1,"kind":"input","action":{"description":"Answer the runtime question","digest":"0123456789abcdef"},"risk":"high","riskBasis":"absent"},"state":"pending","revision":1}"#;
    let decoded = decode(absent.as_bytes()).expect("an absent class is accepted as high");
    match controller(&decoded) {
        ControllerMessage::RequestUpdate(update) => {
            assert_eq!(update.request.risk, RiskClass::High);
            assert_eq!(update.request.risk_basis, RiskBasis::Absent);
            assert!(update.request.reported_risk.is_none());
        }
        other => panic!("expected a request update, found {other:?}"),
    }

    let lowered = absent.replace(r#""risk":"high""#, r#""risk":"medium""#);
    assert!(matches!(
        decode(lowered.as_bytes()),
        Err(DecodeError::InvalidField { field, .. }) if field == "risk"
    ));

    let with_reported = absent.replace(
        r#""riskBasis":"absent""#,
        r#""riskBasis":"absent","reportedRisk":"low""#,
    );
    assert!(matches!(
        decode(with_reported.as_bytes()),
        Err(DecodeError::InvalidField { field, .. }) if field == "reportedRisk"
    ));
}

#[test]
fn action_digests_follow_the_working_format() {
    assert_eq!(
        ActionDigest::new("0123456789abcdef")
            .expect("sixteen hexadecimal characters")
            .as_str(),
        "0123456789abcdef"
    );
    assert!(ActionDigest::new("0123456789ABCDEF").is_ok());
    assert!(ActionDigest::new("0123456789abcde").is_err());
    assert!(ActionDigest::new("0123456789abcdeg").is_err());
    assert!(ActionDigest::new("0".repeat(130)).is_err());

    let bad = r#"{"surface":"controller","version":{"major":1,"minor":0},"id":"fixture-bad-digest","type":"requestUpdate","request":{"requestId":"request-9","sessionId":"session-1","sessionRevision":1,"kind":"approval","action":{"description":"Run the tests","digest":"not-a-digest"},"risk":"high","riskBasis":"absent"},"state":"pending","revision":1}"#;
    assert!(matches!(
        decode(bad.as_bytes()),
        Err(DecodeError::InvalidField { field, .. }) if field == "request"
    ));
}

#[test]
fn invalid_fixtures_are_refused_with_structured_errors() {
    assert!(matches!(
        decode_error("invalid/unknown-surface.json"),
        DecodeError::UnknownSurface { value } if value == "relay"
    ));
    assert!(matches!(
        decode_error("invalid/unknown-type.json"),
        DecodeError::UnknownMessageType { surface: ApiSurface::Adapter, message_type }
            if message_type == "getStatus"
    ));
    assert!(matches!(
        decode_error("invalid/missing-id.json"),
        DecodeError::MissingField { field: "id" }
    ));
    assert!(matches!(
        decode_error("invalid/missing-required-field.json"),
        DecodeError::MissingField {
            field: "hubVersion"
        }
    ));
    assert!(matches!(
        decode_error("invalid/wrong-type-field.json"),
        DecodeError::InvalidField { field, .. } if field == "revision"
    ));
    assert!(matches!(
        decode_error("invalid/malformed.json"),
        DecodeError::InvalidJson { .. }
    ));
    assert!(matches!(
        decode_error("invalid/control-character.json"),
        DecodeError::InvalidField { field, reason }
            if field == "operation.text" && reason.contains("control character")
    ));
    assert!(matches!(
        decode_error("invalid/invalid-fingerprint.json"),
        DecodeError::InvalidField { field, .. } if field == "identity"
    ));
    assert!(matches!(
        decode_error("invalid/missing-correlation.json"),
        DecodeError::MissingField {
            field: "correlationId"
        }
    ));
    assert!(matches!(
        decode_error("invalid/polluted-correlation.json"),
        DecodeError::InvalidField { field, .. } if field == "correlationId"
    ));
    assert!(matches!(
        decode_error("invalid/invalid-version-range.json"),
        DecodeError::InvalidField { field, .. } if field == "supportedProtocol"
    ));
    assert!(matches!(
        decode_error("invalid/duplicate-capability.json"),
        DecodeError::InvalidField { field, .. } if field == "declaredCapabilities"
    ));
    assert!(matches!(
        decode_error("invalid/unknown-recognized-capability.json"),
        DecodeError::InvalidField { field, .. } if field == "recognizedCapabilities"
    ));
    assert!(matches!(
        decode_error("invalid/request-basis-mismatch.json"),
        DecodeError::InvalidField { field, .. } if field == "risk"
    ));
    assert!(matches!(
        decode_error("invalid/command-receipt-inconsistent.json"),
        DecodeError::InvalidField { field, .. } if field == "outcome"
    ));
    assert!(matches!(
        decode_error("invalid/lookup-mismatch.json"),
        DecodeError::InvalidField { field, .. } if field == "result.commandId"
    ));
    // Di N1: la sessione nata si scrive soltanto in una ricevuta finale.
    assert!(matches!(
        decode_error("invalid/command-receipt-session-id-early.json"),
        DecodeError::InvalidField { field, .. } if field == "sessionId"
    ));
}

#[test]
fn envelope_and_body_must_agree_before_encoding() {
    let ping = decode_fixture("valid/ping.json");

    let mut renamed = ping.clone();
    renamed.envelope.message_type = MessageType::Pong;
    assert_eq!(renamed.body.message_type(), MessageType::Ping);
    assert!(matches!(
        renamed.validate(),
        Err(ValidationError::InvalidField { field, .. }) if field == "type"
    ));
    match encode(&renamed) {
        Err(EncodeError::InvalidMessage(ValidationError::InvalidField { field, .. })) => {
            assert_eq!(field, "type");
        }
        other => panic!("an envelope that renames its body must be refused, found {other:?}"),
    }

    let mut moved = ping.clone();
    moved.envelope.surface = ApiSurface::Admin;
    match encode(&moved) {
        Err(EncodeError::InvalidMessage(ValidationError::InvalidField { field, .. })) => {
            assert_eq!(field, "surface");
        }
        other => panic!("a body under another surface must be refused, found {other:?}"),
    }

    let status = decode_fixture("valid/admin-get-status.json");
    let mut crossed = status.clone();
    crossed.envelope.message_type = MessageType::Ping;
    match encode(&crossed) {
        Err(EncodeError::InvalidMessage(ValidationError::InvalidField { field, .. })) => {
            assert_eq!(field, "type");
        }
        other => panic!("a type from another surface must be refused, found {other:?}"),
    }

    let update = decode_fixture("valid/request-update.json");
    let mut moved = update.clone();
    moved.envelope.surface = ApiSurface::Admin;
    match encode(&moved) {
        Err(EncodeError::InvalidMessage(ValidationError::InvalidField { field, .. })) => {
            assert_eq!(field, "surface");
        }
        other => panic!("a controller body under another surface must be refused, found {other:?}"),
    }

    encode(&ping).expect("a consistent message is still encodable");
    encode(&status).expect("a consistent message is still encodable");
    encode(&update).expect("a consistent controller message is still encodable");
}

#[test]
fn incompatible_major_version_is_refused_not_negotiated() {
    match decode_error("incompatible/adapter-hello-v2.json") {
        DecodeError::IncompatibleVersion { found, supported } => {
            assert_eq!(found, Version::new(2, 0));
            assert_eq!(supported, ADAPTER_SUPPORTED_RANGE);
        }
        other => panic!("expected an incompatible version, found {other:?}"),
    }
}

#[test]
fn out_of_limit_inputs_are_refused() {
    let capabilities = (0..65)
        .map(|index| format!("\"capability-{index}\""))
        .collect::<Vec<_>>()
        .join(",");
    let too_many = format!(
        r#"{{"surface":"adapter","version":{{"major":1,"minor":0}},"id":"fixture-too-many","type":"adapterHello","adapterInstanceId":"adapter-1","productId":"example-product","technicalSurfaceId":"example-surface","adapterVersion":"0.3.0","supportedProtocol":{{"min":{{"major":1,"minor":0}},"max":{{"major":1,"minor":0}}}},"declaredCapabilities":[{capabilities}]}}"#
    );
    assert!(matches!(
        decode(too_many.as_bytes()),
        Err(DecodeError::LimitExceeded { field, limit: 64, found: 65 }) if field == "declaredCapabilities"
    ));

    let reply = "x".repeat(4097);
    let too_long = format!(
        r#"{{"surface":"adapter","version":{{"major":1,"minor":0}},"id":"fixture-too-long","type":"operation","operationId":"operation-4","sessionId":"session-1","operation":{{"kind":"reply","requestId":"request-1","text":"{reply}"}}}}"#
    );
    assert!(matches!(
        decode(too_long.as_bytes()),
        Err(DecodeError::LimitExceeded { field, limit: 4096, found: 4097 })
            if field == "operation.text"
    ));

    let oversized = format!(
        r#"{{"surface":"admin","version":{{"major":1,"minor":0}},"id":"fixture-oversized","type":"getStatus","padding":"{}"}}"#,
        "x".repeat(MAX_MESSAGE_BYTES)
    );
    assert!(matches!(
        decode(oversized.as_bytes()),
        Err(DecodeError::TooLarge {
            limit: MAX_MESSAGE_BYTES
        })
    ));
}

#[test]
fn unknown_fields_are_ignored_but_unknown_types_are_not() {
    let json = r#"{"surface":"admin","version":{"major":1,"minor":0},"id":"fixture-future","type":"getStatus","futureField":true}"#;
    let message = decode(json.as_bytes()).expect("unknown fields are ignored");
    assert_eq!(message.message_type(), MessageType::GetStatus);

    let json = r#"{"surface":"admin","version":{"major":1,"minor":0},"id":"fixture-future","correlationId":"fixture-admin-request","type":"statusReport","hubVersion":"0.1.0","identity":{"state":"notInitialized","futureNote":"ignored"}}"#;
    let message = decode(json.as_bytes()).expect("unknown payload fields are ignored");
    match admin(&message) {
        AdminMessage::StatusReport(report) => {
            assert_eq!(report.identity, IdentityState::NotInitialized);
        }
        other => panic!("expected a status report, found {other:?}"),
    }
}

#[test]
fn valid_fixtures_survive_encode_and_decode() {
    for relative in VALID_FIXTURES {
        let message = decode_fixture(relative);
        let encoded =
            encode(&message).unwrap_or_else(|error| panic!("cannot encode {relative}: {error}"));
        let decoded = decode(encoded.as_bytes())
            .unwrap_or_else(|error| panic!("cannot decode {relative} again: {error}"));
        assert_eq!(decoded, message, "round trip changed {relative}");
    }
}

#[test]
fn encoding_refuses_broken_correlation_rules() {
    let mut response = decode_fixture("valid/admin-status-report.json");
    response.envelope.correlation_id = None;
    assert!(matches!(
        encode(&response),
        Err(EncodeError::InvalidMessage(ValidationError::InvalidField { field, .. }))
            if field == "correlationId"
    ));

    let mut request = decode_fixture("valid/admin-get-status.json");
    request.envelope.correlation_id =
        Some(CorrelationId::new("fixture-other").expect("synthetic id"));
    assert!(matches!(
        encode(&request),
        Err(EncodeError::InvalidMessage(ValidationError::InvalidField { field, .. }))
            if field == "correlationId"
    ));
}

#[test]
fn malformed_bytes_are_rejected_without_panicking() {
    for relative in VALID_FIXTURES {
        let bytes = fixture_bytes(relative);
        for length in 0..bytes.len() {
            let _ = decode(&bytes[..length]);
        }
        let mut mutated = bytes;
        if let Some(last) = mutated.last_mut() {
            *last = 0xFF;
        }
        let _ = decode(&mutated);
    }

    for byte in 0..=u8::MAX {
        assert!(decode(&[byte]).is_err());
    }
}

#[test]
fn a_runtime_without_declared_capabilities_stays_compatible() {
    let message = decode_fixture("valid/discovery-result-legacy.json");
    let AdapterMessage::DiscoveryResult(result) = adapter(&message) else {
        panic!("expected a discovery result");
    };
    assert!(result.runtimes[0].declared_capabilities.is_empty());
    let encoded = encode(&message).expect("re-encoding the legacy document");
    let value: serde_json::Value = serde_json::from_str(&encoded).expect("encoded JSON");
    assert!(
        value["runtimes"][0].get("declaredCapabilities").is_none(),
        "an empty runtime level stays absent from the wire"
    );
}

#[test]
fn invalid_session_update_fixtures_name_the_refused_field() {
    // Una revisione negativa non è un intero senza segno: è un errore di
    // decodifica dell'intera vista, come il prodotto mancante. La revisione
    // zero, invece, è lo stato appena scoperto dalla discovery ed è ammessa.
    for (fixture, field) in [
        ("invalid/session-update-negative-revision.json", "session"),
        (
            "invalid/session-update-also-declared.json",
            "unavailableCapabilities",
        ),
    ] {
        match decode_error(fixture) {
            DecodeError::InvalidField { field: found, .. }
            | DecodeError::LimitExceeded { field: found, .. } => {
                assert_eq!(found, field, "{fixture}")
            }
            other => panic!("{fixture}: expected a field error, found {other:?}"),
        }
    }
    // Il prodotto mancante è un errore di decodifica dell'intera vista.
    match decode_error("invalid/session-update-missing-product.json") {
        DecodeError::InvalidField { field, .. } => assert_eq!(field, "session"),
        other => panic!("expected a field error, found {other:?}"),
    }
}
