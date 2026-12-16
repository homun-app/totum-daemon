//! Prove di accettazione di D14: elenco e revoca dei controller sulla
//! superficie A e stato del canale nello `statusReport`. Specifica:
//! `docs/d14-admin.md`.
//!
//! Le prove fissano il formato wire, non i nomi Rust.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use totum_contract::{
    AdminMessage, ApiSurface, Body, ChannelSummary, ControllerErrorCode, ControllerViewState,
    DecodeError, Message, MessageType, decode, encode,
};

/// Fixture dei cinque messaggi nuovi: tutti chiusi ai campi sconosciuti.
const FIXTURES: &[&str] = &[
    "admin-list-controllers.json",
    "admin-controller-list.json",
    "admin-revoke-controller.json",
    "admin-controller-revoked.json",
    "admin-controller-error.json",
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

fn admin(value: &Value) -> AdminMessage {
    match decode_value(value).expect("must decode").body {
        Body::Admin(body) => body,
        other => panic!("not an admin body: {other:?}"),
    }
}

#[test]
fn d14_01_every_fixture_is_a_well_formed_admin_message() {
    for name in FIXTURES
        .iter()
        .copied()
        .chain(["admin-status-report-channel.json"])
    {
        let message = decode_value(&fixture(name)).unwrap_or_else(|error| {
            panic!("{name} must decode: {error}");
        });
        assert_eq!(message.surface(), ApiSurface::Admin, "{name}");
        let encoded = encode(&message).expect("must encode");
        let decoded = decode(encoded.as_bytes()).expect("must decode its own encoding");
        assert_eq!(decoded, message, "{name}");
    }
}

#[test]
fn d14_02_wire_names_and_types_are_the_specified_ones() {
    let expected = [
        (
            "admin-list-controllers.json",
            "listControllers",
            MessageType::ListControllers,
        ),
        (
            "admin-controller-list.json",
            "controllerList",
            MessageType::ControllerList,
        ),
        (
            "admin-revoke-controller.json",
            "revokeController",
            MessageType::RevokeController,
        ),
        (
            "admin-controller-revoked.json",
            "controllerRevoked",
            MessageType::ControllerRevoked,
        ),
        (
            "admin-controller-error.json",
            "controllerError",
            MessageType::ControllerError,
        ),
    ];
    for (name, wire, message_type) in expected {
        let value = fixture(name);
        assert_eq!(value["type"].as_str(), Some(wire), "{name}");
        assert_eq!(
            decode_value(&value).expect("must decode").message_type(),
            message_type,
            "{name}"
        );
        assert_eq!(message_type.wire_name(), wire);
    }
}

#[test]
fn d14_03_responses_require_correlation_and_requests_forbid_it() {
    for name in [
        "admin-controller-list.json",
        "admin-controller-revoked.json",
        "admin-controller-error.json",
    ] {
        let mut value = fixture(name);
        value
            .as_object_mut()
            .expect("object")
            .remove("correlationId");
        assert_eq!(refused_field(&value), "correlationId", "{name}");
    }
    for name in [
        "admin-list-controllers.json",
        "admin-revoke-controller.json",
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
fn d14_04_unknown_fields_are_refused() {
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
fn d14_05_a_listed_controller_never_carries_a_key_or_a_credential() {
    for field in ["publicKey", "relayCredential", "unexpected"] {
        let mut list = fixture("admin-controller-list.json");
        list["controllers"][0][field] = json!("00");
        assert_eq!(refused_field(&list), "controllers", "{field}");
    }
}

#[test]
fn d14_06_the_list_decodes_with_the_expected_values() {
    let AdminMessage::ControllerList(list) = admin(&fixture("admin-controller-list.json")) else {
        panic!("controllerList expected");
    };
    assert_eq!(list.grant_revision, 4);
    assert!(!list.truncated);
    assert_eq!(list.controllers.len(), 2);
    let phone = &list.controllers[0];
    assert_eq!(phone.state, ControllerViewState::Active);
    assert_eq!(phone.fingerprint.as_deref(), Some("0123456789abcdef"));
    assert_eq!(phone.destinations, ["hub", "project:proj-a"]);
    let local = &list.controllers[1];
    assert_eq!(local.state, ControllerViewState::Revoked);
    assert_eq!(local.fingerprint, None);
    assert_eq!(local.first_contact_ms, None);

    let AdminMessage::ControllerError(error) = admin(&fixture("admin-controller-error.json"))
    else {
        panic!("controllerError expected");
    };
    assert_eq!(error.code, ControllerErrorCode::UnknownController);
}

#[test]
fn d14_07_out_of_range_list_values_are_refused() {
    let mut list = fixture("admin-controller-list.json");
    list["controllers"][0]["revision"] = json!(5);
    assert_eq!(refused_field(&list), "controllers.revision");

    let mut list = fixture("admin-controller-list.json");
    list["controllers"][0]["fingerprint"] = json!("0123456789ABCDEF");
    assert_eq!(refused_field(&list), "controllers.fingerprint");

    let mut list = fixture("admin-controller-list.json");
    list["controllers"][0]["destinations"] = json!(["hub", "hub"]);
    assert_eq!(refused_field(&list), "controllers.destinations");

    let mut list = fixture("admin-controller-list.json");
    list["controllers"][0]["destinations"] = json!(["/home/user"]);
    assert_eq!(refused_field(&list), "controllers.destinations");

    let mut list = fixture("admin-controller-list.json");
    list["controllers"][0]["destinationCount"] = json!(1);
    assert_eq!(refused_field(&list), "controllers.destinationCount");

    let mut list = fixture("admin-controller-list.json");
    list["controllers"][0]["kinds"] = json!(["approval", "approval"]);
    assert_eq!(refused_field(&list), "controllers.kinds");

    let mut list = fixture("admin-controller-list.json");
    list["controllers"][0]["name"] = json!("");
    assert_eq!(refused_field(&list), "controllers.name");

    let mut list = fixture("admin-controller-list.json");
    list["controllers"][0]["firstContactMs"] = json!(0);
    assert_eq!(refused_field(&list), "controllers.firstContactMs");

    let mut list = fixture("admin-controller-list.json");
    let first = list["controllers"][0].clone();
    list["controllers"] = json!([list["controllers"][1].clone(), first]);
    assert_eq!(refused_field(&list), "controllers");

    let mut list = fixture("admin-controller-list.json");
    let entry = list["controllers"][1].clone();
    let entries: Vec<Value> = (0..65)
        .map(|index| {
            let mut entry = entry.clone();
            entry["controllerId"] = json!(format!("c{index:03}"));
            entry
        })
        .collect();
    list["controllers"] = Value::Array(entries);
    assert_eq!(refused_field(&list), "controllers");

    let mut list = fixture("admin-controller-list.json");
    list["controllers"][0]["state"] = json!("suspended");
    assert_eq!(refused_field(&list), "controllers");
}

#[test]
fn d14_08_revocation_values_are_checked() {
    let mut revoke = fixture("admin-revoke-controller.json");
    revoke["controllerId"] = json!("not an id");
    assert_eq!(refused_field(&revoke), "controllerId");

    let mut revoked = fixture("admin-controller-revoked.json");
    revoked["grantRevision"] = json!(0);
    assert_eq!(refused_field(&revoked), "grantRevision");
    revoked["changed"] = json!(false);
    decode_value(&revoked).expect("an unchanged revocation may keep revision zero");

    let mut error = fixture("admin-controller-error.json");
    error["code"] = json!("teapot");
    assert_eq!(refused_field(&error), "code");

    let mut error = fixture("admin-controller-error.json");
    error["detail"] = json!("");
    assert_eq!(refused_field(&error), "detail");
}

#[test]
fn d14_09_the_channel_summary_is_optional_and_checked() {
    let AdminMessage::StatusReport(report) = admin(&fixture("admin-status-report-channel.json"))
    else {
        panic!("statusReport expected");
    };
    assert_eq!(
        report.channel,
        Some(ChannelSummary::Listening { port: 7777 })
    );

    let mut off = fixture("admin-status-report-channel.json");
    off["channel"] = json!({ "state": "off" });
    let AdminMessage::StatusReport(report) = admin(&off) else {
        panic!("statusReport expected");
    };
    assert_eq!(report.channel, Some(ChannelSummary::Off));

    let mut absent = fixture("admin-status-report-channel.json");
    absent.as_object_mut().expect("object").remove("channel");
    let AdminMessage::StatusReport(report) = admin(&absent) else {
        panic!("statusReport expected");
    };
    assert_eq!(report.channel, None);

    let mut low = fixture("admin-status-report-channel.json");
    low["channel"]["port"] = json!(80);
    assert_eq!(refused_field(&low), "channel.port");

    let mut unknown = fixture("admin-status-report-channel.json");
    unknown["channel"] = json!({ "state": "relay" });
    assert_eq!(refused_field(&unknown), "channel");

    let mut extra = fixture("admin-status-report-channel.json");
    extra["channel"]["address"] = json!("0.0.0.0");
    assert_eq!(refused_field(&extra), "channel");
}
