//! Complementi delle prove di accettazione di M2.1 sui messaggi
//! `requestRaised` e `requestResolved`: valori decodificati e casi limite.
//!
//! Le prove di accettazione fissano il formato wire con il round-trip. Queste
//! verificano i valori tipizzati, come le prove delle fixture fanno per gli
//! altri messaggi, e i confini che l'accettazione non tocca: `reportedRisk`
//! non stringa oppure `null`, un nome di classe che non coincide per
//! maiuscole o per spazi, il testo di `explanation`, la correlazione e le
//! altre superfici. Specifica: `docs/m2-hub.md`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use totum_contract::{
    ActionDigest, AdapterMessage, ApiSurface, Body, DecodeError, EncodeError, Envelope, Message,
    MessageId, MessageType, RequestId, RequestKind, RequestRaised, RequestResolution,
    RequestResolved, RiskClass, SessionId, StructuredAction, ValidationError, Version, decode,
    encode,
};

const DIGEST: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

const NEW_FIXTURES: [&str; 3] = [
    "valid/request-raised.json",
    "valid/request-raised-minimal.json",
    "valid/request-resolved.json",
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
    serde_json::from_slice(&fixture_bytes(relative)).expect("fixture JSON")
}

fn decode_value(value: &Value) -> Result<Message, DecodeError> {
    decode(&serde_json::to_vec(value).expect("serialize"))
}

