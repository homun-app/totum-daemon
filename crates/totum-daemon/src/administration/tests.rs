use super::*;
use totum_contract::surface_b::{ActionDigest, RequestKind, RiskClass};

fn digest(byte: char) -> ActionDigest {
    ActionDigest::new(byte.to_string().repeat(16)).expect("impronta")
}

#[test]
fn policy_round_trips_and_widening_is_detected() {
    let policy = AdminPolicy::conservative()
        .with_action(digest('a'), RiskClass::Low)
        .with_minimum(RequestKind::Approval, RiskClass::Medium);
    let bytes = policy::serialize(&policy).expect("serializzazione");
    let parsed = policy::parse(&bytes).expect("revisione");
    assert_eq!(parsed, policy);
    assert!(bytes.ends_with(b"\n"));

    let stricter = policy
        .clone()
        .with_minimum(RequestKind::Approval, RiskClass::High);
    assert!(!policy.widens(&stricter), "un minimo più alto non allenta");
    let lower = policy
        .clone()
        .with_minimum(RequestKind::Approval, RiskClass::Low);
    assert!(policy.widens(&lower), "un minimo più basso allenta");

    let loosened = policy.clone().with_action(digest('b'), RiskClass::Medium);
    assert!(
        policy.widens(&loosened),
        "una nuova azione sotto high allenta"
    );

    let same_digest_higher = policy.clone().with_action(digest('a'), RiskClass::High);
    assert!(
        !policy.widens(&same_digest_higher),
        "alzare una classe non allenta"
    );
}

#[test]
fn policy_documents_reject_unknown_fields_and_future_schemas() {
    assert!(policy::parse(br#"{"schemaVersion":1,"actions":[],"minimums":{"approval":"high","input":"high"},"extra":true}"#).is_err());
    assert!(matches!(
        policy::parse(
            br#"{"schemaVersion":2,"actions":[],"minimums":{"approval":"high","input":"high"}}"#
        ),
        Err(AdminError::UnsupportedSchema { .. })
    ));
    assert!(policy::parse(br#"{"schemaVersion":1,"actions":[{"digest":"zz","class":"low"}],"minimums":{"approval":"high","input":"high"}}"#).is_err());
    assert!(policy::parse(br#"{"schemaVersion":1,"actions":[{"digest":"aaaaaaaaaaaaaaaa","class":"low"},{"digest":"aaaaaaaaaaaaaaaa","class":"low"}],"minimums":{"approval":"high","input":"high"}}"#).is_err());
}

#[test]
fn the_policy_converts_to_authz_with_the_same_minimum() {
    let policy = AdminPolicy::conservative()
        .with_action(digest('c'), RiskClass::Low)
        .with_minimum(RequestKind::Input, RiskClass::Medium);
    let authz = policy.to_authz();
    assert_eq!(authz.minimum(RequestKind::Input), RiskClass::Medium);
    assert_eq!(authz.minimum(RequestKind::Approval), RiskClass::High);
}

/// Percorso assoluto portabile: la radice temporanea lo è su ogni piattaforma,
/// mentre `/opt/...` non è assoluto su Windows.
fn absolute(name: &str) -> String {
    std::env::temp_dir()
        .join(name)
        .to_string_lossy()
        .into_owned()
}

#[test]
fn only_the_reference_adapter_can_be_enabled_with_an_absolute_program() {
    let mut adapters = Adapters::empty();
    assert!(
        adapters
            .enable("claude-code", &absolute("adapter"))
            .is_err()
    );
    assert!(adapters.enable(REFERENCE_ADAPTER, "relative/path").is_err());
    assert!(
        adapters
            .enable(REFERENCE_ADAPTER, &absolute("../adapter"))
            .is_err()
    );

    let first = adapters
        .enable(REFERENCE_ADAPTER, &absolute("reference"))
        .expect("abilitazione");
    assert!(first.changed);
    assert_eq!(first.revision, 1);
    let same = adapters
        .enable(REFERENCE_ADAPTER, &absolute("reference"))
        .expect("identica");
    assert!(!same.changed);
    let updated = adapters
        .enable(REFERENCE_ADAPTER, &absolute("reference2"))
        .expect("sostituzione");
    assert!(updated.changed);
    assert_eq!(updated.revision, 2);

    let bytes = adapters::serialize(&adapters).expect("serializzazione");
    let parsed = adapters::parse(&bytes).expect("revisione");
    assert_eq!(parsed, adapters);
}

#[test]
fn agent_status_never_claims_linked_or_controllable() {
    let mut adapters = Adapters::empty();
    adapters
        .enable(
            REFERENCE_ADAPTER,
            &absolute("nonexistent/totum-reference-adapter"),
        )
        .expect("abilitazione");
    let agents = agents(&adapters);
    assert_eq!(agents.len(), 1);
    assert!(agents[0].configured);
    assert!(!agents[0].detected);
    assert!(!agents[0].linked);
    assert!(!agents[0].controllable);
    assert_eq!(agents[0].states(), "configured");
}

#[test]
fn confirmations_and_durability_are_explicit() {
    assert!(Confirmation::from_flag(false).is_missing());
    assert!(!Confirmation::from_flag(true).is_missing());
    assert_eq!(Durability::Synced, Durability::Synced);
    assert!(next_event_id().starts_with("admin-"));
}
