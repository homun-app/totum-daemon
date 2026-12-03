//! Prove D10 della diagnostica: log redatti, rotazione, retention di AD-021,
//! lettura, esportazione esplicita e statistiche.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use totum_daemon::diagnostics::{
    self, Diagnostics, DiagnosticsError, Id, Level, LogCode, MAX_FILES, MAX_TOTAL_BYTES, Record,
};
use totum_daemon::platform::{self, SharedRoot};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("radice del workspace")
            .join("target/d10-diagnostics-tests");
        std::fs::create_dir_all(&base).expect("directory di prova");
        let path = base.join(format!(
            "{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).expect("radice di prova");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn shared_root(root: &Path) -> SharedRoot {
    let verified = platform::prepare_root(root).expect("radice verificata");
    platform::lock(verified).expect("lock della radice").share()
}

fn at(ms: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(ms)
}

fn code(value: &str) -> LogCode {
    LogCode::new(value).expect("codice valido")
}

fn id(value: &str) -> Id {
    Id::new(value).expect("identificativo valido")
}

fn record(level: Level, value: &str) -> Record {
    Record::new(level, code(value))
}

fn log_files(root: &Path) -> Vec<(String, u64)> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(root).expect("radice leggibile") {
        let entry = entry.expect("voce");
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == diagnostics::CURRENT_FILE || name.starts_with(diagnostics::ROTATED_PREFIX) {
            files.push((name, entry.metadata().expect("metadati").len()));
        }
    }
    files
}

fn big_record(index: u64) -> Record {
    let filler = "x".repeat(120);
    Record::new(Level::Info, code("diagnostics.bulk"))
        .with_session(id(&format!("s{index}-{filler}")))
        .with_request(id(&format!("r{index}-{filler}")))
        .with_controller(id(&format!("c{index}-{filler}")))
        .with_adapter(id(&format!("a{index}-{filler}")))
        .with_project(id(&format!("p{index}-{filler}")))
}

#[test]
fn d10_tb_15_logs_carry_only_codes_and_opaque_ids() {
    let scratch = Scratch::new();
    let root = shared_root(&scratch.0.join("state"));
    let path = root.path().to_path_buf();
    let mut logs = Diagnostics::open(root.clone(), at(1_000)).expect("apertura");

    let entry = record(Level::Info, "daemon.ready").with_session(id("sess-1"));
    logs.write(at(1_000), &entry).expect("scrittura");
    drop(logs);

    // Un documento forgiato con un contenuto segreto e una riga parziale non
    // devono mai diventare record letti o esportati.
    let mut forged = std::fs::OpenOptions::new()
        .append(true)
        .open(path.join(diagnostics::CURRENT_FILE))
        .expect("file corrente");
    use std::io::Write;
    forged
        .write_all(
            b"{\"schemaVersion\":1,\"timestampMs\":2,\"level\":\"info\",\"code\":\"daemon.ready\",\"prompt\":\"sk-live-TOPSECRET\"}\n{\"schemaVersion\":1,",
        )
        .expect("contenuto forgiato");
    drop(forged);

    let mut logs = Diagnostics::open(root, at(2_000)).expect("riapertura");
    let read = logs.read(10).expect("lettura");
    assert_eq!(read.len(), 1, "solo il record redatto è valido");
    assert_eq!(read[0].record().code().as_str(), "daemon.ready");
    assert_eq!(read[0].record().session().unwrap().as_str(), "sess-1");
    assert!(
        read[0]
            .to_document()
            .expect("documento")
            .contains("\"session\":\"sess-1\""),
        "il documento esportato conserva l'identificativo opaco"
    );

    let exported: Vec<String> = logs
        .export()
        .expect("esportazione")
        .iter()
        .map(|record| record.to_document().expect("documento"))
        .collect();
    assert!(
        exported
            .iter()
            .all(|document| !document.contains("TOPSECRET")),
        "nessun contenuto forgiato nell'esportazione"
    );

    // Un contenuto che tentasse di passare come identificativo viene rifiutato
    // alla costruzione, non redatto a posteriori.
    assert!(Id::new("sk-live TOPSECRET").is_err());
    assert!(LogCode::new("Prompt: sk-live").is_err());
}

#[test]
fn d10_rotation_keeps_files_within_one_mebibyte() {
    let scratch = Scratch::new();
    let root = shared_root(&scratch.0.join("state"));
    let path = root.path().to_path_buf();
    let mut logs = Diagnostics::open(root, at(1_000)).expect("apertura");

    let mut written = 0u64;
    while !path.join("daemon.log.1").exists() {
        logs.write(at(1_000 + written), &big_record(written))
            .expect("scrittura");
        written += 1;
        assert!(written < 5_000, "la rotazione deve avvenire");
    }

    let files = log_files(&path);
    assert!(
        files
            .iter()
            .all(|(_, size)| *size <= diagnostics::MAX_FILE_BYTES),
        "ogni file resta entro 1 MiB: {files:?}"
    );
    assert!(
        files.iter().any(|(name, _)| name == "daemon.log.1"),
        "la generazione ruotata esiste"
    );

    let read = logs.export().expect("esportazione");
    assert_eq!(
        read.len() as u64,
        written,
        "nessun record perso nella rotazione"
    );
}

