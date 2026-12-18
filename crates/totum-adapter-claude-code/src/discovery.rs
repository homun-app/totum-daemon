//! Discovery: `claude agents --json --cwd <radice>` e `claude --version`.
//!
//! La CLI filtra già per `--cwd`, ma il suo aiuto promette soltanto le sessioni
//! avviate sotto il percorso: la garanzia 1 richiede che l'adapter filtri di
//! nuovo, per componenti, ogni voce (vedi [`ObserveRoot`]). Qui entrano i byte
//! dell'uscita dei processi figli ed escono dati di dominio; niente I/O.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use totum_contract::ids::ProjectId;
use totum_contract::limits::{MAX_DISCOVERED_PROJECTS, MAX_DISCOVERED_SESSIONS};

use crate::ids;
use crate::root::ObserveRoot;
use crate::sessions::{DiscoveredExecution, ProjectInfo};
use crate::state;

/// Scadenza di `claude agents --json` e di `claude --version`: allo scadere il
/// figlio viene terminato.
pub(crate) const CHILD_BUDGET: Duration = Duration::from_secs(5);

/// Uscita massima letta da `claude agents --json`.
pub(crate) const AGENTS_STDOUT_LIMIT: usize = 1024 * 1024;

/// Uscita massima letta da `claude --version`.
pub(crate) const VERSION_STDOUT_LIMIT: usize = 16 * 1024;

/// Argomenti della discovery: esattamente `agents --json --cwd <radice>`.
pub(crate) fn agents_args(root: &Path) -> Vec<OsString> {
    [
        OsString::from("agents"),
        OsString::from("--json"),
        OsString::from("--cwd"),
        root.as_os_str().to_os_string(),
    ]
    .to_vec()
}

/// Argomenti della lettura della versione.
pub(crate) fn version_args() -> Vec<OsString> {
    vec![OsString::from("--version")]
}

/// Filtra e normalizza l'uscita di `claude agents --json`.
///
/// Un'uscita che non è un array JSON valido è `None`: la discovery è fallita
/// (regola di onestà). Una voce con campi obbligatori mancanti o di tipo
/// errato si scarta; un campo in più si ignora.
pub(crate) fn parse_agents(stdout: &[u8], root: &ObserveRoot) -> Option<Vec<DiscoveredExecution>> {
    let Value::Array(entries) = serde_json::from_slice::<Value>(stdout).ok()? else {
        return None;
    };
    let mut admitted = Vec::new();
    let mut projects: BTreeSet<ProjectId> = BTreeSet::new();
    for entry in entries {
        // Limiti del contratto sul risultato di discovery.
        if admitted.len() >= MAX_DISCOVERED_SESSIONS {
            break;
        }
        let Some(execution) = admit(&entry, root) else {
            continue;
        };
        if !projects.contains(&execution.project.project_id) {
            if projects.len() >= MAX_DISCOVERED_PROJECTS {
                continue;
            }
            projects.insert(execution.project.project_id.clone());
        }
        admitted.push(execution);
    }
    Some(admitted)
}

/// Ammette una voce se i campi obbligatori sono validi e il `cwd` è nella
/// radice. `kind` e `name` non sono obbligatori: insieme decidono soltanto se
/// la voce è una sessione background avviata da Totum (M6.2).
fn admit(entry: &Value, root: &ObserveRoot) -> Option<DiscoveredExecution> {
    let Value::Object(fields) = entry else {
        return None;
    };
    let pid = u32::try_from(fields.get("pid")?.as_u64()?)
        .ok()
        .filter(|pid| *pid > 0)?;
    let cwd = fields.get("cwd")?.as_str()?;
    // Solo un UUID canonico minuscolo produce identificatori validi per il
    // contratto: ogni altra forma scarta la voce.
    let cc_session_id = fields.get("sessionId")?.as_str()?;
    if !ids::is_canonical_uuid(cc_session_id) {
        return None;
    }
    let started_at = fields.get("startedAt")?.as_u64()?;
    // Garanzia 1: filtro per componenti, con i percorsi canonicalizzati.
    let canonical_cwd = root.admit(cwd)?;
    let status = fields.get("status").and_then(Value::as_str);
    let waiting_for = fields.get("waitingFor").and_then(Value::as_str);
    // Background di Totum (M6.2): `kind: background` e nome `totum-`, come
    // avvia l'avviatore `totum-claude --background`.
    let kind = fields.get("kind").and_then(Value::as_str);
    let name = fields.get("name").and_then(Value::as_str);
    let background =
        kind == Some("background") && name.is_some_and(|name| name.starts_with("totum-"));
    Some(DiscoveredExecution {
        cc_session_id: cc_session_id.to_owned(),
        pid,
        started_at,
        project: ProjectInfo::of(&canonical_cwd)?,
        cwd: canonical_cwd,
        background,
        status_state: state::discovery_state(status, waiting_for),
    })
}

