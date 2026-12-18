//! Complementi delle prove di accettazione di N1 sul contratto dell'avvio di
//! una sessione dal controller: valori decodificati e casi limite.
//!
//! Le prove di accettazione fissano il formato wire con il round-trip e i
//! rifiuti principali. Queste verificano i valori tipizzati e i confini che
//! l'accettazione non tocca: l'appartenenza dei cinque tipi a una sola
//! superficie e la loro regola di correlazione, l'esclusione dai documenti
//! dello stream, l'envelope che non rinomina un corpo, l'omissione dei campi
//! facoltativi in codifica, i rifiuti simmetrici in codifica,
//! `ControllerAction` con il suo nome wire, `startTask` che resta fra le
//! capability riconosciute, la consultazione che riporta la sessione nata,
//! l'insieme chiuso degli esiti e l'assenza di panici sui documenti troncati
//! o alterati. Specifica: `docs/new-session.md`, passo N1 (AD-059).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use totum_contract::limits::{MAX_CWD_BYTES, MAX_LISTED_PROJECTS, MAX_PROJECT_AGENTS};
use totum_contract::{
    ADAPTER_SURFACE_VERSION, ADMIN_SURFACE_VERSION, AdapterMessage, ApiSurface, Body, CapabilityId,
    CommandLookupOutcome, CommandReceipt, CommandState, ControllerAction, ControllerMessage,
    Correlation, CorrelationId, DecodeError, EncodeError, Envelope, ErrorCode, KNOWN_CAPABILITIES,
    Message, MessageId, MessageType, ProjectList, ProjectView, ProtocolError, SessionId,
    SessionMode, SessionStart, SessionStartOutcome, SessionStartResult, UnknownOutcomeReason,
    ValidationError, decode, encode,
};

/// Le fixture dei tipi nuovi e della ricevuta con la sessione nata.
const FIXTURES: [&str; 8] = [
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

fn fixture_json(relative: &str) -> Value {
    serde_json::from_slice(&fixture_bytes(relative))
        .unwrap_or_else(|error| panic!("fixture {relative} is not JSON: {error}"))
}

fn decode_value(value: &Value) -> Result<Message, DecodeError> {
    decode(&serde_json::to_vec(value).expect("serialize"))
}

/// Campo dell'errore di decodifica o di validazione.
fn refused_field(value: &Value) -> String {
    match decode_value(value) {
        Ok(message) => panic!("must be refused, decoded {message:?}"),
        Err(DecodeError::InvalidField { field, .. }) => field,
        Err(DecodeError::LimitExceeded { field, .. }) => field,
        Err(DecodeError::MissingField { field }) => field.to_owned(),
        Err(other) => panic!("unexpected error kind: {other:?}"),
    }
}

/// Campo rifiutato in codifica, con il limite superato se si tratta di un
/// limite.
fn refused_on_encode(message: &Message) -> (String, Option<(usize, usize)>) {
    match encode(message) {
        Ok(text) => panic!("must be refused, encoded {text}"),
        Err(EncodeError::InvalidMessage(ValidationError::InvalidField { field, .. })) => {
            (field, None)
        }
        Err(EncodeError::InvalidMessage(ValidationError::LimitExceeded {
            field,
            limit,
            found,
        })) => (field, Some((limit, found))),
        Err(other) => panic!("unexpected error kind: {other:?}"),
    }
}

/// Documento codificato di un messaggio tipizzato.
fn encoded_object(message: &Message) -> Value {
    let encoded = encode(message).expect("must encode");
    serde_json::from_str(&encoded).expect("encoded JSON")
}

fn controller_message(body: ControllerMessage) -> Message {
    Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            MessageId::new("phone-n1").expect("synthetic message identifier"),
            body.message_type(),
        ),
        body: Body::Controller(body),
    }
}

fn adapter_message(body: AdapterMessage) -> Message {
    Message {
        envelope: Envelope::new(
            ApiSurface::Adapter,
            ADAPTER_SURFACE_VERSION,
            MessageId::new("hub-n1").expect("synthetic message identifier"),
            body.message_type(),
        ),
        body: Body::Adapter(body),
    }
}

fn identifier<T: std::str::FromStr<Err = totum_contract::InvalidValue>>(value: &str) -> T {
    value
        .parse()
        .unwrap_or_else(|error| panic!("synthetic identifier {value}: {error}"))
}

