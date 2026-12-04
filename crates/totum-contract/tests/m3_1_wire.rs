//! Complementi delle prove di accettazione di M3.1 sui sei messaggi dello
//! stream: valori decodificati e casi limite.
//!
//! Le prove di accettazione fissano il formato wire con il round-trip e i
//! rifiuti principali. Queste verificano i confini che l'accettazione non
//! tocca: la regola di correlazione a tre stati, il tipo `Box` del documento
//! consegnato, l'annidamento dei messaggi di stream — rifiutato senza seguire
//! la profondità dell'input —, i tipi errati dei campi, i campi sconosciuti
//! dentro un documento incorporato e i rifiuti simmetrici in codifica.
//! Specifica: `docs/m3-controller.md`, sezione M3.1.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use totum_contract::{
    ADMIN_SURFACE_VERSION, ApiSurface, Body, ControllerMessage, Correlation, DecodeError,
    EncodeError, Envelope, Heartbeat, Message, MessageId, MessageType, ResyncReason,
    ResyncRequired, StreamCursor, StreamDelivery, StreamOpen, ValidationError, decode, encode,
};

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

fn fixture_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(relative)
}

fn fixture_bytes(relative: &str) -> Vec<u8> {
    std::fs::read(fixture_path(relative))
        .unwrap_or_else(|error| panic!("cannot read fixture {relative}: {error}"))
}

fn fixture_json(relative: &str) -> Value {
    serde_json::from_slice(&fixture_bytes(relative))
        .unwrap_or_else(|error| panic!("fixture {relative} is not JSON: {error}"))
}

