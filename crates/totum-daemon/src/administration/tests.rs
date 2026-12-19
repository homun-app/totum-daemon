use super::*;
use crate::streaming::Destination;
use totum_contract::surface_b::{ActionDigest, ControllerAction, RequestKind, RiskClass};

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
fn only_declared_adapters_can_be_enabled_with_an_absolute_program() {
    let mut adapters = Adapters::empty();
    assert!(adapters.enable("other", &absolute("adapter"), &[]).is_err());
    assert!(
        adapters
            .enable(REFERENCE_ADAPTER, "relative/path", &[])
            .is_err()
    );
    assert!(
        adapters
            .enable(REFERENCE_ADAPTER, &absolute("../adapter"), &[])
            .is_err()
    );
    assert!(
        adapters
            .enable(
                REFERENCE_ADAPTER,
                &absolute("reference"),
                &["--verbose".to_owned()]
            )
            .is_err(),
        "il riferimento non accetta argomenti"
    );

    let first = adapters
        .enable(REFERENCE_ADAPTER, &absolute("reference"), &[])
        .expect("abilitazione");
    assert!(first.changed);
    assert_eq!(first.revision, 1);
    assert_eq!(adapters.schema_version(), ADAPTERS_SCHEMA_VERSION);
    let same = adapters
        .enable(REFERENCE_ADAPTER, &absolute("reference"), &[])
        .expect("identica");
    assert!(!same.changed);
    let updated = adapters
        .enable(REFERENCE_ADAPTER, &absolute("reference2"), &[])
        .expect("sostituzione");
    assert!(updated.changed);
    assert_eq!(updated.revision, 2);

    let bytes = adapters::serialize(&adapters).expect("serializzazione");
    assert!(
        String::from_utf8_lossy(&bytes).contains("\"schemaVersion\":1"),
        "il riferimento resta nello schema 1: {}",
        String::from_utf8_lossy(&bytes)
    );
    let parsed = adapters::parse(&bytes).expect("revisione");
    assert_eq!(parsed, adapters);
}

#[test]
fn a_product_adapter_advances_the_document_to_schema_2() {
    let mut adapters = Adapters::empty();
    let arguments = vec![
        "--claude".to_owned(),
        absolute("claude"),
        "--observe-root".to_owned(),
        absolute("project"),
    ];
    let first = adapters
        .enable(CLAUDE_CODE_ADAPTER, &absolute("adapter"), &arguments)
        .expect("abilitazione");
    assert!(first.changed);
    assert_eq!(first.revision, 1);
    assert_eq!(adapters.schema_version(), ADAPTERS_SCHEMA_VERSION_PRODUCT);

    let entry = adapters.get(CLAUDE_CODE_ADAPTER).expect("voce");
    assert_eq!(
        (entry.product.as_str(), entry.surface.as_str()),
        ("claude-code", "cli")
    );
    assert_eq!(entry.arguments, arguments);

    let bytes = adapters::serialize(&adapters).expect("serializzazione");
    let document = String::from_utf8_lossy(&bytes);
    assert!(document.contains("\"schemaVersion\":2"), "{document}");
    assert!(
        document.contains("\"product\":\"claude-code\""),
        "{document}"
    );
    assert!(document.contains("\"surface\":\"cli\""), "{document}");
    let parsed = adapters::parse(&bytes).expect("revisione");
    assert_eq!(parsed, adapters);

    let same = adapters
        .enable(CLAUDE_CODE_ADAPTER, &absolute("adapter"), &arguments)
        .expect("identica");
    assert!(!same.changed);
    assert_eq!(same.revision, 1);

    let mut extended = arguments.clone();
    extended.push("--extra".to_owned());
    let second = adapters
        .enable(CLAUDE_CODE_ADAPTER, &absolute("adapter"), &extended)
        .expect("argomenti nuovi");
    assert!(second.changed);
    assert_eq!(second.revision, 2);
}