fn start_session(prompt: &str) -> totum_contract::StartSession {
    totum_contract::StartSession {
        command_id: identifier("cmd-1765800123456-4242-3"),
        product_id: identifier("example-product"),
        project_id: identifier("prj.5e1d9c4b7a3028f6"),
        prompt: prompt.to_owned(),
        confirmed: true,
        expires_at_unix_ms: None,
    }
}

fn session_start(cwd: &str) -> SessionStart {
    SessionStart {
        operation_id: identifier("totum.op.cmd-1765800123456-4242-3"),
        project_id: identifier("prj.5e1d9c4b7a3028f6"),
        cwd: cwd.to_owned(),
        prompt: "Explain what changes in this branch.".to_owned(),
        expires_at_unix_ms: None,
    }
}

fn project_view(project_id: &str, agents: &[&str], label: Option<&str>) -> ProjectView {
    ProjectView {
        project_id: identifier(project_id),
        label: label.map(str::to_owned),
        agents: agents.iter().map(|agent| identifier(agent)).collect(),
    }
}

/// Un `projectList` è una risposta: il messaggio tipizzato porta la
/// correlazione che la codifica esige.
fn project_list_message(projects: Vec<ProjectView>) -> Message {
    let mut message = controller_message(ControllerMessage::ProjectList(ProjectList {
        projects,
        truncated: false,
    }));
    message.envelope.correlation_id = Some(identifier("phone-n1-list"));
    message
}

fn started_result(session: Option<totum_contract::SessionDescriptor>) -> SessionStartResult {
    SessionStartResult {
        operation_id: identifier("totum.op.cmd-1765800123456-4242-3"),
        outcome: SessionStartOutcome::Started,
        session: session.map(Box::new),
    }
}

fn receipt(state: CommandState, session: Option<&str>) -> CommandReceipt {
    CommandReceipt {
        command_id: identifier("cmd-1765800123456-4242-3"),
        state,
        outcome: None,
        error: None,
        session_id: session.map(identifier),
    }
}

// --- Superficie, nomi e correlazione -----------------------------------------

#[test]
fn the_five_types_belong_to_one_surface_only() {
    for (name, message_type, surface) in [
        (
            "startSession",
            MessageType::StartSession,
            ApiSurface::Controller,
        ),
        (
            "listProjects",
            MessageType::ListProjects,
            ApiSurface::Controller,
        ),
        (
            "projectList",
            MessageType::ProjectList,
            ApiSurface::Controller,
        ),
        (
            "sessionStart",
            MessageType::SessionStart,
            ApiSurface::Adapter,
        ),
        (
            "sessionStartResult",
            MessageType::SessionStartResult,
            ApiSurface::Adapter,
        ),
    ] {
        assert_eq!(
            MessageType::parse(surface, name),
            Some(message_type),
            "{name}"
        );
        assert_eq!(message_type.wire_name(), name);
        assert_eq!(message_type.surface(), surface);
        assert!(!message_type.is_stream_document(), "{name}");
        for other in [
            ApiSurface::Admin,
            ApiSurface::Controller,
            ApiSurface::Adapter,
        ] {
            if other != surface {
                assert_eq!(
                    MessageType::parse(other, name),
                    None,
                    "the same name is unknown on another surface: {name}"
                );
            }
        }
    }
}

#[test]
fn correlation_is_required_only_in_project_list() {
    assert_eq!(
        MessageType::ProjectList.correlation(),
        Correlation::Required
    );
    assert!(MessageType::ProjectList.requires_correlation());
    for message_type in [
        MessageType::StartSession,
        MessageType::ListProjects,
        MessageType::SessionStart,
        MessageType::SessionStartResult,
    ] {
        assert_eq!(message_type.correlation(), Correlation::Forbidden);
        assert!(!message_type.requires_correlation());
    }
    // Le regole precedenti non cambiano: una ricevuta non è una risposta
    // correlata, si riconosce dal `commandId`.
    assert_eq!(
        MessageType::CommandReceipt.correlation(),
        Correlation::Forbidden
    );
}

// --- Valori decodificati -----------------------------------------------------

