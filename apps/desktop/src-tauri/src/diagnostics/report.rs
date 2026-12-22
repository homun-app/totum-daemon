//! Il report esportato (DA6): un documento JSON da allegare a una
//! segnalazione, con ciò che serve a capire come sta Totum e nient'altro.
//!
//! Dentro: le versioni dell'applicazione e del daemon, il sistema operativo e
//! l'architettura, l'esito dei controlli, lo stato e le cadute di fila di ogni
//! adapter, il numero di telefoni associati, lo stato del canale e dell'avvio
//! al login, gli ultimi codici del log e l'arresto inatteso. Fuori, per
//! costruzione: prompt, transcript, percorsi, chiavi, nomi di telefoni,
//! impronte e identificativi. Ogni valore è tipizzato o è un gettone che
//! supera una forma stretta — una versione, il nome di un adapter —, così un
//! percorso non ha dove stare.
//!
//! Il documento si compone di nuovo al momento dell'esportazione: la finestra
//! di salvataggio è quella di sistema, il nome del file è quello
//! dell'applicazione con la data locale, e a scrivere è il processo.

use std::path::PathBuf;

use serde::Serialize;
use tauri::{AppHandle, Runtime, WebviewWindow};
use tauri_plugin_dialog::DialogExt;

use super::{
    APP_VERSION, AdapterSummary, Checks, DaemonDetail, Diagnostics, System, UnexpectedStop,
};

/// Lo schema del documento: cambia soltanto se cambia ciò che contiene.
pub const SCHEMA_VERSION: u32 = 1;

/// Il nome del report con la data data: `totum-report-<data>.json`.
pub fn file_name(date: &str) -> String {
    format!("totum-report-{date}.json")
}

/// Vero per il nome che il processo accetta: il suo, con una data. La data è
/// quella locale e la decide la webview, che sola sa che ore sono per
/// l'utente; tutto il resto del nome è fisso, così nella finestra di
/// salvataggio non entrano separatori né altri caratteri.
pub fn accepted(name: &str) -> bool {
    name.strip_prefix("totum-report-")
        .and_then(|rest| rest.strip_suffix(".json"))
        .is_some_and(is_date)
}

/// `YYYY-MM-DD`, con mese e giorno possibili.
fn is_date(date: &str) -> bool {
    let bytes = date.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let digits = |slice: &[u8]| slice.iter().all(u8::is_ascii_digit);
    if !(digits(&bytes[..4]) && digits(&bytes[5..7]) && digits(&bytes[8..])) {
        return false;
    }
    let number = |from: usize, to: usize| {
        std::str::from_utf8(&bytes[from..to])
            .ok()
            .and_then(|text| text.parse::<u32>().ok())
            .unwrap_or(0)
    };
    (1..=12).contains(&number(5, 7)) && (1..=31).contains(&number(8, 10))
}

/// Il documento del report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub schema_version: u32,
    pub generated_at_ms: u64,
    pub application: &'static str,
    pub app_version: &'static str,
    pub daemon: ReportDaemon,
    pub system: System,
    pub checks: Checks,
    pub adapters: Vec<AdapterSummary>,
    /// I telefoni associati; `None` se il registro non si è potuto leggere.
    pub phones: Option<u64>,
    pub log: ReportLog,
    pub last_unexpected_stop: Option<UnexpectedStop>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportDaemon {
    /// La versione del daemon che risponde; `None` se non risponde.
    pub version: Option<String>,
    pub state: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportLog {
    /// `available` oppure `unavailable`.
    pub state: &'static str,
    /// Gli ultimi codici, dal più vecchio al più recente: del log non entra
    /// altro.
    pub codes: Vec<String>,
}

impl DaemonDetail {
    /// Il nome dello stato del daemon nel report.
    pub fn state(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Starting => "starting",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
            Self::NotSetUp => "notSetUp",
            Self::WontStart { .. } => "wontStart",
            Self::Error { .. } => "error",
        }
    }
}

impl Report {
    /// Il report della diagnostica letta.
    pub fn of(diagnostics: &Diagnostics) -> Self {
        let view = &diagnostics.view;
        Self {
            schema_version: SCHEMA_VERSION,
            generated_at_ms: view.checked_at_ms,
            application: "Totum",
            app_version: APP_VERSION,
            daemon: ReportDaemon {
                version: view.daemon_version.clone(),
                state: view.checks.daemon.detail.state(),
            },
            system: view.system,
            checks: view.checks.clone(),
            adapters: view.adapters.clone(),
            phones: diagnostics.phones,
            log: ReportLog {
                state: if view.log_available {
                    "available"
                } else {
                    "unavailable"
                },
                codes: diagnostics.codes.clone(),
            },
            last_unexpected_stop: view.unexpected_stop,
        }
    }