#[test]
fn d10_retention_caps_eight_files_and_eight_mebibytes() {
    let scratch = Scratch::new();
    let root = shared_root(&scratch.0.join("state"));
    let path = root.path().to_path_buf();
    let mut logs = Diagnostics::open(root, at(1_000)).expect("apertura");

    // Ogni record pesa circa 700 byte: 14 000 record superano 9 MiB scritti,
    // quindi la retention deve essere intervenuta più di una volta.
    let written = 14_000u64;
    for index in 0..written {
        logs.write(at(1_000 + index), &big_record(index))
            .expect("scrittura");
        let files = log_files(&path);
        let total: u64 = files.iter().map(|(_, size)| *size).sum();
        assert!(files.len() <= MAX_FILES, "al massimo otto file: {files:?}");
        assert!(total <= MAX_TOTAL_BYTES, "al massimo 8 MiB: {total}");
    }

    let stats = logs.stats().expect("statistiche");
    assert!(stats.files <= MAX_FILES);
    assert!(stats.total_bytes <= MAX_TOTAL_BYTES);
    assert!(stats.total_bytes > 0);

    // Il record più vecchio è stato cancellato dal più vecchio, il più recente
    // è conservato.
    let exported = logs.export().expect("esportazione");
    assert!(
        exported
            .iter()
            .all(|record| record.record().code().as_str() == "diagnostics.bulk"),
        "solo record del modulo"
    );
    assert!(
        exported.first().expect("almeno un record").timestamp_ms() > 1_000,
        "il record più vecchio è stato rimosso"
    );
    assert_eq!(
        exported.last().expect("almeno un record").timestamp_ms(),
        1_000 + written - 1,
        "il più recente è conservato"
    );
}

#[test]
fn d10_age_retention_deletes_files_older_than_fourteen_days() {
    let scratch = Scratch::new();
    let root = shared_root(&scratch.0.join("state"));
    let mut logs = Diagnostics::open(root.clone(), at(10_000)).expect("apertura");
    logs.write(at(10_000), &record(Level::Info, "daemon.ready"))
        .expect("scrittura");
    drop(logs);

    // Esattamente quattordici giorni: ancora conservato.
    let boundary = 10_000 + 14 * 24 * 60 * 60 * 1000;
    let mut logs = Diagnostics::open(root.clone(), at(boundary)).expect("riapertura");
    assert_eq!(logs.read(10).expect("lettura").len(), 1);
    drop(logs);

    // Un millisecondo oltre: il file viene rimosso e resta un corrente vuoto.
    let expired = boundary + 1;
    let mut logs = Diagnostics::open(root, at(expired)).expect("seconda riapertura");
    assert!(logs.read(10).expect("lettura").is_empty());
    let stats = logs.stats().expect("statistiche");
    assert_eq!(stats.files, 1, "resta il solo corrente vuoto");
    assert_eq!(stats.total_bytes, 0);
}

#[test]
fn d10_partial_foreign_and_future_documents_are_ignored() {
    let scratch = Scratch::new();
    let root = shared_root(&scratch.0.join("state"));
    let path = root.path().to_path_buf();
    let mut logs = Diagnostics::open(root.clone(), at(1_000)).expect("apertura");
    logs.write(at(1_000), &record(Level::Warn, "lock.released"))
        .expect("scrittura");
    drop(logs);

    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(path.join(diagnostics::CURRENT_FILE))
        .expect("file corrente");
    use std::io::Write;
    file.write_all(
        b"{\"schemaVersion\":2,\"timestampMs\":5,\"level\":\"info\",\"code\":\"future.ready\"}\n{\"domain\":\"registry\",\"schemaVersion\":1}\npartial",
    )
    .expect("righe di prova");
    drop(file);

    let mut logs = Diagnostics::open(root, at(2_000)).expect("riapertura");
    let records = logs.read(10).expect("lettura");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].record().level(), Level::Warn);
}

#[test]
fn d10_a_second_instance_on_the_same_root_is_refused() {
    let scratch = Scratch::new();
    let root = shared_root(&scratch.0.join("state"));
    let _logs = Diagnostics::open(root.clone(), at(1_000)).expect("apertura");
    let error = Diagnostics::open(root, at(1_000)).expect_err("seconda istanza rifiutata");
    assert!(matches!(error, DiagnosticsError::AlreadyOpen { .. }));
}

#[test]
fn d10_stats_report_the_retained_interval() {
    let scratch = Scratch::new();
    let root = shared_root(&scratch.0.join("state"));
    let mut logs = Diagnostics::open(root, at(1_000)).expect("apertura");

    logs.write(at(1_000), &record(Level::Info, "daemon.ready"))
        .expect("primo record");
    logs.write(at(2_000), &record(Level::Info, "daemon.ready"))
        .expect("secondo record");
    logs.write(at(3_000), &record(Level::Info, "daemon.ready"))
        .expect("terzo record");

    let stats = logs.stats().expect("statistiche");
    assert_eq!(stats.files, 1);
    assert!(stats.total_bytes > 0);
    assert_eq!(stats.oldest_timestamp_ms, Some(1_000));
    assert_eq!(stats.newest_timestamp_ms, Some(3_000));

    let read = logs.read(2).expect("lettura");
    assert_eq!(read.len(), 2);
    assert_eq!(read[0].timestamp_ms(), 2_000);
    assert_eq!(read[1].timestamp_ms(), 3_000);
}
