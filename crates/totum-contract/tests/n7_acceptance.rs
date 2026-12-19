//! Prove di accettazione di N7: l'elenco locale dei progetti consentiti sulla
//! superficie A, con il daemon acceso — `listLocalProjects`/
//! `localProjectList`, `addProject`/`projectAdded`, `removeProject`/
//! `projectRemoved` e il rifiuto `projectError`. Specifica:
//! `docs/new-session.md`, sezione «Piano a incrementi», passo N7 (AD-059).
//!
//! Come quelle di D14, fissano il formato wire, non i nomi Rust. Nessuno dei
//! tipi nuovi esiste sulle altre superfici, e il `listProjects` del controller
//! (N1) non esiste su questa: la prova di accettazione di N1 lo fissa, e
//! l'elenco dell'amministrazione locale ha perciò un nome proprio — porta i
//! percorsi, che al controller non vanno.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use totum_contract::{
    AdminMessage, ApiSurface, Body, Correlation, DecodeError, LocalProject, Message, MessageType,
    ProjectAdded, ProjectErrorCode, ProjectRemoved, decode, encode,
};

const REQUESTS: [&str; 3] = [
    "admin-list-local-projects.json",
    "admin-add-project.json",
    "admin-remove-project.json",
];
const RESPONSES: [&str; 4] = [
    "admin-local-project-list.json",
    "admin-project-added.json",
    "admin-project-removed.json",
    "admin-project-error.json",
];

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/valid")
        .join(name)
}

