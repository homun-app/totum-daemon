//! Prove di accettazione di M2.2 sul contratto: messaggio `sessionUpdate`
//! della superficie B, la vista della sessione per il controller, e la
//! revisione corrente della richiesta in `requestUpdate`.
//! Specifica: `docs/m2-hub.md`, sezione M2.2.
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

#[test]
fn m2_2_c01_session_update_decodes_on_the_controller_surface_and_round_trips() {
    let value = fixture_json("valid/session-update.json");
    let message = decode_value(&value).expect("must decode");
    assert!(
        matches!(message.body, Body::Controller(_)),
        "sessionUpdate is a controller message: {message:?}"
    );
    assert_eq!(round_trip(&value), value);
}

#[test]
fn m2_2_c02_an_ended_session_without_unavailable_capabilities_round_trips() {
    let value = fixture_json("valid/session-update-ended.json");
    let encoded = round_trip(&value);
    assert_eq!(encoded, value);
    assert!(
        encoded["session"].get("unavailableCapabilities").is_none(),
        "an empty list is not written"
    );
}

#[test]
fn m2_2_c03_optional_fields_absent_are_not_written() {
    let mut value = fixture_json("valid/session-update.json");
    value["session"]
        .as_object_mut()
        .expect("session object")
        .remove("unavailableCapabilities");
    let encoded = round_trip(&value);
    assert!(encoded["session"].get("unavailableCapabilities").is_none());
    assert!(encoded["session"].get("ended").is_none());
    assert_eq!(encoded, value);
}

#[test]
fn m2_2_c04_session_update_does_not_exist_on_the_adapter_surface() {
    let mut value = fixture_json("valid/session-update.json");
    value["surface"] = json!("adapter");
    assert!(
        matches!(
            decode_value(&value),
            Err(DecodeError::UnknownMessageType { .. })
        ),
        "sessionUpdate must be unknown on the adapter surface"
    );
}

#[test]
fn m2_2_c05_revision_zero_is_the_state_from_discovery_and_negative_is_refused() {
    let mut value = fixture_json("valid/session-update.json");
    value["session"]["revision"] = json!(0);
    assert_eq!(
        round_trip(&value),
        value,
        "a session just discovered has revision 0 and must be publishable"
    );
    let negative = fixture_json("invalid/session-update-negative-revision.json");
    let field = refused_field(&negative);
    assert!(
        field == "session" || field == "revision",
        "unexpected field {field}"
    );
}

#[test]
fn m2_2_c06_a_capability_cannot_be_both_effective_and_unavailable() {
    let value = fixture_json("invalid/session-update-also-declared.json");
    assert_eq!(refused_field(&value), "unavailableCapabilities");
}

#[test]
fn m2_2_c07_product_is_required() {
    let value = fixture_json("invalid/session-update-missing-product.json");
    let field = refused_field(&value);
    assert!(
        field == "session" || field == "productId",
        "unexpected field {field}"
    );
}

#[test]
fn m2_2_c08_an_unknown_session_state_is_refused() {
    let mut value = fixture_json("valid/session-update.json");
    value["session"]["state"] = json!("sleeping");
    let field = refused_field(&value);
    assert!(
        field == "session" || field == "state",
        "unexpected field {field}"
    );
}

#[test]
fn m2_2_c09_an_unknown_capability_reason_is_refused() {
    let mut value = fixture_json("valid/session-update.json");
    value["session"]["unavailableCapabilities"][0]["reason"] = json!("someFutureReason");
    let field = refused_field(&value);
    assert!(
        field == "session" || field == "unavailableCapabilities",
        "unexpected field {field}"
    );
}

// --- requestUpdate: revisione corrente della richiesta ----------------------

#[test]
fn m2_2_c10_request_update_carries_the_current_request_revision() {
    let value = fixture_json("valid/request-update.json");
    let encoded = round_trip(&value);
    assert_eq!(encoded, value);
    assert_eq!(encoded["revision"], json!(1));
}

#[test]
fn m2_2_c11_request_update_without_revision_is_refused() {
    let mut value = fixture_json("valid/request-update.json");
    value.as_object_mut().expect("object").remove("revision");
    assert_eq!(refused_field(&value), "revision");
}

#[test]
fn m2_2_c12_request_revision_starts_at_one() {
    let mut value = fixture_json("valid/request-update.json");
    value["revision"] = json!(0);
    assert_eq!(refused_field(&value), "revision");
}
