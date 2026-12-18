//! Prove di accettazione di N1: il contratto dell'avvio di una sessione dal
//! controller — `startSession`, `listProjects` e `projectList` sulla
//! superficie B, `sessionStart` e `sessionStartResult` sulla superficie C e
//! il `sessionId` facoltativo della ricevuta. Specifica:
//! `docs/new-session.md`, sezione «Piano a incrementi», passo N1 (AD-059).
//!
//! Le prove fissano il formato wire, non i nomi Rust. L'implementatore non
//! modifica questo file; una prova che sembra sbagliata si segnala nella PR.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use totum_contract::{
    ADAPTER_SUPPORTED_RANGE, ADMIN_SUPPORTED_RANGE, ApiSurface, DecodeError, Message,
    ProtocolRange, Version, decode, encode,
};

/// I cinque tipi nuovi, ciascuno con la superficie a cui appartiene.
const FIVE_TYPES: [(&str, ApiSurface, &str); 5] = [
    (
        "valid/start-session.json",
        ApiSurface::Controller,
        "startSession",
    ),
    (
        "valid/list-projects.json",
        ApiSurface::Controller,
        "listProjects",
    ),
    (
        "valid/project-list.json",
        ApiSurface::Controller,
        "projectList",
    ),
    (
        "valid/session-start.json",
        ApiSurface::Adapter,
        "sessionStart",
    ),
    (
        "valid/session-start-result-started.json",
        ApiSurface::Adapter,
        "sessionStartResult",
    ),
];

/// I quattro tipi che non sono risposte: la correlazione è vietata.
const UNCORRELATED: [&str; 4] = [
    "valid/start-session.json",
    "valid/list-projects.json",
    "valid/session-start.json",
    "valid/session-start-result-started.json",
];

fn fixture_json(relative: &str) -> Value {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(relative);
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|error| panic!("cannot read fixture {relative}: {error}"));
    serde_json::from_slice(&bytes).expect("fixture JSON")
}

fn decode_value(value: &Value) -> Result<Message, DecodeError> {
    decode(&serde_json::to_vec(value).expect("serialize"))
}

