//! Prove di accettazione di M3.1 sul contratto: i sei messaggi della
//! superficie B che controllano lo stream (`streamOpen`, `streamSnapshot`,
//! `streamResumed`, `resyncRequired`, `streamDelivery`, `heartbeat`).
//! Specifica: `docs/m3-controller.md`, sezione M3.1.
//!
//! Le prove fissano il formato wire, non i nomi Rust. L'implementatore non
//! modifica questo file; una prova che sembra sbagliata si segnala nella PR.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use totum_contract::{Body, DecodeError, Message, decode, encode};

const STREAM_FIXTURES: [&str; 8] = [
    "valid/stream-open.json",
    "valid/stream-open-fresh.json",
    "valid/stream-snapshot.json",
    "valid/stream-snapshot-part.json",
    "valid/stream-resumed.json",
    "valid/resync-required.json",
    "valid/stream-delivery.json",
    "valid/heartbeat.json",
];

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

fn assert_refused_on(value: &Value, expected: &str, what: &str) {
    let field = refused_field(value);
    assert!(
        field.starts_with(expected),
        "{what}: must be refused on `{expected}`, refused on `{field}`"
    );
}

fn edited(relative: &str, mutate: impl FnOnce(&mut Value)) -> Value {
    let mut value = fixture_json(relative);
    mutate(&mut value);
    value
}

fn session_update() -> Value {
    fixture_json("valid/session-update.json")
}

#[test]
fn m3_1_c01_the_six_stream_messages_round_trip_on_the_controller_surface() {
    for relative in STREAM_FIXTURES {
        let value = fixture_json(relative);
        let message =
            decode_value(&value).unwrap_or_else(|error| panic!("{relative} must decode: {error}"));
        assert!(
            matches!(message.body, Body::Controller(_)),
            "{relative} is a controller message: {message:?}"
        );
        assert_eq!(round_trip(&value), value, "{relative}");
    }
}

#[test]
fn m3_1_c02_stream_messages_are_unknown_on_other_surfaces() {
    for relative in STREAM_FIXTURES {
        for surface in ["adapter", "admin"] {
            let value = edited(relative, |value| value["surface"] = json!(surface));
            assert!(
                decode_value(&value).is_err(),
                "{relative} must be refused on surface {surface}"
            );
        }
    }
}

#[test]
fn m3_1_c03_a_final_snapshot_carries_the_cursor_and_a_partial_one_does_not() {
    let final_without = edited("valid/stream-snapshot.json", |value| {
        value.as_object_mut().expect("object").remove("cursor");
    });
    assert_refused_on(&final_without, "cursor", "final snapshot without cursor");

    let partial_with = edited("valid/stream-snapshot-part.json", |value| {
        value["cursor"] = json!("c1.0123456789abcdef");
    });
    assert_refused_on(&partial_with, "cursor", "partial snapshot with cursor");

    let empty_final = edited("valid/stream-snapshot.json", |value| {
        value["events"] = json!([]);
    });
    assert_eq!(
        round_trip(&empty_final),
        empty_final,
        "an empty final snapshot is valid: a controller that sees nothing"
    );

    let without_final = edited("valid/stream-snapshot.json", |value| {
        value.as_object_mut().expect("object").remove("final");
    });
    assert_refused_on(&without_final, "final", "snapshot without final");
}

#[test]
fn m3_1_c04_a_snapshot_part_holds_at_most_32_events() {
    let thirty_two = edited("valid/stream-snapshot.json", |value| {
        value["events"] = Value::Array(vec![session_update(); 32]);
    });
    assert_eq!(round_trip(&thirty_two), thirty_two, "32 events are allowed");

    let thirty_three = edited("valid/stream-snapshot.json", |value| {
        value["events"] = Value::Array(vec![session_update(); 33]);
    });
    assert_refused_on(&thirty_three, "events", "33 events");
}

#[test]
fn m3_1_c05_embedded_documents_are_session_or_request_updates_only() {
    let command = fixture_json("valid/command-receipt.json");
    let in_snapshot = edited("valid/stream-snapshot.json", |value| {
        value["events"] = json!([session_update(), command.clone()]);
    });
    assert_refused_on(&in_snapshot, "events", "a command receipt in a snapshot");

    let in_delivery = edited("valid/stream-delivery.json", |value| {
        value["message"] = command.clone();
    });
    assert_refused_on(&in_delivery, "message", "a command receipt in a delivery");

    let nested = edited("valid/stream-delivery.json", |value| {
        value["message"] = fixture_json("valid/heartbeat.json");
    });
    assert_refused_on(&nested, "message", "a stream message inside a delivery");

    let adapter_surface = edited("valid/stream-delivery.json", |value| {
        value["message"]["surface"] = json!("adapter");
    });
    assert_refused_on(&adapter_surface, "message", "an embedded adapter document");

    let wrong_major = edited("valid/stream-delivery.json", |value| {
        value["message"]["version"] = json!({ "major": 2, "minor": 0 });
    });
    assert_refused_on(&wrong_major, "message", "an embedded document of major 2");

    let not_object = edited("valid/stream-delivery.json", |value| {
        value["message"] = json!("sessionUpdate");
    });
    assert_refused_on(&not_object, "message", "an embedded string");

    let request = edited("valid/stream-delivery.json", |value| {
        value["message"] = fixture_json("valid/request-update.json");
    });
    assert_eq!(
        round_trip(&request),
        request,
        "a requestUpdate is delivered"
    );
}

