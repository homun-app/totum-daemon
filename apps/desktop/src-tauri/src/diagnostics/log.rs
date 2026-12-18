//! Il log del daemon (D16) come lo legge Diagnostics (DA6): la tabella e
//! l'arresto inatteso.
//!
//! Con il daemon in esecuzione i record arrivano dal messaggio `readLog` della
//! superficie A; a daemon fermo dalla lettura della libreria sotto il lock
//! esclusivo della radice, come `totum log`: l'applicazione non avvia il
//! daemon per leggerlo e senza radice di stato l'elenco è vuoto. Un log che
//! non si può leggere è un errore tipizzato con la sola categoria, mai una
//! tabella inventata.
//!
//! «Last unexpected stop» nasde dai record: `daemon.unclean_stop` è scritto
//! all'avvio che trova un'esecuzione non conclusa con `daemon.stopped`, e ciò
//! che l'esecuzione interrotta scrisse per ultimo dice perché finì. Il
//! dettaglio è una funzione pura dei record, come il resto della diagnostica.

use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use totum_contract::surface_a::LogRecord;
use totum_contract::{AdminMessage, ReadLog};
use totum_daemon::diagnostics::DiagnosticsError;
use totum_daemon::diagnostics::events::{self, LogMinLevel, LogRecords, ReadError};
use totum_daemon::platform::PlatformError;

use crate::daemon::channel::{self, Presence};
use crate::daemon::{self, DaemonError};

/// Quanti record mostra la tabella: il predefinito di `readLog`.
pub const TABLE_RECORDS: u32 = events::DEFAULT_LIMIT;

/// Quanto passare fra due tentativi di leggere sotto il lock tenuto da un
/// daemon che si sta fermando.
const POLL: Duration = Duration::from_millis(50);

/// Il filtro della tabella: il livello minimo chiesto al daemon, applicato
/// prima del limite, così «Warnings» dà gli ultimi avvertimenti e non gli
/// avvertimenti fra gli ultimi record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LogFilter {
    All,
    Warnings,
    Errors,
}

impl LogFilter {
    pub const ALL: [LogFilter; 3] = [LogFilter::All, LogFilter::Warnings, LogFilter::Errors];

    /// Il livello minimo corrispondente.
    pub fn minimum(self) -> LogMinLevel {
        match self {
            Self::All => LogMinLevel::Info,
            Self::Warnings => LogMinLevel::Warn,
            Self::Errors => LogMinLevel::Error,
        }
    }
}

/// Perché il log non si è potuto leggere. I motivi tecnici — che portano il
/// percorso della radice — restano nello standard error dell'applicazione:
/// verso la webview arriva la sola categoria.
#[derive(Debug)]
pub enum LogReadError {
    /// Il daemon risponde `logUnavailable`, o non risponde al canale.
    Unavailable,
    /// La radice di stato non si risolve, non si verifica o non si blocca.
    Platform(PlatformError),
    /// Il log non si apre o non si legge.
    Log(DiagnosticsError),
}

impl std::fmt::Display for LogReadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable => formatter.write_str("log del daemon non disponibile"),
            Self::Platform(error) => write!(formatter, "log del daemon non leggibile: {error}"),
            Self::Log(error) => write!(formatter, "log del daemon non leggibile: {error}"),
        }
    }
}

impl std::error::Error for LogReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Unavailable => None,
            Self::Platform(error) => Some(error),
            Self::Log(error) => Some(error),
        }
    }
}

/// Un record come lo vede la webview: tempo, livello, codice e gli
/// identificativi opachi, nient'altro — un record non ha altri campi.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogRecordView {
    pub timestamp_ms: u64,
    pub level: &'static str,
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

impl From<&LogRecord> for LogRecordView {
    fn from(record: &LogRecord) -> Self {
        Self {
            timestamp_ms: record.timestamp_ms,
            level: record.level.wire_name(),
            code: record.code.clone(),
            adapter: record.adapter.clone(),
            controller: record.controller.clone(),
            session: record.session.clone(),
            request: record.request.clone(),
            project: record.project.clone(),
        }
    }
}

/// La tabella: i record dal più vecchio al più recente, con la sorgente e
/// l'annuncio di un elenco accorciato.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogView {
    /// Falso quando il log non si è potuto leggere: la tabella è vuota ma non
    /// è «nessun record», e la pagina lo dice.
    pub available: bool,
    pub records: Vec<LogRecordView>,
    /// Il log conservava altri record che superano il filtro.
    pub truncated: bool,
    /// Vero se ha risposto il daemon; falso se si è letto dalla radice.
    pub from_daemon: bool,
}

