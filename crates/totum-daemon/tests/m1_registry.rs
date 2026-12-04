//! Prove di accettazione di M1 sul catalogo e sul journal: lo stato `unknown`
//! e le capability assenti attraversano registry, normalizzatore e replay.
//! Specifica: `docs/m1-contract.md`.
//!
//! Le prove leggono i messaggi dalle fixture del contratto e osservano il
//! catalogo attraverso la sua forma JSON, così non fissano i nomi Rust.
//! L'implementatore di M1 non modifica questo file.

use std::path::Path;

use serde_json::{Value, json};
use totum_contract::ids::CapabilityId;
use totum_contract::surface_c::{DiscoveryResult, SessionEvent};
use totum_contract::{AdapterMessage, Body, decode};
use totum_daemon::event_normalizer::{self, Decoded};
use totum_daemon::registry::{AdapterIdentity, Registry, RegistryEvent};

const ADAPTER: &str = "ref.adapter";

fn adapter() -> AdapterIdentity {
    AdapterIdentity {
        adapter_instance_id: ADAPTER.to_owned(),
        product_id: "example-product".to_owned(),
        technical_surface_id: "example-surface".to_owned(),
        adapter_version: "0.1.0".to_owned(),
    }
}

fn adapter_capabilities() -> Vec<CapabilityId> {
    [
        "discoverSessions",
        "readStatus",
        "receiveApproval",
        "decideApproval",
        "reply",
    ]
    .into_iter()
    .map(|capability| capability.parse().expect("capability"))
    .collect()
}

fn contract_fixture(relative: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../totum-contract/tests/fixtures")
        .join(relative);
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    serde_json::from_slice(&bytes).expect("fixture JSON")
}

fn adapter_message(value: &Value) -> AdapterMessage {
    let message = decode(&serde_json::to_vec(value).expect("serialize")).expect("must decode");
    match message.body {
        Body::Adapter(body) => body,
        other => panic!("expected an adapter message, found {other:?}"),
    }
}

fn discovery(value: &Value) -> DiscoveryResult {
    match adapter_message(value) {
        AdapterMessage::DiscoveryResult(result) => result,
        other => panic!("expected a discovery result, found {other:?}"),
    }
}

fn session_event(value: &Value) -> SessionEvent {
    match adapter_message(value) {
        AdapterMessage::SessionEvent(event) => event,
        other => panic!("expected a session event, found {other:?}"),
    }
}

fn unknown_discovery() -> Value {
    contract_fixture("valid/discovery-result-unknown.json")
}

/// Forma JSON della sessione del catalogo con l'identificativo del fornitore.
fn record(registry: &Registry, provider_session_id: &str) -> Value {
    let session = registry
        .sessions()
        .find(|session| session.provider_session_id == provider_session_id)
        .unwrap_or_else(|| panic!("session {provider_session_id} must be in the catalog"));
    serde_json::to_value(session).expect("record JSON")
}

/// Le capability assenti di un record o di uno snapshot: un campo assente
/// equivale a una lista vuota.
fn unavailable(value: &Value) -> Value {
    value
        .get("unavailableCapabilities")
        .cloned()
        .unwrap_or_else(|| json!([]))
}

fn journal_round_trip(event: &RegistryEvent) -> RegistryEvent {
    let payload = event_normalizer::encode(event).expect("encode");
    match event_normalizer::decode(&payload).expect("decode") {
        Decoded::Event(event) => event,
        Decoded::Foreign => panic!("a registry document must not be foreign"),
    }
}

#[test]
fn m1_r01_the_catalog_keeps_unknown_and_the_reason_of_absence() {
    let mut registry = Registry::new();
    registry.apply_discovery(
        adapter(),
        adapter_capabilities(),
        discovery(&unknown_discovery()),
    );

    let observed = record(&registry, "session-observed");
    assert_eq!(observed["state"], json!("unknown"));
    assert_eq!(
        unavailable(&observed),
        json!([{ "capability": "reply", "reason": "sessionNotPrepared" }])
    );
    let capabilities = observed["capabilities"].as_array().expect("capabilities");
    assert!(!capabilities.contains(&json!("reply")));

    let prepared = record(&registry, "session-prepared");
    assert_eq!(prepared["state"], json!("working"));
    assert_eq!(unavailable(&prepared), json!([]));
    assert!(
        prepared["capabilities"]
            .as_array()
            .expect("capabilities")
            .contains(&json!("reply"))
    );
}

#[test]
fn m1_r02_the_journal_document_carries_the_reason_of_absence() {
    let mut registry = Registry::new();
    let event = registry
        .apply_discovery(
            adapter(),
            adapter_capabilities(),
            discovery(&unknown_discovery()),
        )
        .expect("the first discovery creates the catalog");
    let document: Value =
        serde_json::from_slice(&event_normalizer::encode(&event).expect("encode")).expect("JSON");
    let sessions = document["event"]["sessions"].as_array().expect("sessions");
    let observed = sessions
        .iter()
        .find(|session| session["sessionId"] == json!("session-observed"))
        .expect("observed session in the snapshot");
    assert_eq!(observed["state"], json!("unknown"));
    assert_eq!(
        unavailable(observed),
        json!([{ "capability": "reply", "reason": "sessionNotPrepared" }])
    );
}

