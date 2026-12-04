//! Prove di accettazione di M2.3 sul contratto: il riepilogo facoltativo
//! `hub` di `statusReport` nella superficie A.
//! Specifica: `docs/m2-hub.md`, sezione M2.3.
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

/// Il campo su cui il decoder rifiuta il messaggio: per ogni violazione del
/// riepilogo deve essere `hub` o un suo sottocampo.
fn refused_field(value: &Value) -> String {
    match decode_value(value) {
        Ok(message) => panic!("must be refused, decoded {message:?}"),
        Err(DecodeError::InvalidField { field, .. }) => field,
        Err(DecodeError::LimitExceeded { field, .. }) => field,
        Err(DecodeError::MissingField { field }) => field.to_owned(),
        Err(other) => panic!("unexpected error kind: {other:?}"),
    }
}

fn assert_refused_on_hub(value: &Value, what: &str) {
    let field = refused_field(value);
    assert!(
        field.starts_with("hub"),
        "{what}: must be refused on `hub`, refused on `{field}`"
    );
}

fn with_hub(mutate: impl FnOnce(&mut Value)) -> Value {
    let mut value = fixture_json("valid/admin-status-report-hub.json");
    mutate(&mut value["hub"]);
    value
}

#[test]
fn m2_3_c01_status_report_with_hub_decodes_on_the_admin_surface_and_round_trips() {
    let value = fixture_json("valid/admin-status-report-hub.json");
    let message = decode_value(&value).expect("must decode");
    assert!(
        matches!(message.body, Body::Admin(_)),
        "statusReport is an admin message: {message:?}"
    );
    assert_eq!(round_trip(&value), value);
}

#[test]
fn m2_3_c02_an_empty_hub_round_trips() {
    let value = fixture_json("valid/admin-status-report-hub-empty.json");
    let encoded = round_trip(&value);
    assert_eq!(encoded, value);
    assert_eq!(encoded["hub"]["adapters"], json!([]));
    assert_eq!(encoded["hub"]["sessions"]["byState"], json!([]));
}

#[test]
fn m2_3_c03_a_status_report_without_hub_stays_valid_and_is_written_without_it() {
    let value = fixture_json("valid/admin-status-report.json");
    let encoded = round_trip(&value);
    assert_eq!(encoded, value);
    assert!(
        encoded.get("hub").is_none(),
        "an absent summary is not written"
    );
}

#[test]
fn m2_3_c04_counts_that_do_not_add_up_to_the_total_are_refused() {
    let value = fixture_json("invalid/admin-status-report-hub-count-mismatch.json");
    assert_refused_on_hub(&value, "byState + ended != total");

    let fewer = with_hub(|hub| hub["sessions"]["ended"] = json!(0));
    assert_refused_on_hub(&fewer, "ended too small");
}

#[test]
fn m2_3_c05_a_zero_count_is_refused() {
    let value = fixture_json("invalid/admin-status-report-hub-zero-count.json");
    assert_refused_on_hub(&value, "zero count");
}

#[test]
fn m2_3_c06_session_states_are_distinct_and_in_name_order() {
    let value = fixture_json("invalid/admin-status-report-hub-duplicate-state.json");
    assert_refused_on_hub(&value, "repeated state");

    let unsorted = with_hub(|hub| {
        hub["sessions"]["byState"] = json!([
            { "state": "unknown", "count": 1 },
            { "state": "input", "count": 2 }
        ]);
    });
    assert_refused_on_hub(&unsorted, "states out of name order");
}

#[test]
fn m2_3_c07_adapters_are_distinct_and_in_name_order() {
    let value = fixture_json("invalid/admin-status-report-hub-duplicate-adapter.json");
    assert_refused_on_hub(&value, "repeated adapter");

    let unsorted = with_hub(|hub| {
        hub["adapters"] = json!([
            { "name": "zeta", "state": "ready", "generation": 1, "consecutiveFailures": 0 },
            { "name": "alpha", "state": "backoff", "generation": 3, "consecutiveFailures": 3 }
        ]);
    });
    assert_refused_on_hub(&unsorted, "adapters out of name order");

    let many = with_hub(|hub| {
        let adapters: Vec<Value> = (0..17)
            .map(|index| {
                json!({
                    "name": format!("adapter-{index:02}"),
                    "state": "starting",
                    "generation": 0,
                    "consecutiveFailures": 0
                })
            })
            .collect();
        hub["adapters"] = Value::Array(adapters);
    });
    assert_refused_on_hub(&many, "more than 16 adapters");
}

#[test]
fn m2_3_c08_unknown_states_and_missing_fields_are_refused() {
    let adapter = fixture_json("invalid/admin-status-report-hub-unknown-adapter-state.json");
    assert_refused_on_hub(&adapter, "unknown adapter state");

    let hub = fixture_json("invalid/admin-status-report-hub-unknown-hub-state.json");
    assert_refused_on_hub(&hub, "unknown hub state");

    let session_state = with_hub(|hub| {
        hub["sessions"]["byState"] = json!([
            { "state": "input", "count": 2 },
            { "state": "sleeping", "count": 1 }
        ]);
    });
    assert_refused_on_hub(&session_state, "unknown session state");

    // I campi sconosciuti si ignorano come nel resto del contratto.
    let extra = with_hub(|hub| hub["uptime"] = json!(12));
    decode_value(&extra).expect("an unknown field in hub is ignored");

    let missing = with_hub(|hub| {
        hub["adapters"][0]
            .as_object_mut()
            .expect("adapter object")
            .remove("generation");
    });
    assert_refused_on_hub(&missing, "adapter without generation");

    for state in ["starting", "ready", "backoff"] {
        let accepted = with_hub(|hub| hub["adapters"][0]["state"] = json!(state));
        assert_eq!(round_trip(&accepted), accepted, "adapter state {state}");
    }
    let faulted = with_hub(|hub| hub["state"] = json!("faulted"));
    assert_eq!(round_trip(&faulted), faulted, "hub state faulted");
}