impl LogView {
    /// La tabella quando il log non si può leggere: vuota, e lo dice.
    pub fn unavailable() -> Self {
        Self {
            available: false,
            records: Vec::new(),
            truncated: false,
            from_daemon: false,
        }
    }
}

/// Gli ultimi record che superano `minimum`, al più `limit`, dal più vecchio
/// al più recente: dal daemon se risponde, altrimenti dalla radice sotto lock.
pub fn read(minimum: LogMinLevel, limit: u32) -> Result<LogRecords, DaemonError> {
    match channel::presence() {
        Presence::Running(_) => from_daemon(minimum, limit),
        Presence::Absent => from_disk(minimum, limit),
        Presence::Failed(error) if channel::absent(&error) => from_disk(minimum, limit),
        Presence::Failed(error) => Err(DaemonError::Admin(error)),
    }
}

fn from_daemon(minimum: LogMinLevel, limit: u32) -> Result<LogRecords, DaemonError> {
    let request = AdminMessage::ReadLog(ReadLog {
        limit: Some(limit),
        min_level: Some(minimum),
    });
    match channel::log_exchange(request).map_err(DaemonError::Admin)? {
        AdminMessage::LogRecords(records) => Ok(records),
        AdminMessage::LogError(_) => Err(DaemonError::Log(LogReadError::Unavailable)),
        other => Err(DaemonError::UnexpectedReply {
            found: other.message_type().wire_name().to_owned(),
        }),
    }
}

/// Dalla radice, sotto il lock. Un daemon che si è appena fermato tiene il
/// lock ancora per un istante — l'arresto ordinato chiude il canale prima di
/// log, journal e lock —: si attende che lo lasci, con la stessa pazienza di
/// chi modifica; se nel frattempo l'endpoint ricompare, un daemon sta
/// partendo e si legge da lui.
fn from_disk(minimum: LogMinLevel, limit: u32) -> Result<LogRecords, DaemonError> {
    let deadline = Instant::now() + daemon::LOCK_PATIENCE;
    loop {
        match events::read_stopped(limit, minimum) {
            Err(ReadError::Platform(PlatformError::AlreadyRunning { .. }))
                if Instant::now() < deadline =>
            {
                if matches!(channel::presence(), Presence::Running(_)) {
                    return from_daemon(minimum, limit);
                }
                thread::sleep(POLL);
            }
            other => {
                return other.map_err(|error| match error {
                    ReadError::Platform(error) => DaemonError::Log(LogReadError::Platform(error)),
                    ReadError::Log(error) => DaemonError::Log(LogReadError::Log(error)),
                });
            }
        }
    }
}

/// La tabella con il filtro dato. Un log che non si può leggere è una tabella
/// vuota dalla radice: la pagina lo dice, e non è un errore di essa.
pub fn table(filter: LogFilter) -> LogView {
    let from_daemon = matches!(channel::presence(), Presence::Running(_));
    match read(filter.minimum(), TABLE_RECORDS) {
        Ok(records) => LogView {
            available: true,
            records: records.records.iter().map(LogRecordView::from).collect(),
            truncated: records.truncated,
            from_daemon,
        },
        Err(_) => LogView::unavailable(),
    }
}

/// Perché un'esecuzione del daemon si è conclusa senza `daemon.stopped`,
/// letto dall'ultimo record di quell'esecuzione.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Cause {
    /// `daemon.fatal`: un errore interno ha fermato il daemon.
    Fatal,
    /// `journal.write_failed`: il journal non si è potuto scrivere.
    Journal,
    /// `channel.bind_failed`: la porta del canale era occupata.
    ChannelBind,
}

/// L'arresto inatteso più recente.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnexpectedStop {
    /// Quando è stato scritto `daemon.unclean_stop`: l'avvio successivo.
    pub at_ms: u64,
    /// Ciò che l'esecuzione interrotta scrisse per ultimo, fra i codici che
    /// dicono perché; `None` se fermò senza lasciare un motivo.
    pub cause: Option<Cause>,
}

