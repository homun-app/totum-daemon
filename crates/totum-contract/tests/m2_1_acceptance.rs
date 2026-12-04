//! Prove di accettazione di M2.1: messaggi `requestRaised` e
//! `requestResolved` della superficie C. Specifica: `docs/m2-hub.md`.
//!
//! Le prove fissano il formato wire, non i nomi Rust. L'implementatore non
//! modifica questo file; una prova che sembra sbagliata si segnala nella PR.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use totum_contract::{
    ADAPTER_SUPPORTED_RANGE, Body, DecodeError, Message, Version, decode, encode,
};

fn fixture_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(relative)
}

fn fixture_json(relative: &str) -> Value {
    let bytes = std::fs::read(fixture_path(relative))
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

fn is_adapter_message(value: &Value) -> bool {
    matches!(
        decode_value(value).expect("must decode").body,
        Body::Adapter(_)
    )
}

/// Tipo wire del messaggio dopo decodifica e ricodifica.
fn decoded_type(value: &Value) -> Value {
    round_trip(value)["type"].clone()
}

// --- requestRaised ----------------------------------------------------------

#[test]
fn m2_1_a01_a_full_request_raised_round_trips_unchanged() {
    let fixture = fixture_json("valid/request-raised.json");
    assert_eq!(round_trip(&fixture), fixture);
    assert_eq!(decoded_type(&fixture), json!("requestRaised"));
}

#[test]
fn m2_1_a02_optional_fields_are_omitted_when_absent() {
    let fixture = fixture_json("valid/request-raised-minimal.json");
    let encoded = round_trip(&fixture);
    assert_eq!(encoded, fixture);
    let object = encoded.as_object().expect("object");
    for field in ["explanation", "expiresAtUnixMs", "reportedRisk"] {
        assert!(!object.contains_key(field), "{field} must be omitted");
    }
}

#[test]
fn m2_1_a03_both_request_kinds_are_accepted() {
    for kind in ["approval", "input"] {
        let mut value = fixture_json("valid/request-raised.json");
        value["kind"] = json!(kind);
        assert_eq!(round_trip(&value)["kind"], json!(kind));
    }
    let mut value = fixture_json("valid/request-raised.json");
    value["kind"] = json!("approve");
    assert_eq!(refused_field(&value), "kind");
}

#[test]
fn m2_1_a04_the_session_revision_must_be_positive() {
    let value = fixture_json("invalid/request-raised-zero-revision.json");
    assert_eq!(refused_field(&value), "sessionRevision");
}

#[test]
fn m2_1_a05_the_action_digest_keeps_its_format() {
    let value = fixture_json("invalid/request-raised-bad-digest.json");
    assert_eq!(refused_field(&value), "action");
}

#[test]
fn m2_1_a06_the_action_is_mandatory() {
    let value = fixture_json("invalid/request-raised-missing-action.json");
    assert_eq!(refused_field(&value), "action");
}

#[test]
fn m2_1_a07_every_reported_risk_class_is_kept() {
    for class in ["low", "medium", "high"] {
        let mut value = fixture_json("valid/request-raised.json");
        value["reportedRisk"] = json!(class);
        assert_eq!(round_trip(&value)["reportedRisk"], json!(class));
    }
}

#[test]
fn m2_1_a08_an_unknown_reported_risk_is_treated_as_absent() {
    // Un adapter più recente può riportare una classe che questa revisione non
    // conosce: non è un errore e non diventa una classe inventata. Vale come
    // assente, quindi `high` con conferma nell'hub (AD-019).
    let mut value = fixture_json("valid/request-raised.json");
    value["reportedRisk"] = json!("critical");
    let encoded = round_trip(&value);
    assert!(
        !encoded
            .as_object()
            .expect("object")
            .contains_key("reportedRisk"),
        "an unknown class must decode as absent: {encoded}"
    );
    value["reportedRisk"] = json!(7);
    assert_eq!(refused_field(&value), "reportedRisk");
}

#[test]
fn m2_1_a09_texts_keep_the_short_text_limits() {
    let long = "x".repeat(257);
    let mut value = fixture_json("valid/request-raised.json");
    value["action"]["description"] = json!(long);
    assert_eq!(refused_field(&value), "action.description");

    let mut value = fixture_json("valid/request-raised.json");
    value["explanation"] = json!("y".repeat(257));
    assert_eq!(refused_field(&value), "explanation");

    let mut value = fixture_json("valid/request-raised.json");
    value["action"]["description"] = json!("x".repeat(256));
    decode_value(&value).expect("256 characters are within the limit");
}

#[test]
fn m2_1_a10_an_expiry_of_zero_is_refused() {
    let mut value = fixture_json("valid/request-raised.json");
    value["expiresAtUnixMs"] = json!(0);
    assert_eq!(refused_field(&value), "expiresAtUnixMs");
}

#[test]
fn m2_1_a11_a_request_needs_session_and_request_ids() {
    for field in ["sessionId", "requestId", "sessionRevision", "kind"] {
        let mut value = fixture_json("valid/request-raised.json");
        value.as_object_mut().expect("object").remove(field);
        assert_eq!(refused_field(&value), field);
    }
}

// --- requestResolved --------------------------------------------------------

#[test]
fn m2_1_a12_request_resolved_round_trips_with_both_resolutions() {
    let fixture = fixture_json("valid/request-resolved.json");
    assert_eq!(round_trip(&fixture), fixture);
    assert_eq!(decoded_type(&fixture), json!("requestResolved"));
    let mut unknown = fixture.clone();
    unknown["resolution"] = json!("outcomeUnknown");
    assert_eq!(round_trip(&unknown)["resolution"], json!("outcomeUnknown"));
}

#[test]
fn m2_1_a13_an_unknown_resolution_is_refused() {
    let value = fixture_json("invalid/request-resolved-unknown-resolution.json");
    assert_eq!(refused_field(&value), "resolution");
}

#[test]
fn m2_1_a14_request_resolved_needs_its_three_fields() {
    for field in ["sessionId", "requestId", "resolution"] {
        let mut value = fixture_json("valid/request-resolved.json");
        value.as_object_mut().expect("object").remove(field);
        assert_eq!(refused_field(&value), field);
    }
}

// --- Superficie e versione --------------------------------------------------

#[test]
fn m2_1_a15_the_new_types_exist_only_on_the_adapter_surface() {
    for relative in ["valid/request-raised.json", "valid/request-resolved.json"] {
        let mut value = fixture_json(relative);
        assert!(is_adapter_message(&value), "{relative}");
        value["surface"] = json!("controller");
        assert!(
            matches!(
                decode_value(&value),
                Err(DecodeError::UnknownMessageType { .. })
            ),
            "{relative} must not exist on the controller surface"
        );
    }
}

#[test]
fn m2_1_a16_the_adapter_surface_stays_at_1_0() {
    assert_eq!(ADAPTER_SUPPORTED_RANGE.min(), Version::new(1, 0));
    assert_eq!(ADAPTER_SUPPORTED_RANGE.max(), Version::new(1, 0));
}