fn decode_value(value: &Value) -> Result<Message, DecodeError> {
    decode(&serde_json::to_vec(value).expect("serialize"))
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

fn controller_message(body: ControllerMessage) -> Message {
    Message {
        envelope: Envelope::new(
            ApiSurface::Controller,
            ADMIN_SURFACE_VERSION,
            MessageId::new("hub-m3-1").expect("synthetic message identifier"),
            body.message_type(),
        ),
        body: Body::Controller(body),
    }
}

/// Documento incorporato ammesso: la vista della fixture di `sessionUpdate`.
fn session_update() -> Message {
    decode(&fixture_bytes("valid/session-update.json")).expect("the fixture view decodes")
}

fn cursor() -> StreamCursor {
    StreamCursor::new("c1.0123456789abcdef").expect("synthetic cursor")
}

/// Documento codificato di un messaggio tipizzato.
fn encoded_object(message: &Message) -> Value {
    let encoded = encode(message).expect("must encode");
    serde_json::from_str(&encoded).expect("encoded JSON")
}

// --- Superficie, nomi e correlazione -----------------------------------------

#[test]
fn the_stream_types_belong_to_the_controller_surface_only() {
    for (name, message_type) in [
        ("streamOpen", MessageType::StreamOpen),
        ("streamSnapshot", MessageType::StreamSnapshot),
        ("streamResumed", MessageType::StreamResumed),
        ("resyncRequired", MessageType::ResyncRequired),
        ("streamDelivery", MessageType::StreamDelivery),
        ("heartbeat", MessageType::Heartbeat),
    ] {
        assert_eq!(
            MessageType::parse(ApiSurface::Controller, name),
            Some(message_type),
            "{name}"
        );
        assert_eq!(message_type.wire_name(), name);
        assert_eq!(message_type.surface(), ApiSurface::Controller);
        assert!(!message_type.is_stream_document(), "{name}");
        for surface in [ApiSurface::Admin, ApiSurface::Adapter] {
            assert_eq!(
                MessageType::parse(surface, name),
                None,
                "the same name is unknown on another surface: {name}"
            );
        }
    }
    assert!(MessageType::SessionUpdate.is_stream_document());
    assert!(MessageType::RequestUpdate.is_stream_document());
    for other in [
        MessageType::CommandSubmit,
        MessageType::CommandReceipt,
        MessageType::CommandLookup,
        MessageType::CommandLookupResult,
    ] {
        assert!(!other.is_stream_document());
    }
}

#[test]
fn correlation_is_required_optional_or_forbidden_by_type() {
    assert_eq!(
        MessageType::StreamSnapshot.correlation(),
        Correlation::Required
    );
    assert_eq!(
        MessageType::StreamResumed.correlation(),
        Correlation::Required
    );
    assert!(MessageType::StreamSnapshot.requires_correlation());
    assert!(MessageType::StreamResumed.requires_correlation());
    assert_eq!(
        MessageType::ResyncRequired.correlation(),
        Correlation::Optional
    );
    assert!(!MessageType::ResyncRequired.requires_correlation());
    for message_type in [
        MessageType::StreamOpen,
        MessageType::StreamDelivery,
        MessageType::Heartbeat,
    ] {
        assert_eq!(message_type.correlation(), Correlation::Forbidden);
        assert!(!message_type.requires_correlation());
    }
    // Le regole precedenti non cambiano.
    assert!(MessageType::StatusReport.requires_correlation());
    assert_eq!(MessageType::GetStatus.correlation(), Correlation::Forbidden);
}

#[test]
fn responses_require_a_correlation_and_spontaneous_messages_refuse_it() {
    for relative in ["valid/stream-snapshot.json", "valid/stream-resumed.json"] {
        let mut document = fixture_json(relative);
        document
            .as_object_mut()
            .expect("object")
            .remove("correlationId");
        assert_eq!(refused_field(&document), "correlationId", "{relative}");
    }
    for relative in [
        "valid/stream-open.json",
        "valid/stream-open-fresh.json",
        "valid/stream-delivery.json",
        "valid/heartbeat.json",
    ] {
        let mut document = fixture_json(relative);
        document["correlationId"] = json!("fixture-stream-open");
        assert_eq!(refused_field(&document), "correlationId", "{relative}");
    }
}

// --- Campi e tipi ------------------------------------------------------------

#[test]
fn a_cursor_that_is_not_a_string_is_refused_on_its_field() {
    for value in [json!(7), json!(true), json!([]), json!({})] {
        let mut document = fixture_json("valid/stream-delivery.json");
        document["cursor"] = value.clone();
        assert_eq!(refused_field(&document), "cursor", "{value}");
    }
    // Un `null` esplicito vale come assenza: obbligatorio dove lo è.
    let mut document = fixture_json("valid/stream-open.json");
    document["cursor"] = Value::Null;
    let message = decode_value(&document).expect("an explicit null is an absent cursor");
    assert!(encoded_object(&message).get("cursor").is_none());
    let mut document = fixture_json("valid/stream-delivery.json");
    document["cursor"] = Value::Null;
    assert_eq!(refused_field(&document), "cursor");

    // Il limite è in byte e il primo carattere non stampabile è lo spazio.
    let mut document = fixture_json("valid/stream-open.json");
    document["cursor"] = json!("\u{7f}");
    assert_eq!(refused_field(&document), "cursor");
    let mut document = fixture_json("valid/stream-open.json");
    document["cursor"] = json!("~".repeat(128));
    decode_value(&document).expect("128 printable bytes are within the limit");
}

#[test]
fn boolean_and_integer_fields_are_typed() {
    for value in [json!(-1), json!(1.5), json!("1"), json!(null), json!(true)] {
        let mut document = fixture_json("valid/stream-delivery.json");
        document["seq"] = value.clone();
        assert_eq!(refused_field(&document), "seq", "{value}");
    }
    let mut document = fixture_json("valid/stream-delivery.json");
    document["seq"] = json!(u64::MAX);
    decode_value(&document).expect("the greatest sequence number is accepted");

    for (relative, field) in [
        ("valid/heartbeat.json", "upToDate"),
        ("valid/stream-resumed.json", "upToDate"),
        ("valid/stream-snapshot.json", "final"),
    ] {
        for value in [json!("true"), json!(1), json!(null)] {
            let mut document = fixture_json(relative);
            document[field] = value.clone();
            assert_eq!(refused_field(&document), field, "{relative}: {value}");
        }
    }
    let mut document = fixture_json("valid/resync-required.json");
    document["reason"] = json!(4);
    assert_eq!(refused_field(&document), "reason");
    document["reason"] = json!("");
    assert_eq!(refused_field(&document), "reason");
}

#[test]
fn events_must_be_an_array_of_message_objects() {
    let mut document = fixture_json("valid/stream-snapshot.json");
    document["events"] = json!({"type": "sessionUpdate"});
    assert_eq!(refused_field(&document), "events");
    let mut document = fixture_json("valid/stream-snapshot.json");
    document["events"] = json!([7]);
    assert_eq!(refused_field(&document), "events");
    let mut document = fixture_json("valid/stream-snapshot.json");
    document["events"] = Value::Null;
    assert_eq!(refused_field(&document), "events");
    let mut document = fixture_json("valid/stream-snapshot.json");
    document["events"] = json!([]);
    document["final"] = json!(false);
    document.as_object_mut().expect("object").remove("cursor");
    decode_value(&document).expect("an empty partial snapshot is a valid part");
}

// --- Documenti incorporati ---------------------------------------------------

#[test]
fn a_nested_stream_message_is_refused_without_following_the_nesting() {
    // Ogni livello annida una consegna nella consegna precedente. Il tipo
    // dichiarato è controllato prima di leggere il documento: la profondità
    // dell'input non diventa profondità di decodifica.
    let mut nested = String::from(
        r#"{"surface":"controller","version":{"major":1,"minor":0},"id":"fixture-leaf","type":"streamDelivery","seq":1,"cursor":"c","message":null}"#,
    );
    for _ in 0..60 {
        nested = format!(
            r#"{{"surface":"controller","version":{{"major":1,"minor":0}},"id":"fixture-nested","type":"streamDelivery","seq":1,"cursor":"c","message":{nested}}}"#
        );
    }
    let document: Value = serde_json::from_str(&nested).expect("nested JSON");
    let error = decode_value(&document).expect_err("a stream message embeds no stream message");
    assert!(
        matches!(
            &error,
            DecodeError::InvalidField { field, .. } if field == "message"
        ),
        "{error:?}"
    );

    let mut snapshot = fixture_json("valid/stream-snapshot.json");
    snapshot["events"] = json!([
        { "type": "streamDelivery", "seq": 1, "cursor": "c", "message": null },
        { "type": "heartbeat", "upToDate": true }
    ]);
    assert_eq!(refused_field(&snapshot), "events");

    // Un annidamento oltre il limite del lettore JSON è un errore, non un panico.
    let mut deep = json!(1);
    for _ in 0..200 {
        deep = Value::Array(vec![deep]);
    }
    let mut document = fixture_json("valid/stream-snapshot.json");
    document["future"] = deep;
    let bytes = serde_json::to_vec(&document).expect("serialized document");
    assert!(
        matches!(decode(&bytes), Err(DecodeError::InvalidJson { .. })),
        "a document nested beyond the reader limit is refused"
    );
}

#[test]
fn an_embedded_document_is_validated_as_a_top_level_one() {
    let mut document = fixture_json("valid/stream-delivery.json");
    // Una vista non è una risposta: la correlazione è vietata anche dentro.
    document["message"]["correlationId"] = json!("fixture-other");
    assert_eq!(refused_field(&document), "message");
    let mut document = fixture_json("valid/stream-delivery.json");
    document["message"]
        .as_object_mut()
        .expect("object")
        .remove("id");
    assert_eq!(refused_field(&document), "message");
    let mut document = fixture_json("valid/stream-delivery.json");
    document["message"]["type"] = json!("sessionEvent");
    assert_eq!(refused_field(&document), "message");
    let mut document = fixture_json("valid/stream-snapshot.json");
    document["events"][1]["state"] = json!("sleeping");
    assert_eq!(refused_field(&document), "events");
    let mut document = fixture_json("valid/stream-snapshot.json");
    document["events"][1]["request"]["riskBasis"] = json!("absent");
    assert_eq!(refused_field(&document), "events");

    // Un documento incorporato oltre il limite di una sua lista è rifiutato
    // con il limite sul campo che lo contiene.
    let mut document = fixture_json("valid/stream-delivery.json");
    let capabilities: Vec<Value> = (0..65)
        .map(|index| json!(format!("capability-{index}")))
        .collect();
    document["message"]["session"]["capabilities"] = Value::Array(capabilities);
    assert_eq!(refused_field(&document), "message");
}

#[test]
fn unknown_fields_of_an_embedded_document_are_ignored_and_not_written() {
    let mut document = fixture_json("valid/stream-snapshot.json");
    document["events"][0]["future"] = json!({ "note": "ignored" });
    document["events"][0]["session"]["future"] = json!(1);
    let message = decode_value(&document).expect("unknown fields are ignored");
    let encoded = encoded_object(&message);
    assert!(encoded["events"][0].get("future").is_none());
    assert!(encoded["events"][0]["session"].get("future").is_none());
    assert_eq!(encoded["events"][0]["type"], json!("sessionUpdate"));
}

// --- Codifica ----------------------------------------------------------------

#[test]
fn encoding_omits_absent_optional_fields_and_keeps_the_correlation() {
    let message = controller_message(ControllerMessage::StreamOpen(StreamOpen { cursor: None }));
    let encoded = encoded_object(&message);
    assert_eq!(encoded["type"], json!("streamOpen"));
    assert!(encoded.get("cursor").is_none());
    assert!(encoded.get("correlationId").is_none());
    assert_eq!(decode_value(&encoded).expect("re-decode"), message);

    let message = controller_message(ControllerMessage::Heartbeat(Heartbeat {
        cursor: None,
        up_to_date: false,
    }));
    let encoded = encoded_object(&message);
    assert_eq!(encoded["upToDate"], json!(false));
    assert!(encoded.get("cursor").is_none());

    let mut message = controller_message(ControllerMessage::ResyncRequired(ResyncRequired {
        reason: ResyncReason::GrantsChanged,
    }));
    message.envelope.correlation_id = Some("fixture-stream-open".parse().expect("identifier"));
    let encoded = encoded_object(&message);
    assert_eq!(encoded["correlationId"], json!("fixture-stream-open"));
    assert_eq!(encoded["reason"], json!("grantsChanged"));
    assert_eq!(decode_value(&encoded).expect("re-decode"), message);

    let message = controller_message(ControllerMessage::StreamDelivery(StreamDelivery {
        seq: 1,
        cursor: cursor(),
        message: Box::new(session_update()),
    }));
    let encoded = encoded_object(&message);
    assert_eq!(encoded["seq"], json!(1));
    assert_eq!(encoded["message"]["type"], json!("sessionUpdate"));
    assert_eq!(encoded["message"]["surface"], json!("controller"));
    assert_eq!(decode_value(&encoded).expect("re-decode"), message);
}

#[test]
fn encoding_refuses_what_the_decoding_would_refuse() {
    let refused_on = |result: Result<String, EncodeError>, field: &str| {
        assert!(
            matches!(
                result,
                Err(EncodeError::InvalidMessage(ValidationError::InvalidField {
                    field: refused,
                    ..
                })) if refused == field
            ),
            "must be refused on `{field}`"
        );
    };

    // Il cursore: obbligatorio nell'ultima parte, vietato nelle altre.
    let mut part = decode(&fixture_bytes("valid/stream-snapshot-part.json")).expect("a valid part");
    match &mut part.body {
        Body::Controller(ControllerMessage::StreamSnapshot(snapshot)) => {
            snapshot.cursor = Some(cursor())
        }
        other => panic!("expected a snapshot part, found {other:?}"),
    }
    refused_on(encode(&part), "cursor");
    let mut last = decode(&fixture_bytes("valid/stream-snapshot.json")).expect("a valid part");
    match &mut last.body {
        Body::Controller(ControllerMessage::StreamSnapshot(snapshot)) => snapshot.cursor = None,
        other => panic!("expected a snapshot part, found {other:?}"),
    }
    refused_on(encode(&last), "cursor");
    // Il limite delle parti vale anche a chi le costruisce: la fixture ha due
    // eventi, la trentatreesima vista supera il limite.
    match &mut last.body {
        Body::Controller(ControllerMessage::StreamSnapshot(snapshot)) => {
            snapshot.cursor = Some(cursor());
            snapshot.events.extend((0..31).map(|_| session_update()));
            assert_eq!(snapshot.events.len(), 33);
        }
        other => panic!("expected a snapshot part, found {other:?}"),
    }
    assert!(matches!(
        encode(&last),
        Err(EncodeError::InvalidMessage(ValidationError::LimitExceeded {
            field: refused,
            limit: 32,
            found: 33
        })) if refused == "events"
    ));

    let receipt = decode(&fixture_bytes("valid/command-receipt.json")).expect("a valid receipt");
    let mut snapshot = decode(&fixture_bytes("valid/stream-snapshot.json")).expect("a valid part");
    match &mut snapshot.body {
        Body::Controller(ControllerMessage::StreamSnapshot(part)) => {
            part.events.push(receipt.clone())
        }
        other => panic!("expected a snapshot part, found {other:?}"),
    }
    assert!(matches!(
        snapshot.validate(),
        Err(ValidationError::InvalidField { field, .. }) if field == "events"
    ));
    refused_on(encode(&snapshot), "events");

    let mut delivery = controller_message(ControllerMessage::StreamDelivery(StreamDelivery {
        seq: 1,
        cursor: cursor(),
        message: Box::new(receipt),
    }));
    refused_on(encode(&delivery), "message");
    match &mut delivery.body {
        Body::Controller(ControllerMessage::StreamDelivery(part)) => {
            *part.message = session_update();
        }
        other => panic!("expected a delivery, found {other:?}"),
    }
    assert!(encode(&delivery).is_ok());
    match &mut delivery.body {
        Body::Controller(ControllerMessage::StreamDelivery(part)) => part.seq = 0,
        other => panic!("expected a delivery, found {other:?}"),
    }
    refused_on(encode(&delivery), "seq");

    // Un cursore costruito in Rust rispetta la stessa regola di quello letto.
    assert!(StreamCursor::new("").is_err());
    assert!(StreamCursor::new("c1 abc").is_err());
    assert!(StreamCursor::new("c".repeat(129)).is_err());
    assert!(StreamCursor::new("c1.\u{e8}").is_err());
    assert!(StreamCursor::new("~".repeat(128)).is_ok());
}

#[test]
fn an_envelope_cannot_rename_a_stream_body() {
    let mut message = decode(&fixture_bytes("valid/stream-delivery.json")).expect("must decode");
    message.envelope.message_type = MessageType::Heartbeat;
    assert_eq!(message.body.message_type(), MessageType::StreamDelivery);
    assert!(matches!(
        message.validate(),
        Err(ValidationError::InvalidField { field, .. }) if field == "type"
    ));
    assert!(matches!(
        encode(&message),
        Err(EncodeError::InvalidMessage(ValidationError::InvalidField { field, .. }))
            if field == "type"
    ));
}

// --- Assenza di panici -------------------------------------------------------

#[test]
fn truncated_and_mutated_stream_documents_never_panic() {
    for relative in STREAM_FIXTURES {
        let bytes = fixture_bytes(relative);
        for length in 0..bytes.len() {
            let _ = decode(&bytes[..length]);
        }
        let mut mutated = bytes;
        if let Some(last) = mutated.last_mut() {
            *last = 0xFF;
        }
        let _ = decode(&mutated);
    }
}