/// L'arresto inatteso più recente fra i record, o `None` se il log conservato
/// non ne ha.
///
/// Il codice è quello dell'ultimo record dell'esecuzione interrotta: si
/// saltano i codici che la CLI e l'applicazione scrivono a daemon fermo —
/// `admin.changed`, `controller.revoked` —, che non dicono come l'esecuzione
/// finì, e ci si ferma dove un'altra esecuzione comincia o una finisce in
/// ordine. `daemon.fatal`, `journal.write_failed` e `channel.bind_failed`
/// dicono perché; ogni altro record, o nessun record, lascia il motivo
/// sconosciuto: una caduta, una chiusura forzata o la mancanza di corrente.
pub fn unexpected_stop(records: &[LogRecord]) -> Option<UnexpectedStop> {
    let index = records
        .iter()
        .rposition(|record| record.code == events::Event::UNCLEAN_STOP)?;
    let cause = records[..index]
        .iter()
        .rev()
        .find_map(|record| {
            if written_while_stopped(&record.code) {
                return None;
            }
            if is_boundary(&record.code) {
                return Some(None);
            }
            Some(match record.code.as_str() {
                events::Event::FATAL => Some(Cause::Fatal),
                events::Event::JOURNAL_WRITE_FAILED => Some(Cause::Journal),
                events::Event::CHANNEL_BIND_FAILED => Some(Cause::ChannelBind),
                _ => None,
            })
        })
        .flatten();
    Some(UnexpectedStop {
        at_ms: records[index].timestamp_ms,
        cause,
    })
}

/// I codici che si scrivono anche a daemon fermo, dopo uno stop o una
/// caduta: seguono la fine dell'esecuzione e non la raccontano.
fn written_while_stopped(code: &str) -> bool {
    matches!(
        code,
        events::Event::ADMIN_CHANGED | events::Event::CONTROLLER_REVOKED
    )
}

/// I codici che delimitano un'esecuzione del daemon.
fn is_boundary(code: &str) -> bool {
    matches!(
        code,
        events::Event::STARTED | events::Event::STOPPED | events::Event::UNCLEAN_STOP
    )
}

/// Gli ultimi `limit` codici, dal più vecchio al più recente: è tutto ciò che
/// del log entra nel report.
pub fn codes(records: &[LogRecord], limit: usize) -> Vec<String> {
    let mut codes: Vec<String> = records
        .iter()
        .rev()
        .take(limit)
        .map(|record| record.code.clone())
        .collect();
    codes.reverse();
    codes
}

#[cfg(test)]
mod tests {
    use totum_contract::surface_a::{LogLevel, LogRecord};
    use totum_daemon::diagnostics::events::LogMinLevel;

    use super::{Cause, LogFilter, LogRecordView, codes, unexpected_stop};

    fn record(ms: u64, code: &str) -> LogRecord {
        LogRecord {
            timestamp_ms: ms,
            level: LogLevel::Info,
            code: code.to_owned(),
            session: None,
            request: None,
            controller: None,
            adapter: None,
            project: None,
        }
    }

    fn stop(ms: u64, cause: Option<&str>) -> Option<super::UnexpectedStop> {
        let mut records = vec![record(ms - 3_000, "daemon.started")];
        if let Some(cause) = cause {
            records.push(record(ms - 1_000, cause));
        }
        records.push(record(ms, "daemon.unclean_stop"));
        unexpected_stop(&records)
    }

    #[test]
    fn the_filter_is_the_minimum_level_the_daemon_applies() {
        assert_eq!(LogFilter::All.minimum(), LogMinLevel::Info);
        assert_eq!(LogFilter::Warnings.minimum(), LogMinLevel::Warn);
        assert_eq!(LogFilter::Errors.minimum(), LogMinLevel::Error);
        assert_eq!(LogFilter::ALL.len(), 3);
        for (wire, filter) in [
            ("all", LogFilter::All),
            ("warnings", LogFilter::Warnings),
            ("errors", LogFilter::Errors),
        ] {
            assert_eq!(
                serde_json::from_value::<LogFilter>(serde_json::json!(wire)).expect("filtro"),
                filter
            );
        }
        assert!(serde_json::from_value::<LogFilter>(serde_json::json!("info")).is_err());
        assert_eq!(super::TABLE_RECORDS, 200);
    }

