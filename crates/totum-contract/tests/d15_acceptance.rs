//! Prove di accettazione di D15: l'arresto ordinato sulla superficie A,
//! `shutdown`/`shutdownAccepted`. Specifica: `docs/d15-service.md`.
//!
//! Le prove fissano il formato wire, non i nomi Rust. Il nome wire `shutdown`
//! è condiviso con la superficie C, dove chiede l'arresto dell'adapter: la
//! superficie dichiarata nell'envelope decide quale dei due messaggi è, e i
//! due non sono intercambiabili.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use totum_contract::{
    ADAPTER_SURFACE_VERSION, ADMIN_SURFACE_VERSION, AdapterMessage, AdminMessage, AdminShutdown,
    ApiSurface, Body, Correlation, DecodeError, EncodeError, Message, MessageType,
    ShutdownAccepted, ShutdownReason, ValidationError, decode, encode,
};

/// Fixture dei due messaggi nuovi: senza campi e chiusi ai campi sconosciuti.
const FIXTURES: &[&str] = &["admin-shutdown.json", "admin-shutdown-accepted.json"];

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

fn refused_on_encode(message: &Message) -> String {
    match encode(message) {
        Ok(text) => panic!("must be refused, encoded {text}"),
        Err(EncodeError::InvalidMessage(ValidationError::InvalidField { field, .. })) => field,
        Err(other) => panic!("unexpected error kind: {other:?}"),
    }
}

#[test]
fn d15_01_every_fixture_is_a_well_formed_admin_message() {
    for name in FIXTURES {
        let message =
            decode_value(&fixture(name)).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(message.surface(), ApiSurface::Admin, "{name}");
        assert_eq!(message.envelope.version, ADMIN_SURFACE_VERSION, "{name}");
        let encoded = encode(&message).expect("must encode");
        let decoded = decode(encoded.as_bytes()).expect("must decode its own encoding");
        assert_eq!(decoded, message, "{name}");
    }
}

