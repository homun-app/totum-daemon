//! Prove di accettazione di M1: stato `unknown` e capability assenti con
//! motivo. Specifica: `docs/m1-contract.md`.
//!
//! Le prove fissano il formato wire, non i nomi Rust: costruiscono e leggono
//! JSON attraverso `decode`/`encode` e `serde_json`. L'implementatore di M1
//! non modifica questo file; una prova che sembra sbagliata si segnala nella
//! PR invece di correggerla.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use totum_contract::surface_c::KNOWN_CAPABILITIES;
use totum_contract::{
    ADAPTER_SUPPORTED_RANGE, AdapterMessage, Body, DecodeError, Message, SessionState, Version,
    decode, encode,
};

/// I quattro motivi di assenza definiti da M1.
const UNAVAILABLE_REASONS: [&str; 4] = [
    "sessionNotPrepared",
    "runtimeVersionUnsupported",
    "previewNotEnabled",
    "notImplemented",
];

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

fn refused_field(value: &Value) -> String {
    refusal(value).0
}

/// Campo e motivo del rifiuto. Le fixture non valide contengono un solo
/// difetto, così il motivo identifica proprio quello.
fn refusal(value: &Value) -> (String, String) {
    match decode_value(value) {
        Ok(message) => panic!("must be refused, decoded {message:?}"),
        Err(DecodeError::InvalidField { field, reason }) => (field, reason),
        Err(DecodeError::LimitExceeded { field, .. }) => (field, String::new()),
        Err(other) => panic!("unexpected error kind: {other:?}"),
    }
}

fn first_session(value: &mut Value) -> &mut Value {
    &mut value["sessions"][0]
}

// --- Stato `unknown` -------------------------------------------------------

#[test]
fn m1_c01_unknown_is_a_session_state_distinct_from_offline() {
    let unknown: SessionState =
        serde_json::from_value(json!("unknown")).expect("`unknown` must be a session state");
    let offline: SessionState = serde_json::from_value(json!("offline")).expect("offline");
    assert_ne!(unknown, offline, "unknown and offline must be distinct");
    assert_eq!(
        serde_json::to_value(unknown).expect("serialize"),
        json!("unknown")
    );
}

#[test]
fn m1_c02_the_seven_previous_states_are_unchanged() {
    for state in [
        "approval",
        "error",
        "input",
        "working",
        "completed",
        "paused",
        "offline",
    ] {
        let decoded: SessionState = serde_json::from_value(json!(state))
            .unwrap_or_else(|error| panic!("{state} must still decode: {error}"));
        assert_eq!(
            serde_json::to_value(decoded).expect("serialize"),
            json!(state)
        );
    }
    assert!(serde_json::from_value::<SessionState>(json!("mystery")).is_err());
    assert!(serde_json::from_value::<SessionState>(json!("Unknown")).is_err());
}

#[test]
fn m1_c03_a_discovered_session_can_be_unknown() {
    let encoded = round_trip(&fixture_json("valid/discovery-result-unknown.json"));
    assert_eq!(encoded["sessions"][0]["state"], json!("unknown"));
    assert_eq!(encoded["sessions"][1]["state"], json!("working"));
}

#[test]
fn m1_c04_a_session_event_can_move_to_unknown() {
    let fixture = fixture_json("valid/session-event-unknown.json");
    let message = decode_value(&fixture).expect("must decode");
    assert!(matches!(
        &message.body,
        Body::Adapter(AdapterMessage::SessionEvent(_))
    ));
    let encoded = round_trip(&fixture);
    assert_eq!(encoded["event"]["kind"], json!("updated"));
    assert_eq!(encoded["event"]["state"], json!("unknown"));
}

// --- Capability assenti con motivo -----------------------------------------

#[test]
fn m1_c05_unavailable_capabilities_round_trip() {
    let encoded = round_trip(&fixture_json("valid/discovery-result-unknown.json"));
    assert_eq!(
        encoded["sessions"][0]["unavailableCapabilities"],
        json!([{ "capability": "reply", "reason": "sessionNotPrepared" }])
    );
}

#[test]
fn m1_c06_an_empty_list_is_omitted_on_the_wire() {
    let encoded = round_trip(&fixture_json("valid/discovery-result-unknown.json"));
    let prepared = encoded["sessions"][1].as_object().expect("session object");
    assert!(
        !prepared.contains_key("unavailableCapabilities"),
        "an empty list must not be written: {prepared:?}"
    );

    let mut explicit_empty = fixture_json("valid/discovery-result-unknown.json");
    explicit_empty["sessions"][1]["unavailableCapabilities"] = json!([]);
    let encoded = round_trip(&explicit_empty);
    assert!(
        !encoded["sessions"][1]
            .as_object()
            .expect("session object")
            .contains_key("unavailableCapabilities")
    );
}