#[test]
fn the_five_types_decode_to_their_typed_values() {
    let message = decode(&fixture_bytes("valid/start-session.json")).expect("must decode");
    assert_eq!(message.envelope.correlation_id, None);
    match &message.body {
        Body::Controller(ControllerMessage::StartSession(start)) => {
            assert_eq!(start.command_id.as_str(), "cmd-1765800123456-4242-3");
            assert_eq!(start.product_id.as_str(), "example-product");
            assert_eq!(start.project_id.as_str(), "prj.5e1d9c4b7a3028f6");
            assert_eq!(start.prompt, "Explain what changes in this branch.");
            assert!(start.confirmed);
            assert_eq!(start.expires_at_unix_ms, Some(1_765_800_780_000));
        }
        other => panic!("expected a session start request, found {other:?}"),
    }

    let message = decode(&fixture_bytes("valid/list-projects.json")).expect("must decode");
    assert!(matches!(
        &message.body,
        Body::Controller(ControllerMessage::ListProjects(_))
    ));

    let message = decode(&fixture_bytes("valid/project-list.json")).expect("must decode");
    assert_eq!(
        message
            .envelope
            .correlation_id
            .as_ref()
            .map(CorrelationId::as_str),
        Some("fixture-list-projects"),
        "the list answers the request that named the projects"
    );
    match &message.body {
        Body::Controller(ControllerMessage::ProjectList(list)) => {
            assert!(!list.truncated);
            assert_eq!(list.projects.len(), 2);
            let first = &list.projects[0];
            assert_eq!(first.project_id.as_str(), "prj.0f3e8a2c5b7d9146");
            assert_eq!(first.label.as_deref(), Some("example-project"));
            assert_eq!(first.agents.len(), 2);
            assert_eq!(first.agents[0].as_str(), "example-product");
            assert_eq!(first.agents[1].as_str(), "second-product");
            let second = &list.projects[1];
            assert_eq!(second.label, None);
            assert_eq!(second.agents.len(), 1);
        }
        other => panic!("expected a project list, found {other:?}"),
    }

    let message = decode(&fixture_bytes("valid/session-start.json")).expect("must decode");
    assert_eq!(message.envelope.correlation_id, None);
    match &message.body {
        Body::Adapter(AdapterMessage::SessionStart(start)) => {
            assert_eq!(
                start.operation_id.as_str(),
                "totum.op.cmd-1765800123456-4242-3"
            );
            assert_eq!(start.project_id.as_str(), "prj.5e1d9c4b7a3028f6");
            assert_eq!(start.cwd, "/work/example-project");
            assert_eq!(start.prompt, "Explain what changes in this branch.");
            assert_eq!(start.expires_at_unix_ms, Some(1_765_800_780_000));
        }
        other => panic!("expected a session start, found {other:?}"),
    }

    let message =
        decode(&fixture_bytes("valid/session-start-result-started.json")).expect("must decode");
    assert_eq!(message.envelope.correlation_id, None);
    match &message.body {
        Body::Adapter(AdapterMessage::SessionStartResult(result)) => {
            assert_eq!(
                result.operation_id.as_str(),
                "totum.op.cmd-1765800123456-4242-3"
            );
            assert_eq!(result.outcome, SessionStartOutcome::Started);
            let session = result.session.as_ref().expect("a started session");
            assert_eq!(session.session_id.as_str(), "totum.session.7");
            assert_eq!(session.project_id.as_str(), "prj.5e1d9c4b7a3028f6");
            assert_eq!(session.runtime_id.as_str(), "runtime-1");
            assert_eq!(session.mode, SessionMode::Managed);
            assert_eq!(session.declared_capabilities.len(), 6);
            assert!(
                !session
                    .declared_capabilities
                    .iter()
                    .any(|capability| capability.as_str() == "startTask"),
                "a new session does not declare startTask"
            );
        }
        other => panic!("expected a session start result, found {other:?}"),
    }

    let message =
        decode(&fixture_bytes("valid/session-start-result-failed.json")).expect("must decode");
    match &message.body {
        Body::Adapter(AdapterMessage::SessionStartResult(result)) => {
            assert_eq!(result.session, None);
            assert_eq!(
                result.outcome,
                SessionStartOutcome::Failed {
                    error: ProtocolError {
                        code: ErrorCode::TargetUnavailable,
                        retryable: true,
                        detail: Some("runtime not reachable".to_owned()),
                    },
                }
            );
        }
        other => panic!("expected a session start result, found {other:?}"),
    }

    let message = decode(&fixture_bytes(
        "valid/session-start-result-outcome-unknown.json",
    ))
    .expect("must decode");
    match &message.body {
        Body::Adapter(AdapterMessage::SessionStartResult(result)) => {
            assert_eq!(
                result.outcome,
                SessionStartOutcome::OutcomeUnknown {
                    reason: UnknownOutcomeReason::RuntimeUnobservable,
                }
            );
            let session = result.session.as_ref().expect("a declared session");
            assert_eq!(session.session_id.as_str(), "totum.session.8");
        }
        other => panic!("expected a session start result, found {other:?}"),
    }

    let message =
        decode(&fixture_bytes("valid/command-receipt-start-session.json")).expect("must decode");
    match &message.body {
        Body::Controller(ControllerMessage::CommandReceipt(receipt)) => {
            assert_eq!(receipt.state, CommandState::Succeeded);
            assert_eq!(
                receipt.session_id.as_ref().map(SessionId::as_str),
                Some("totum.session.7")
            );
        }
        other => panic!("expected a command receipt, found {other:?}"),
    }
}