#[test]
fn d15_02_wire_names_and_types_are_the_specified_ones() {
    let expected = [
        (
            "admin-shutdown.json",
            "shutdown",
            MessageType::AdminShutdown,
        ),
        (
            "admin-shutdown-accepted.json",
            "shutdownAccepted",
            MessageType::ShutdownAccepted,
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
        assert_eq!(message_type.surface(), ApiSurface::Admin);
    }

    // Nessun campo oltre all'envelope.
    assert_eq!(
        admin(&fixture("admin-shutdown.json")),
        AdminMessage::AdminShutdown(AdminShutdown {})
    );
    assert_eq!(
        admin(&fixture("admin-shutdown-accepted.json")),
        AdminMessage::ShutdownAccepted(ShutdownAccepted {})
    );
    let request = fixture("admin-shutdown.json");
    assert_eq!(
        request
            .as_object()
            .expect("object")
            .keys()
            .collect::<Vec<_>>(),
        ["id", "surface", "type", "version"]
    );
    let accepted = fixture("admin-shutdown-accepted.json");
    assert_eq!(
        accepted
            .as_object()
            .expect("object")
            .keys()
            .collect::<Vec<_>>(),
        ["correlationId", "id", "surface", "type", "version"]
    );
}

#[test]
fn d15_03_correlation_is_forbidden_in_the_request_and_required_in_the_response() {
    let mut accepted = fixture("admin-shutdown-accepted.json");
    accepted
        .as_object_mut()
        .expect("object")
        .remove("correlationId");
    assert_eq!(refused_field(&accepted), "correlationId");

    let mut request = fixture("admin-shutdown.json");
    request
        .as_object_mut()
        .expect("object")
        .insert("correlationId".to_owned(), json!("other"));
    assert_eq!(refused_field(&request), "correlationId");

    // La risposta porta l'identificatore della richiesta a cui risponde.
    let request = fixture("admin-shutdown.json");
    let accepted = fixture("admin-shutdown-accepted.json");
    assert_eq!(accepted["correlationId"], request["id"]);
}

#[test]
fn d15_04_unknown_fields_are_refused() {
    for name in FIXTURES {
        let mut value = fixture(name);
        value
            .as_object_mut()
            .expect("object")
            .insert("unexpected".to_owned(), json!(true));
        assert_eq!(refused_field(&value), "unexpected", "{name}");
    }

    // Il `reason` del `shutdown` della superficie C non è un campo di questo
    // messaggio, e nessun campo di arresto forzato o di dettaglio lo è.
    for field in ["reason", "force", "timeoutMs"] {
        let mut request = fixture("admin-shutdown.json");
        request[field] = json!(1);
        assert_eq!(refused_field(&request), field);
    }
    for field in ["detail", "pid", "exitCode"] {
        let mut accepted = fixture("admin-shutdown-accepted.json");
        accepted[field] = json!(0);
        assert_eq!(refused_field(&accepted), field);
    }
}

#[test]
fn d15_05_the_same_wire_name_stays_the_adapter_shutdown_on_the_adapter_surface() {
    // Sulla superficie C `shutdown` resta il messaggio dell'adapter, con il
    // suo `reason`: l'aggiunta della superficie A non lo cambia.
    let path: PathBuf =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/valid/shutdown.json");
    let adapter = decode(&std::fs::read(&path).expect("fixture")).expect("adapter shutdown");
    assert_eq!(adapter.surface(), ApiSurface::Adapter);
    assert_eq!(adapter.envelope.version, ADAPTER_SURFACE_VERSION);
    assert_eq!(adapter.envelope.message_type, MessageType::Shutdown);
    let Body::Adapter(AdapterMessage::Shutdown(shutdown)) = adapter.body else {
        panic!("adapter shutdown expected");
    };
    assert_eq!(shutdown.reason, ShutdownReason::Restarting);

    // Stesso nome wire, superficie e tipo diversi.
    assert_eq!(MessageType::Shutdown.wire_name(), "shutdown");
    assert_eq!(MessageType::AdminShutdown.wire_name(), "shutdown");
    assert_eq!(MessageType::Shutdown.surface(), ApiSurface::Adapter);
    assert_ne!(MessageType::Shutdown, MessageType::AdminShutdown);

    assert_eq!(
        MessageType::parse(ApiSurface::Admin, "shutdown"),
        Some(MessageType::AdminShutdown)
    );
    assert_eq!(
        MessageType::parse(ApiSurface::Adapter, "shutdown"),
        Some(MessageType::Shutdown)
    );

    // Sulla superficie del controller `shutdown` non è un tipo noto, e la
    // risposta della superficie A non esiste sulle altre due superfici.
    for (surface, wire) in [
        (ApiSurface::Controller, "shutdown"),
        (ApiSurface::Adapter, "shutdownAccepted"),
        (ApiSurface::Controller, "shutdownAccepted"),
    ] {
        assert_eq!(
            MessageType::parse(surface, wire),
            None,
            "{wire} on {surface:?}"
        );
    }
}

#[test]
fn d15_06_an_envelope_cannot_rename_a_body_with_the_other_shutdown() {
    // Il corpo della superficie A e il tipo omonimo della superficie C hanno
    // lo stesso nome wire: l'envelope deve dichiarare quello del corpo.
    let request = decode_value(&fixture("admin-shutdown.json")).expect("must decode");
    let mut crossed = request.clone();
    crossed.envelope.message_type = MessageType::Shutdown;
    assert_eq!(refused_on_encode(&crossed), "type");

    let mut moved = request.clone();
    moved.envelope.surface = ApiSurface::Adapter;
    assert_eq!(refused_on_encode(&moved), "surface");

    // La richiesta non ammette correlazione; la risposta la richiede.
    let mut correlated = request;
    correlated.envelope.correlation_id = Some("other".parse().expect("identifier"));
    assert_eq!(refused_on_encode(&correlated), "correlationId");
    let mut accepted = decode_value(&fixture("admin-shutdown-accepted.json")).expect("must decode");
    encode(&accepted).expect("a correlated response is encodable");
    accepted.envelope.correlation_id = None;
    assert_eq!(refused_on_encode(&accepted), "correlationId");
}

#[test]
fn d15_07_versions_and_correlation_rules_are_those_of_the_surface() {
    let mut request = fixture("admin-shutdown.json");
    request["version"] = json!({ "major": 2, "minor": 0 });
    assert!(matches!(
        decode_value(&request),
        Err(DecodeError::IncompatibleVersion { .. })
    ));
    let mut accepted = fixture("admin-shutdown-accepted.json");
    accepted["version"] = json!({ "major": 1, "minor": 5 });
    decode_value(&accepted).expect("a minor of the same major stays compatible");

    assert_eq!(
        MessageType::AdminShutdown.correlation(),
        Correlation::Forbidden
    );
    assert!(!MessageType::AdminShutdown.requires_correlation());
    assert_eq!(
        MessageType::ShutdownAccepted.correlation(),
        Correlation::Required
    );
    assert!(MessageType::ShutdownAccepted.requires_correlation());
}