fn fixture(name: &str) -> Value {
    let path = fixture_path(name);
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

/// Il documento con la superficie cambiata: un tipo che non appartiene a
/// quella superficie è sconosciuto.
fn on_surface(value: &Value, surface: &str) -> Value {
    let mut moved = value.clone();
    moved["surface"] = json!(surface);
    moved
}

/// Un documento troncato o alterato non fa mai panico.
fn truncated_prefixes_never_panic(name: &str) {
    let bytes = std::fs::read(fixture_path(name)).expect("fixture");
    for length in 0..bytes.len() {
        let _ = decode(&bytes[..length]);
    }
    let mut mutated = bytes;
    if let Some(last) = mutated.last_mut() {
        *last = 0xFF;
    }
    let _ = decode(&mutated);
}

#[test]
fn n7_01_every_fixture_is_a_well_formed_admin_message() {
    for name in REQUESTS.iter().copied().chain(RESPONSES.iter().copied()) {
        let message = decode_value(&fixture(name))
            .unwrap_or_else(|error| panic!("{name} must decode: {error}"));
        assert_eq!(message.surface(), ApiSurface::Admin, "{name}");
        let encoded = encode(&message).expect("must encode");
        let decoded = decode(encoded.as_bytes()).expect("must decode its own encoding");
        assert_eq!(decoded, message, "{name}");
        truncated_prefixes_never_panic(name);
    }
}

#[test]
fn n7_02_wire_names_and_types_are_the_specified_ones() {
    let expected = [
        (
            "admin-list-local-projects.json",
            "listLocalProjects",
            MessageType::ListLocalProjects,
        ),
        (
            "admin-local-project-list.json",
            "localProjectList",
            MessageType::LocalProjectList,
        ),
        (
            "admin-add-project.json",
            "addProject",
            MessageType::AddProject,
        ),
        (
            "admin-project-added.json",
            "projectAdded",
            MessageType::ProjectAdded,
        ),
        (
            "admin-remove-project.json",
            "removeProject",
            MessageType::RemoveProject,
        ),
        (
            "admin-project-removed.json",
            "projectRemoved",
            MessageType::ProjectRemoved,
        ),
        (
            "admin-project-error.json",
            "projectError",
            MessageType::ProjectError,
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
}

#[test]
fn n7_03_no_type_travels_on_another_surface() {
    for name in REQUESTS.iter().copied().chain(RESPONSES.iter().copied()) {
        for other in [ApiSurface::Controller, ApiSurface::Adapter] {
            let moved = on_surface(&fixture(name), other.wire_name());
            match decode_value(&moved) {
                Err(DecodeError::UnknownMessageType { surface, .. }) => {
                    assert_eq!(surface, other, "{name}");
                }
                Err(error) => panic!("{name} on {other:?}: unexpected error {error:?}"),
                Ok(message) => {
                    panic!("{name} must not exist on {other:?}, decoded {message:?}")
                }
            }
        }
    }
    // E sull'amministrazione locale non esiste il `listProjects` del
    // controller, che chiede dove si può avviare senza percorsi.
    let controller =
        r#"{"surface":"admin","version":{"major":1,"minor":0},"id":"x","type":"listProjects"}"#;
    assert!(matches!(
        decode(controller.as_bytes()),
        Err(DecodeError::UnknownMessageType {
            surface: ApiSurface::Admin,
            ..
        })
    ));
}

#[test]
fn n7_04_responses_require_correlation_and_requests_forbid_it() {
    for name in RESPONSES {
        let mut value = fixture(name);
        value
            .as_object_mut()
            .expect("object")
            .remove("correlationId");
        assert_eq!(refused_field(&value), "correlationId", "{name}");
    }
    for name in REQUESTS {
        let mut value = fixture(name);
        value
            .as_object_mut()
            .expect("object")
            .insert("correlationId".to_owned(), json!("other"));
        assert_eq!(refused_field(&value), "correlationId", "{name}");
    }
    for message_type in [
        MessageType::LocalProjectList,
        MessageType::ProjectAdded,
        MessageType::ProjectRemoved,
        MessageType::ProjectError,
    ] {
        assert_eq!(message_type.correlation(), Correlation::Required);
        assert!(message_type.requires_correlation());
    }
    for message_type in [
        MessageType::ListLocalProjects,
        MessageType::AddProject,
        MessageType::RemoveProject,
    ] {
        assert_eq!(message_type.correlation(), Correlation::Forbidden);
        assert!(!message_type.requires_correlation());
    }
}

#[test]
fn n7_05_unknown_fields_are_refused() {
    for name in REQUESTS.iter().copied().chain(RESPONSES.iter().copied()) {
        let mut value = fixture(name);
        value
            .as_object_mut()
            .expect("object")
            .insert("unexpected".to_owned(), json!(true));
        assert_eq!(refused_field(&value), "unexpected", "{name}");
    }
    // Una voce dell'elenco è chiusa: un campo che non sia identificativo,
    // etichetta e percorso non ha posto.
    for field in ["cwd", "agents", "truncated", "unexpected"] {
        let mut list = fixture("admin-local-project-list.json");
        list["projects"][0][field] = json!("x");
        assert_eq!(refused_field(&list), "projects", "{field}");
    }
}

#[test]
fn n7_06_the_list_decodes_with_the_expected_values_and_carries_the_path() {
    let AdminMessage::LocalProjectList(list) = admin(&fixture("admin-local-project-list.json"))
    else {
        panic!("localProjectList expected");
    };
    assert_eq!(list.revision, 3);
    assert!(!list.truncated);
    assert_eq!(
        list.projects,
        [LocalProject {
            project_id: "prj.5e1d9c4b7a3028f6".to_owned(),
            label: "totum-daemon".to_owned(),
            path: "/Users/x/totum-daemon".to_owned(),
        }]
    );
    let encoded = encode(&decode_value(&fixture("admin-local-project-list.json")).expect("decode"))
        .expect("must encode");
    assert!(
        encoded.contains(r#""path":"/Users/x/totum-daemon""#),
        "the path travels on the administrative channel: {encoded}"
    );
    assert!(!encoded.contains("\"agents\""), "{encoded}");

    // Un elenco vuoto, a revisione nulla, è ciò che un file assente significa.
    let mut empty = fixture("admin-local-project-list.json");
    empty["revision"] = json!(0);
    empty["projects"] = json!([]);
    let AdminMessage::LocalProjectList(empty) = admin(&empty) else {
        panic!("localProjectList expected");
    };
    assert_eq!(empty.revision, 0);
    assert!(empty.projects.is_empty());
}

#[test]
fn n7_07_out_of_range_list_values_are_refused() {
    for label in [json!(""), json!("é".repeat(257)), json!("Totum\n")] {
        let mut list = fixture("admin-local-project-list.json");
        list["projects"][0]["label"] = label.clone();
        assert_eq!(refused_field(&list), "projects.label", "{label}");
    }
    for path in ["relative/notes", "", "C:relative", "/Users/x/\u{0}notes"] {
        let mut list = fixture("admin-local-project-list.json");
        list["projects"][0]["path"] = json!(path);
        assert_eq!(refused_field(&list), "projects.path", "{path:?}");
    }
    let mut list = fixture("admin-local-project-list.json");
    list["projects"][0]["path"] = json!(format!("/{}", "x".repeat(4096)));
    assert_eq!(refused_field(&list), "projects.path");

    let mut list = fixture("admin-local-project-list.json");
    list["projects"][0]["projectId"] = json!("not an id");
    assert_eq!(refused_field(&list), "projects.projectId");

    let entry = fixture("admin-local-project-list.json")["projects"][0].clone();
    let second = json!({
        "projectId": "prj.ffffffffffffffff",
        "label": "notes",
        "path": "/Users/x/notes"
    });
    // Ripetuto: lo stesso identificativo due volte.
    let mut list = fixture("admin-local-project-list.json");
    list["projects"] = json!([entry, entry]);
    assert_eq!(refused_field(&list), "projects");

    // Fuori ordine: l'identificativo maggiore viene prima.
    let mut list = fixture("admin-local-project-list.json");
    list["projects"] = json!([second, entry]);
    assert_eq!(refused_field(&list), "projects");

    // In ordine, due voci passano.
    let mut list = fixture("admin-local-project-list.json");
    list["projects"] = json!([entry, second]);
    decode_value(&list).expect("two entries in ascending order decode");

    // Il sessantacinquesimo progetto non entra.
    let entries: Vec<Value> = (0..65)
        .map(|index| {
            let mut entry = fixture("admin-local-project-list.json")["projects"][0].clone();
            entry["projectId"] = json!(format!("prj.{index:016x}"));
            entry
        })
        .collect();
    let mut list = fixture("admin-local-project-list.json");
    list["projects"] = Value::Array(entries);
    assert!(
        matches!(
            decode_value(&list),
            Err(DecodeError::LimitExceeded {
                field,
                limit: 64,
                found: 65
            }) if field == "projects"
        ),
        "the list holds at most 64 projects"
    );
}

#[test]
fn n7_08_the_add_request_is_checked_and_its_label_is_optional() {
    let AdminMessage::AddProject(add) = admin(&fixture("admin-add-project.json")) else {
        panic!("addProject expected");
    };
    assert_eq!(add.path, "/Users/x/notes");
    assert_eq!(add.label.as_deref(), Some("Note"));
    assert!(add.confirmed);

    let mut bare = fixture("admin-add-project.json");
    bare.as_object_mut().expect("object").remove("label");
    let AdminMessage::AddProject(add) = admin(&bare) else {
        panic!("addProject expected");
    };
    assert_eq!(add.label, None);
    let message = decode_value(&bare).expect("decode");
    assert!(!encode(&message).expect("encode").contains("\"label\""));

    for field in ["path", "confirmed"] {
        let mut missing = fixture("admin-add-project.json");
        missing.as_object_mut().expect("object").remove(field);
        assert_eq!(refused_field(&missing), field);
    }
    for path in ["relative/notes", "", "/Users/x/\u{0}notes"] {
        let mut add = fixture("admin-add-project.json");
        add["path"] = json!(path);
        assert_eq!(refused_field(&add), "path", "{path:?}");
    }
    let mut add = fixture("admin-add-project.json");
    add["path"] = json!(format!("/{}", "x".repeat(4096)));
    assert_eq!(refused_field(&add), "path");
    for label in [json!(""), json!("é".repeat(257)), json!("Totum\u{7f}")] {
        let mut add = fixture("admin-add-project.json");
        add["label"] = label.clone();
        assert_eq!(refused_field(&add), "label", "{label}");
    }
    let mut limit = fixture("admin-add-project.json");
    limit["label"] = json!("é".repeat(256));
    admin(&limit);

    // Senza conferma la richiesta è ben formata: a rifiutarla è il daemon.
    let mut unconfirmed = fixture("admin-add-project.json");
    unconfirmed["confirmed"] = json!(false);
    let AdminMessage::AddProject(add) = admin(&unconfirmed) else {
        panic!("addProject expected");
    };
    assert!(!add.confirmed);
}

#[test]
fn n7_09_removals_and_refusals_are_checked() {
    let mut remove = fixture("admin-remove-project.json");
    remove["projectId"] = json!("not an id");
    assert_eq!(refused_field(&remove), "projectId");

    let AdminMessage::ProjectAdded(added) = admin(&fixture("admin-project-added.json")) else {
        panic!("projectAdded expected");
    };
    assert_eq!(
        added,
        ProjectAdded {
            project_id: "prj.0b1c2d3e4f506172".to_owned(),
            changed: true,
            revision: 4,
        }
    );
    let AdminMessage::ProjectRemoved(removed) = admin(&fixture("admin-project-removed.json"))
    else {
        panic!("projectRemoved expected");
    };
    assert_eq!(
        removed,
        ProjectRemoved {
            project_id: "prj.0b1c2d3e4f506172".to_owned(),
            changed: true,
            revision: 5,
        }
    );

    // Una modifica applicata avanza la revisione; una richiesta identica no,
    // e può lasciarla a zero quando nessun documento esiste.
    for name in ["admin-project-added.json", "admin-project-removed.json"] {
        let mut changed = fixture(name);
        changed["revision"] = json!(0);
        assert_eq!(refused_field(&changed), "revision", "{name}");
        let mut same = fixture(name);
        same["changed"] = json!(false);
        admin(&same);
        let mut fresh = fixture(name);
        fresh["changed"] = json!(false);
        fresh["revision"] = json!(0);
        admin(&fresh);
    }

    let AdminMessage::ProjectError(error) = admin(&fixture("admin-project-error.json")) else {
        panic!("projectError expected");
    };
    assert_eq!(error.code, ProjectErrorCode::ConfirmationRequired);
    assert_eq!(
        error.detail,
        "adding a project requires the explicit confirmation"
    );

    let mut error = fixture("admin-project-error.json");
    error["code"] = json!("teapot");
    assert_eq!(refused_field(&error), "code");
    let mut error = fixture("admin-project-error.json");
    error["detail"] = json!("");
    assert_eq!(refused_field(&error), "detail");
}

#[test]
fn n7_10_the_error_codes_and_the_stream_exclusion_are_the_specified_ones() {
    let codes = [
        (
            ProjectErrorCode::ConfirmationRequired,
            "confirmationRequired",
        ),
        (ProjectErrorCode::InvalidPayload, "invalidPayload"),
        (ProjectErrorCode::Unavailable, "unavailable"),
        (ProjectErrorCode::Timeout, "timeout"),
        (ProjectErrorCode::Internal, "internal"),
    ];
    for (code, wire) in codes {
        assert_eq!(code.wire_name(), wire);
        let mut error = fixture("admin-project-error.json");
        error["code"] = json!(wire);
        let AdminMessage::ProjectError(refused) = admin(&error) else {
            panic!("projectError expected");
        };
        assert_eq!(refused.code, code);
    }
    // Nessuno dei tipi nuovi è un documento dello stream (M3.1).
    for message_type in [
        MessageType::ListLocalProjects,
        MessageType::LocalProjectList,
        MessageType::AddProject,
        MessageType::ProjectAdded,
        MessageType::RemoveProject,
        MessageType::ProjectRemoved,
        MessageType::ProjectError,
    ] {
        assert!(!message_type.is_stream_document());
    }
}