// --- Codifica ----------------------------------------------------------------

#[test]
fn absent_optional_fields_stay_absent_and_typed_messages_round_trip() {
    // `listProjects` non ha campi: sul filo restano i soli campi
    // dell'envelope.
    let request = controller_message(ControllerMessage::ListProjects(
        totum_contract::ListProjects {},
    ));
    let encoded = encoded_object(&request);
    let mut keys = encoded
        .as_object()
        .expect("object")
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    keys.sort();
    assert_eq!(keys, ["id", "surface", "type", "version"]);

    let mut start = start_session("Explain what changes in this branch.");
    let request = controller_message(ControllerMessage::StartSession(start.clone()));
    assert!(encoded_object(&request).get("expiresAtUnixMs").is_none());
    start.expires_at_unix_ms = Some(1_765_800_780_000);
    start.confirmed = false;
    let request = controller_message(ControllerMessage::StartSession(start));
    let encoded = encoded_object(&request);
    assert_eq!(encoded["expiresAtUnixMs"], json!(1_765_800_780_000u64));
    assert_eq!(encoded["confirmed"], json!(false));
    assert_eq!(decode_value(&encoded).expect("re-decode"), request);

    let mut operation = session_start("/work/example-project");
    let message = adapter_message(AdapterMessage::SessionStart(operation.clone()));
    assert!(encoded_object(&message).get("expiresAtUnixMs").is_none());
    operation.expires_at_unix_ms = Some(1_765_800_780_000);
    let message = adapter_message(AdapterMessage::SessionStart(operation));
    assert_eq!(
        encoded_object(&message)["expiresAtUnixMs"],
        json!(1_765_800_780_000u64)
    );
    assert_eq!(
        decode_value(&encoded_object(&message)).expect("re-decode"),
        message
    );

    // Senza etichetta la voce non scrive il campo; `agents` è obbligatorio e
    // una lista vuota si scrive.
    let message = project_list_message(vec![project_view("prj.a", &[], None)]);
    let encoded = encoded_object(&message);
    assert_eq!(
        encoded["projects"],
        json!([{ "projectId": "prj.a", "agents": [] }])
    );
    assert_eq!(encoded["truncated"], json!(false));
    assert_eq!(encoded["correlationId"], json!("phone-n1-list"));
    assert_eq!(decode_value(&encoded).expect("re-decode"), message);

    // Un esito senza sessione non scrive il campo.
    let result = SessionStartResult {
        operation_id: identifier("totum.op.cmd-1765800123456-4242-4"),
        outcome: SessionStartOutcome::Failed {
            error: ProtocolError::new(ErrorCode::TargetUnavailable, true),
        },
        session: None,
    };
    let message = adapter_message(AdapterMessage::SessionStartResult(result));
    assert!(encoded_object(&message).get("session").is_none());
    assert_eq!(
        encoded_object(&message)["outcome"],
        json!({ "outcome": "failed", "error": { "code": "targetUnavailable", "retryable": true } })
    );
    assert_eq!(
        decode_value(&encoded_object(&message)).expect("re-decode"),
        message
    );

    // Una ricevuta di prima non scrive `sessionId`.
    let message = controller_message(ControllerMessage::CommandReceipt(receipt(
        CommandState::Dispatched,
        None,
    )));
    assert!(encoded_object(&message).get("sessionId").is_none());
    assert_eq!(
        decode_value(&encoded_object(&message)).expect("re-decode"),
        message
    );
    let message = controller_message(ControllerMessage::CommandReceipt(receipt(
        CommandState::OutcomeUnknown,
        Some("totum.session.7"),
    )));
    // Senza esito la ricevuta non è valida: lo stato finale lo esige.
    assert_eq!(refused_on_encode(&message).0, "outcome");
    let mut resolved = receipt(CommandState::OutcomeUnknown, Some("totum.session.7"));
    resolved.outcome = Some(totum_contract::OperationOutcome::OutcomeUnknown {
        reason: UnknownOutcomeReason::ConnectionLost,
    });
    let message = controller_message(ControllerMessage::CommandReceipt(resolved));
    assert_eq!(
        encoded_object(&message)["sessionId"],
        json!("totum.session.7")
    );
    assert_eq!(
        decode_value(&encoded_object(&message)).expect("re-decode"),
        message
    );
}