    #[test]
    fn a_record_becomes_the_view_with_time_level_code_and_identifiers() {
        let record = LogRecord {
            timestamp_ms: 1_765_800_000_000,
            level: LogLevel::Warn,
            code: "adapter.backoff".to_owned(),
            session: Some("sess-1".to_owned()),
            request: None,
            controller: Some("1f2e3d4c5b6a79881f2e3d4c5b6a7988".to_owned()),
            adapter: Some("claude-code".to_owned()),
            project: Some("proj-9".to_owned()),
        };
        let view = LogRecordView::from(&record);
        assert_eq!(view.level, "warn");
        assert_eq!(view.code, "adapter.backoff");
        assert_eq!(view.adapter.as_deref(), Some("claude-code"));
        assert_eq!(view.request, None);
        let json = serde_json::to_value(&view).expect("serializzabile");
        assert_eq!(json["timestampMs"], 1_765_800_000_000_u64);
        assert_eq!(json["level"], "warn");
        assert_eq!(json["controller"], "1f2e3d4c5b6a79881f2e3d4c5b6a7988");
        // Un identificativo assente non diventa `null`: manca.
        assert!(json.get("request").is_none(), "{json}");
        assert_eq!(
            json.as_object().map(|object| object.len()),
            Some(7),
            "nessun campo oltre quelli del record: {json}"
        );
        // L'ordine dal più vecchio al più recente è quello della risposta.
        assert_eq!(LogRecordView::from(&record), view);
    }

    #[test]
    fn the_unavailable_table_is_empty_and_from_disk() {
        let view = super::LogView::unavailable();
        assert!(!view.available && view.records.is_empty() && !view.truncated && !view.from_daemon);
        let json = serde_json::to_value(&view).expect("serializzabile");
        assert_eq!(json["available"], false);
        assert_eq!(json["records"], serde_json::json!([]));
    }

    #[test]
    fn the_unexpected_stop_takes_its_cause_from_the_last_record_of_the_run() {
        let at = 1_765_800_000_000;
        for (code, cause) in [
            ("daemon.fatal", Some(Cause::Fatal)),
            ("journal.write_failed", Some(Cause::Journal)),
            ("channel.bind_failed", Some(Cause::ChannelBind)),
            ("adapter.backoff", None),
            ("adapter.exited", None),
            ("daemon.stop_requested", None),
            ("controller.connected", None),
        ] {
            assert_eq!(
                stop(at, Some(code)),
                Some(super::UnexpectedStop { at_ms: at, cause }),
                "{code}"
            );
        }
        // Senza un record prima dello stop il motivo è sconosciuto.
        assert_eq!(
            unexpected_stop(&[record(at, "daemon.unclean_stop")]),
            Some(super::UnexpectedStop {
                at_ms: at,
                cause: None
            })
        );
        assert_eq!(stop(at, None).map(|stop| stop.cause), Some(None));
    }

    #[test]
    fn the_codes_written_while_stopped_do_not_hide_the_cause() {
        let at = 1_765_800_000_000;
        let records = [
            record(at - 4_000, "daemon.started"),
            record(at - 3_000, "journal.write_failed"),
            // Fra la caduta e l'avvio successivo la CLI ha cambiato qualcosa.
            record(at - 2_000, "admin.changed"),
            record(at - 1_500, "controller.revoked"),
            record(at, "daemon.unclean_stop"),
        ];
        assert_eq!(
            unexpected_stop(&records),
            Some(super::UnexpectedStop {
                at_ms: at,
                cause: Some(Cause::Journal)
            })
        );
        // Ma una modifica scritta a daemon fermo, da sola, non è un motivo.
        let only_changes = [
            record(at - 2_000, "admin.changed"),
            record(at - 1_500, "controller.revoked"),
            record(at, "daemon.unclean_stop"),
        ];
        assert_eq!(
            unexpected_stop(&only_changes).map(|stop| stop.cause),
            Some(None)
        );
    }

