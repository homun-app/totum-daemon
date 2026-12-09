//! Prove di accettazione di C3 sul contratto: la vista della sessione porta i
//! riferimenti opachi alla conversazione e all'esecuzione del runtime.
//! Specifica: `docs/c3-session-references.md`, decisione AD-038.
//!
//! Le prove fissano il formato wire, non i nomi Rust. L'implementatore non
//! modifica questo file; una prova che sembra sbagliata si segnala nella PR.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use totum_contract::{Body, DecodeError, Message, decode, encode};

fn fixture_json(relative: &str) -> Value {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(relative);
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|error| panic!("cannot read fixture {relative}: {error}"));
    serde_json::from_slice(&bytes).expect("fixture JSON")
}

fn decode_value(value: &Value) -> Result<Message, DecodeError> {
    decode(&serde_json::to_vec(value).expect("serialize"))
}

fn round_trip(value: &Value) -> Value {
    let message = decode_value(value).unwrap_or_else(|error| panic!("must decode: {error}"));
    serde_json::from_str(&encode(&message).expect("must encode")).expect("encoded JSON")
}

fn refused_field(value: &Value) -> String {
    match decode_value(value) {
        Ok(message) => panic!("must be refused, decoded {message:?}"),
        Err(DecodeError::InvalidField { field, .. }) => field,
        Err(DecodeError::LimitExceeded { field, .. }) => field,
        Err(DecodeError::MissingField { field }) => field.to_owned(),
        Err(other) => panic!("unexpected error kind: {other:?}"),
    }
}

/// La vista della fixture con i due riferimenti del runtime.
fn with_references() -> Value {
    let mut value = fixture_json("valid/session-update.json");
    value["session"]["conversation"] = json!({ "conversationId": "conv.shared" });
    value["session"]["execution"] = json!({ "executionId": "4242:1796398588002" });
    value
}

#[test]
fn c3_c01_the_two_references_round_trip() {
    let value = with_references();
    let message = decode_value(&value).expect("must decode");
    assert!(
        matches!(message.body, Body::Controller(_)),
        "sessionUpdate is a controller message: {message:?}"
    );
    let encoded = round_trip(&value);
    assert_eq!(encoded, value);
    assert_eq!(
        encoded["session"]["conversation"],
        json!({ "conversationId": "conv.shared" })
    );
    assert_eq!(
        encoded["session"]["execution"],
        json!({ "executionId": "4242:1796398588002" })
    );
}

#[test]
fn c3_c02_a_document_journaled_before_c3_stays_readable() {
    let value = fixture_json("valid/session-update.json");
    let encoded = round_trip(&value);
    assert_eq!(
        encoded, value,
        "an old document decodes and re-encodes as it was"
    );
    assert!(
        encoded["session"].get("conversation").is_none(),
        "the references are not invented for an old document"
    );
    assert!(encoded["session"].get("execution").is_none());
}

#[test]
fn c3_c03_an_explicit_null_equals_absent() {
    let mut value = fixture_json("valid/session-update.json");
    value["session"]["conversation"] = Value::Null;
    value["session"]["execution"] = Value::Null;
    let encoded = round_trip(&value);
    assert!(encoded["session"].get("conversation").is_none());
    assert!(encoded["session"].get("execution").is_none());
}

#[test]
fn c3_c04_an_invalid_conversation_identifier_is_refused_on_the_session() {
    for invalid in ["", "conv shared", "conv/shared"] {
        let mut value = with_references();
        value["session"]["conversation"] = json!({ "conversationId": invalid });
        assert_eq!(refused_field(&value), "session", "{invalid:?}");
    }
}

#[test]
fn c3_c05_an_invalid_execution_identifier_is_refused_on_the_session() {
    let long = "x".repeat(300);
    for invalid in ["", "4242 : 1", "exec one", long.as_str()] {
        let mut value = with_references();
        value["session"]["execution"] = json!({ "executionId": invalid });
        assert_eq!(refused_field(&value), "session", "{invalid:?}");
    }
}

#[test]
fn c3_c06_a_reference_that_is_not_an_object_is_refused() {
    let mut value = with_references();
    value["session"]["conversation"] = json!("conv.shared");
    assert_eq!(refused_field(&value), "session");
    let mut value = with_references();
    value["session"]["execution"] = json!(4242);
    assert_eq!(refused_field(&value), "session");
}

#[test]
fn c3_c07_a_reference_without_its_identifier_is_refused() {
    let mut value = with_references();
    value["session"]["conversation"] = json!({});
    assert_eq!(refused_field(&value), "session");
    let mut value = with_references();
    value["session"]["execution"] = json!({ "conversationId": "conv.shared" });
    assert_eq!(refused_field(&value), "session");
}

#[test]
fn c3_c08_unknown_fields_inside_a_reference_are_ignored() {
    let mut value = with_references();
    value["session"]["conversation"]["pid"] = json!(4242);
    let encoded = round_trip(&value);
    assert_eq!(
        encoded["session"]["conversation"],
        json!({ "conversationId": "conv.shared" }),
        "an unconsumed field inside a reference is ignored"
    );
}