/// Documento codificato di un messaggio tipizzato.
fn encoded_object(message: &Message) -> Value {
    let encoded = encode(message).expect("must encode");
    serde_json::from_str(&encoded).expect("encoded JSON")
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

fn raised_of(message: &Message) -> &RequestRaised {
    match &message.body {
        Body::Adapter(AdapterMessage::RequestRaised(raised)) => raised,
        other => panic!("expected a raised request, found {other:?}"),
    }
}

fn synthetic_raised(reported_risk: Option<RiskClass>) -> RequestRaised {
    RequestRaised {
        session_id: SessionId::new("session-9").expect("synthetic session identifier"),
        session_revision: 4,
        request_id: RequestId::new("request-9").expect("synthetic request identifier"),
        kind: RequestKind::Input,
        action: StructuredAction {
            description: "Answer the runtime question".to_owned(),
            digest: ActionDigest::new("0123456789abcdef").expect("synthetic digest"),
        },
        explanation: None,
        expires_at_unix_ms: None,
        reported_risk,
    }
}

fn adapter_message(body: AdapterMessage) -> Message {
    Message {
        envelope: Envelope::new(
            ApiSurface::Adapter,
            Version::new(1, 0),
            MessageId::new("hub-m2-1").expect("synthetic message identifier"),
            body.message_type(),
        ),
        body: Body::Adapter(body),
    }
}

// --- Valori decodificati -----------------------------------------------------

#[test]
fn a_raised_request_decodes_to_its_typed_values() {
    let message = decode(&fixture_bytes("valid/request-raised.json")).expect("must decode");
    assert_eq!(message.surface(), ApiSurface::Adapter);
    assert_eq!(message.message_type(), MessageType::RequestRaised);
    assert_eq!(message.envelope.correlation_id, None);
    let raised = raised_of(&message);
    assert_eq!(raised.session_id.as_str(), "session-1");
    assert_eq!(raised.session_revision, 2);
    assert_eq!(raised.request_id.as_str(), "request-1");
    assert_eq!(raised.kind, RequestKind::Approval);
    assert_eq!(raised.action.description, "Run the project test suite");
    assert_eq!(raised.action.digest.as_str(), DIGEST);
    assert_eq!(
        raised.explanation.as_deref(),
        Some("The runtime needs permission to execute the test command")
    );
    assert_eq!(raised.expires_at_unix_ms, Some(1_893_456_000_000));
    assert_eq!(raised.reported_risk, Some(RiskClass::Medium));
}

#[test]
fn a_minimal_raised_request_has_no_optional_values() {
    let message = decode(&fixture_bytes("valid/request-raised-minimal.json")).expect("must decode");
    let raised = raised_of(&message);
    assert_eq!(raised.session_revision, 1);
    assert_eq!(raised.request_id.as_str(), "request-2");
    assert_eq!(raised.kind, RequestKind::Input);
    assert_eq!(raised.action.digest.as_str(), DIGEST);
    assert_eq!(raised.explanation, None);
    assert_eq!(raised.expires_at_unix_ms, None);
    assert_eq!(raised.reported_risk, None);
}

#[test]
fn a_resolved_request_decodes_to_its_typed_values() {
    let message = decode(&fixture_bytes("valid/request-resolved.json")).expect("must decode");
    assert_eq!(message.message_type(), MessageType::RequestResolved);
    let Body::Adapter(AdapterMessage::RequestResolved(resolved)) = message.body else {
        panic!("expected a resolved request");
    };
    assert_eq!(resolved.session_id.as_str(), "session-1");
    assert_eq!(resolved.request_id.as_str(), "request-1");
    assert_eq!(resolved.resolution, RequestResolution::Applied);

    let mut document = fixture_json("valid/request-resolved.json");
    document["resolution"] = json!("outcomeUnknown");
    let message = decode_value(&document).expect("an uncertain resolution decodes");
    let Body::Adapter(AdapterMessage::RequestResolved(resolved)) = message.body else {
        panic!("expected a resolved request");
    };
    assert_eq!(resolved.resolution, RequestResolution::OutcomeUnknown);
}

#[test]
fn the_new_types_belong_to_the_adapter_surface_only() {
    assert_eq!(
        MessageType::parse(ApiSurface::Adapter, "requestRaised"),
        Some(MessageType::RequestRaised)
    );
    assert_eq!(
        MessageType::parse(ApiSurface::Adapter, "requestResolved"),
        Some(MessageType::RequestResolved)
    );
    assert_eq!(MessageType::RequestRaised.wire_name(), "requestRaised");
    assert_eq!(MessageType::RequestResolved.wire_name(), "requestResolved");
    assert_eq!(MessageType::RequestRaised.surface(), ApiSurface::Adapter);
    assert_eq!(MessageType::RequestResolved.surface(), ApiSurface::Adapter);
    for surface in [ApiSurface::Admin, ApiSurface::Controller] {
        assert_eq!(
            MessageType::parse(surface, "requestRaised"),
            None,
            "the same name is unknown on another surface"
        );
        assert_eq!(MessageType::parse(surface, "requestResolved"), None);
    }
    assert!(!MessageType::RequestRaised.requires_correlation());
    assert!(!MessageType::RequestResolved.requires_correlation());
}

// --- Classe di rischio riportata ---------------------------------------------

#[test]
fn a_reported_risk_that_is_not_a_string_is_refused_on_its_field() {
    for value in [
        json!(7),
        json!(-1),
        json!(1.5),
        json!(true),
        json!([]),
        json!({}),
    ] {
        let mut document = fixture_json("valid/request-raised.json");
        document["reportedRisk"] = value;
        assert_eq!(refused_field(&document), "reportedRisk");
    }
}

#[test]
fn an_explicit_null_reported_risk_is_absent() {
    let mut document = fixture_json("valid/request-raised.json");
    document["reportedRisk"] = Value::Null;
    let message = decode_value(&document).expect("an explicit null is an absent class");
    assert_eq!(raised_of(&message).reported_risk, None);
    assert!(encoded_object(&message).get("reportedRisk").is_none());
}

#[test]
fn a_reported_class_is_recognized_only_by_its_exact_name() {
    for (name, class) in [
        ("low", RiskClass::Low),
        ("medium", RiskClass::Medium),
        ("high", RiskClass::High),
    ] {
        let mut document = fixture_json("valid/request-raised.json");
        document["reportedRisk"] = json!(name);
        let message = decode_value(&document).expect("a known class decodes");
        assert_eq!(raised_of(&message).reported_risk, Some(class), "{name}");
    }

    // Un nome vicino ma diverso non è una classe: vale come assente, senza
    // errori e senza avvicinarlo alla classe che somiglia.
    for name in ["Low", "LOW", "high ", " none", "", "veryHigh"] {
        let mut document = fixture_json("valid/request-raised.json");
        document["reportedRisk"] = json!(name);
        let message = decode_value(&document)
            .unwrap_or_else(|error| panic!("{name:?} must decode as absent: {error}"));
        assert_eq!(raised_of(&message).reported_risk, None, "{name:?}");
        assert!(encoded_object(&message).get("reportedRisk").is_none());
    }
}

// --- Testi e altri campi -----------------------------------------------------

#[test]
fn explanation_is_a_short_text() {
    let mut document = fixture_json("valid/request-raised.json");
    document["explanation"] = json!("x".repeat(256));
    decode_value(&document).expect("256 characters are within the limit");

    // Più restrittivo del dettaglio della superficie B: niente righe né testo vuoto.
    document["explanation"] = json!("two\nlines");
    assert_eq!(refused_field(&document), "explanation");
    document["explanation"] = json!("");
    assert_eq!(refused_field(&document), "explanation");

    document["explanation"] = Value::Null;
    let message = decode_value(&document).expect("an explicit null is an absent explanation");
    assert_eq!(raised_of(&message).explanation, None);
    assert!(encoded_object(&message).get("explanation").is_none());
}

#[test]
fn a_kind_that_is_not_a_request_kind_is_refused_on_its_field() {
    for value in [
        json!("decision"),
        json!(1),
        json!(null),
        json!(["approval"]),
    ] {
        let mut document = fixture_json("valid/request-raised.json");
        document["kind"] = value.clone();
        assert_eq!(refused_field(&document), "kind", "{value}");
    }
}

#[test]
fn the_new_types_refuse_a_correlation_id() {
    for relative in NEW_FIXTURES {
        let mut document = fixture_json(relative);
        document["correlationId"] = json!("hub-1");
        assert!(matches!(
            decode_value(&document),
            Err(DecodeError::InvalidField { field, .. }) if field == "correlationId"
        ));
    }
}

#[test]
fn the_new_types_do_not_exist_on_the_admin_surface() {
    for relative in NEW_FIXTURES {
        let mut document = fixture_json(relative);
        document["surface"] = json!("admin");
        assert!(
            matches!(
                decode_value(&document),
                Err(DecodeError::UnknownMessageType {
                    surface: ApiSurface::Admin,
                    ..
                })
            ),
            "{relative} must not exist on the admin surface"
        );
    }
}

#[test]
fn unknown_fields_of_a_request_are_ignored() {
    let mut document = fixture_json("valid/request-raised.json");
    document["futureField"] = json!({ "note": "ignored" });
    let message = decode_value(&document).expect("unknown fields are ignored");
    assert_eq!(raised_of(&message).request_id.as_str(), "request-1");
    assert!(encoded_object(&message).get("futureField").is_none());
}

// --- Codifica ----------------------------------------------------------------

#[test]
fn encoding_omits_absent_optional_fields_and_keeps_every_reported_class() {
    for (class, name) in [
        (None, None),
        (Some(RiskClass::Low), Some("low")),
        (Some(RiskClass::Medium), Some("medium")),
        (Some(RiskClass::High), Some("high")),
    ] {
        let message = adapter_message(AdapterMessage::RequestRaised(synthetic_raised(class)));
        let encoded = encoded_object(&message);
        let object = encoded.as_object().expect("object");
        assert_eq!(encoded["type"], json!("requestRaised"));
        assert!(!object.contains_key("explanation"));
        assert!(!object.contains_key("expiresAtUnixMs"));
        assert_eq!(object.get("reportedRisk").and_then(Value::as_str), name);
        assert_eq!(decode_value(&encoded).expect("re-decode"), message);
    }

    let message = adapter_message(AdapterMessage::RequestResolved(RequestResolved {
        session_id: SessionId::new("session-9").expect("synthetic session identifier"),
        request_id: RequestId::new("request-9").expect("synthetic request identifier"),
        resolution: RequestResolution::OutcomeUnknown,
    }));
    let encoded = encoded_object(&message);
    assert_eq!(encoded["type"], json!("requestResolved"));
    assert_eq!(encoded["resolution"], json!("outcomeUnknown"));
    assert_eq!(decode_value(&encoded).expect("re-decode"), message);
}

#[test]
fn encoding_refuses_a_request_the_decoding_would_refuse() {
    let mut zero_revision = synthetic_raised(None);
    zero_revision.session_revision = 0;
    let mut zero_expiry = synthetic_raised(None);
    zero_expiry.expires_at_unix_ms = Some(0);
    for (raised, field) in [
        (zero_revision, "sessionRevision"),
        (zero_expiry, "expiresAtUnixMs"),
    ] {
        assert!(matches!(
            encode(&adapter_message(AdapterMessage::RequestRaised(raised))),
            Err(EncodeError::InvalidMessage(ValidationError::InvalidField {
                field: refused,
                ..
            })) if refused == field
        ));
    }
}

#[test]
fn an_envelope_cannot_rename_a_request_body() {
    let mut message = decode(&fixture_bytes("valid/request-raised.json")).expect("must decode");
    message.envelope.message_type = MessageType::RequestResolved;
    assert_eq!(message.body.message_type(), MessageType::RequestRaised);
    assert!(matches!(
        message.validate(),
        Err(ValidationError::InvalidField { field, .. }) if field == "type"
    ));
    assert!(matches!(
        encode(&message),
        Err(EncodeError::InvalidMessage(ValidationError::InvalidField { field, .. }))
            if field == "type"
    ));
}

// --- Assenza di panici -------------------------------------------------------

#[test]
fn truncated_and_mutated_request_documents_never_panic() {
    for relative in NEW_FIXTURES {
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