    #[test]
    fn the_search_stops_where_another_run_begins_or_ends() {
        let at = 1_765_800_000_000;
        // Un errore fatale di due esecuzioni prima non è il motivo di questa.
        let older = [
            record(at - 9_000, "daemon.started"),
            record(at - 8_000, "daemon.fatal"),
            record(at - 7_000, "daemon.unclean_stop"),
            record(at - 6_000, "daemon.started"),
            record(at - 5_000, "daemon.stopped"),
            // L'avvio senza listener: `channel.bind_failed` e via.
            record(at - 1_000, "channel.bind_failed"),
            record(at, "daemon.unclean_stop"),
        ];
        assert_eq!(
            unexpected_stop(&older),
            Some(super::UnexpectedStop {
                at_ms: at,
                cause: Some(Cause::ChannelBind)
            }),
            "l'arresto più recente, con il suo motivo"
        );
        // Dopo uno stop ordinato, un'esecuzione che muore senza scrivere
        // nulla: sconosciuto, e non il fatale di prima.
        let quiet = [
            record(at - 9_000, "daemon.started"),
            record(at - 8_000, "daemon.fatal"),
            record(at - 7_000, "daemon.unclean_stop"),
            record(at - 6_000, "daemon.started"),
            record(at - 5_000, "daemon.stopped"),
            record(at, "daemon.unclean_stop"),
        ];
        assert_eq!(unexpected_stop(&quiet).map(|stop| stop.cause), Some(None));
        // Un `channel.bind_failed` appena dopo lo stop appartiene già
        // all'avvio fallito, non all'esecuzione conclusa in ordine.
        let bind = [
            record(at - 6_000, "daemon.started"),
            record(at - 5_000, "daemon.stopped"),
            record(at - 1_000, "channel.bind_failed"),
            record(at, "daemon.unclean_stop"),
        ];
        assert_eq!(
            unexpected_stop(&bind).map(|stop| stop.cause),
            Some(Some(Cause::ChannelBind))
        );
    }

    #[test]
    fn without_an_unclean_stop_there_is_nothing_to_show() {
        let records = [
            record(1, "daemon.started"),
            record(2, "daemon.fatal"),
            record(3, "daemon.stopped"),
        ];
        assert_eq!(unexpected_stop(&records), None);
        assert_eq!(unexpected_stop(&[]), None);
        // Con due arresti inattesi conta il più recente.
        let at = 1_765_800_000_000;
        let twice = [
            record(at - 9_000, "daemon.started"),
            record(at - 8_000, "daemon.fatal"),
            record(at - 7_000, "daemon.unclean_stop"),
            record(at - 6_000, "daemon.started"),
            record(at - 1_000, "adapter.backoff"),
            record(at, "daemon.unclean_stop"),
        ];
        assert_eq!(
            unexpected_stop(&twice),
            Some(super::UnexpectedStop {
                at_ms: at,
                cause: None
            })
        );
    }

    #[test]
    fn the_codes_are_the_last_ones_from_the_oldest_to_the_newest() {
        let records: Vec<LogRecord> = ["daemon.started", "adapter.ready", "daemon.stopped"]
            .iter()
            .enumerate()
            .map(|(index, code)| record(index as u64, code))
            .collect();
        assert_eq!(
            codes(&records, 200),
            ["daemon.started", "adapter.ready", "daemon.stopped"]
        );
        assert_eq!(codes(&records, 2), ["adapter.ready", "daemon.stopped"]);
        assert!(codes(&records, 0).is_empty());
        assert!(codes(&[], 200).is_empty());
    }

    #[test]
    fn the_read_error_names_the_reason_only_to_the_standard_error() {
        use std::path::Path;

        use totum_daemon::platform::PlatformError;

        use super::LogReadError;
        use crate::daemon::{CommandError, DaemonError, ErrorKind};

        // Verso la webview un log illeggibile è la sola categoria: i motivi
        // tecnici, che portano il percorso della radice, restano qui.
        let unavailable = CommandError::from(DaemonError::Log(LogReadError::Unavailable));
        assert_eq!(unavailable.kind, ErrorKind::LogUnavailable);
        assert_eq!(unavailable.message, "");
        let json = serde_json::to_value(&unavailable).expect("serializzabile");
        assert_eq!(json["kind"], "logUnavailable");
        assert_eq!(
            LogReadError::Unavailable.to_string(),
            "log del daemon non disponibile"
        );
        assert!(std::error::Error::source(&LogReadError::Unavailable).is_none());

        let locked = LogReadError::Platform(PlatformError::AlreadyRunning {
            path: Path::new("/stato/state.lock").to_path_buf(),
        });
        let error = CommandError::from(DaemonError::Log(locked));
        assert_eq!(
            (error.kind, error.message.as_str()),
            (ErrorKind::LogUnavailable, "")
        );
        assert!(
            LogReadError::Platform(PlatformError::AlreadyRunning {
                path: Path::new("/stato/state.lock").to_path_buf()
            })
            .to_string()
            .contains("state.lock"),
            "allo standard error il motivo tecnico"
        );

        let absent = LogReadError::Log(
            PlatformError::FileAbsent {
                path: Path::new("/stato/daemon.log").to_path_buf(),
            }
            .into(),
        );
        assert!(
            absent
                .to_string()
                .starts_with("log del daemon non leggibile: "),
            "{}",
            absent
        );
        assert!(std::error::Error::source(&absent).is_some());
    }
}