#[test]
fn m3_1_c06_an_invalid_embedded_view_is_refused_on_its_container() {
    let negative = edited("valid/stream-snapshot.json", |value| {
        value["events"][0]["session"]["revision"] = json!(-1);
    });
    assert_refused_on(&negative, "events", "an embedded negative revision");

    let missing = edited("valid/stream-delivery.json", |value| {
        value["message"]["session"]
            .as_object_mut()
            .expect("session")
            .remove("productId");
    });
    assert_refused_on(&missing, "message", "an embedded view without product");
}

#[test]
fn m3_1_c07_a_delivery_sequence_starts_at_one() {
    let zero = edited("valid/stream-delivery.json", |value| {
        value["seq"] = json!(0)
    });
    assert_refused_on(&zero, "seq", "seq zero");

    let one = edited("valid/stream-delivery.json", |value| {
        value["seq"] = json!(1)
    });
    assert_eq!(round_trip(&one), one);

    let missing_cursor = edited("valid/stream-delivery.json", |value| {
        value.as_object_mut().expect("object").remove("cursor");
    });
    assert_refused_on(&missing_cursor, "cursor", "a delivery without cursor");
}

#[test]
fn m3_1_c08_resync_reasons_are_a_closed_set() {
    for reason in [
        "invalidCursor",
        "grantsChanged",
        "epochChanged",
        "retentionExpired",
    ] {
        let value = edited("valid/resync-required.json", |value| {
            value["reason"] = json!(reason)
        });
        assert_eq!(round_trip(&value), value, "{reason}");
    }
    let uncorrelated = edited("valid/resync-required.json", |value| {
        value
            .as_object_mut()
            .expect("object")
            .remove("correlationId");
        value["reason"] = json!("grantsChanged");
    });
    assert_eq!(
        round_trip(&uncorrelated),
        uncorrelated,
        "a resync without correlation arrives on an open stream"
    );

    let unknown = edited("valid/resync-required.json", |value| {
        value["reason"] = json!("bored")
    });
    assert_refused_on(&unknown, "reason", "unknown reason");
}

#[test]
fn m3_1_c09_cursors_are_short_printable_tokens() {
    let carriers = [
        "valid/stream-open.json",
        "valid/stream-snapshot.json",
        "valid/stream-resumed.json",
        "valid/stream-delivery.json",
        "valid/heartbeat.json",
    ];
    for relative in carriers {
        for (bad, what) in [
            (json!(""), "empty"),
            (json!("c".repeat(129)), "129 bytes"),
            (json!("c1 abc"), "with a space"),
            (json!("c1.\u{e8}"), "non-ASCII"),
        ] {
            let value = edited(relative, |value| value["cursor"] = bad.clone());
            assert_refused_on(&value, "cursor", &format!("{relative}: cursor {what}"));
        }
        let longest = edited(relative, |value| value["cursor"] = json!("c".repeat(128)));
        assert_eq!(round_trip(&longest), longest, "{relative}: 128 bytes");
    }
}

#[test]
fn m3_1_c10_optional_and_required_fields() {
    let fresh = fixture_json("valid/stream-open-fresh.json");
    let encoded = round_trip(&fresh);
    assert!(
        encoded.get("cursor").is_none(),
        "an absent cursor is not written"
    );

    let quiet = edited("valid/heartbeat.json", |value| {
        value.as_object_mut().expect("object").remove("cursor");
    });
    assert_eq!(
        round_trip(&quiet),
        quiet,
        "a heartbeat before any delivery has no cursor"
    );

    for (relative, field) in [
        ("valid/heartbeat.json", "upToDate"),
        ("valid/stream-resumed.json", "upToDate"),
        ("valid/stream-resumed.json", "cursor"),
        ("valid/stream-delivery.json", "message"),
        ("valid/stream-delivery.json", "seq"),
        ("valid/stream-snapshot.json", "events"),
        ("valid/resync-required.json", "reason"),
    ] {
        let value = edited(relative, |value| {
            value.as_object_mut().expect("object").remove(field);
        });
        assert_refused_on(&value, field, &format!("{relative} without {field}"));
    }

    let extra = edited("valid/stream-resumed.json", |value| {
        value["future"] = json!(true)
    });
    decode_value(&extra).expect("unknown fields are ignored");
}
