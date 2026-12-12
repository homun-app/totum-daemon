//! Prove di accettazione di D12 P6: messaggi della finestra di pairing sulla
//! superficie A. Specifica: `docs/pairing-endpoint.md`.
//!
//! Le prove fissano il formato wire, non i nomi Rust.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use totum_contract::{ApiSurface, Body, DecodeError, Message, MessageType, decode, encode};

const FIXTURES: &[&str] = &[
    "admin-open-pairing.json",
    "admin-pairing-opened.json",
    "admin-pairing-status.json",
    "admin-pairing-status-report.json",
    "admin-pairing-confirm.json",
    "admin-pairing-decision.json",
    "admin-pairing-error.json",
];

fn fixture(name: &str) -> Value {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/valid")
        .join(name);
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|error| panic!("cannot read fixture {}: {error}", path.display()));
    serde_json::from_slice(&bytes).expect("fixture JSON")
}

fn decode_value(value: &Value) -> Result<Message, DecodeError> {
    decode(&serde_json::to_vec(value).expect("serialize"))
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
fn d12_p6_01_every_fixture_is_a_well_formed_admin_message() {
    for name in FIXTURES {
        let message = decode_value(&fixture(name)).unwrap_or_else(|error| {
            panic!("{name} must decode: {error}");
        });
        assert!(matches!(message.body, Body::Admin(_)), "{name}");
        assert_eq!(message.surface(), ApiSurface::Admin, "{name}");
        let encoded = encode(&message).expect("must encode");
        let decoded = decode(encoded.as_bytes()).expect("must decode its own encoding");
        assert_eq!(decoded.message_type(), message.message_type(), "{name}");
    }
}

#[test]
fn d12_p6_02_wire_names_and_types_are_the_specified_ones() {
    let expected = [
        (
            "admin-open-pairing.json",
            "openPairing",
            MessageType::OpenPairing,
        ),
        (
            "admin-pairing-opened.json",
            "pairingOpened",
            MessageType::PairingOpened,
        ),
        (
            "admin-pairing-status.json",
            "pairingStatus",
            MessageType::PairingStatus,
        ),
        (
            "admin-pairing-status-report.json",
            "pairingStatusReport",
            MessageType::PairingStatusReport,
        ),
        (
            "admin-pairing-confirm.json",
            "pairingConfirm",
            MessageType::PairingConfirm,
        ),
        (
            "admin-pairing-decision.json",
            "pairingDecision",
            MessageType::PairingDecision,
        ),
        (
            "admin-pairing-error.json",
            "pairingError",
            MessageType::PairingError,
        ),
    ];
    for (name, wire, message_type) in expected {
        let value = fixture(name);
        assert_eq!(
            value.get("type").and_then(Value::as_str),
            Some(wire),
            "{name}"
        );
        assert_eq!(
            decode_value(&value).expect("must decode").message_type(),
            message_type,
            "{name}"
        );
    }
}

#[test]
fn d12_p6_03_responses_require_correlation_and_requests_forbid_it() {
    for name in [
        "admin-pairing-opened.json",
        "admin-pairing-status-report.json",
        "admin-pairing-decision.json",
        "admin-pairing-error.json",
    ] {
        let mut value = fixture(name);
        value
            .as_object_mut()
            .expect("object")
            .remove("correlationId");
        assert_eq!(refused_field(&value), "correlationId", "{name}");
    }
    for name in [
        "admin-open-pairing.json",
        "admin-pairing-status.json",
        "admin-pairing-confirm.json",
    ] {
        let mut value = fixture(name);
        value
            .as_object_mut()
            .expect("object")
            .insert("correlationId".to_owned(), json!("other"));
        assert_eq!(refused_field(&value), "correlationId", "{name}");
    }
}

#[test]
fn d12_p6_04_unknown_fields_are_refused() {
    for name in FIXTURES {
        let mut value = fixture(name);
        value
            .as_object_mut()
            .expect("object")
            .insert("unexpected".to_owned(), json!(true));
        assert_eq!(refused_field(&value), "unexpected", "{name}");
    }
}

#[test]
fn d12_p6_05_out_of_range_values_are_refused() {
    let mut opened = fixture("admin-pairing-opened.json");
    opened["qr"] = json!("https://example.com");
    assert_eq!(refused_field(&opened), "qr");

    let mut opened = fixture("admin-pairing-opened.json");
    opened["shortCode"] = json!("12345");
    assert_eq!(refused_field(&opened), "shortCode");

    let mut opened = fixture("admin-pairing-opened.json");
    opened["manual"] = json!([]);
    assert_eq!(refused_field(&opened), "manual");

    let mut opened = fixture("admin-pairing-opened.json");
    opened["expiresAtMs"] = json!(0);
    assert_eq!(refused_field(&opened), "expiresAtMs");

    let mut opened = fixture("admin-pairing-opened.json");
    opened["pairingId"] = json!("0123456789ABCDEF0123456789ABCDEF");
    assert_eq!(refused_field(&opened), "pairingId");

    let mut report = fixture("admin-pairing-status-report.json");
    report["pending"] = Value::Null;
    assert_eq!(refused_field(&report), "pending");

    let mut report = fixture("admin-pairing-status-report.json");
    report["pending"]["code"] = json!("1234567");
    assert_eq!(refused_field(&report), "pending.code");

    let mut active = json!({
        "surface": "admin",
        "version": { "major": 1, "minor": 0 },
        "id": "report",
        "correlationId": "request",
        "type": "pairingStatusReport",
        "phase": "listening",
    });
    assert_eq!(refused_field(&active), "pairingId");
    active["pairingId"] = json!("0123456789abcdef0123456789abcdef");
    active["expiresAtMs"] = json!(10);
    decode_value(&active).expect("a listening window is valid");

    let mut decision = fixture("admin-pairing-decision.json");
    decision["accepted"] = json!(true);
    assert_eq!(refused_field(&decision), "reason");

    let mut error = fixture("admin-pairing-error.json");
    error["detail"] = json!("");
    assert_eq!(refused_field(&error), "detail");
}

#[test]
fn d12_p6_06_the_unknown_pairing_phase_is_refused() {
    let mut report = fixture("admin-pairing-status-report.json");
    report["phase"] = json!("halfOpen");
    assert_eq!(refused_field(&report), "phase");

    let mut error = fixture("admin-pairing-error.json");
    error["code"] = json!("teapot");
    assert_eq!(refused_field(&error), "code");
}