#[test]
fn m1_r03_replay_rebuilds_the_same_catalog() {
    let mut live = Registry::new();
    let snapshot = live
        .apply_discovery(
            adapter(),
            adapter_capabilities(),
            discovery(&unknown_discovery()),
        )
        .expect("the first discovery creates the catalog");
    let change = live
        .apply_session_event(
            ADAPTER,
            session_event(&contract_fixture("valid/session-event-unknown.json")),
        )
        .expect("event")
        .expect("new event");

    let mut replayed = Registry::new();
    replayed
        .replay([journal_round_trip(&snapshot), journal_round_trip(&change)])
        .expect("replay");

    for provider in ["session-observed", "session-prepared"] {
        assert_eq!(
            record(&live, provider),
            record(&replayed, provider),
            "{provider}"
        );
    }
    assert_eq!(
        record(&replayed, "session-prepared")["state"],
        json!("unknown")
    );
}

#[test]
fn m1_r04_a_session_event_moves_a_session_to_unknown() {
    let mut registry = Registry::new();
    registry.apply_discovery(
        adapter(),
        adapter_capabilities(),
        discovery(&unknown_discovery()),
    );
    let before = record(&registry, "session-prepared");

    registry
        .apply_session_event(
            ADAPTER,
            session_event(&contract_fixture("valid/session-event-unknown.json")),
        )
        .expect("event")
        .expect("new event");

    let after = record(&registry, "session-prepared");
    assert_eq!(after["state"], json!("unknown"));
    assert_eq!(
        after["mode"], before["mode"],
        "mode is unchanged when omitted"
    );
    assert!(after["revision"].as_u64() > before["revision"].as_u64());
}

#[test]
fn m1_r05_an_unknown_session_missing_from_discovery_becomes_offline() {
    let mut registry = Registry::new();
    registry.apply_discovery(
        adapter(),
        adapter_capabilities(),
        discovery(&unknown_discovery()),
    );

    let mut next = unknown_discovery();
    next["discoveryId"] = json!("discovery-m1-next");
    let sessions = next["sessions"].as_array_mut().expect("sessions");
    sessions.retain(|session| session["sessionId"] != json!("session-observed"));
    registry.apply_discovery(adapter(), adapter_capabilities(), discovery(&next));

    assert_eq!(
        record(&registry, "session-observed")["state"],
        json!("offline")
    );
}

#[test]
fn m1_r06_a_new_discovery_replaces_the_reasons_of_absence() {
    let mut registry = Registry::new();
    registry.apply_discovery(
        adapter(),
        adapter_capabilities(),
        discovery(&unknown_discovery()),
    );

    let mut next = unknown_discovery();
    next["discoveryId"] = json!("discovery-m1-prepared");
    let observed = &mut next["sessions"][0];
    observed["mode"] = json!("prepared");
    observed["state"] = json!("working");
    observed["declaredCapabilities"]
        .as_array_mut()
        .expect("declared")
        .push(json!("reply"));
    observed
        .as_object_mut()
        .expect("session")
        .remove("unavailableCapabilities");
    registry.apply_discovery(adapter(), adapter_capabilities(), discovery(&next));

    let observed = record(&registry, "session-observed");
    assert_eq!(unavailable(&observed), json!([]));
    assert!(
        observed["capabilities"]
            .as_array()
            .expect("capabilities")
            .contains(&json!("reply"))
    );
}

#[test]
fn m1_r07_a_journal_written_before_m1_still_replays() {
    // Documento come lo scrive il daemon prima di M1: nessun campo
    // `unavailableCapabilities` nello snapshot delle sessioni.
    let document = json!({
        "schemaVersion": 1,
        "event": {
            "kind": "discovery",
            "adapter": {
                "adapterInstanceId": ADAPTER,
                "productId": "example-product",
                "technicalSurfaceId": "example-surface",
                "adapterVersion": "0.1.0"
            },
            "adapterCapabilities": ["readStatus"],
            "runtimes": [{
                "runtimeId": "runtime-1",
                "productId": "example-product",
                "technicalSurfaceId": "example-surface",
                "runtimeVersion": "1.0.0",
                "state": "available",
                "declaredCapabilities": ["readStatus"]
            }],
            "projects": [{ "projectId": "project-alpha", "label": null }],
            "sessions": [{
                "sessionId": "session-old",
                "projectId": "project-alpha",
                "runtimeId": "runtime-1",
                "mode": "observed",
                "state": "working",
                "conversationId": "conversation-old",
                "executionId": "execution-old",
                "declaredCapabilities": ["readStatus"]
            }]
        }
    });
    let payload = serde_json::to_vec(&document).expect("serialize");
    let event = match event_normalizer::decode(&payload).expect("a pre-M1 document must decode") {
        Decoded::Event(event) => event,
        Decoded::Foreign => panic!("must belong to the registry"),
    };
    let mut registry = Registry::new();
    registry.replay([event]).expect("replay");

    let old = record(&registry, "session-old");
    assert_eq!(old["state"], json!("working"));
    assert_eq!(unavailable(&old), json!([]));
}