#[test]
fn m1_c07_every_reason_is_accepted() {
    for reason in UNAVAILABLE_REASONS {
        let mut value = fixture_json("valid/discovery-result-unknown.json");
        first_session(&mut value)["unavailableCapabilities"][0]["reason"] = json!(reason);
        let encoded = round_trip(&value);
        assert_eq!(
            encoded["sessions"][0]["unavailableCapabilities"][0]["reason"],
            json!(reason)
        );
    }
}

#[test]
fn m1_c08_an_unknown_reason_is_refused() {
    let value = fixture_json("invalid/unavailable-unknown-reason.json");
    let (field, reason) = refusal(&value);
    assert_eq!(field, "sessions");
    assert!(reason.contains("becauseISaidSo"), "{reason}");
}

#[test]
fn m1_c09_a_capability_cannot_be_both_declared_and_unavailable() {
    let value = fixture_json("invalid/unavailable-also-declared.json");
    assert_eq!(refused_field(&value), "unavailableCapabilities");
}

#[test]
fn m1_c10_a_capability_cannot_be_unavailable_twice() {
    let value = fixture_json("invalid/unavailable-duplicate.json");
    assert_eq!(refused_field(&value), "unavailableCapabilities");
}

#[test]
fn m1_c11_the_list_is_bounded_like_declared_capabilities() {
    let entries = |count: usize| -> Value {
        Value::Array(
            (0..count)
                .map(|index| json!({ "capability": format!("futureCapability{index}"), "reason": "notImplemented" }))
                .collect(),
        )
    };
    let mut at_limit = fixture_json("valid/discovery-result-unknown.json");
    first_session(&mut at_limit)["unavailableCapabilities"] = entries(64);
    decode_value(&at_limit).expect("64 entries are within the limit");

    let mut over_limit = fixture_json("valid/discovery-result-unknown.json");
    first_session(&mut over_limit)["unavailableCapabilities"] = entries(65);
    assert_eq!(refused_field(&over_limit), "unavailableCapabilities");
}

#[test]
fn m1_c12_a_capability_unknown_to_this_revision_may_be_unavailable() {
    let mut value = fixture_json("valid/discovery-result-unknown.json");
    first_session(&mut value)["unavailableCapabilities"] = json!([
        { "capability": "reply", "reason": "sessionNotPrepared" },
        { "capability": "shareScreen", "reason": "notImplemented" }
    ]);
    let encoded = round_trip(&value);
    assert_eq!(
        encoded["sessions"][0]["unavailableCapabilities"][1]["capability"],
        json!("shareScreen")
    );
}

#[test]
fn m1_c13_an_entry_needs_both_capability_and_reason() {
    for (entry, missing) in [
        (json!({ "capability": "reply" }), "reason"),
        (json!({ "reason": "notImplemented" }), "capability"),
    ] {
        let mut value = fixture_json("valid/discovery-result-unknown.json");
        first_session(&mut value)["state"] = json!("input");
        first_session(&mut value)["unavailableCapabilities"] = json!([entry]);
        let (field, reason) = refusal(&value);
        assert_eq!(field, "sessions");
        assert!(reason.contains(&format!("`{missing}`")), "{reason}");
    }
}

// --- Riferimenti a conversazione ed esecuzione (guardia) -------------------

#[test]
fn m1_c14_conversation_and_execution_remain_mandatory() {
    for relative in [
        "invalid/session-missing-conversation.json",
        "invalid/session-missing-execution.json",
    ] {
        let missing = if relative.contains("conversation") {
            "conversation"
        } else {
            "execution"
        };
        let (field, reason) = refusal(&fixture_json(relative));
        assert_eq!(field, "sessions", "{relative}");
        assert!(
            reason.contains(&format!("`{missing}`")),
            "{relative}: {reason}"
        );
    }
}

#[test]
fn m1_c15_two_executions_of_one_conversation_are_two_sessions() {
    let encoded = round_trip(&fixture_json("valid/discovery-result-unknown.json"));
    let sessions = encoded["sessions"].as_array().expect("sessions");
    assert_eq!(sessions.len(), 2);
    assert_eq!(
        sessions[0]["conversation"]["conversationId"],
        sessions[1]["conversation"]["conversationId"]
    );
    assert_ne!(
        sessions[0]["execution"]["executionId"],
        sessions[1]["execution"]["executionId"]
    );
}

// --- Decisioni di versione e di vocabolario --------------------------------

#[test]
fn m1_c16_the_working_contract_stays_at_1_0() {
    assert_eq!(ADAPTER_SUPPORTED_RANGE.min(), Version::new(1, 0));
    assert_eq!(ADAPTER_SUPPORTED_RANGE.max(), Version::new(1, 0));
}

#[test]
fn m1_c17_no_observe_capability_is_introduced() {
    assert!(
        !KNOWN_CAPABILITIES.contains(&"observe"),
        "observation is discoverSessions + readStatus, see docs/m1-contract.md"
    );
    for capability in ["discoverSessions", "readStatus", "decideApproval", "reply"] {
        assert!(KNOWN_CAPABILITIES.contains(&capability), "{capability}");
    }
}