#[test]
fn the_new_controller_types_are_not_stream_documents() {
    // L'elenco viaggia soltanto come risposta a una richiesta, mai dentro lo
    // stream: un `projectList` consegnato come documento è rifiutato sul
    // campo che lo contiene.
    for (carrier, field, document) in [
        (
            "valid/stream-delivery.json",
            "message",
            "valid/project-list.json",
        ),
        (
            "valid/stream-snapshot.json",
            "events",
            "valid/project-list.json",
        ),
        (
            "valid/stream-snapshot.json",
            "events",
            "valid/list-projects.json",
        ),
        (
            "valid/stream-snapshot.json",
            "events",
            "valid/start-session.json",
        ),
    ] {
        let mut value = fixture_json(carrier);
        value[field] = if field == "events" {
            json!([fixture_json(document)])
        } else {
            fixture_json(document)
        };
        assert_eq!(refused_field(&value), field, "{document} in {field}");
    }
}

#[test]
fn an_envelope_cannot_rename_a_body() {
    let start = decode(&fixture_bytes("valid/session-start.json")).expect("must decode");

    let mut renamed = start.clone();
    renamed.envelope.message_type = MessageType::Operation;
    assert_eq!(renamed.body.message_type(), MessageType::SessionStart);
    assert_eq!(refused_on_encode(&renamed).0, "type");
    let mut moved = start.clone();
    moved.envelope.surface = ApiSurface::Controller;
    assert_eq!(refused_on_encode(&moved).0, "surface");
    let mut correlated = start;
    correlated.envelope.correlation_id = Some(identifier("phone-1"));
    assert_eq!(refused_on_encode(&correlated).0, "correlationId");

    // Un avvio non si spaccia per un comando su una sessione esistente.
    let mut renamed = decode(&fixture_bytes("valid/start-session.json")).expect("must decode");
    renamed.envelope.message_type = MessageType::CommandSubmit;
    assert_eq!(refused_on_encode(&renamed).0, "type");

    // L'elenco è una risposta: senza correlazione non si codifica, e non si
    // spaccia per una consultazione.
    let mut list = decode(&fixture_bytes("valid/project-list.json")).expect("must decode");
    list.envelope.correlation_id = None;
    assert_eq!(refused_on_encode(&list).0, "correlationId");
    let mut renamed = decode(&fixture_bytes("valid/project-list.json")).expect("must decode");
    renamed.envelope.message_type = MessageType::CommandLookupResult;
    assert_eq!(refused_on_encode(&renamed).0, "type");

    // Una richiesta dell'elenco non è una risposta.
    let mut correlated = decode(&fixture_bytes("valid/list-projects.json")).expect("must decode");
    correlated.envelope.correlation_id = Some(identifier("phone-1"));
    assert_eq!(refused_on_encode(&correlated).0, "correlationId");
}