#[test]
fn adapter_documents_reject_foreign_names_and_incoherent_identities() {
    use serde_json::json;

    let program = absolute("adapter");
    let document = |entry: serde_json::Value| {
        serde_json::to_vec(&json!({"schemaVersion": 2, "adapters": [entry]}))
            .expect("documento di prova")
    };

    let error = adapters::parse(&document(json!({
        "name": "other",
        "program": program,
        "product": "other",
        "surface": "other",
        "arguments": [],
        "revision": 1
    })))
    .expect_err("nome non ammesso");
    assert!(error.to_string().contains("other"), "{error}");

    let error = adapters::parse(&document(json!({
        "name": "claude-code",
        "program": program,
        "product": "reference",
        "surface": "cli",
        "arguments": [],
        "revision": 1
    })))
    .expect_err("prodotto incoerente");
    assert!(error.to_string().contains("prodotto"), "{error}");

    let error = adapters::parse(&document(json!({
        "name": "claude-code",
        "program": program,
        "product": "claude-code",
        "surface": "synthetic",
        "arguments": [],
        "revision": 1
    })))
    .expect_err("superficie incoerente");
    assert!(error.to_string().contains("superficie"), "{error}");

    let entry = json!({
        "name": "reference",
        "program": program,
        "product": "reference",
        "surface": "synthetic",
        "arguments": ["--verbose"],
        "revision": 1
    });
    let error = adapters::parse(&document(entry.clone())).expect_err("riferimento con argomenti");
    assert!(error.to_string().contains("argomenti"), "{error}");

    let error = adapters::parse(&document(json!({
        "name": "claude-code",
        "program": program,
        "product": "claude-code",
        "surface": "cli",
        "arguments": vec!["--arg"; MAX_ARGUMENTS + 1],
        "revision": 1
    })))
    .expect_err("troppi argomenti");
    assert!(error.to_string().contains("argomenti"), "{error}");

    let error = adapters::parse(&document(json!({
        "name": "claude-code",
        "program": program,
        "product": "claude-code",
        "surface": "cli",
        "arguments": ["x".repeat(MAX_ARGUMENT_BYTES + 1)],
        "revision": 1
    })))
    .expect_err("argomento troppo lungo");
    assert!(error.to_string().contains("byte"), "{error}");

    let duplicate = serde_json::to_vec(&json!({
        "schemaVersion": 2,
        "adapters": [entry.clone(), entry]
    }))
    .expect("documento di prova");
    assert!(adapters::parse(&duplicate).is_err(), "voce duplicata");

    assert!(matches!(
        adapters::parse(br#"{"schemaVersion":3,"adapters":[]}"#),
        Err(AdminError::UnsupportedSchema { .. })
    ));
}

#[test]
fn the_zcode_adapter_declares_product_and_app_server_surface() {
    assert_eq!(
        declared_identity(ZCODE_ADAPTER),
        Some(("zcode", "app-server"))
    );
    let mut adapters = Adapters::empty();
    let arguments = vec![
        "--node".to_owned(),
        absolute("node"),
        "--zcode".to_owned(),
        absolute("zcode.cjs"),
        "--observe-root".to_owned(),
        absolute("project"),
    ];
    let change = adapters
        .enable(ZCODE_ADAPTER, &absolute("totum-adapter-zcode"), &arguments)
        .expect("abilitazione zcode");
    assert!(change.changed);
    assert_eq!(adapters.schema_version(), ADAPTERS_SCHEMA_VERSION_PRODUCT);
    let entry = adapters.get(ZCODE_ADAPTER).expect("voce zcode");
    assert_eq!(
        (entry.product.as_str(), entry.surface.as_str()),
        ("zcode", "app-server")
    );
    assert_eq!(entry.arguments, arguments);
    let bytes = adapters::serialize(&adapters).expect("serializzazione");
    let parsed = adapters::parse(&bytes).expect("revisione");
    assert_eq!(parsed, adapters);
}

#[test]
fn the_gemini_cli_adapter_declares_product_and_acp_surface() {
    // Dal N4 (AD-059) l'adapter ACP entra nella tabella chiusa: `gemini-cli`
    // dichiara `gemini-cli` sulla superficie `acp`.
    assert_eq!(
        declared_identity(GEMINI_CLI_ADAPTER),
        Some(("gemini-cli", "acp"))
    );
    assert_eq!(
        ADMITTED_ADAPTERS,
        [
            REFERENCE_ADAPTER,
            CLAUDE_CODE_ADAPTER,
            ZCODE_ADAPTER,
            GEMINI_CLI_ADAPTER
        ]
    );
    assert_eq!(
        admitted_names(),
        "reference, claude-code, zcode e gemini-cli"
    );
    let mut adapters = Adapters::empty();
    let arguments = vec![
        "--profile".to_owned(),
        "gemini".to_owned(),
        "--agent".to_owned(),
        absolute("gemini"),
        "--observe-root".to_owned(),
        absolute("project"),
    ];
    let change = adapters
        .enable(
            GEMINI_CLI_ADAPTER,
            &absolute("totum-adapter-acp"),
            &arguments,
        )
        .expect("abilitazione gemini-cli");
    assert!(change.changed);
    assert_eq!(adapters.schema_version(), ADAPTERS_SCHEMA_VERSION_PRODUCT);
    let entry = adapters.get(GEMINI_CLI_ADAPTER).expect("voce gemini-cli");
    assert_eq!(
        (entry.product.as_str(), entry.surface.as_str()),
        ("gemini-cli", "acp")
    );
    assert_eq!(entry.arguments, arguments);
    let bytes = adapters::serialize(&adapters).expect("serializzazione");
    assert!(String::from_utf8_lossy(&bytes).contains("\"surface\":\"acp\""));
    assert_eq!(adapters::parse(&bytes).expect("revisione"), adapters);

    // Il documento che gli attribuisce un altro prodotto o un'altra
    // superficie non si legge, e lo schema 1 non lo ammette.
    for document in [
        br#"{"schemaVersion":2,"adapters":[{"name":"gemini-cli","program":"/x","product":"gemini-cli","surface":"cli","arguments":[],"revision":1}]}"#.as_slice(),
        br#"{"schemaVersion":2,"adapters":[{"name":"gemini-cli","program":"/x","product":"zcode","surface":"acp","arguments":[],"revision":1}]}"#.as_slice(),
        br#"{"schemaVersion":1,"adapters":[{"name":"gemini-cli","program":"/x","revision":1}]}"#.as_slice(),
    ] {
        assert!(adapters::parse(document).is_err(), "{}", String::from_utf8_lossy(document));
    }

    // E si toglie come gli altri.
    let removed = adapters
        .disable(GEMINI_CLI_ADAPTER)
        .expect("disabilitazione gemini-cli");
    assert!(removed.changed);
    assert!(adapters.get(GEMINI_CLI_ADAPTER).is_none());
    assert_eq!(admitted_names().matches(GEMINI_CLI_ADAPTER).count(), 1);
}

#[test]
fn the_schema_1_document_stays_exactly_as_d10_wrote_it() {
    let program = absolute("reference");
    let document = serde_json::to_vec(&serde_json::json!({
        "schemaVersion": 1,
        "adapters": [{"name": "reference", "program": program, "revision": 1}]
    }))
    .expect("documento di prova");
    let parsed = adapters::parse(&document).expect("schema 1 valido");
    assert_eq!(parsed.schema_version(), ADAPTERS_SCHEMA_VERSION);
    let entry = parsed.get(REFERENCE_ADAPTER).expect("voce");
    assert_eq!(entry.product, "reference");
    assert_eq!(entry.surface, "synthetic");
    assert!(entry.arguments.is_empty());

    assert!(
        adapters::parse(br#"{"schemaVersion":1,"adapters":[{"name":"claude-code","program":"/nonexistent","revision":1}]}"#)
            .is_err(),
        "lo schema 1 ammette soltanto il riferimento"
    );
    assert!(
        adapters::parse(br#"{"schemaVersion":1,"adapters":[{"name":"reference","program":"/nonexistent","product":"reference","revision":1}]}"#)
            .is_err(),
        "lo schema 1 non porta campi dello schema 2"
    );
}

#[test]
fn disable_removes_the_entry_advances_its_revision_and_is_idempotent() {
    let mut adapters = Adapters::empty();
    // Un nome fuori dalla tabella non si disabilita, come non si abilita.
    assert!(adapters.disable("other").is_err());

    // Una voce assente non è un errore: nulla è cambiato.
    let absent = adapters.disable(CLAUDE_CODE_ADAPTER).expect("voce assente");
    assert!(!absent.changed);
    assert_eq!(absent.revision, 0);

    let arguments = vec!["--claude".to_owned(), absolute("claude")];
    adapters
        .enable(CLAUDE_CODE_ADAPTER, &absolute("adapter"), &arguments)
        .expect("abilitazione");
    adapters
        .enable(ZCODE_ADAPTER, &absolute("zcode"), &[])
        .expect("abilitazione zcode");

    // La voce esce, con la revisione che la voce aveva più uno.
    let removed = adapters
        .disable(CLAUDE_CODE_ADAPTER)
        .expect("disabilitazione");
    assert!(removed.changed);
    assert_eq!(removed.name, CLAUDE_CODE_ADAPTER);
    assert_eq!(removed.revision, 2);
    assert!(adapters.get(CLAUDE_CODE_ADAPTER).is_none());
    assert_eq!(adapters.entries().len(), 1);
    assert_eq!(adapters.entries()[0].name, ZCODE_ADAPTER);

    // Lo schema del documento non torna indietro e il documento resta leggibile.
    assert_eq!(adapters.schema_version(), ADAPTERS_SCHEMA_VERSION_PRODUCT);
    let bytes = adapters::serialize(&adapters).expect("serializzazione");
    assert_eq!(adapters::parse(&bytes).expect("revisione"), adapters);

    // Ripetere la disabilitazione non cambia più nulla.
    let again = adapters
        .disable(CLAUDE_CODE_ADAPTER)
        .expect("voce già tolta");
    assert!(!again.changed);
    assert_eq!(again.revision, 0);

    // Una nuova abilitazione riparte da una voce nuova, alla revisione 1.
    let re_enabled = adapters
        .enable(CLAUDE_CODE_ADAPTER, &absolute("adapter"), &arguments)
        .expect("nuova abilitazione");
    assert!(re_enabled.changed);
    assert_eq!(re_enabled.revision, 1);

    // Anche il riferimento si toglie, restando nello schema 1.
    let mut reference = Adapters::empty();
    reference
        .enable(REFERENCE_ADAPTER, &absolute("reference"), &[])
        .expect("abilitazione");
    let removed = reference
        .disable(REFERENCE_ADAPTER)
        .expect("disabilitazione");
    assert!(removed.changed);
    assert_eq!(removed.revision, 2);
    assert!(reference.entries().is_empty());
    assert_eq!(reference.schema_version(), ADAPTERS_SCHEMA_VERSION);
}

#[test]
fn agent_status_never_claims_linked_or_controllable() {
    let mut adapters = Adapters::empty();
    adapters
        .enable(
            REFERENCE_ADAPTER,
            &absolute("nonexistent/totum-reference-adapter"),
            &[],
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

/// N2 (AD-059): le azioni concesse hanno il nome del filo, si scrivono
/// soltanto quando non sono vuote e un'azione in più è un ampliamento. I grant
/// fissi di `local-test` non cambiano.
#[test]
fn granted_actions_are_named_like_the_wire_and_widen_the_grants() {
    assert_eq!(
        parse_controller_action("startSession"),
        Some(ControllerAction::StartSession)
    );
    for unknown in ["start_session", "startsession", "StartSession", "", "stop"] {
        assert_eq!(parse_controller_action(unknown), None, "{unknown:?}");
    }
    assert_eq!(
        controller_action_name(ControllerAction::StartSession),
        "startSession"
    );
    let names = controller_action_names();
    assert_eq!(names, ["startSession"]);
    for name in names {
        assert_eq!(
            parse_controller_action(name).map(controller_action_name),
            Some(name),
            "ogni nome ammesso si legge"
        );
    }

    let plain = ControllerGrants::with_destinations(RiskClass::High, [Destination::hub()]);
    let mut granted = plain.clone();
    granted.actions.insert(ControllerAction::StartSession);
    assert!(
        !plain.contains(&granted),
        "concedere un'azione è un ampliamento e richiede la conferma"
    );
    assert!(
        granted.contains(&plain),
        "togliere un'azione è una riduzione"
    );
    assert!(
        granted.clone().contains(&granted),
        "grant identici non sono un ampliamento"
    );

    assert_eq!(
        serde_json::to_value(&plain).expect("JSON"),
        serde_json::json!({
            "maxClass": "high",
            "destinations": [{"kind": "hub"}],
            "kinds": ["approval", "input"]
        }),
        "senza azioni il campo non si scrive"
    );
    assert_eq!(
        serde_json::to_value(&granted).expect("JSON"),
        serde_json::json!({
            "maxClass": "high",
            "destinations": [{"kind": "hub"}],
            "kinds": ["approval", "input"],
            "actions": ["startSession"]
        })
    );
    let read: ControllerGrants = serde_json::from_value(serde_json::json!({
        "maxClass": "high",
        "destinations": [{"kind": "hub"}],
        "kinds": ["approval", "input"]
    }))
    .expect("grant senza azioni");
    assert_eq!(read, plain, "il campo assente vale insieme vuoto");
}

#[test]
fn the_fixed_grants_of_local_test_do_not_grow() {
    assert!(ControllerGrants::local_test().actions.is_empty());
    assert!(ControllerGrants::none().actions.is_empty());
    assert_eq!(
        ControllerGrants::local_test(),
        ControllerGrants::with_destinations(RiskClass::High, [Destination::hub()]),
        "i grant fissi sono quelli di M3.1"
    );
}