fn round_trip(value: &Value) -> Value {
    let message = decode_value(value).unwrap_or_else(|error| panic!("must decode: {error}"));
    serde_json::from_str(&encode(&message).expect("must encode")).expect("encoded JSON")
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

fn assert_refused_on(value: &Value, expected: &str, what: &str) {
    let field = refused_field(value);
    assert!(
        field.starts_with(expected),
        "{what}: must be refused on `{expected}`, refused on `{field}`"
    );
}

fn assert_too_many(value: &Value, field: &str, limit: usize, found: usize, what: &str) {
    assert!(
        matches!(
            decode_value(value),
            Err(DecodeError::LimitExceeded {
                field: refused,
                limit: refused_limit,
                found: refused_found,
            }) if refused == field && refused_limit == limit && refused_found == found
        ),
        "{what}: must exceed {limit} on `{field}` with {found}"
    );
}

fn edited(relative: &str, mutate: impl FnOnce(&mut Value)) -> Value {
    let mut value = fixture_json(relative);
    mutate(&mut value);
    value
}

fn without(relative: &str, field: &str) -> Value {
    edited(relative, |value| {
        value
            .as_object_mut()
            .expect("object")
            .remove(field)
            .unwrap_or_else(|| panic!("field {field} present in {relative}"));
    })
}

/// Una ricevuta di un avvio con lo stato, l'eventuale errore o esito e la
/// sessione dichiarata.
fn receipt(state: &str, error: Option<Value>, outcome: Option<Value>, session: &str) -> Value {
    let mut receipt = json!({
        "surface": "controller",
        "version": { "major": 1, "minor": 0 },
        "id": "fixture-receipt",
        "type": "commandReceipt",
        "commandId": "cmd-1765800123456-4242-3",
        "state": state,
        "sessionId": session
    });
    if let Some(error) = error {
        receipt["error"] = error;
    }
    if let Some(outcome) = outcome {
        receipt["outcome"] = outcome;
    }
    receipt
}

/// Una voce di `projectList` con un identificativo crescente.
fn project(index: usize) -> Value {
    json!({
        "projectId": format!("prj.{index:016x}"),
        "agents": ["example-product"]
    })
}

fn project_with(agents: Value, label: Option<&str>) -> Value {
    let mut project = json!({
        "projectId": "prj.0f3e8a2c5b7d9146",
        "agents": agents
    });
    if let Some(label) = label {
        project["label"] = json!(label);
    }
    project
}

fn listed(projects: Value) -> Value {
    edited("valid/project-list.json", |value| {
        value["projects"] = projects
    })
}

/// Agenti distinti in ordine, con nomi crescenti.
fn agents(count: usize) -> Vec<String> {
    (0..count)
        .map(|index| format!("agent-{index:02}"))
        .collect()
}

#[test]
fn n1_c01_the_five_types_round_trip_on_their_own_surface() {
    for (relative, surface, kind) in FIVE_TYPES {
        let value = fixture_json(relative);
        assert_eq!(value["surface"], json!(surface.wire_name()), "{relative}");
        assert_eq!(value["type"], json!(kind), "{relative}");
        let message =
            decode_value(&value).unwrap_or_else(|error| panic!("{relative} must decode: {error}"));
        assert_eq!(message.surface(), surface, "{relative}");
        assert_eq!(message.message_type().wire_name(), kind, "{relative}");
        assert_eq!(
            message.envelope.correlation_id.is_some(),
            kind == "projectList"
        );
        assert_eq!(round_trip(&value), value, "{relative}");
    }

    // Le altre forme dell'esito e la ricevuta con la sessione nata.
    for relative in [
        "valid/session-start-result-failed.json",
        "valid/session-start-result-outcome-unknown.json",
        "valid/command-receipt-start-session.json",
    ] {
        let value = fixture_json(relative);
        assert_eq!(round_trip(&value), value, "{relative}");
    }
}

#[test]
fn n1_c02_the_five_types_are_unknown_on_the_other_surfaces() {
    for (relative, own, kind) in FIVE_TYPES {
        for other in [
            ApiSurface::Admin,
            ApiSurface::Controller,
            ApiSurface::Adapter,
        ] {
            if other == own {
                continue;
            }
            let value = edited(relative, |value| {
                value["surface"] = json!(other.wire_name())
            });
            match decode_value(&value) {
                Err(DecodeError::UnknownMessageType { surface, .. }) => {
                    assert_eq!(surface, other, "{kind}");
                }
                Err(error) => panic!("{kind} on {other:?}: unexpected error {error:?}"),
                Ok(message) => {
                    panic!("{kind} must not exist on {other:?}, decoded {message:?}")
                }
            }
        }
    }
}

#[test]
fn n1_c03_project_list_requires_correlation_and_the_other_four_forbid_it() {
    // `projectList` risponde a `listProjects` con l'identificativo della
    // richiesta: è l'unica risposta fra i cinque tipi.
    let request_id = fixture_json("valid/list-projects.json")["id"].clone();
    assert_eq!(
        fixture_json("valid/project-list.json")["correlationId"],
        request_id
    );
    assert_eq!(
        refused_field(&without("valid/project-list.json", "correlationId")),
        "correlationId"
    );
    let null_correlation = edited("valid/project-list.json", |value| {
        value["correlationId"] = Value::Null
    });
    assert_eq!(refused_field(&null_correlation), "correlationId");

    for relative in UNCORRELATED {
        let value = edited(relative, |value| value["correlationId"] = json!("other"));
        assert_eq!(refused_field(&value), "correlationId", "{relative}");
    }
}

#[test]
fn n1_c04_start_session_required_and_optional_fields() {
    for field in ["commandId", "productId", "projectId", "prompt", "confirmed"] {
        assert_eq!(
            refused_field(&without("valid/start-session.json", field)),
            field,
            "startSession without {field}"
        );
    }

    // `expiresAtUnixMs` è facoltativo: assente non si riscrive, nullo vale
    // come assente e zero è rifiutato.
    let bare = without("valid/start-session.json", "expiresAtUnixMs");
    assert_eq!(
        round_trip(&bare),
        bare,
        "an absent expiry is not written back"
    );
    let null_expiry = edited("valid/start-session.json", |value| {
        value["expiresAtUnixMs"] = Value::Null
    });
    assert_eq!(round_trip(&null_expiry), bare);
    let zero_expiry = edited("valid/start-session.json", |value| {
        value["expiresAtUnixMs"] = json!(0)
    });
    assert_eq!(refused_field(&zero_expiry), "expiresAtUnixMs");

    // I tipi sono quelli del contratto.
    for (field, value, what) in [
        ("confirmed", json!("true"), "a string in place of a boolean"),
        ("confirmed", json!(1), "a number in place of a boolean"),
        ("prompt", json!(5), "a number in place of a text"),
        ("commandId", json!(""), "an empty identifier"),
        (
            "productId",
            json!("with space"),
            "an identifier with a space",
        ),
        ("projectId", json!(null), "a null identifier"),
        ("expiresAtUnixMs", json!(-1), "a negative time"),
        ("expiresAtUnixMs", json!("1765800780000"), "a time as text"),
    ] {
        let document = edited("valid/start-session.json", |document| {
            document[field] = value
        });
        assert_eq!(refused_field(&document), field, "{what}");
    }

    // `confirmed` falso è un documento valido: il rifiuto per conferma
    // mancante è una decisione dell'hub, non del contratto.
    let unconfirmed = edited("valid/start-session.json", |value| {
        value["confirmed"] = json!(false)
    });
    assert_eq!(round_trip(&unconfirmed), unconfirmed);
}

#[test]
fn n1_c05_the_prompt_follows_the_rule_of_the_reply_text() {
    // Il prompt di `startSession` e quello di `sessionStart` hanno la stessa
    // regola del testo di `reply`: non vuoto, al più 4096 caratteri e senza
    // caratteri di controllo, salvo i ritorni a capo e le tabulazioni.
    for relative in ["valid/start-session.json", "valid/session-start.json"] {
        let set = |prompt: Value| edited(relative, |value| value["prompt"] = prompt);

        assert_eq!(
            refused_field(&set(json!(""))),
            "prompt",
            "{relative}: empty"
        );
        let longest = "x".repeat(4096);
        assert_eq!(
            round_trip(&set(json!(longest))),
            set(json!(longest)),
            "{relative}: 4096 characters"
        );
        assert_too_many(
            &set(json!("x".repeat(4097))),
            "prompt",
            4096,
            4097,
            "{relative}: 4097 characters",
        );

        // Il limite conta i caratteri, non i byte.
        let wide = "é".repeat(4096);
        assert_eq!(
            round_trip(&set(json!(wide))),
            set(json!(wide)),
            "{relative}: 4096 characters over two bytes each"
        );

        for (control, what) in [
            ("\u{0000}", "NUL"),
            ("\u{0007}", "bell"),
            ("\u{0008}", "backspace"),
            ("\u{001b}[31m", "an escape sequence"),
            ("\u{007f}", "delete"),
        ] {
            let refused = decode_value(&set(json!(format!("Before{control}after"))));
            assert!(
                matches!(
                    &refused,
                    Err(DecodeError::InvalidField { field, reason })
                        if field == "prompt" && reason.contains("control character")
                ),
                "{relative}: {what} must be refused on `prompt`, found {refused:?}"
            );
        }

        // A capo, ritorno e tabulazione sono ammessi in un prompt.
        let multiline = "First line\n\tindented line\r\nlast line";
        assert_eq!(
            round_trip(&set(json!(multiline))),
            set(json!(multiline)),
            "{relative}: a multiline prompt"
        );
    }
}

#[test]
fn n1_c06_cwd_is_absolute_bounded_and_without_nul() {
    let set = |cwd: Value| edited("valid/session-start.json", |value| value["cwd"] = cwd);

    // Assoluto: la radice di Unix, un disco di Windows oppure un percorso UNC.
    for (cwd, what) in [
        ("/work/example-project", "a Unix path"),
        ("C:\\work\\example-project", "a Windows drive path"),
        (
            "C:/work/example-project",
            "a Windows drive path with slashes",
        ),
        ("\\\\server\\share\\project", "a UNC path"),
        ("/", "the root alone"),
    ] {
        assert_eq!(round_trip(&set(json!(cwd))), set(json!(cwd)), "{what}");
    }
    for (cwd, what) in [
        ("relative/path", "a relative path"),
        ("./relative", "a dot-prefixed path"),
        ("../relative", "a dot-dot-prefixed path"),
        ("", "an empty path"),
        ("C:relative", "a drive-relative path"),
        ("\\rooted", "a rooted path without a drive"),
        ("\\\\", "a UNC prefix alone"),
    ] {
        assert_eq!(refused_field(&set(json!(cwd))), "cwd", "{what}");
    }
    assert_eq!(
        refused_field(&without("valid/session-start.json", "cwd")),
        "cwd"
    );
    assert_eq!(refused_field(&set(json!(5))), "cwd");

    // Al più 4096 byte.
    let longest = format!("/work/{}", "a".repeat(4096 - "/work/".len()));
    assert_eq!(round_trip(&set(json!(longest))), set(json!(longest)));
    assert_too_many(
        &set(json!(format!("{longest}a"))),
        "cwd",
        4096,
        4097,
        "a cwd of 4097 bytes",
    );
    // Il limite è in byte: 2048 caratteri larghi più la radice sono 4097 byte.
    let wide = format!("/{}", "é".repeat(2048));
    assert_too_many(
        &set(json!(wide)),
        "cwd",
        4096,
        4097,
        "a cwd of 4097 bytes over two bytes per character",
    );

    // Senza NUL, in qualunque posizione.
    for cwd in ["/work/\u{0000}", "\u{0000}/work", "/work\u{0000}/project"] {
        assert_eq!(refused_field(&set(json!(cwd))), "cwd");
    }
}

#[test]
fn n1_c07_project_list_is_ordered_distinct_and_bounded() {
    // Al più 64 voci; un elenco vuoto è la risposta a chi non ha l'azione.
    let count = 64;
    let full = listed(Value::Array((0..count).map(project).collect()));
    assert_eq!(round_trip(&full), full, "64 projects are listed");
    assert_too_many(
        &listed(Value::Array((0..=count).map(project).collect())),
        "projects",
        64,
        65,
        "65 projects",
    );
    let empty = listed(json!([]));
    assert_eq!(round_trip(&empty), empty, "an empty list is a valid answer");
    assert_eq!(
        refused_field(&without("valid/project-list.json", "projects")),
        "projects"
    );
    assert_eq!(
        refused_field(&listed(json!("prj.0f3e8a2c5b7d9146"))),
        "projects"
    );

    // Le voci sono in ordine di identificativo e distinte.
    let unordered = listed(json!([project(9), project(1)]));
    assert_eq!(refused_field(&unordered), "projects");
    let repeated = listed(json!([project(1), project(1)]));
    assert_eq!(refused_field(&repeated), "projects");
    let ascending = listed(json!([project(1), project(9)]));
    assert_eq!(round_trip(&ascending), ascending);
    let without_id = listed(json!([json!({ "agents": [] })]));
    assert_refused_on(&without_id, "projects", "a project without identifier");
    let bad_id = listed(json!([json!({ "projectId": "with space", "agents": [] })]));
    assert_refused_on(&bad_id, "projects", "a project with a malformed identifier");

    // `label` è facoltativa, al più 256 caratteri e senza controlli.
    let unlabeled = listed(json!([project_with(json!(["example-product"]), None)]));
    assert_eq!(round_trip(&unlabeled), unlabeled, "a project without label");
    let null_label = listed(json!([{
        "projectId": "prj.0f3e8a2c5b7d9146",
        "label": null,
        "agents": ["example-product"]
    }]));
    assert_eq!(round_trip(&null_label), unlabeled, "a null label is absent");
    let longest = "l".repeat(256);
    let labeled = listed(json!([project_with(
        json!(["example-product"]),
        Some(&longest)
    )]));
    assert_eq!(round_trip(&labeled), labeled, "a label of 256 characters");
    let too_long = "l".repeat(257);
    assert_too_many(
        &listed(json!([project_with(
            json!(["example-product"]),
            Some(&too_long)
        )])),
        "projects.label",
        256,
        257,
        "a label of 257 characters",
    );
    for (label, field, what) in [
        (json!(""), "projects.label", "an empty label"),
        (
            json!("\u{0007}"),
            "projects.label",
            "a label with a control character",
        ),
        (json!(7), "projects", "a label that is not a text"),
    ] {
        let mut entry = project_with(json!(["example-product"]), None);
        entry["label"] = label;
        assert_eq!(refused_field(&listed(json!([entry]))), field, "{what}");
    }

    // `agents` è obbligatorio, anche vuoto, al più 16, in ordine e distinto.
    let without_agents = listed(json!([json!({ "projectId": "prj.0f3e8a2c5b7d9146" })]));
    assert_refused_on(&without_agents, "projects", "a project without agents");
    let no_agent = listed(json!([project_with(json!([]), None)]));
    assert_eq!(
        round_trip(&no_agent),
        no_agent,
        "a project from which no agent can start"
    );
    let sixteen = listed(json!([project_with(json!(agents(16)), None)]));
    assert_eq!(round_trip(&sixteen), sixteen, "16 agents");
    assert_too_many(
        &listed(json!([project_with(json!(agents(17)), None)])),
        "projects.agents",
        16,
        17,
        "17 agents",
    );
    let repeated_agent = listed(json!([project_with(json!(["a", "a"]), None)]));
    assert_eq!(refused_field(&repeated_agent), "projects.agents");
    let unordered_agents = listed(json!([project_with(json!(["b", "a"]), None)]));
    assert_eq!(refused_field(&unordered_agents), "projects.agents");
    let not_a_list = listed(json!([project_with(json!("example-product"), None)]));
    assert_refused_on(&not_a_list, "projects", "agents that are not a list");
    let bad_agent = listed(json!([project_with(json!(["with space"]), None)]));
    assert_refused_on(&bad_agent, "projects", "a malformed agent");

    // `truncated` è obbligatorio ed è un booleano.
    assert_eq!(
        refused_field(&without("valid/project-list.json", "truncated")),
        "truncated"
    );
    let truncated = edited("valid/project-list.json", |value| {
        value["truncated"] = json!(true)
    });
    assert_eq!(round_trip(&truncated), truncated);
    let not_a_boolean = edited("valid/project-list.json", |value| {
        value["truncated"] = json!("no")
    });
    assert_eq!(refused_field(&not_a_boolean), "truncated");
}

#[test]
fn n1_c08_session_is_required_with_started_and_optional_otherwise() {
    // Con `started` la sessione dichiarata è obbligatoria.
    assert_eq!(
        refused_field(&without(
            "valid/session-start-result-started.json",
            "session"
        )),
        "session"
    );
    let null_session = edited("valid/session-start-result-started.json", |value| {
        value["session"] = Value::Null
    });
    assert_eq!(refused_field(&null_session), "session");

    // Con gli altri esiti è facoltativa: presente dice che l'agente ha
    // creato la sessione anche se il primo prompt non è andato bene.
    let uncertain = "valid/session-start-result-outcome-unknown.json";
    assert_eq!(
        round_trip(&fixture_json(uncertain)),
        fixture_json(uncertain)
    );
    let without_session = without(uncertain, "session");
    assert_eq!(round_trip(&without_session), without_session);
    let failed_with_session = edited("valid/session-start-result-failed.json", |value| {
        value["session"] = fixture_json(uncertain)["session"].clone()
    });
    assert_eq!(round_trip(&failed_with_session), failed_with_session);

    // La sessione è un descrittore completo: un campo che manca è rifiutato
    // sul campo che lo contiene, e le capability seguono le regole di sempre.
    for field in [
        "sessionId",
        "projectId",
        "runtimeId",
        "mode",
        "state",
        "conversation",
        "execution",
        "declaredCapabilities",
    ] {
        let value = edited("valid/session-start-result-started.json", |value| {
            value["session"]
                .as_object_mut()
                .expect("session object")
                .remove(field);
        });
        assert_refused_on(&value, "session", "a session without {field}");
    }
    let also_declared = edited("valid/session-start-result-started.json", |value| {
        value["session"]["unavailableCapabilities"] =
            json!([{ "capability": "reply", "reason": "notImplemented" }]);
    });
    assert_eq!(refused_field(&also_declared), "unavailableCapabilities");

    // L'operazione e l'esito sono obbligatori.
    for field in ["operationId", "outcome"] {
        assert_eq!(
            refused_field(&without("valid/session-start-result-started.json", field)),
            field
        );
    }
}

#[test]
fn n1_c09_session_id_only_in_a_resolved_receipt() {
    // `sessionId` si scrive soltanto negli stati finali `succeeded`, `failed`
    // e `outcomeUnknown`; in ogni altro stato è un errore sul campo.
    let refused = json!({ "code": "permissionDenied", "retryable": false });
    for (state, error) in [
        ("submitted", None),
        ("accepted", None),
        ("dispatched", None),
        ("cancelled", None),
        ("rejected", Some(refused.clone())),
        (
            "expired",
            Some(json!({ "code": "requestExpired", "retryable": false })),
        ),
    ] {
        let early = receipt(state, error, None, "totum.session.7");
        assert_eq!(refused_field(&early), "sessionId", "state {state}");
    }

    // La fixture invalida lo documenta: un `dispatched` con la sessione.
    let early = fixture_json("invalid/command-receipt-session-id-early.json");
    assert_eq!(refused_field(&early), "sessionId");

    // Un `null` vale come assenza.
    let dispatched = fixture_json("valid/command-lookup-result.json");
    let null_session = edited("valid/command-lookup-result.json", |value| {
        value["result"]["receipt"]["sessionId"] = Value::Null
    });
    assert_eq!(round_trip(&null_session), dispatched);

    for (state, outcome) in [
        ("succeeded", json!({ "outcome": "succeeded" })),
        (
            "failed",
            json!({
                "outcome": "failed",
                "error": { "code": "targetUnavailable", "retryable": true }
            }),
        ),
        (
            "outcomeUnknown",
            json!({ "outcome": "outcomeUnknown", "reason": "connectionLost" }),
        ),
    ] {
        let resolved = receipt(state, None, Some(outcome), "totum.session.7");
        assert_eq!(round_trip(&resolved), resolved, "state {state}");
    }

    // Un identificatore di sessione malformato è rifiutato sul campo.
    let malformed = edited("valid/command-receipt-start-session.json", |value| {
        value["sessionId"] = json!("with space")
    });
    assert_eq!(refused_field(&malformed), "sessionId");

    // Le ricevute di prima restano valide e non scrivono il campo.
    for relative in [
        "valid/command-receipt.json",
        "valid/command-lookup-result.json",
        "valid/command-receipt-rejected-permission-denied.json",
    ] {
        let value = fixture_json(relative);
        assert_eq!(round_trip(&value), value, "{relative}");
    }
}

#[test]
fn n1_c10_no_path_ever_travels_toward_the_controller() {
    // Il telefono non sceglie mai un percorso: un campo `path` in un
    // `startSession` è ignorato, non interpretato e non riscritto.
    let with_path = edited("valid/start-session.json", |value| {
        value["path"] = json!("/sentinel/should-not-be-read")
    });
    assert_eq!(
        round_trip(&with_path),
        fixture_json("valid/start-session.json")
    );

    // L'elenco non ha un campo per il percorso, né in alto né nelle voci, e
    // un campo sconosciuto non torna indietro.
    let with_paths = edited("valid/project-list.json", |value| {
        value["path"] = json!("/sentinel/root");
        value["projects"][0]["path"] = json!("/sentinel/project");
    });
    assert_eq!(
        round_trip(&with_paths),
        fixture_json("valid/project-list.json")
    );

    // `listProjects` non ha campi: uno sconosciuto è ignorato.
    let with_filter = edited("valid/list-projects.json", |value| {
        value["path"] = json!("/sentinel/project")
    });
    assert_eq!(
        round_trip(&with_filter),
        fixture_json("valid/list-projects.json")
    );

    // Verso l'adapter viaggia il solo `cwd` della tabella: altri campi
    // sconosciuti sono ignorati, come nel resto del contratto.
    let with_title = edited("valid/session-start.json", |value| {
        value["sessionTitle"] = json!("sentinel")
    });
    assert_eq!(
        round_trip(&with_title),
        fixture_json("valid/session-start.json")
    );

    let with_prompt = edited("valid/session-start-result-started.json", |value| {
        value["prompt"] = json!("sentinel prompt")
    });
    assert_eq!(
        round_trip(&with_prompt),
        fixture_json("valid/session-start-result-started.json")
    );
}

#[test]
fn n1_c11_versions_stay_at_1_0() {
    let one_zero = ProtocolRange::new(Version::new(1, 0), Version::new(1, 0));
    assert_eq!(ADMIN_SUPPORTED_RANGE, one_zero);
    assert_eq!(ADAPTER_SUPPORTED_RANGE, one_zero);
    for (relative, _, _) in FIVE_TYPES {
        let major_two = edited(relative, |value| {
            value["version"] = json!({ "major": 2, "minor": 0 })
        });
        assert!(
            matches!(
                decode_value(&major_two),
                Err(DecodeError::IncompatibleVersion { .. })
            ),
            "{relative}: a major 2 is not compatible"
        );
    }
}
