//! Prove di accettazione di M5.1: messaggio `discoveryHint` della superficie
//! C. Specifica: `docs/m5-1-discovery-hint.md`.
//!
//! Le prove fissano il formato wire, non i nomi Rust. L'implementatore non
//! modifica questo file; una prova che sembra sbagliata si segnala nella PR.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use totum_contract::{
    ADAPTER_SUPPORTED_RANGE, ApiSurface, Body, DecodeError, Message, Version, decode, encode,
};

const FIXTURE: &str = "valid/discovery-hint.json";

fn fixture_json() -> Value {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(FIXTURE);
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|error| panic!("cannot read fixture {}: {error}", path.display()));
    serde_json::from_slice(&bytes).expect("fixture JSON")
}

fn decode_value(value: &Value) -> Result<Message, DecodeError> {
    decode(&serde_json::to_vec(value).expect("serialize"))
}

fn round_trip(value: &Value) -> Value {
    let message = decode_value(value).unwrap_or_else(|error| panic!("must decode: {error}"));
    serde_json::from_str(&encode(&message).expect("must encode")).expect("encoded JSON")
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

fn ids(count: usize) -> Value {
    Value::Array(
        (0..count)
            .map(|index| json!(format!("session-{index}")))
            .collect(),
    )
}

#[test]
fn m5_1_c01_the_fixture_is_an_adapter_message() {
    let message = decode_value(&fixture_json()).expect("must decode");
    assert!(matches!(message.body, Body::Adapter(_)), "{message:?}");
}

#[test]
fn m5_1_c02_the_hint_round_trips_with_its_wire_names() {
    let mut document = fixture_json();
    document["sessionIds"] = json!(["session-1", "session-2"]);
    let encoded = round_trip(&document);
    assert_eq!(encoded["type"], json!("discoveryHint"));
    assert_eq!(encoded["sessionIds"], json!(["session-1", "session-2"]));
    assert_eq!(encoded["surface"], json!("adapter"));
    assert!(encoded.get("correlationId").is_none(), "{encoded}");
}

#[test]
fn m5_1_c03_session_ids_are_required() {
    let mut document = fixture_json();
    document
        .as_object_mut()
        .expect("object")
        .remove("sessionIds");
    assert_eq!(refused_field(&document), "sessionIds");
}

#[test]
fn m5_1_c04_an_empty_list_is_refused() {
    let mut document = fixture_json();
    document["sessionIds"] = json!([]);
    assert_eq!(refused_field(&document), "sessionIds");
}

#[test]
fn m5_1_c05_at_most_256_sessions() {
    let mut document = fixture_json();
    document["sessionIds"] = ids(256);
    decode_value(&document).expect("256 sessions are accepted");
    document["sessionIds"] = ids(257);
    assert!(
        matches!(
            decode_value(&document),
            Err(DecodeError::LimitExceeded { field, .. }) if field == "sessionIds"
        ),
        "257 sessions must exceed the limit on sessionIds"
    );
}

#[test]
fn m5_1_c06_invalid_or_repeated_identifiers_are_refused_on_the_list() {
    for value in [
        json!([""]),
        json!(["x".repeat(129)]),
        json!([1]),
        json!([null]),
        json!("session-1"),
        json!(["session-1", "session-1"]),
    ] {
        let mut document = fixture_json();
        document["sessionIds"] = value.clone();
        assert_eq!(refused_field(&document), "sessionIds", "{value}");
    }
}

#[test]
fn m5_1_c07_the_hint_refuses_a_correlation_id() {
    let mut document = fixture_json();
    document["correlationId"] = json!("hub-1");
    assert_eq!(refused_field(&document), "correlationId");
}

#[test]
fn m5_1_c08_the_hint_exists_only_on_the_adapter_surface() {
    for (surface, expected) in [
        ("controller", ApiSurface::Controller),
        ("admin", ApiSurface::Admin),
    ] {
        let mut document = fixture_json();
        document["surface"] = json!(surface);
        assert!(
            matches!(
                decode_value(&document),
                Err(DecodeError::UnknownMessageType { surface, .. }) if surface == expected
            ),
            "discoveryHint must not exist on the {surface} surface"
        );
    }
}

#[test]
fn m5_1_c09_unknown_fields_are_ignored() {
    let mut document = fixture_json();
    document["reason"] = json!("capabilitiesChanged");
    let encoded = round_trip(&document);
    assert!(encoded.get("reason").is_none(), "{encoded}");
    assert_eq!(encoded["sessionIds"], json!(["session-1"]));
}

#[test]
fn m5_1_c10_the_adapter_surface_stays_at_1_0() {
    assert_eq!(ADAPTER_SUPPORTED_RANGE.min(), Version::new(1, 0));
    assert_eq!(ADAPTER_SUPPORTED_RANGE.max(), Version::new(1, 0));
}
