//! Complementi delle prove di accettazione di M5.1 sul messaggio
//! `discoveryHint`: valori decodificati e casi limite.
//!
//! Le prove di accettazione fissano il formato wire con il round-trip e i
//! rifiuti principali. Queste verificano i valori tipizzati e i confini che
//! l'accettazione non tocca: l'appartenenza del tipo alla sola superficie
//! dell'adapter, `sessionIds` nullo o di un tipo diverso, il limite riportato
//! prima del contenuto, i rifiuti simmetrici in codifica e l'assenza di panici
//! sui documenti troncati o alterati. Specifica:
//! `docs/m5-1-discovery-hint.md`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use totum_contract::limits::MAX_HINTED_SESSIONS;
use totum_contract::{
    AdapterMessage, ApiSurface, Body, Correlation, DecodeError, DiscoveryHint, EncodeError,
    Envelope, Message, MessageId, MessageType, SessionId, ValidationError, Version, decode, encode,
};

const FIXTURE: &str = "valid/discovery-hint.json";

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

fn hint_of(message: &Message) -> &DiscoveryHint {
    match &message.body {
        Body::Adapter(AdapterMessage::DiscoveryHint(hint)) => hint,
        other => panic!("expected a discovery hint, found {other:?}"),
    }
}

fn hint(session_ids: &[&str]) -> DiscoveryHint {
    DiscoveryHint {
        session_ids: session_ids
            .iter()
            .map(|id| SessionId::new(*id).expect("synthetic session identifier"))
            .collect(),
    }
}

fn adapter_message(body: AdapterMessage) -> Message {
    Message {
        envelope: Envelope::new(
            ApiSurface::Adapter,
            Version::new(1, 0),
            MessageId::new("hub-m5-1").expect("synthetic message identifier"),
            body.message_type(),
        ),
        body: Body::Adapter(body),
    }
}

// --- Valori decodificati -----------------------------------------------------

#[test]
fn a_hint_decodes_to_its_typed_values() {
    let message = decode(&fixture_bytes(FIXTURE)).expect("must decode");
    assert_eq!(message.surface(), ApiSurface::Adapter);
    assert_eq!(message.message_type(), MessageType::DiscoveryHint);
    assert_eq!(message.envelope.correlation_id, None);
    let hint = hint_of(&message);
    assert_eq!(hint.session_ids.len(), 1);
    assert_eq!(hint.session_ids[0].as_str(), "session-1");
}

#[test]
fn the_hint_type_belongs_to_the_adapter_surface_only() {
    assert_eq!(
        MessageType::parse(ApiSurface::Adapter, "discoveryHint"),
        Some(MessageType::DiscoveryHint)
    );
    assert_eq!(MessageType::DiscoveryHint.wire_name(), "discoveryHint");
    assert_eq!(MessageType::DiscoveryHint.surface(), ApiSurface::Adapter);
    for surface in [ApiSurface::Admin, ApiSurface::Controller] {
        assert_eq!(
            MessageType::parse(surface, "discoveryHint"),
            None,
            "the same name is unknown on another surface"
        );
    }
    // Non è una risposta: la correlazione è vietata, non facoltativa.
    assert_eq!(
        MessageType::DiscoveryHint.correlation(),
        Correlation::Forbidden
    );
    assert!(!MessageType::DiscoveryHint.requires_correlation());
}

#[test]
fn the_hint_does_not_exist_on_the_admin_surface() {
    let mut document = fixture_json(FIXTURE);
    document["surface"] = json!("admin");
    assert!(matches!(
        decode_value(&document),
        Err(DecodeError::UnknownMessageType {
            surface: ApiSurface::Admin,
            ..
        })
    ));
}

// --- `sessionIds` ------------------------------------------------------------

#[test]
fn a_null_list_is_refused_on_its_field_and_is_not_a_missing_field() {
    let mut document = fixture_json(FIXTURE);
    document["sessionIds"] = Value::Null;
    assert!(matches!(
        decode_value(&document),
        Err(DecodeError::InvalidField { field, .. }) if field == "sessionIds"
    ));
}