    /// Il documento come viene scritto: leggibile, chiuso da un a capo.
    pub fn to_json(&self) -> String {
        let mut document = serde_json::to_string_pretty(self).unwrap_or_default();
        document.push('\n');
        document
    }
}

/// Esporta il report: chiede dove salvarlo con la finestra di sistema — con
/// la finestra dell'applicazione come padre e il nome proposto — e scrive il
/// documento. Falso se l'utente ha chiuso la finestra senza scegliere. L'API
/// bloccante del plugin si chiama da un thread di lavoro, mai da quello
/// dell'interfaccia; l'errore è il dettaglio tecnico, senza il percorso.
pub(crate) fn export<R: Runtime>(
    app: &AppHandle<R>,
    parent: &WebviewWindow<R>,
    file_name: &str,
    report: &Report,
) -> Result<bool, String> {
    let Some(chosen) = app
        .dialog()
        .file()
        .set_parent(parent)
        .set_file_name(file_name)
        .add_filter("JSON", &["json"])
        .blocking_save_file()
    else {
        return Ok(false);
    };
    let path: PathBuf = chosen
        .simplified()
        .into_path()
        .map_err(|error| error.to_string())?;
    write(&path, &report.to_json())?;
    Ok(true)
}

/// Scrive il documento nel percorso scelto.
fn write(path: &std::path::Path, document: &str) -> Result<(), String> {
    std::fs::write(path, document).map_err(|error| crate::io_detail(&error))
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::{Report, accepted, file_name};
    use crate::diagnostics::tests::sample;
    use crate::diagnostics::{APP_VERSION, compose};

    #[test]
    fn the_file_name_is_the_one_of_the_application_with_a_local_date() {
        assert_eq!(file_name("2026-12-18"), "totum-report-2026-12-18.json");
        for accepted_name in [
            "totum-report-2026-12-18.json",
            "totum-report-2026-01-01.json",
            "totum-report-2026-12-31.json",
        ] {
            assert!(accepted(accepted_name), "{accepted_name}");
        }
        // Nient'altro entra nella finestra di salvataggio: né un percorso, né
        // un'altra data, né un altro nome.
        for refused in [
            "totum-report-2026-13-01.json",
            "totum-report-2026-12-32.json",
            "totum-report-2026-1-1.json",
            "totum-report-26-12-18.json",
            "totum-report-2026-12-18",
            "report-2026-12-18.json",
            "totum-report-2026-12-18.json.json",
            "../totum-report-2026-12-18.json",
            "totum-report-2026-12-18.json/../x.json",
            "",
            "totum-report-.json",
            "totum-report-2026-12-18.txt",
        ] {
            assert!(!accepted(refused), "{refused:?}");
        }
    }

    #[test]
    fn the_report_holds_what_the_specification_lists_and_nothing_else() {
        let diagnostics = compose(&sample());
        let report = Report::of(&diagnostics);
        assert_eq!(report.schema_version, 1);
        assert_eq!(report.application, "Totum");
        assert_eq!(report.app_version, APP_VERSION);
        let json: Value = serde_json::from_str(&report.to_json()).expect("il documento è JSON");
        assert_eq!(json["schemaVersion"], 1);
        assert_eq!(json["application"], "Totum");
        assert_eq!(json["appVersion"], APP_VERSION);
        assert_eq!(json["generatedAtMs"], 1_765_800_000_000_u64);
        assert_eq!(
            json["daemon"],
            serde_json::json!({ "version": "0.1.0", "state": "running" })
        );
        assert_eq!(
            json["system"],
            serde_json::json!({ "os": std::env::consts::OS, "arch": std::env::consts::ARCH })
        );
        assert_eq!(json["phones"], 2);
        assert_eq!(json["log"]["state"], "available");
        assert_eq!(
            json["log"]["codes"],
            serde_json::json!([
                "daemon.started",
                "daemon.stopped",
                "daemon.started",
                "daemon.unclean_stop",
                "daemon.started",
                "adapter.ready"
            ])
        );
        assert_eq!(
            json["lastUnexpectedStop"],
            serde_json::json!({ "atMs": 1_765_450_000_000_u64, "cause": null })
        );
        // I controlli: lo stato e il dettaglio tipizzato di ciascuno, canale e
        // avvio al login compresi.
        assert_eq!(
            json["checks"]["phoneChannel"],
            serde_json::json!({ "status": "ok", "detail": { "state": "listening", "port": 7777 } })
        );
        assert_eq!(
            json["checks"]["login"],
            serde_json::json!({ "status": "ok", "detail": { "state": "on" } })
        );
        assert_eq!(
            json["checks"]["daemon"],
            serde_json::json!({ "status": "ok", "detail": { "state": "running" } })
        );
        assert_eq!(
            json["checks"]["agents"],
            serde_json::json!({ "status": "warning", "detail": { "state": "count", "ready": 1, "total": 2, "retrying": 1 } })
        );
        assert_eq!(
            json["adapters"],
            serde_json::json!([
                { "name": "claude-code", "state": "ready", "consecutiveFailures": 0 },
                { "name": "zcode", "state": "backoff", "consecutiveFailures": 3 }
            ])
        );
        // Le chiavi di primo livello sono quelle e nient'altro (`Value` le
        // elenca in ordine alfabetico).
        let keys: Vec<&str> = json
            .as_object()
            .expect("oggetto")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "adapters",
                "appVersion",
                "application",
                "checks",
                "daemon",
                "generatedAtMs",
                "lastUnexpectedStop",
                "log",
                "phones",
                "schemaVersion",
                "system"
            ]
        );
        assert!(report.to_json().ends_with("}\n"));
    }

    #[test]
    fn the_report_never_carries_a_path_a_name_a_fingerprint_or_an_identifier() {
        // Valori sentinella ovunque una lettura potrebbe portarli: il
        // messaggio di un errore del canale, il dettaglio di un oggetto non
        // riconosciuto o di una lettura fallita dell'avvio al login, gli
        // identificativi dei record del log, la versione del daemon.
        const SENTINELS: [&str; 5] = [
            "/Users/SENTINELPATH/Library/Application Support/Totum",
            "SENTINELPHONE",
            "SENTINELFINGERPRINT",
            "SENTINELSESSION",
            "SENTINELCONTROLLER",
        ];
        let mut inputs = sample();
        inputs.view = crate::daemon::DaemonView::Error {
            kind: crate::daemon::ErrorKind::Platform,
            message: SENTINELS[0].to_owned(),
        };
        inputs.login = Ok(crate::autostart::AutostartView {
            enabled: true,
            partial: true,
            daemon: crate::autostart::PartView::Incompatible {
                detail: format!("{}: SENTINELPHONE", SENTINELS[0]),
            },
            app: crate::autostart::PartView::Failed {
                kind: crate::daemon::ErrorKind::Platform,
                message: SENTINELS[2].to_owned(),
            },
            stops_daemon: false,
        });
        inputs.log = Ok(vec![
            record("daemon.started", "SENTINELCONTROLLER", "SENTINELSESSION"),
            record(
                "controller.connected",
                "SENTINELCONTROLLER",
                "SENTINELSESSION",
            ),
            record("daemon.fatal", "SENTINELCONTROLLER", "SENTINELSESSION"),
            record(
                "daemon.unclean_stop",
                "SENTINELCONTROLLER",
                "SENTINELSESSION",
            ),
        ]);
        let document = compose(&inputs).report().to_json();
        for sentinel in SENTINELS {
            assert!(
                !document.contains(sentinel),
                "{sentinel} è nel report:\n{document}"
            );
        }
        // Con il log non disponibile l'elenco è vuoto e lo stato lo dice.
        inputs.log = Err(());
        let report = compose(&inputs).report();
        assert_eq!(report.log.state, "unavailable");
        assert!(report.log.codes.is_empty());
        assert_eq!(report.last_unexpected_stop, None);
        // Una versione che non è una versione non esce: nemmeno un nome.
        inputs.view = crate::daemon::DaemonView::Running {
            hub_version: "SENTINELPATH".to_owned(),
            identity: crate::daemon::IdentityView::NotInitialized,
            hub: None,
            channel: None,
            build_id: None,
        };
        let report = compose(&inputs).report();
        assert_eq!(report.daemon.version, None);
    }

    fn record(code: &str, controller: &str, session: &str) -> totum_contract::surface_a::LogRecord {
        totum_contract::surface_a::LogRecord {
            timestamp_ms: 1,
            level: totum_contract::surface_a::LogLevel::Info,
            code: code.to_owned(),
            session: Some(session.to_owned()),
            request: Some("SENTINELSESSION".to_owned()),
            controller: Some(controller.to_owned()),
            adapter: Some("SENTINELPATH".to_owned()),
            project: Some("SENTINELPATH".to_owned()),
        }
    }

    #[test]
    fn a_failed_write_is_described_without_the_path() {
        use std::io::{Error, ErrorKind};
        assert_eq!(crate::io_detail(&Error::other("x: 5")), "x: 5");
        assert_eq!(
            crate::io_detail(&Error::from(ErrorKind::PermissionDenied)),
            "permission denied"
        );
        assert_eq!(
            crate::io_detail(&Error::from(ErrorKind::NotFound)),
            "the folder no longer exists"
        );
        assert_eq!(crate::io_detail(&Error::other("x: 5")), "x: 5");
        // Scrivere dove non si può è un errore, non un documento a metà.
        let refused = super::write(std::path::Path::new("/nonexistent/dir/report.json"), "{}");
        assert!(refused.is_err());
    }
}
