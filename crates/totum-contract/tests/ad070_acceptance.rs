//! Prova di accettazione di AD-072 sulla superficie A: l'identificativo di
//! build nello `statusReport`. Decisione in `docs/decisions.md`.
//!
//! Le prove fissano il formato wire, non i nomi Rust.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use totum_contract::{AdminMessage, Body, DecodeError, Message, decode};

const BUILD: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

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
fn ad072_the_report_carries_the_build_id_and_stays_valid_without_it() {
    let AdminMessage::StatusReport(report) = admin(&fixture("admin-status-report-build.json"))
    else {
        panic!("atteso uno statusReport");
    };
    assert_eq!(report.build_id.as_deref(), Some(BUILD));
    let mut without = fixture("admin-status-report-build.json");
    without.as_object_mut().expect("oggetto").remove("buildId");
    let AdminMessage::StatusReport(report) = admin(&without) else {
        panic!("atteso uno statusReport");
    };
    assert!(report.build_id.is_none());
    assert!(
        !serde_json::to_string(&report)
            .expect("serializzabile")
            .contains("buildId")
    );
    for (build, _) in [
        (
            json!("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b85"),
            "63 cifre",
        ),
        (
            json!("E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855"),
            "maiuscole",
        ),
        (json!(42), "numero"),
    ] {
        let mut value = fixture("admin-status-report-build.json");
        value["buildId"] = build.clone();
        assert_eq!(refused_field(&value), "buildId", "{build}");
    }
}
