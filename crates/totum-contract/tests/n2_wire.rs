//! Prove di complemento di N2 sul contratto della superficie A (AD-059): le
//! azioni concesse che una voce di `controllerList` porta soltanto quando non
//! sono vuote. Specifica: `docs/new-session.md`, sezione «Autorizzazione».
//!
//! Come quelle di D14, fissano il formato wire, non i nomi Rust. La fixture di
//! D14 resta com'era: una voce senza azioni omette il campo.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use totum_contract::{AdminMessage, Body, ControllerAction, DecodeError, Message, decode, encode};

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

fn encoded_value(value: &Value) -> Value {
    let message = decode_value(value).expect("must decode");
    let encoded = encode(&message).expect("must encode");
    serde_json::from_slice(encoded.as_bytes()).expect("encoded JSON")
}

fn actions(message: &Message) -> Vec<Vec<ControllerAction>> {
    let Body::Admin(AdminMessage::ControllerList(list)) = &message.body else {
        panic!("controllerList expected");
    };
    list.controllers
        .iter()
        .map(|controller| controller.actions.clone())
        .collect()
}

#[test]
fn n2_01_a_listed_controller_without_actions_omits_the_field() {
    let message = decode_value(&fixture("admin-controller-list.json")).expect("must decode");
    assert_eq!(
        actions(&message),
        vec![Vec::new(), Vec::new()],
        "la fixture di D14 non conosce azioni"
    );
    let encoded = encoded_value(&fixture("admin-controller-list.json"));
    for controller in encoded["controllers"].as_array().expect("voci") {
        assert!(
            controller.get("actions").is_none(),
            "nessun campo `actions` per una voce senza azioni: {controller}"
        );
    }
}

#[test]
fn n2_02_granted_actions_travel_with_the_entry_and_only_with_it() {
    let mut list = fixture("admin-controller-list.json");
    list["controllers"][0]["actions"] = json!(["startSession"]);
    let message = decode_value(&list).expect("must decode");
    assert_eq!(
        actions(&message),
        vec![vec![ControllerAction::StartSession], Vec::new()]
    );
    let encoded = encoded_value(&list);
    assert_eq!(
        encoded["controllers"][0]["actions"],
        json!(["startSession"])
    );
    assert!(
        encoded["controllers"][1].get("actions").is_none(),
        "la voce senza azioni resta senza il campo: {encoded}"
    );
    assert_eq!(
        encoded["controllers"][0]["kinds"],
        json!(["approval", "input"]),
        "i tipi di richiesta restano quelli di D14"
    );
}

#[test]
fn n2_03_an_explicitly_empty_array_decodes_and_is_omitted_on_encoding() {
    let mut list = fixture("admin-controller-list.json");
    list["controllers"][0]["actions"] = json!([]);
    let message = decode_value(&list).expect("must decode");
    assert_eq!(actions(&message), vec![Vec::new(), Vec::new()]);
    let encoded = encoded_value(&list);
    assert!(encoded["controllers"][0].get("actions").is_none());
}

#[test]
fn n2_04_unknown_or_repeated_actions_are_refused() {
    let mut list = fixture("admin-controller-list.json");
    list["controllers"][0]["actions"] = json!(["startSession", "startSession"]);
    assert_eq!(refused_field(&list), "controllers.actions");

    let mut list = fixture("admin-controller-list.json");
    list["controllers"][0]["actions"] = json!(["stopSession"]);
    assert_eq!(refused_field(&list), "controllers");

    let mut list = fixture("admin-controller-list.json");
    list["controllers"][0]["actions"] = json!("startSession");
    assert_eq!(refused_field(&list), "controllers");

    let mut list = fixture("admin-controller-list.json");
    list["controllers"][0]["actions"] = json!([1]);
    assert_eq!(refused_field(&list), "controllers");
}

#[test]
fn n2_05_the_wire_name_of_the_action_is_start_session() {
    assert_eq!(ControllerAction::StartSession.wire_name(), "startSession");
    let mut list = fixture("admin-controller-list.json");
    list["controllers"][0]["actions"] = json!(["startSession"]);
    let message = decode_value(&list).expect("must decode");
    let text = encode(&message).expect("must encode");
    assert!(text.contains("\"actions\":[\"startSession\"]"), "{text}");
}
