//! Prova di accettazione di M3.2 sul contratto: i due codici d'errore con cui
//! l'hub rifiuta una decisione per autorizzazione.
//! Specifica: `docs/m3-controller.md`, sezione M3.2.
//!
//! L'implementatore non modifica questo file; una prova che sembra sbagliata
//! si segnala nella PR.

use std::path::Path;

use serde_json::{Value, json};
use totum_contract::{decode, encode};

fn rejected_receipt(code: &str, retryable: bool) -> Value {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/valid/command-receipt.json");
    let mut value: Value =
        serde_json::from_slice(&std::fs::read(path).expect("fixture")).expect("fixture JSON");
    let object = value.as_object_mut().expect("object");
    object.remove("outcome");
    object.insert("state".to_owned(), json!("rejected"));
    object.insert(
        "error".to_owned(),
        json!({ "code": code, "retryable": retryable, "detail": "sessionNotGranted" }),
    );
    value
}

#[test]
fn m3_2_e01_authorization_refusals_have_their_own_codes() {
    for (code, retryable) in [("confirmationRequired", true), ("permissionDenied", false)] {
        let value = rejected_receipt(code, retryable);
        let message = decode(&serde_json::to_vec(&value).expect("serialize"))
            .unwrap_or_else(|error| panic!("{code} must decode: {error}"));
        let encoded: Value =
            serde_json::from_str(&encode(&message).expect("encode")).expect("encoded JSON");
        assert_eq!(encoded, value, "{code} round-trips");
    }

    let unknown = rejected_receipt("bored", false);
    assert!(
        decode(&serde_json::to_vec(&unknown).expect("serialize")).is_err(),
        "an unknown error code stays refused"
    );
}
