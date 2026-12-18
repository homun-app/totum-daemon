//! Prove di accettazione di D16: lettura del log del daemon residente sulla
//! superficie A, `readLog`/`logRecords`/`logError` e lo stato del log nello
//! `statusReport`. Specifica: `docs/d16-log.md`.
//!
//! Le prove fissano il formato wire, non i nomi Rust. Un record del log porta
//! tempo, livello, codice e identificativi opachi e nient'altro: un campo che
//! tentasse di portare un contenuto viene rifiutato dalla decodifica.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use totum_contract::{
    ADMIN_SURFACE_VERSION, AdminMessage, ApiSurface, Body, Correlation, DecodeError, EncodeError,
    LogLevel, LogMinLevel, Message, MessageType, ValidationError, decode, encode,
};

/// Fixture dei tre messaggi nuovi e del rapporto con lo stato del log: tutte
/// chiuse ai campi sconosciuti.
const FIXTURES: &[&str] = &[
    "admin-read-log.json",
    "admin-log-records.json",
    "admin-log-error.json",
    "admin-status-report-log.json",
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

fn refused_on_encode(message: &Message) -> String {
    match encode(message) {
        Ok(text) => panic!("must be refused, encoded {text}"),
        Err(EncodeError::InvalidMessage(ValidationError::InvalidField { field, .. })) => field,
        Err(EncodeError::InvalidMessage(ValidationError::LimitExceeded { field, .. })) => field,
        Err(other) => panic!("unexpected error kind: {other:?}"),
    }
}

#[test]
fn d16_01_every_fixture_is_a_well_formed_admin_message() {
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
fn d16_02_wire_names_and_types_are_the_specified_ones() {
    let expected = [
        ("admin-read-log.json", "readLog", MessageType::ReadLog),
        (
            "admin-log-records.json",
            "logRecords",
            MessageType::LogRecords,
        ),
        ("admin-log-error.json", "logError", MessageType::LogError),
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

    // Soltanto i campi del contratto: la richiesta porta `limit` e `minLevel`
    // facoltativi, la risposta l'elenco e la dichiarazione di accorciamento,
    // il rifiuto il codice e il dettaglio.
    let request = fixture("admin-read-log.json");
    assert_eq!(
        request
            .as_object()
            .expect("object")
            .keys()
            .collect::<Vec<_>>(),
        ["id", "limit", "minLevel", "surface", "type", "version"]
    );
    let records = fixture("admin-log-records.json");
    assert_eq!(
        records
            .as_object()
            .expect("object")
            .keys()
            .collect::<Vec<_>>(),
        [
            "correlationId",
            "id",
            "records",
            "surface",
            "truncated",
            "type",
            "version"
        ]
    );
    let error = fixture("admin-log-error.json");
    assert_eq!(
        error
            .as_object()
            .expect("object")
            .keys()
            .collect::<Vec<_>>(),
        [
            "code",
            "correlationId",
            "detail",
            "id",
            "surface",
            "type",
            "version"
        ]
    );
}

#[test]
fn d16_03_correlation_is_forbidden_in_the_request_and_required_in_the_responses() {
    for name in ["admin-log-records.json", "admin-log-error.json"] {
        let mut value = fixture(name);
        value
            .as_object_mut()
            .expect("object")
            .remove("correlationId");
        assert_eq!(refused_field(&value), "correlationId", "{name}");
    }
    let mut request = fixture("admin-read-log.json");
    request
        .as_object_mut()
        .expect("object")
        .insert("correlationId".to_owned(), json!("other"));
    assert_eq!(refused_field(&request), "correlationId");

    // Le risposte portano l'identificativo della richiesta a cui rispondono.
    let request = fixture("admin-read-log.json");
    let id = request["id"].as_str().expect("id");
    for name in ["admin-log-records.json", "admin-log-error.json"] {
        assert_eq!(fixture(name)["correlationId"].as_str(), Some(id), "{name}");
    }
}

#[test]
fn d16_04_unknown_fields_are_refused_everywhere() {
    for name in [
        "admin-read-log.json",
        "admin-log-records.json",
        "admin-log-error.json",
    ] {
        let mut value = fixture(name);
        value
            .as_object_mut()
            .expect("object")
            .insert("unexpected".to_owned(), json!(true));
        assert_eq!(refused_field(&value), "unexpected", "{name}");
    }
    // Lo `statusReport` continua ad accettare un'aggiunta minore al suo
    // livello, come prima di D16; ciò che è chiuso è l'oggetto del log.

    // Un record non ha un campo dove stare per un contenuto: testo libero,
    // percorsi, nomi di telefono, porte e impronte sono rifiutati.
    for field in [
        "prompt",
        "transcript",
        "message",
        "detail",
        "path",
        "program",
        "name",
        "port",
        "fingerprint",
        "text",
    ] {
        let mut records = fixture("admin-log-records.json");
        records["records"][0][field] = json!("SENTINEL");
        assert_eq!(refused_field(&records), "records", "{field}");
    }

    // Un `readLog` non accetta né un cursore né un ordine: restituisce sempre
    // gli ultimi record, dal più vecchio al più recente.
    for field in ["cursor", "order", "after", "before"] {
        let mut request = fixture("admin-read-log.json");
        request[field] = json!(1);
        assert_eq!(refused_field(&request), field);
    }

    // Il rifiuto non porta né un percorso né un codice di sistema.
    for field in ["path", "errno", "file"] {
        let mut error = fixture("admin-log-error.json");
        error[field] = json!(1);
        assert_eq!(refused_field(&error), field);
    }

    // Lo stato del log è chiuso: nessun conteggio, nessun percorso.
    let mut status = fixture("admin-status-report-log.json");
    status["log"]["writeFailures"] = json!(0);
    assert_eq!(refused_field(&status), "log");
}

#[test]
fn d16_05_limit_and_level_are_optional_and_bounded() {
    // Assenti valgono i predefiniti del contratto.
    let mut bare = fixture("admin-read-log.json");
    bare.as_object_mut().expect("object").remove("limit");
    bare.as_object_mut().expect("object").remove("minLevel");
    let AdminMessage::ReadLog(request) = admin(&bare) else {
        panic!("readLog expected");
    };
    assert_eq!((request.limit, request.min_level), (None, None));
    let text = encode(&decode_value(&bare).expect("must decode")).expect("encode");
    assert!(
        !text.contains("limit") && !text.contains("minLevel"),
        "i campi assenti restano assenti: {text}"
    );

    let AdminMessage::ReadLog(request) = admin(&fixture("admin-read-log.json")) else {
        panic!("readLog expected");
    };
    assert_eq!(request.limit, Some(2));
    assert_eq!(request.min_level, Some(LogMinLevel::Info));

    // Un limite fuori intervallo, negativo o non intero è rifiutato.
    for limit in [0, 501, 100_000] {
        let mut value = fixture("admin-read-log.json");
        value["limit"] = json!(limit);
        assert_eq!(refused_field(&value), "limit", "limit {limit}");
    }
    for limit in [json!(-1), json!(1.5), json!("2")] {
        let mut value = fixture("admin-read-log.json");
        value["limit"] = limit;
        assert_eq!(refused_field(&value), "limit");
    }
    // Un campo nullo vale come assente, non come zero.
    let mut value = fixture("admin-read-log.json");
    value["limit"] = json!(null);
    let AdminMessage::ReadLog(request) = admin(&value) else {
        panic!("readLog expected");
    };
    assert_eq!(request.limit, None);
    // I due estremi dell'intervallo sono ammessi.
    for limit in [1, 500] {
        let mut value = fixture("admin-read-log.json");
        value["limit"] = json!(limit);
        decode_value(&value).unwrap_or_else(|error| panic!("limit {limit}: {error}"));
    }

    // `debug` non si può chiedere, e nemmeno un livello sconosciuto.
    for level in ["debug", "verbose", "INFO"] {
        let mut value = fixture("admin-read-log.json");
        value["minLevel"] = json!(level);
        assert_eq!(refused_field(&value), "minLevel", "{level}");
    }
    let mut value = fixture("admin-read-log.json");
    value["minLevel"] = json!(2);
    assert_eq!(refused_field(&value), "minLevel");
    for level in ["info", "warn", "error"] {
        let mut value = fixture("admin-read-log.json");
        value["minLevel"] = json!(level);
        let AdminMessage::ReadLog(request) = admin(&value) else {
            panic!("readLog expected");
        };
        assert_eq!(
            serde_json::to_value(request.min_level).expect("level"),
            json!(level)
        );
    }
}

#[test]
fn d16_06_records_decode_with_the_expected_values_and_refuse_content() {
    let AdminMessage::LogRecords(records) = admin(&fixture("admin-log-records.json")) else {
        panic!("logRecords expected");
    };
    assert!(records.truncated);
    assert_eq!(records.records.len(), 2);
    let started = &records.records[0];
    assert_eq!(started.timestamp_ms, 1_766_040_000_000);
    assert_eq!(started.level, LogLevel::Info);
    assert_eq!(started.code, "daemon.started");
    assert_eq!(
        (
            started.session.as_deref(),
            started.request.as_deref(),
            started.controller.as_deref(),
            started.adapter.as_deref(),
            started.project.as_deref(),
        ),
        (None, None, None, None, None)
    );
    let exited = &records.records[1];
    assert_eq!(exited.level, LogLevel::Warn);
    assert_eq!(exited.code, "adapter.exited");
    assert_eq!(exited.adapter.as_deref(), Some("reference"));
    assert_eq!(exited.controller, None);

    // Il testo codificato è di nuovo il documento della fixture, senza campi
    // vuoti: un identificativo assente non viaggia.
    let text =
        encode(&decode_value(&fixture("admin-log-records.json")).expect("decode")).expect("encode");
    let value: Value = serde_json::from_str(&text).expect("JSON");
    assert_eq!(
        value["records"][0],
        json!({ "timestampMs": 1766040000000u64, "level": "info", "code": "daemon.started" })
    );

    // Al più 500 record.
    let mut value = fixture("admin-log-records.json");
    let entry = value["records"][0].clone();
    value["records"] = Value::Array(vec![entry; 501]);
    assert_eq!(refused_field(&value), "records");

    // Il codice è un codice stabile: niente maiuscole, spazi, barre o cifre
    // iniziali, e al massimo 64 byte.
    for code in [
        "Daemon.started",
        "daemon started",
        "/Users/esempio/daemon.log",
        "1daemon",
        "",
        "daemon.startéd",
        "prompt: sk-live-SECRET",
    ] {
        let mut value = fixture("admin-log-records.json");
        value["records"][0]["code"] = json!(code);
        assert_eq!(refused_field(&value), "records.code", "code {code:?}");
    }
    let mut value = fixture("admin-log-records.json");
    value["records"][0]["code"] = json!(format!("a{}", "b".repeat(64)));
    assert_eq!(refused_field(&value), "records.code");

    // Gli identificativi sono opachi: alfanumerici e `.-_:`, entro 128 byte.
    for field in ["session", "request", "controller", "adapter", "project"] {
        let mut value = fixture("admin-log-records.json");
        value["records"][0][field] = json!("Pixel di prova");
        assert_eq!(refused_field(&value), format!("records.{field}"), "{field}");
        let mut value = fixture("admin-log-records.json");
        value["records"][0][field] = json!(format!("c{}", "d".repeat(128)));
        assert_eq!(refused_field(&value), format!("records.{field}"), "{field}");
        let mut value = fixture("admin-log-records.json");
        value["records"][0][field] = json!("");
        assert_eq!(refused_field(&value), format!("records.{field}"), "{field}");
        // Un identificativo ben formato, con i separatori ammessi, passa.
        let mut value = fixture("admin-log-records.json");
        value["records"][0][field] = json!("sess-1.a_b:c");
        decode_value(&value).unwrap_or_else(|error| panic!("{field}: {error}"));
    }

    // Livello e tempo sono del contratto.
    let mut value = fixture("admin-log-records.json");
    value["records"][0]["level"] = json!("warning");
    assert_eq!(refused_field(&value), "records");
    let mut value = fixture("admin-log-records.json");
    value["records"][0]["timestampMs"] = json!(-1);
    assert_eq!(refused_field(&value), "records");
    let mut value = fixture("admin-log-records.json");
    value["records"] = json!({});
    assert_eq!(refused_field(&value), "records");
    let mut value = fixture("admin-log-records.json");
    value["truncated"] = json!("yes");
    assert_eq!(refused_field(&value), "truncated");

    // Un elenco vuoto è un messaggio valido, con o senza accorciamento.
    let mut value = fixture("admin-log-records.json");
    value["records"] = json!([]);
    value["truncated"] = json!(false);
    let AdminMessage::LogRecords(records) = admin(&value) else {
        panic!("logRecords expected");
    };
    assert!(records.records.is_empty());
    assert!(!records.truncated);
}

#[test]
fn d16_07_the_refusal_carries_one_code_and_a_bounded_detail() {
    let AdminMessage::LogError(error) = admin(&fixture("admin-log-error.json")) else {
        panic!("logError expected");
    };
    assert_eq!(
        serde_json::to_value(error.code).expect("code"),
        json!("logUnavailable")
    );
    assert_eq!(error.code.wire_name(), "logUnavailable");
    assert_eq!(error.detail, "the log is not available in this process");

    let mut value = fixture("admin-log-error.json");
    value["code"] = json!("logUnreadable");
    assert_eq!(refused_field(&value), "code");
    let mut value = fixture("admin-log-error.json");
    value["detail"] = json!("");
    assert_eq!(refused_field(&value), "detail");
    let mut value = fixture("admin-log-error.json");
    value["detail"] = json!("x".repeat(513));
    assert_eq!(refused_field(&value), "detail");
    let mut value = fixture("admin-log-error.json");
    value["detail"] = json!("\u{0007}");
    assert_eq!(refused_field(&value), "detail");
}

#[test]
fn d16_08_the_log_summary_is_optional_and_closed() {
    let AdminMessage::StatusReport(report) = admin(&fixture("admin-status-report-log.json")) else {
        panic!("statusReport expected");
    };
    assert_eq!(
        serde_json::to_value(report.log).expect("stato del log"),
        json!({ "state": "unavailable" })
    );

    let mut available = fixture("admin-status-report-log.json");
    available["log"] = json!({ "state": "available" });
    let AdminMessage::StatusReport(report) = admin(&available) else {
        panic!("statusReport expected");
    };
    assert_eq!(
        serde_json::to_value(report.log).expect("stato del log"),
        json!({ "state": "available" })
    );

    let mut absent = fixture("admin-status-report-log.json");
    absent.as_object_mut().expect("object").remove("log");
    let AdminMessage::StatusReport(report) = admin(&absent) else {
        panic!("statusReport expected");
    };
    assert_eq!(
        serde_json::to_value(report.log).expect("stato del log"),
        Value::Null
    );

    let mut unknown = fixture("admin-status-report-log.json");
    unknown["log"] = json!({ "state": "degraded" });
    assert_eq!(refused_field(&unknown), "log");
    let mut bare = fixture("admin-status-report-log.json");
    bare["log"] = json!("available");
    assert_eq!(refused_field(&bare), "log");
    let mut extra = fixture("admin-status-report-log.json");
    extra["log"]["file"] = json!("/esempio/daemon.log");
    assert_eq!(refused_field(&extra), "log");
    // Anche accanto alla variante `available`, che non ha campi propri.
    let mut extra = fixture("admin-status-report-log.json");
    extra["log"] = json!({ "state": "available", "records": 0 });
    assert_eq!(refused_field(&extra), "log");

    // Un rapporto senza stato del log si codifica senza il campo.
    let text = encode(&decode_value(&absent).expect("must decode")).expect("encode");
    assert!(!text.contains("\"log\""), "{text}");
}

#[test]
fn d16_09_versions_correlation_rules_and_surfaces_are_those_of_the_surface() {
    let mut request = fixture("admin-read-log.json");
    request["version"] = json!({ "major": 2, "minor": 0 });
    assert!(matches!(
        decode_value(&request),
        Err(DecodeError::IncompatibleVersion { .. })
    ));
    let mut records = fixture("admin-log-records.json");
    records["version"] = json!({ "major": 1, "minor": 5 });
    decode_value(&records).expect("a minor of the same major stays compatible");

    assert_eq!(MessageType::ReadLog.correlation(), Correlation::Forbidden);
    assert!(!MessageType::ReadLog.requires_correlation());
    assert_eq!(MessageType::LogRecords.correlation(), Correlation::Required);
    assert!(MessageType::LogRecords.requires_correlation());
    assert_eq!(MessageType::LogError.correlation(), Correlation::Required);
    assert!(MessageType::LogError.requires_correlation());

    // I tre nomi non esistono sulle altre superfici.
    for (surface, wire) in [
        (ApiSurface::Controller, "readLog"),
        (ApiSurface::Adapter, "readLog"),
        (ApiSurface::Controller, "logRecords"),
        (ApiSurface::Adapter, "logRecords"),
        (ApiSurface::Controller, "logError"),
        (ApiSurface::Adapter, "logError"),
    ] {
        assert_eq!(
            MessageType::parse(surface, wire),
            None,
            "{wire} on {surface:?}"
        );
    }

    // L'envelope deve dichiarare il corpo: un `logError` non si spaccia per
    // un `logRecords` né passa a un'altra superficie.
    let refusal = decode_value(&fixture("admin-log-error.json")).expect("must decode");
    let mut crossed = refusal.clone();
    crossed.envelope.message_type = MessageType::LogRecords;
    assert_eq!(refused_on_encode(&crossed), "type");
    let mut moved = refusal.clone();
    moved.envelope.surface = ApiSurface::Adapter;
    assert_eq!(refused_on_encode(&moved), "surface");
    let mut correlated = decode_value(&fixture("admin-read-log.json")).expect("must decode");
    correlated.envelope.correlation_id = Some("other".parse().expect("identifier"));
    assert_eq!(refused_on_encode(&correlated), "correlationId");
    let mut uncorrelated = refusal;
    uncorrelated.envelope.correlation_id = None;
    assert_eq!(refused_on_encode(&uncorrelated), "correlationId");
}

#[test]
fn d16_10_levels_order_by_severity_and_carry_their_wire_names() {
    assert!(LogLevel::Error < LogLevel::Warn);
    assert!(LogLevel::Warn < LogLevel::Info);
    assert!(LogLevel::Info < LogLevel::Debug);
    for level in [
        LogLevel::Error,
        LogLevel::Warn,
        LogLevel::Info,
        LogLevel::Debug,
    ] {
        let value = serde_json::to_value(level).expect("level");
        let wire = value.as_str().expect("name").to_owned();
        assert_eq!(
            level.wire_name(),
            wire,
            "il nome stampato è quello sul filo"
        );
        let back: LogLevel = serde_json::from_value(value).expect("level letto");
        assert_eq!(back, level, "{wire}");
    }
    // `at_least` è l'ordine per severità: `error` supera ogni minimo, `info`
    // non supera `warn`, `debug` non supera nessuno dei tre.
    for minimum in [LogMinLevel::Info, LogMinLevel::Warn, LogMinLevel::Error] {
        assert!(LogLevel::Error.at_least(minimum), "{minimum:?}");
        assert!(!LogLevel::Debug.at_least(minimum), "{minimum:?}");
    }
    assert!(LogLevel::Warn.at_least(LogMinLevel::Info));
    assert!(LogLevel::Warn.at_least(LogMinLevel::Warn));
    assert!(!LogLevel::Warn.at_least(LogMinLevel::Error));
    assert!(LogLevel::Info.at_least(LogMinLevel::Info));
    assert!(!LogLevel::Info.at_least(LogMinLevel::Warn));
    for minimum in [LogMinLevel::Info, LogMinLevel::Warn, LogMinLevel::Error] {
        assert_eq!(
            serde_json::to_value(minimum).expect("minimum"),
            json!(minimum.wire_name())
        );
    }
}