#[test]
fn encoding_refuses_what_the_decoding_refuses() {
    // Prompt.
    let mut refused = controller_message(ControllerMessage::StartSession(start_session("")));
    assert_eq!(refused_on_encode(&refused), ("prompt".to_owned(), None));
    refused = controller_message(ControllerMessage::StartSession(start_session(
        &"x".repeat(4097),
    )));
    assert_eq!(
        refused_on_encode(&refused),
        ("prompt".to_owned(), Some((4096, 4097)))
    );
    refused = controller_message(ControllerMessage::StartSession(start_session(
        "Before\u{0007}after",
    )));
    assert_eq!(refused_on_encode(&refused).0, "prompt");

    // Directory di lavoro.
    let mut refused = adapter_message(AdapterMessage::SessionStart(session_start("relative")));
    assert_eq!(refused_on_encode(&refused), ("cwd".to_owned(), None));
    let longest = format!("/work/{}", "a".repeat(MAX_CWD_BYTES - "/work/".len()));
    let at_limit = adapter_message(AdapterMessage::SessionStart(session_start(&longest)));
    encode(&at_limit).expect("a cwd of exactly the limit is encodable");
    refused = adapter_message(AdapterMessage::SessionStart(session_start(&format!(
        "{longest}a"
    ))));
    assert_eq!(
        refused_on_encode(&refused),
        ("cwd".to_owned(), Some((MAX_CWD_BYTES, MAX_CWD_BYTES + 1)))
    );
    refused = adapter_message(AdapterMessage::SessionStart(session_start(
        "/work/\u{0000}",
    )));
    assert_eq!(refused_on_encode(&refused).0, "cwd");

    // Scadenza.
    let mut request = start_session("Explain what changes in this branch.");
    request.expires_at_unix_ms = Some(0);
    refused = controller_message(ControllerMessage::StartSession(request));
    assert_eq!(refused_on_encode(&refused).0, "expiresAtUnixMs");
    let mut operation = session_start("/work/example-project");
    operation.expires_at_unix_ms = Some(0);
    refused = adapter_message(AdapterMessage::SessionStart(operation));
    assert_eq!(refused_on_encode(&refused).0, "expiresAtUnixMs");

    // Elenco.
    assert_eq!(
        refused_on_encode(&project_list_message(vec![
            project_view("prj.b", &["a"], None),
            project_view("prj.a", &["a"], None),
        ]))
        .0,
        "projects"
    );
    assert_eq!(
        refused_on_encode(&project_list_message(vec![
            project_view("prj.a", &["a"], None),
            project_view("prj.a", &["a"], None),
        ]))
        .0,
        "projects"
    );
    let too_many = (0..=MAX_LISTED_PROJECTS)
        .map(|index| project_view(&format!("prj.{index:016x}"), &["example-product"], None))
        .collect();
    assert_eq!(
        refused_on_encode(&project_list_message(too_many)),
        (
            "projects".to_owned(),
            Some((MAX_LISTED_PROJECTS, MAX_LISTED_PROJECTS + 1))
        )
    );
    let agents = (0..=MAX_PROJECT_AGENTS)
        .map(|index| format!("agent-{index:02}"))
        .collect::<Vec<_>>();
    let agents = agents.iter().map(String::as_str).collect::<Vec<_>>();
    assert_eq!(
        refused_on_encode(&project_list_message(vec![project_view(
            "prj.a", &agents, None
        )])),
        (
            "projects.agents".to_owned(),
            Some((MAX_PROJECT_AGENTS, MAX_PROJECT_AGENTS + 1))
        )
    );
    assert_eq!(
        refused_on_encode(&project_list_message(vec![project_view(
            "prj.a",
            &["a", "a"],
            None
        )]))
        .0,
        "projects.agents"
    );

    // Esito e sessione.
    let message = adapter_message(AdapterMessage::SessionStartResult(started_result(None)));
    assert_eq!(refused_on_encode(&message), ("session".to_owned(), None));

    // Sessione nata in una ricevuta che non è finale.
    let message = controller_message(ControllerMessage::CommandReceipt(receipt(
        CommandState::Dispatched,
        Some("totum.session.7"),
    )));
    assert_eq!(refused_on_encode(&message), ("sessionId".to_owned(), None));
}

#[test]
fn controller_action_carries_its_wire_name() {
    let action = ControllerAction::StartSession;
    assert_eq!(action.wire_name(), "startSession");
    let wire = serde_json::to_value(action).expect("action serializzabile");
    assert_eq!(wire, json!(action.wire_name()));
    assert_eq!(wire, json!("startSession"));
    let back: ControllerAction = serde_json::from_value(wire).expect("azione letta dal filo");
    assert_eq!(back, action);

    // L'insieme è chiuso: il nome di una capability e quello di una decisione
    // non sono azioni concesse.
    assert!(serde_json::from_value::<ControllerAction>(json!("startTask")).is_err());
    assert!(serde_json::from_value::<ControllerAction>(json!("approve")).is_err());
}