#[test]
fn a_list_of_anything_but_identifiers_is_refused_on_the_list() {
    for value in [
        json!([["session-1"]]),
        json!([{}]),
        json!([true]),
        json!([1.5]),
        json!({ "session-1": true }),
        json!("session-1"),
    ] {
        let mut document = fixture_json(FIXTURE);
        document["sessionIds"] = value.clone();
        assert_eq!(refused_field(&document), "sessionIds", "{value}");
    }
}

#[test]
fn the_limit_is_reported_on_the_list_before_its_content() {
    // Il limite si conta sugli elementi: oltre 256 è `LimitExceeded` sul campo,
    // prima ancora di guardare che cosa contiene.
    let mut document = fixture_json(FIXTURE);
    document["sessionIds"] = Value::Array(vec![json!("repeated"); MAX_HINTED_SESSIONS + 1]);
    assert!(matches!(
        decode_value(&document),
        Err(DecodeError::LimitExceeded { field, limit, found }) if field == "sessionIds"
            && limit == MAX_HINTED_SESSIONS
            && found == MAX_HINTED_SESSIONS + 1
    ));
    // Entro il limite, un elemento ripetuto resta un contenuto non valido.
    let mut document = fixture_json(FIXTURE);
    document["sessionIds"] = Value::Array(vec![json!("repeated"); MAX_HINTED_SESSIONS]);
    assert!(matches!(
        decode_value(&document),
        Err(DecodeError::InvalidField { field, .. }) if field == "sessionIds"
    ));
}

#[test]
fn the_order_of_the_sessions_survives_the_round_trip() {
    let message = adapter_message(AdapterMessage::DiscoveryHint(hint(&[
        "session-9",
        "session-1",
        "session-5",
    ])));
    let encoded = encoded_object(&message);
    assert_eq!(
        encoded["sessionIds"],
        json!(["session-9", "session-1", "session-5"])
    );
    assert_eq!(decode_value(&encoded).expect("re-decode"), message);

    // Una lista di 256 identificativi distinti è dentro il limite.
    let session_ids: Vec<String> = (0..MAX_HINTED_SESSIONS)
        .map(|index| format!("session-{index}"))
        .collect();
    let mut document = fixture_json(FIXTURE);
    document["sessionIds"] = json!(session_ids);
    let message = decode_value(&document).expect("256 sessions are accepted");
    let hint = hint_of(&message);
    assert_eq!(hint.session_ids.len(), MAX_HINTED_SESSIONS);
    assert_eq!(hint.session_ids[255].as_str(), "session-255");
}

// --- Codifica ----------------------------------------------------------------

#[test]
fn encoding_refuses_a_hint_the_decoding_would_refuse() {
    let refused =
        |hint: DiscoveryHint| match encode(&adapter_message(AdapterMessage::DiscoveryHint(hint))) {
            Err(EncodeError::InvalidMessage(error)) => error,
            other => panic!("expected an invalid message, found {other:?}"),
        };
    let mut empty = hint(&["session-9"]);
    empty.session_ids.clear();
    assert!(matches!(
        refused(empty),
        ValidationError::InvalidField { field, .. } if field == "sessionIds"
    ));

    assert!(matches!(
        refused(hint(&["session-9", "session-9"])),
        ValidationError::InvalidField { field, .. } if field == "sessionIds"
    ));

    let too_many: Vec<String> = (0..=MAX_HINTED_SESSIONS)
        .map(|index| format!("session-{index}"))
        .collect();
    let names: Vec<&str> = too_many.iter().map(String::as_str).collect();
    assert!(matches!(
        refused(hint(&names)),
        ValidationError::LimitExceeded { field, limit, found }
            if field == "sessionIds"
                && limit == MAX_HINTED_SESSIONS
                && found == MAX_HINTED_SESSIONS + 1
    ));
}

#[test]
fn an_envelope_cannot_rename_a_hint_body() {
    let mut message = decode(&fixture_bytes(FIXTURE)).expect("must decode");
    message.envelope.message_type = MessageType::RequestResolved;
    assert_eq!(message.body.message_type(), MessageType::DiscoveryHint);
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
fn truncated_and_mutated_hint_documents_never_panic() {
    let bytes = fixture_bytes(FIXTURE);
    for length in 0..bytes.len() {
        let _ = decode(&bytes[..length]);
    }
    let mut mutated = bytes;
    if let Some(last) = mutated.last_mut() {
        *last = 0xFF;
    }
    let _ = decode(&mutated);
}