/// Versione del runtime: il primo campo di `<claude> --version`; se non è
/// leggibile (o non è un'etichetta valida) vale `unknown`.
pub(crate) fn runtime_version(stdout: &[u8]) -> String {
    std::str::from_utf8(stdout)
        .ok()
        .and_then(|text| text.split_whitespace().next())
        .and_then(ids::version_label)
        .unwrap_or_else(|| ids::UNKNOWN_VERSION.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const S1: &str = "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01";
    const S2: &str = "5d2e8f14-3a6b-4c7d-8e9f-0a1b2c3d4e02";

    fn root() -> ObserveRoot {
        // Percorsi inesistenti: il confronto è lessicale, senza filesystem.
        ObserveRoot::new(Path::new("/t/root"))
    }

    fn agent(session: &str, pid: u64, cwd: &str, status: Option<&str>) -> Value {
        let mut entry = serde_json::json!({
            "pid": pid,
            "cwd": cwd,
            "kind": "interactive",
            "startedAt": 1_796_398_588_002_u64,
            "sessionId": session,
            "name": "probe",
        });
        if let Some(status) = status {
            entry["status"] = serde_json::json!(status);
        }
        entry
    }

    fn pids(entries: &[DiscoveredExecution]) -> Vec<u32> {
        entries.iter().map(|entry| entry.pid).collect()
    }

    fn parse(stdout: &[u8]) -> Vec<DiscoveredExecution> {
        parse_agents(stdout, &root()).expect("json valido")
    }

    #[test]
    fn arguments_are_exactly_those_of_the_specification() {
        let args: Vec<String> = agents_args(Path::new("/t/root"))
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, ["agents", "--json", "--cwd", "/t/root"]);
        assert_eq!(version_args(), vec![OsString::from("--version")]);
    }

    #[test]
    fn entries_outside_the_root_are_excluded_by_components() {
        let stdout = serde_json::to_vec(&serde_json::json!([
            agent(S1, 101, "/t/root", Some("busy")),
            agent(S2, 102, "/t/root/sub", Some("busy")),
            agent(S1, 103, "/t/root-evil", Some("busy")),
            agent(S1, 104, "/", None),
            agent(S1, 105, "relative", None),
            agent(S1, 106, "/t/root/../elsewhere", None),
            agent(S1, 107, "/t/root/./sub", None),
        ]))
        .expect("json");
        let admitted = parse(&stdout);
        assert_eq!(pids(&admitted), [101, 102, 107]);
    }

    #[test]
    fn invalid_entries_are_dropped_and_extra_fields_ignored() {
        let stdout = serde_json::to_vec(&serde_json::json!([
            agent(S1, 201, "/t/root", Some("busy")),
            agent("NOT-A-UUID", 203, "/t/root", Some("busy")),
            serde_json::json!({ "pid": 204, "cwd": "/t/root", "kind": "interactive" }),
            serde_json::json!({ "pid": "x", "cwd": "/t/root", "startedAt": 1, "sessionId": S1 }),
            serde_json::json!({ "pid": 0, "cwd": "/t/root", "startedAt": 1, "sessionId": S1 }),
            serde_json::json!({ "pid": -1, "cwd": "/t/root", "startedAt": 1, "sessionId": S1 }),
            serde_json::json!({ "pid": 1.5, "cwd": "/t/root", "startedAt": 1, "sessionId": S1 }),
            serde_json::json!({ "pid": 205, "cwd": 7, "startedAt": 1, "sessionId": S1 }),
            serde_json::json!({ "pid": 206, "cwd": "/t/root", "startedAt": "1", "sessionId": S1 }),
            serde_json::json!({ "pid": 207, "cwd": "/t/root", "startedAt": -1, "sessionId": S1 }),
            serde_json::json!({ "pid": 208, "cwd": "/t/root", "startedAt": 1 }),
            "not an object",
            42
        ]))
        .expect("json");
        let admitted = parse(&stdout);
        assert_eq!(pids(&admitted), [201]);
        assert_eq!(admitted[0].cc_session_id, S1);
        assert_eq!(admitted[0].started_at, 1_796_398_588_002);
    }

    #[test]
    fn status_is_normalized_and_missing_status_is_unknown() {
        let mut waiting = agent(S2, 402, "/t/root", Some("waiting"));
        waiting["waitingFor"] = serde_json::json!("permission prompt");
        let mut other = agent(S2, 403, "/t/root", Some("waiting"));
        other["waitingFor"] = serde_json::json!("something else");
        let stdout = serde_json::to_vec(&serde_json::json!([
            agent(S1, 401, "/t/root", Some("busy")),
            waiting,
            other,
            agent(S1, 404, "/t/root", Some("idle")),
            agent(S1, 405, "/t/root", None),
            agent(S1, 406, "/t/root", Some("hibernating")),
        ]))
        .expect("json");
        let admitted = parse(&stdout);
        let states: Vec<totum_contract::surface_c::SessionState> =
            admitted.iter().map(|entry| entry.status_state).collect();
        use totum_contract::surface_c::SessionState;
        assert_eq!(
            states,
            [
                SessionState::Working,
                SessionState::Approval,
                SessionState::Input,
                SessionState::Input,
                SessionState::Unknown,
                SessionState::Unknown
            ]
        );
    }

    #[test]
    fn invalid_json_means_a_failed_discovery() {
        assert!(parse_agents(b"{not json", &root()).is_none());
        assert!(parse_agents(b"", &root()).is_none());
        assert!(parse_agents(b"{\"sessions\":[]}", &root()).is_none());
        assert!(parse_agents(b"null", &root()).is_none());
        let stdout = serde_json::to_vec(&serde_json::json!([])).expect("json");
        assert!(matches!(parse_agents(&stdout, &root()), Some(listed) if listed.is_empty()));
    }

    #[test]
    fn background_of_totum_is_kind_and_name() {
        let mut totum = agent(S1, 501, "/t/root/sub", Some("idle"));
        totum["kind"] = serde_json::json!("background");
        totum["name"] = serde_json::json!("totum-5d2e8f14");
        let mut foreign = agent(S2, 502, "/t/root", Some("idle"));
        foreign["kind"] = serde_json::json!("background");
        foreign["name"] = serde_json::json!("someone-else");
        let mut unnamed = agent(S1, 503, "/t/root", Some("idle"));
        unnamed["kind"] = serde_json::json!("background");
        // Una voce interattiva con nome `totum-` non è una sessione background.
        let mut interactive = agent(S2, 504, "/t/root", Some("idle"));
        interactive["name"] = serde_json::json!("totum-5d2e8f14");
        let stdout = serde_json::to_vec(&serde_json::json!([totum, foreign, unnamed, interactive]))
            .expect("json");
        let admitted = parse(&stdout);
        let flags: Vec<bool> = admitted.iter().map(|entry| entry.background).collect();
        assert_eq!(flags, [true, false, false, false]);
        // Il `cwd` canonico resta nella voce: è quello del sender del resume.
        assert_eq!(
            admitted[0].cwd,
            root().admit("/t/root/sub").expect("radice")
        );
    }

    #[test]
    fn the_project_is_the_canonical_cwd() {
        let stdout = serde_json::to_vec(&serde_json::json!([
            agent(S1, 1, "/t/root", Some("busy")),
            agent(S2, 2, "/t/root", Some("busy")),
            agent(S1, 3, "/t/root/sub", Some("busy")),
        ]))
        .expect("json");
        let admitted = parse(&stdout);
        assert_eq!(admitted[0].project, admitted[1].project);
        assert_ne!(admitted[0].project, admitted[2].project);
        assert_eq!(admitted[0].project.label.as_deref(), Some("root"));
        assert_eq!(admitted[2].project.label.as_deref(), Some("sub"));
    }

    #[test]
    fn the_runtime_version_is_the_first_field() {
        assert_eq!(runtime_version(b"2.1.332 (Claude Code)\n"), "2.1.332");
        assert_eq!(runtime_version(b"  \n 2.1.332"), "2.1.332");
        assert_eq!(runtime_version(b""), "unknown");
        // Il primo campo non è un'etichetta valida: versione ignota.
        assert_eq!(runtime_version(b"(Claude Code)"), "unknown");
        assert_eq!(runtime_version(&[0xff, 0xfe]), "unknown");
    }
}