#[test]
fn start_task_stays_a_known_capability_and_no_capability_is_added() {
    // `startTask` era già fra le capability riconosciute: passa da assente a
    // presente come capacità del runtime, senza che il contratto cambi.
    assert_eq!(
        KNOWN_CAPABILITIES,
        [
            "discoverSessions",
            "readStatus",
            "readTimeline",
            "readFiles",
            "readDiff",
            "receiveApproval",
            "decideApproval",
            "receiveInput",
            "reply",
            "startTask",
            "pause",
            "resume",
            "stop",
            "retry",
        ]
        .as_slice()
    );
    let capability = CapabilityId::new("startTask").expect("a declared capability");
    assert!(capability.is_known());
}

#[test]
fn a_lookup_result_reports_the_session_of_a_resolved_start() {
    // La consultazione restituisce la stessa ricevuta, con l'identificatore
    // della sessione nata.
    let mut document = fixture_json("valid/command-lookup-result.json");
    document["result"]["receipt"]["state"] = json!("succeeded");
    document["result"]["receipt"]["outcome"] = json!({ "outcome": "succeeded" });
    document["result"]["receipt"]["sessionId"] = json!("totum.session.7");
    let message = decode_value(&document).expect("a resolved start is looked up");
    match &message.body {
        Body::Controller(ControllerMessage::CommandLookupResult(result)) => {
            let CommandLookupOutcome::Found { receipt } = &result.result else {
                panic!("expected a found lookup");
            };
            assert_eq!(receipt.state, CommandState::Succeeded);
            assert_eq!(
                receipt.session_id.as_ref().map(SessionId::as_str),
                Some("totum.session.7")
            );
        }
        other => panic!("expected a command lookup result, found {other:?}"),
    }
    let encoded = encoded_object(&message);
    assert_eq!(
        encoded["result"]["receipt"]["sessionId"],
        json!("totum.session.7")
    );

    // In una ricevuta che non è finale la sessione non può comparire.
    let mut early = fixture_json("valid/command-lookup-result.json");
    early["result"]["receipt"]["sessionId"] = json!("totum.session.7");
    assert_eq!(refused_field(&early), "sessionId");
}

#[test]
fn session_start_outcomes_are_a_closed_set() {
    let started = "valid/session-start-result-started.json";
    for (outcome, expected) in [
        (
            json!({ "outcome": "started" }),
            SessionStartOutcome::Started,
        ),
        (
            json!({
                "outcome": "failed",
                "error": { "code": "invalidPayload", "retryable": false }
            }),
            SessionStartOutcome::Failed {
                error: ProtocolError::new(ErrorCode::InvalidPayload, false),
            },
        ),
        (
            json!({ "outcome": "outcomeUnknown", "reason": "connectionLost" }),
            SessionStartOutcome::OutcomeUnknown {
                reason: UnknownOutcomeReason::ConnectionLost,
            },
        ),
        (
            json!({ "outcome": "outcomeUnknown", "reason": "noAcknowledgement" }),
            SessionStartOutcome::OutcomeUnknown {
                reason: UnknownOutcomeReason::NoAcknowledgement,
            },
        ),
    ] {
        let mut document = fixture_json(started);
        document["outcome"] = outcome;
        let message =
            decode_value(&document).unwrap_or_else(|error| panic!("must decode: {error}"));
        match &message.body {
            Body::Adapter(AdapterMessage::SessionStartResult(result)) => {
                assert_eq!(result.outcome, expected);
            }
            other => panic!("expected a session start result, found {other:?}"),
        }
    }
    for (outcome, what) in [
        (
            json!({ "outcome": "succeeded" }),
            "the name of an operation outcome",
        ),
        (json!({ "outcome": "failed" }), "a failure without an error"),
        (
            json!({ "outcome": "outcomeUnknown" }),
            "an uncertain outcome without a reason",
        ),
        (
            json!({ "outcome": "outcomeUnknown", "reason": "bored" }),
            "an unknown reason",
        ),
        (json!("started"), "a string in place of the outcome"),
        (json!(null), "a null outcome"),
    ] {
        let mut document = fixture_json(started);
        document["outcome"] = outcome.clone();
        assert_eq!(refused_field(&document), "outcome", "{what}");
    }
}

// --- Assenza di panici -------------------------------------------------------

#[test]
fn truncated_and_mutated_documents_never_panic() {
    for relative in FIXTURES {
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
}
