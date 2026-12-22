//! Prove di accettazione di AD-070, AD-071 e AD-072 sulla superficie A: la
//! conferma del pairing con i grant, l'annullamento della finestra, la voce
//! `pending` nell'elenco, il conflitto nel rapporto della finestra, il cambio
//! dei grant e la rinomina con il daemon acceso, l'identificativo di build.
//! Decisioni in `docs/decisions.md`.
//!
//! Le prove fissano il formato wire, non i nomi Rust.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use totum_contract::{
    AdminMessage, ApiSurface, Body, CancelPairing, ControllerErrorCode, ControllerGrantsSet,
    ControllerRenamed, ControllerViewState, DecodeError, GrantSet, Message, MessageType,
    PairingConflict, PairingReason, decode, encode,
};

const ID: &str = "0123456789abcdef0123456789abcdef";
const CONTROLLER: &str = "1f2e3d4c5b6a79881f2e3d4c5b6a7988";
const BUILD: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

const FIXTURES: &[(&str, &str, MessageType)] = &[
    (
        "admin-pairing-confirm.json",
        "pairingConfirm",
        MessageType::PairingConfirm,
    ),
    (
        "admin-pairing-confirm-refused.json",
        "pairingConfirm",
        MessageType::PairingConfirm,
    ),
    (
        "admin-cancel-pairing.json",
        "cancelPairing",
        MessageType::CancelPairing,
    ),
    (
        "admin-set-controller-grants.json",
        "setControllerGrants",
        MessageType::SetControllerGrants,
    ),
    (
        "admin-controller-grants-set.json",
        "controllerGrantsSet",
        MessageType::ControllerGrantsSet,
    ),
    (
        "admin-controller-error-confirmation.json",
        "controllerError",
        MessageType::ControllerError,
    ),
    (
        "admin-rename-controller.json",
        "renameController",
        MessageType::RenameController,
    ),
    (
        "admin-controller-renamed.json",
        "controllerRenamed",
        MessageType::ControllerRenamed,
    ),
    (
        "admin-controller-list-pending.json",
        "controllerList",
        MessageType::ControllerList,
    ),
    (
        "admin-pairing-status-report-conflict.json",
        "pairingStatusReport",
        MessageType::PairingStatusReport,
    ),
    (
        "admin-status-report-build.json",
        "statusReport",
        MessageType::StatusReport,
    ),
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
fn ad070_01_every_fixture_decodes_and_round_trips() {
    for (name, wire, message_type) in FIXTURES {
        let message = decode_value(&fixture(name))
            .unwrap_or_else(|error| panic!("{name} must decode: {error}"));
        assert_eq!(message.surface(), ApiSurface::Admin, "{name}");
        assert_eq!(message.message_type(), *message_type, "{name}");
        assert_eq!(message_type.wire_name(), *wire, "{name}");
        let encoded = encode(&message).expect("must encode");
        let decoded = decode(encoded.as_bytes()).expect("must decode its own encoding");
        assert_eq!(decoded, message, "{name}");
        assert_eq!(
            MessageType::parse(ApiSurface::Admin, wire),
            Some(*message_type)
        );
    }
}

#[test]
fn ad070_02_correlation_follows_request_and_response() {
    for (name, _, message_type) in FIXTURES {
        let value = fixture(name);
        let has = value.get("correlationId").is_some();
        let required = message_type.requires_correlation();
        assert_eq!(
            has,
            required,
            "{name}: la correlazione è {required:?} per {}",
            message_type.wire_name()
        );
    }
}

#[test]
fn ad070_03_an_acceptance_carries_its_grants_and_a_refusal_does_not() {
    // La conferma con i grant si legge, con i valori del filo.
    let AdminMessage::PairingConfirm(confirm) = admin(&fixture("admin-pairing-confirm.json"))
    else {
        panic!("atteso un pairingConfirm");
    };
    assert!(confirm.accepted);
    let grants = confirm.grants.expect("i grant dell'associazione");
    assert_eq!(grants.destinations, vec!["hub".to_owned()]);
    assert_eq!(grants.kinds.len(), 2);
    assert_eq!(
        grants.actions,
        vec![totum_contract::ControllerAction::StartSession]
    );

    // Senza grant un'accettazione non è una richiesta valida: il daemon non
    // ne inventa uno.
    let mut accepted = fixture("admin-pairing-confirm.json");
    accepted.as_object_mut().expect("oggetto").remove("grants");
    assert_eq!(refused_field(&accepted), "grants");

    // Un rifiuto non li porta.
    let AdminMessage::PairingConfirm(refused) =
        admin(&fixture("admin-pairing-confirm-refused.json"))
    else {
        panic!("atteso un pairingConfirm");
    };
    assert!(!refused.accepted);
    assert!(refused.grants.is_none());
    let mut refused_with_grants = fixture("admin-pairing-confirm-refused.json");
    refused_with_grants["grants"] =
        json!({ "maxClass": "high", "destinations": [], "kinds": [], "actions": [] });
    assert_eq!(refused_field(&refused_with_grants), "grants");

    // La forma del documento è chiusa: un campo sconosciuto nei grant è un
    // rifiuto, e così un duplicato o una destinazione fuori forma.
    for (grants, field) in [
        (
            json!({ "maxClass": "high", "destinations": [], "kinds": [], "actions": [], "extra": 1 }),
            "grants",
        ),
        (
            json!({ "maxClass": "high", "destinations": ["hub", "hub"], "kinds": [], "actions": [] }),
            "destinations",
        ),
        (
            json!({ "maxClass": "high", "destinations": [], "kinds": ["approval", "approval"], "actions": [] }),
            "kinds",
        ),
        (
            json!({ "maxClass": "high", "destinations": [], "kinds": [], "actions": ["startSession", "startSession"] }),
            "actions",
        ),
        (
            json!({ "maxClass": "high", "destinations": ["topic:x"], "kinds": [], "actions": [] }),
            "destinations",
        ),
        (
            // Un'azione che non esiste è un errore di decodifica del campo.
            json!({ "maxClass": "high", "destinations": [], "kinds": [], "actions": ["stopSession"] }),
            "grants",
        ),
    ] {
        let mut value = fixture("admin-pairing-confirm.json");
        value["grants"] = grants.clone();
        assert_eq!(refused_field(&value), field, "{grants}");
    }
    // L'insieme vuoto è una scelta esplicita e valida.
    let mut none = fixture("admin-pairing-confirm.json");
    none["grants"] = json!(GrantSet::none());
    assert!(decode_value(&none).is_ok());
    let encoded = serde_json::to_value(GrantSet::none()).expect("serializzabile");
    assert_eq!(
        encoded,
        json!({ "maxClass": "high", "destinations": [], "kinds": [], "actions": [] })
    );
}

#[test]
fn ad070_04_a_pending_entry_declares_its_expiry_and_only_a_pending_does() {
    let AdminMessage::ControllerList(list) = admin(&fixture("admin-controller-list-pending.json"))
    else {
        panic!("atteso un controllerList");
    };
    let phone = &list.controllers[0];
    assert_eq!(phone.state, ControllerViewState::Pending);
    assert_eq!(phone.pending_expires_at_ms, Some(1_767_226_200_000));
    assert!(phone.first_contact_ms.is_none());
    assert_eq!(ControllerViewState::Pending.wire_name(), "pending");
    assert_eq!(ControllerViewState::Active.wire_name(), "active");
    assert_eq!(ControllerViewState::Revoked.wire_name(), "revoked");
    assert_eq!(
        serde_json::to_value(phone).expect("serializzabile")["pendingExpiresAtMs"],
        1_767_226_200_000_u64
    );

    // Senza scadenza una `pending` non si legge; con la scadenza ogni altro
    // stato è un rifiuto; il controller di prova non è un telefono e non
    // aspetta; una `pending` non ha un primo contatto né può non avere chiave.
    let base = fixture("admin-controller-list-pending.json");
    for (edit, field) in [
        (json!(null), "controllers.pendingExpiresAtMs"),
        (
            json!({ "state": "active" }),
            "controllers.pendingExpiresAtMs",
        ),
        (
            json!({ "state": "revoked" }),
            "controllers.pendingExpiresAtMs",
        ),
        (
            json!({ "firstContactMs": 1_767_226_200_000_u64 }),
            "controllers.firstContactMs",
        ),
        (json!({ "fingerprint": null }), "controllers.state"),
    ] {
        let mut value = base.clone();
        if !edit.is_null() {
            for (key, item) in edit.as_object().expect("oggetto") {
                value["controllers"][0][key] = item.clone();
            }
        } else {
            value["controllers"][0]
                .as_object_mut()
                .expect("oggetto")
                .remove("pendingExpiresAtMs");
        }
        assert_eq!(refused_field(&value), field, "{edit}");
    }
    let mut local = base.clone();
    local["controllers"][0]["controllerId"] = json!("local-test");
    assert_eq!(refused_field(&local), "controllers.state");
    // Una voce attiva senza il campo resta quella di sempre.
    let legacy = fixture("admin-controller-list.json");
    assert!(decode_value(&legacy).is_ok());
    let mut active = base.clone();
    active["controllers"][0]["state"] = json!("active");
    active["controllers"][0]["firstContactMs"] = json!(1_767_226_200_000_u64);
    active["controllers"][0]
        .as_object_mut()
        .expect("oggetto")
        .remove("pendingExpiresAtMs");
    assert!(decode_value(&active).is_ok());
}

#[test]
fn ad070_05_the_report_names_the_conflicting_phone_only_with_already_paired() {
    let AdminMessage::PairingStatusReport(report) =
        admin(&fixture("admin-pairing-status-report-conflict.json"))
    else {
        panic!("atteso un pairingStatusReport");
    };
    assert_eq!(report.reason, Some(PairingReason::AlreadyPaired));
    assert_eq!(
        report.conflict,
        Some(PairingConflict {
            controller_id: "fedcba9876543210fedcba9876543210".to_owned(),
            name: "Fabio's Pixel".to_owned(),
        })
    );
    let encoded = serde_json::to_value(&report).expect("serializzabile");
    assert_eq!(encoded["reason"], "alreadyPaired");
    assert_eq!(
        encoded["conflict"]["controllerId"],
        "fedcba9876543210fedcba9876543210"
    );

    // Con qualsiasi altro motivo il conflitto è un rifiuto; senza il conflitto
    // il motivo si legge lo stesso.
    let mut other = fixture("admin-pairing-status-report-conflict.json");
    other["reason"] = json!("internal");
    assert_eq!(refused_field(&other), "conflict");
    let mut reason_only = fixture("admin-pairing-status-report-conflict.json");
    reason_only
        .as_object_mut()
        .expect("oggetto")
        .remove("conflict");
    assert!(decode_value(&reason_only).is_ok());
    let mut cancelled = fixture("admin-pairing-status-report.json");
    cancelled["phase"] = json!("cancelled");
    cancelled["reason"] = json!("cancelled");
    cancelled
        .as_object_mut()
        .expect("oggetto")
        .remove("pending");
    assert!(decode_value(&cancelled).is_ok(), "annullata dal computer");
}

#[test]
fn ad070_06_cancel_pairing_has_no_fields() {
    let mut value = fixture("admin-cancel-pairing.json");
    let AdminMessage::CancelPairing(CancelPairing {}) = admin(&value) else {
        panic!("atteso un cancelPairing");
    };
    assert!(!MessageType::CancelPairing.requires_correlation());
    value["pairingId"] = json!(ID);
    assert_eq!(refused_field(&value), "pairingId");
}

#[test]
fn ad071_01_grants_and_rename_round_trip_with_their_responses() {
    let AdminMessage::SetControllerGrants(set) =
        admin(&fixture("admin-set-controller-grants.json"))
    else {
        panic!("atteso un setControllerGrants");
    };
    assert_eq!(set.controller_id, CONTROLLER);
    assert!(set.confirmed);
    assert!(set.grants.actions.is_empty());
    assert_eq!(set.grants.destinations, vec!["hub".to_owned()]);
    let encoded = serde_json::to_value(&set).expect("serializzabile");
    assert_eq!(
        encoded,
        json!({
            "controllerId": CONTROLLER,
            "grants": { "maxClass": "high", "destinations": ["hub"], "kinds": ["approval", "input"], "actions": [] },
            "confirmed": true
        })
    );
    let AdminMessage::ControllerGrantsSet(applied) =
        admin(&fixture("admin-controller-grants-set.json"))
    else {
        panic!("atteso un controllerGrantsSet");
    };
    assert_eq!(
        applied,
        ControllerGrantsSet {
            controller_id: CONTROLLER.to_owned(),
            changed: true,
            grant_revision: 5,
        }
    );

    let AdminMessage::RenameController(rename) = admin(&fixture("admin-rename-controller.json"))
    else {
        panic!("atteso un renameController");
    };
    assert_eq!(rename.name, "Fabio's Pixel");
    let AdminMessage::ControllerRenamed(renamed) = admin(&fixture("admin-controller-renamed.json"))
    else {
        panic!("atteso un controllerRenamed");
    };
    assert_eq!(
        renamed,
        ControllerRenamed {
            controller_id: CONTROLLER.to_owned(),
            changed: true,
            grant_revision: 6,
        }
    );

    // I rifiuti: un codice nuovo con il suo nome wire, e le regole comuni.
    let AdminMessage::ControllerError(error) =
        admin(&fixture("admin-controller-error-confirmation.json"))
    else {
        panic!("atteso un controllerError");
    };
    assert_eq!(error.code, ControllerErrorCode::ConfirmationRequired);
    assert_eq!(error.code.wire_name(), "confirmationRequired");
    assert_eq!(ControllerErrorCode::Internal.wire_name(), "internal");
    for (base, edit, field) in [
        (
            "admin-set-controller-grants.json",
            json!({ "confirmed": null }),
            "confirmed",
        ),
        (
            "admin-set-controller-grants.json",
            json!({ "grants": { "maxClass": "high", "destinations": ["hub", "hub"], "kinds": [], "actions": [] } }),
            "destinations",
        ),
        (
            "admin-set-controller-grants.json",
            json!({ "grants": { "maxClass": "high", "destinations": [], "kinds": [], "actions": [], "extra": true } }),
            "grants",
        ),
        (
            "admin-set-controller-grants.json",
            json!({ "grants": { "maxClass": "high", "destinations": ["nowhere"], "kinds": [], "actions": [] } }),
            "destinations",
        ),
        (
            "admin-rename-controller.json",
            json!({ "name": "" }),
            "name",
        ),
        (
            "admin-rename-controller.json",
            json!({ "name": "x\u{0007}" }),
            "name",
        ),
        (
            "admin-controller-grants-set.json",
            json!({ "changed": true, "grantRevision": 0 }),
            "grantRevision",
        ),
        (
            "admin-controller-renamed.json",
            json!({ "changed": true, "grantRevision": 0 }),
            "grantRevision",
        ),
    ] {
        let mut value = fixture(base);
        for (key, item) in edit.as_object().expect("oggetto") {
            if item.is_null() {
                value.as_object_mut().expect("oggetto").remove(key);
            } else {
                value[key] = item.clone();
            }
        }
        assert_eq!(refused_field(&value), field, "{base}: {edit}");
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
