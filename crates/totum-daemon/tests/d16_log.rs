//! Prove di processo D16: il log del daemon residente (AD-058).
//!
//! Ogni prova avvia il binario reale `totum-daemon` con una HOME temporanea
//! sotto `/tmp` — il percorso di `admin.sock` deve stare entro `sun_path` — e
//! legge `daemon.log` dalla radice di stato, come farebbe un'amministrazione
//! a daemon fermo, oppure dal canale amministrativo con `readLog` mentre il
//! daemon è in esecuzione. Coprono la specifica `docs/d16-log.md`: avvio e
//! arresto ordinato, arresto inatteso dell'esecuzione precedente, eventi degli
//! adapter, `limit` e `minLevel`, il log non disponibile, gli eventi del
//! controller e del pairing e l'assenza di percorsi, nomi e impronte nei
//! record, provata con valori sentinella.
//!
//! Nessuna attesa misura un esito: ogni attesa ha una scadenza e osserva una
//! condizione — una riga nel log, una fase della finestra, un riepilogo
//! dell'hub. Nessun profilo reale è toccato.
//!
//! Le prove con l'adapter di riferimento richiedono anche
//! `totum-reference-adapter` compilato accanto al daemon
//! (`cargo test --workspace`).

#![cfg(any(target_os = "macos", target_os = "linux"))]

#[path = "support/channel_loopback.rs"]
mod channel_loopback;
#[path = "support/controller.rs"]
mod controller;

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerifier};
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, PeerMisbehaved, SignatureScheme,
    StreamOwned,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use totum_contract::frame::{read_frame, write_frame};
use totum_contract::surface_a::{PairingOpened, PairingPhase};
use totum_contract::{AdminMessage, Body, Message, MessageType, decode, encode};
use totum_daemon::channel::{self, cert::HUB_CERT_FILE};
use totum_daemon::controller_registry::CONTROLLERS_FILE;
use totum_daemon::diagnostics::events::Event;
use totum_daemon::diagnostics::{CURRENT_FILE, ROTATED_PREFIX};
use x509_cert::Certificate as ParsedCertificate;
use x509_cert::der::Decode;

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const EXIT_PATIENCE: Duration = Duration::from_secs(20);
/// Pazienza di un'attesa su una condizione osservabile: larga, perché la CI
/// su Linux è carica.
const PATIENCE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(20);

const REQUESTED: &str = "totum-daemon: arresto ordinato richiesto (";
const COMPLETED: &str = "totum-daemon: arresto ordinato completato\n";

static NEXT: AtomicU32 = AtomicU32::new(0);

// --- attrezzatura della prova -----------------------------------------------

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        // Radice corta: `sun_path` su macOS è di 103 byte.
        let base = Path::new("/tmp/totum-d16");
        fs::create_dir_all(base).expect("directory base creabile");
        let base = base.canonicalize().expect("base canonica");
        let path = base.join(format!(
            "{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).expect("directory di prova creabile");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
            .expect("permessi della directory di prova");
        let scratch = Scratch { path };
        let state = scratch.state();
        fs::create_dir_all(&state).expect("radice creata");
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700))
            .expect("permessi della radice");
        scratch
    }

    fn state(&self) -> PathBuf {
        #[cfg(target_os = "macos")]
        {
            self.path.join("Library/Application Support/Totum")
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.path.join("state/totum")
        }
    }

    fn endpoint(&self) -> PathBuf {
        self.state().join("admin.sock")
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    fn write_document(&self, name: &str, bytes: &[u8]) {
        let path = self.state().join(name);
        fs::write(&path, bytes).expect("documento scritto");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
            .expect("protezione del documento");
    }

    fn read_document(&self, name: &str) -> Vec<u8> {
        fs::read(self.state().join(name)).expect("documento letto")
    }

    fn hub_pin(&self) -> [u8; 32] {
        Sha256::digest(self.read_document(HUB_CERT_FILE)).into()
    }

    /// Script `/bin/sh` eseguibile usato come programma dell'adapter.
    fn script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.file(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("script scritto");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("script eseguibile");
        path
    }

    /// Tutti i file di log, dal più vecchio al più recente, con i loro byte.
    fn log_files(&self) -> Vec<(String, Vec<u8>)> {
        let mut files: Vec<(u8, String, Vec<u8>)> = Vec::new();
        for entry in fs::read_dir(self.state()).expect("radice leggibile") {
            let entry = entry.expect("voce");
            let name = entry.file_name().to_string_lossy().into_owned();
            let index = if name == CURRENT_FILE {
                0
            } else if let Some(suffix) = name.strip_prefix(ROTATED_PREFIX)
                && let Ok(index) = suffix.parse::<u8>()
                && (1..=7).contains(&index)
            {
                index
            } else {
                continue;
            };
            let Ok(bytes) = fs::read(entry.path()) else {
                // Una rotazione in corso può spostare il file fra l'elenco e
                // la lettura.
                continue;
            };
            files.push((index, name, bytes));
        }
        files.sort_by_key(|(index, _, _)| std::cmp::Reverse(*index));
        files
            .into_iter()
            .map(|(_, name, bytes)| (name, bytes))
            .collect()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn environment(command: &mut Command, base: &Path) {
    command.env("HOME", base);
    if cfg!(not(target_os = "macos")) {
        command.env("XDG_STATE_HOME", base.join("state"));
        command.env("XDG_CONFIG_HOME", base.join("config"));
    }
}

fn sibling_binary(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_totum-daemon")).with_file_name(name);
    assert!(
        path.is_file(),
        "binario {} assente: esegui `cargo build --workspace` per compilarlo",
        path.display()
    );
    path
}

// --- il log letto dalla radice ------------------------------------------------

/// Un record del log, con i soli campi che le prove confrontano.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    level: String,
    code: String,
    controller: Option<String>,
    adapter: Option<String>,
}

fn entries(scratch: &Scratch) -> Vec<Entry> {
    let mut entries = Vec::new();
    for (_, bytes) in scratch.log_files() {
        // Una riga finale senza newline è una scrittura in corso: non è un
        // record ancora.
        let complete = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
        for line in complete.split(|byte| *byte == b'\n') {
            if line.is_empty() {
                continue;
            }
            let value: Value = serde_json::from_slice(line).unwrap_or_else(|error| {
                panic!(
                    "riga del log non è un record valido: {error}: {}",
                    String::from_utf8_lossy(line)
                )
            });
            let text = |field: &str| value.get(field).and_then(Value::as_str).map(str::to_owned);
            entries.push(Entry {
                level: value["level"].as_str().expect("livello").to_owned(),
                code: value["code"].as_str().expect("codice").to_owned(),
                controller: text("controller"),
                adapter: text("adapter"),
            });
        }
    }
    entries
}

fn codes(scratch: &Scratch) -> Vec<String> {
    entries(scratch)
        .iter()
        .map(|entry| entry.code.clone())
        .collect()
}

/// Attende, con una scadenza, che il log soddisfi `done`; restituisce i
/// record letti al termine.
fn wait_for_log(scratch: &Scratch, what: &str, done: impl Fn(&[Entry]) -> bool) -> Vec<Entry> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let found = entries(scratch);
        if done(&found) {
            return found;
        }
        assert!(
            Instant::now() < deadline,
            "tempo esaurito in attesa di: {what}; log: {:?}",
            found
        );
        thread::sleep(POLL);
    }
}

/// Vero se `codes` compare come sottosequenza, nell'ordine.
fn subsequence(codes: &[String], expected: &[&str]) -> bool {
    let mut remaining = expected;
    for code in codes {
        if remaining.first() == Some(&code.as_str()) {
            remaining = &remaining[1..];
        }
    }
    remaining.is_empty()
}

// --- processi ----------------------------------------------------------------

enum Wait {
    Ready(String),
    Exited(String),
}

struct Daemon {
    child: Child,
    stderr: PathBuf,
}

impl Daemon {
    fn spawn(scratch: &Scratch) -> Self {
        let stderr = scratch.file(&format!(
            "daemon-{}.err",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut command = Command::new(env!("CARGO_BIN_EXE_totum-daemon"));
        environment(&mut command, &scratch.path);
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(File::create(&stderr).expect("log")))
            .spawn()
            .expect("daemon avviato");
        Daemon { child, stderr }
    }

    fn stderr(&self) -> String {
        fs::read_to_string(&self.stderr).unwrap_or_default()
    }

    fn exited(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().expect("stato del figlio")
    }

    /// Attende la prontezza; se il daemon esce prima, restituisce il motivo
    /// dell'uscita al chiamante.
    fn attempt_ready(&mut self) -> Wait {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let stderr = self.stderr();
            // La scrittura può avvenire a metà: la riga deve essere completa.
            if ready(&stderr) {
                return Wait::Ready(stderr);
            }
            if let Some(status) = self.exited() {
                return Wait::Exited(format!("{status}\nstderr:\n{stderr}"));
            }
            assert!(
                Instant::now() < deadline,
                "daemon non pronto entro {READY_TIMEOUT:?}\nstderr:\n{stderr}"
            );
            thread::sleep(POLL);
        }
    }

    fn wait_ready(&mut self) -> String {
        match self.attempt_ready() {
            Wait::Ready(stderr) => stderr,
            Wait::Exited(detail) => {
                panic!("daemon terminato prima della prontezza: {detail}")
            }
        }
    }

    /// Attende la fine del processo entro la pazienza della prova.
    fn wait_exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + EXIT_PATIENCE;
        loop {
            if let Some(status) = self.exited() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "il daemon non termina entro {EXIT_PATIENCE:?}\nstderr:\n{}",
                self.stderr()
            );
            thread::sleep(POLL);
        }
    }

    fn signal(&mut self, signal: rustix::process::Signal) {
        send_signal(self.child.id(), signal);
    }

    /// Arresto non ordinato della prova: `SIGKILL`, con lo stato d'uscita.
    fn kill(mut self) -> ExitStatus {
        self.child.kill().expect("SIGKILL inviato");
        self.child.wait().expect("attesa del figlio")
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Vero quando il log contiene una riga di prontezza completa.
fn ready(stderr: &str) -> bool {
    stderr
        .find(" pronto:")
        .is_some_and(|marker| stderr[marker..].contains('\n'))
}

fn send_signal(pid: u32, signal: rustix::process::Signal) {
    rustix::process::kill_process(
        rustix::process::Pid::from_raw(i32::try_from(pid).expect("PID valido"))
            .expect("PID valido"),
        signal,
    )
    .expect("segnale inviato");
}

// --- canale amministrativo -----------------------------------------------------

/// Richiesta amministrativa con i campi dati, come documento JSON.
fn request(id: &str, kind: &str, fields: Value) -> String {
    let mut document = json!({
        "surface": "admin",
        "version": { "major": 1, "minor": 0 },
        "id": id,
        "type": kind,
    });
    if let Some((map, extra)) = document.as_object_mut().zip(fields.as_object()) {
        map.extend(extra.clone());
    }
    document.to_string()
}

/// Apre una connessione al canale, con una scadenza di lettura.
fn connect_admin(endpoint: &Path) -> std::os::unix::net::UnixStream {
    let stream =
        std::os::unix::net::UnixStream::connect(endpoint).expect("connessione ad admin.sock");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("scadenza di lettura");
    stream
}

/// Invia un documento sul canale e legge un solo frame; `None` se il daemon
/// chiude la connessione senza rispondere.
fn exchange(endpoint: &Path, document: &str) -> Option<Message> {
    let mut stream = connect_admin(endpoint);
    write_frame(&mut stream, document.as_bytes()).expect("richiesta scritta");
    let frame = read_frame(&mut stream).ok()?;
    decode(&frame).ok()
}

/// `readLog` dal canale amministrativo, decodificato e verificato nella
/// correlazione.
fn read_log(endpoint: &Path, id: &str, limit: Option<u32>, min_level: Option<&str>) -> Message {
    let mut fields = json!({});
    if let Some(limit) = limit {
        fields["limit"] = json!(limit);
    }
    if let Some(min_level) = min_level {
        fields["minLevel"] = json!(min_level);
    }
    let response = exchange(endpoint, &request(id, "readLog", fields))
        .unwrap_or_else(|| panic!("risposta a readLog {id}"));
    assert_eq!(response.envelope.message_type, MessageType::LogRecords);
    let correlation = response
        .envelope
        .correlation_id
        .as_ref()
        .map(|value| value.as_str().to_owned());
    assert_eq!(
        correlation.as_deref(),
        Some(id),
        "la correlazione è quella della richiesta"
    );
    response
}

fn log_codes(response: &Message) -> Vec<String> {
    let Body::Admin(AdminMessage::LogRecords(records)) = &response.body else {
        panic!("atteso un logRecords, ricevuto {:?}", response.body);
    };
    records
        .records
        .iter()
        .map(|record| record.code.clone())
        .collect()
}

fn log_truncated(response: &Message) -> bool {
    let Body::Admin(AdminMessage::LogRecords(records)) = &response.body else {
        panic!("atteso un logRecords, ricevuto {:?}", response.body);
    };
    records.truncated
}

/// `statusReport` del daemon, come documento JSON.
fn status_report(endpoint: &Path) -> Value {
    let mut stream = connect_admin(endpoint);
    write_frame(
        &mut stream,
        request("d16.status", "getStatus", json!({})).as_bytes(),
    )
    .expect("richiesta scritta");
    let document = read_frame(&mut stream).expect("rapporto incorniciato");
    let report: Value = serde_json::from_slice(&document).expect("rapporto JSON");
    assert_eq!(report["type"], json!("statusReport"), "{report}");
    report
}

/// Riepilogo `hub` del daemon residente, finché `done` non è soddisfatto.
fn wait_for_hub(endpoint: &Path, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let report = status_report(endpoint);
        let hub = report
            .get("hub")
            .unwrap_or_else(|| panic!("il daemon residente riporta `hub`: {report}"))
            .clone();
        if done(&hub) {
            return hub;
        }
        assert!(
            Instant::now() < deadline,
            "tempo esaurito in attesa di: {what}; ultimo riepilogo: {hub}"
        );
        thread::sleep(POLL);
    }
}

fn adapter_of(hub: &Value) -> &Value {
    let adapters = hub["adapters"].as_array().expect("adapters");
    assert_eq!(adapters.len(), 1, "un solo adapter configurato: {hub}");
    assert_eq!(adapters[0]["name"], json!("reference"), "{hub}");
    &adapters[0]
}

/// Verifiche comuni a ogni arresto ordinato dopo la prontezza: uscita 0, riga
/// di avvio con la sorgente dopo la prontezza e riga finale, nessun passo
/// fallito.
fn assert_stopped(status: ExitStatus, stderr: &str, source: &str) {
    assert_eq!(status.code(), Some(0), "uscita ordinata:\n{stderr}");
    assert_eq!(
        status.signal(),
        None,
        "nessuna morte per segnale:\n{stderr}"
    );
    let ready = stderr
        .find(" pronto:")
        .expect("la prontezza precede l'arresto");
    let requested = stderr
        .find(REQUESTED)
        .unwrap_or_else(|| panic!("riga di avvio dell'arresto assente:\n{stderr}"));
    let completed = stderr
        .find(COMPLETED)
        .unwrap_or_else(|| panic!("riga finale assente:\n{stderr}"));
    assert!(
        ready < requested && requested < completed,
        "avvio dell'arresto fra prontezza e riga finale:\n{stderr}"
    );
    assert!(
        stderr[requested..].starts_with(&format!("{REQUESTED}{source})\n")),
        "la sorgente è {source}:\n{stderr}"
    );
    assert!(
        !stderr.contains(" fallito: ") && !stderr[completed..].contains("arresto non completato"),
        "nessun passo fallito e nessuna scadenza:\n{stderr}"
    );
}

/// Arresto ordinato dal canale amministrativo, con l'attesa dell'uscita.
fn shutdown(endpoint: &Path, daemon: &mut Daemon) -> ExitStatus {
    let response = exchange(endpoint, &request("d16.stop", "shutdown", json!({})))
        .expect("risposta shutdownAccepted");
    assert_eq!(
        response.envelope.message_type,
        MessageType::ShutdownAccepted
    );
    let status = daemon.wait_exit();
    assert_stopped(status, &daemon.stderr(), "canale amministrativo");
    status
}

// --- prove ---------------------------------------------------------------------

/// Avvio e arresto ordinato: `daemon.started` è nel log quando la prontezza
/// compare, `daemon.stop_requested` segue la richiesta e `daemon.stopped` è
/// l'ultimo record; lo `statusReport` dichiara il log disponibile; un riavvio
/// dopo l'arresto ordinato non scrive alcun arresto inatteso.
#[test]
fn l01_an_orderly_stop_is_written_from_started_to_stopped() {
    let scratch = Scratch::new("l01");
    let endpoint = scratch.endpoint();
    let mut daemon = Daemon::spawn(&scratch);
    daemon.wait_ready();

    // `daemon.started` è il primo record dell'esecuzione e precede la riga di
    // prontezza: chi la vede trova il record già scritto, senza attendere.
    assert_eq!(
        codes(&scratch),
        ["daemon.started"],
        "daemon.started è scritto prima della prontezza, come primo record"
    );
    let report = status_report(&endpoint);
    assert_eq!(report["log"]["state"], json!("available"), "{report}");

    shutdown(&endpoint, &mut daemon);
    let found = entries(&scratch);
    let sequence: Vec<&str> = found.iter().map(|entry| entry.code.as_str()).collect();
    assert_eq!(
        sequence,
        ["daemon.started", "daemon.stop_requested", "daemon.stopped"],
        "l'arresto ordinato lascia tre record in quest'ordine"
    );
    assert!(found.iter().all(|entry| entry.level == "info"));
    assert!(
        found
            .iter()
            .all(|entry| entry.adapter.is_none() && entry.controller.is_none()),
        "gli eventi del daemon non portano identificativi: {found:?}"
    );

    // Il riavvio dopo un arresto ordinato non trova un arresto inatteso.
    let mut second = Daemon::spawn(&scratch);
    second.wait_ready();
    shutdown(&endpoint, &mut second);
    let sequence = codes(&scratch);
    assert_eq!(
        sequence,
        [
            "daemon.started",
            "daemon.stop_requested",
            "daemon.stopped",
            "daemon.started",
            "daemon.stop_requested",
            "daemon.stopped",
        ]
    );
}

/// Un processo ucciso con `SIGKILL` non scrive `daemon.stopped`: il nuovo
/// avvio scrive `daemon.unclean_stop` prima di `daemon.started`. Dopo
/// l'arresto ordinato che segue, un terzo avvio non lo scrive più.
#[test]
fn l02_a_killed_daemon_is_an_unclean_stop_at_the_next_start() {
    let scratch = Scratch::new("l02");
    let endpoint = scratch.endpoint();

    let mut first = Daemon::spawn(&scratch);
    first.wait_ready();
    let killed = first.kill();
    assert_eq!(killed.signal(), Some(9), "arresto non ordinato: {killed}");
    assert_eq!(
        codes(&scratch),
        ["daemon.started"],
        "un processo ucciso non ha potuto scrivere l'arresto"
    );

    let mut second = Daemon::spawn(&scratch);
    second.wait_ready();
    let found = wait_for_log(&scratch, "daemon.started after the unclean stop", |found| {
        subsequence(
            &found
                .iter()
                .map(|entry| entry.code.clone())
                .collect::<Vec<_>>(),
            &["daemon.unclean_stop", "daemon.started"],
        )
    });
    let unclean = &found[found
        .iter()
        .position(|entry| entry.code == "daemon.unclean_stop")
        .expect("arresto inatteso")];
    assert_eq!(unclean.level, "warn");
    shutdown(&endpoint, &mut second);
    let sequence = codes(&scratch);
    assert_eq!(
        sequence,
        [
            "daemon.started",
            "daemon.unclean_stop",
            "daemon.started",
            "daemon.stop_requested",
            "daemon.stopped",
        ],
        "l'arresto inatteso precede daemon.started e compare una volta sola"
    );

    // Dopo l'arresto ordinato nessun arresto inatteso: il terzo avvio parte
    // dallo stato regolare.
    let mut third = Daemon::spawn(&scratch);
    third.wait_ready();
    shutdown(&endpoint, &mut third);
    let after = codes(&scratch);
    assert_eq!(
        after
            .iter()
            .filter(|code| *code == "daemon.unclean_stop")
            .count(),
        1,
        "{after:?}"
    );
}

/// Un adapter di riferimento che esce produce `adapter.exited` e
/// `adapter.backoff` con il nome dell'adapter, poi un nuovo `adapter.started`
/// e `adapter.ready` quando la supervisione lo riavvia; un programma che non
/// parte lascia soltanto l'attesa del tentativo. `readLog` rispetta `limit` e
/// `minLevel` e rifiuta le richieste fuori contratto.
#[test]
fn l03_adapter_events_and_read_log_filters() {
    let scratch = Scratch::new("l03");
    let endpoint = scratch.endpoint();
    let pid_file = scratch.file("adapter.pid");
    let marker = format!("d16-l03-marker-{}", std::process::id());
    enable_reference_adapter(&scratch, &reference_adapter(&scratch, &pid_file, &marker));
    let mut daemon = Daemon::spawn(&scratch);
    daemon.wait_ready();
    // Il primo record dell'esecuzione è `daemon.started`: gli eventi del
    // thread dell'hub lo seguono.
    assert_eq!(
        codes(&scratch).first().map(String::as_str),
        Some("daemon.started")
    );
    wait_for_hub(&endpoint, "the reference adapter to be ready", |hub| {
        adapter_of(hub)["state"] == json!("ready") && adapter_of(hub)["generation"] == json!(1)
    });
    let found = wait_for_log(&scratch, "adapter.started and adapter.ready", |found| {
        subsequence(
            &found
                .iter()
                .map(|entry| entry.code.clone())
                .collect::<Vec<_>>(),
            &["daemon.started", "adapter.started", "adapter.ready"],
        )
    });
    let started = found
        .iter()
        .find(|entry| entry.code == "adapter.started")
        .expect("adapter.started");
    assert_eq!(started.adapter.as_deref(), Some("reference"));
    assert_eq!(started.level, "info");
    assert!(started.controller.is_none());

    // L'adapter riceve SIGTERM: la supervisione lo perde e attende il
    // tentativo successivo con l'attesa crescente.
    let first = adapter_pid(&pid_file);
    assert!(
        process_with(first, &marker),
        "la prima generazione dell'adapter è viva"
    );
    send_signal(first, rustix::process::Signal::TERM);
    wait_for_hub(
        &endpoint,
        "a SIGTERM on the adapter to end its generation",
        |hub| {
            adapter_of(hub)["state"] == json!("ready")
                && adapter_of(hub)["generation"]
                    .as_u64()
                    .is_some_and(|generation| generation >= 2)
        },
    );
    wait_for_log(
        &scratch,
        "adapter.exited, adapter.backoff and the restart",
        |found| {
            subsequence(
                &found
                    .iter()
                    .map(|entry| entry.code.clone())
                    .collect::<Vec<_>>(),
                &[
                    "adapter.started",
                    "adapter.ready",
                    "adapter.exited",
                    "adapter.backoff",
                    "adapter.started",
                    "adapter.ready",
                ],
            )
        },
    );
    let adapter_codes: Vec<String> = entries(&scratch)
        .into_iter()
        .filter(|entry| entry.code.starts_with("adapter."))
        .map(|entry| entry.code)
        .collect();
    assert_eq!(
        adapter_codes,
        [
            "adapter.started",
            "adapter.ready",
            "adapter.exited",
            "adapter.backoff",
            "adapter.started",
            "adapter.ready"
        ]
    );
    let found = entries(&scratch);
    for code in ["adapter.exited", "adapter.backoff"] {
        let entry = found
            .iter()
            .find(|entry| entry.code == code)
            .unwrap_or_else(|| panic!("{code} nel log"));
        assert_eq!(entry.level, "warn", "{code}");
        assert_eq!(entry.adapter.as_deref(), Some("reference"), "{code}");
    }

    // `readLog` rispetta il limite e il livello minimo, con la correlazione.
    let all = read_log(&endpoint, "d16.l03.all", Some(500), Some("info"));
    assert_eq!(log_codes(&all), codes(&scratch));
    assert!(!log_truncated(&all));
    let last_two = read_log(&endpoint, "d16.l03.two", Some(2), None);
    assert_eq!(log_codes(&last_two), ["adapter.started", "adapter.ready"]);
    assert!(log_truncated(&last_two));
    let warnings = read_log(&endpoint, "d16.l03.warn", None, Some("warn"));
    assert_eq!(log_codes(&warnings), ["adapter.exited", "adapter.backoff"]);
    assert!(!log_truncated(&warnings));
    let last_warning = read_log(&endpoint, "d16.l03.one", Some(1), Some("warn"));
    assert_eq!(log_codes(&last_warning), ["adapter.backoff"]);
    assert!(log_truncated(&last_warning));
    let errors = read_log(&endpoint, "d16.l03.errors", None, Some("error"));
    assert!(log_codes(&errors).is_empty());
    assert!(!log_truncated(&errors));
    // La risposta è un messaggio del contratto: si codifica e si decodifica.
    let text = encode(&warnings).expect("risposta codificabile");
    let decoded = decode(text.as_bytes()).expect("risposta decodificabile");
    assert_eq!(decoded, warnings);

    // Fuori contratto la connessione si chiude senza risposta.
    for document in [
        request("d16.l03.zero", "readLog", json!({ "limit": 0 })),
        request("d16.l03.over", "readLog", json!({ "limit": 501 })),
        request("d16.l03.negative", "readLog", json!({ "limit": -1 })),
        request("d16.l03.debug", "readLog", json!({ "minLevel": "debug" })),
        request("d16.l03.cursor", "readLog", json!({ "cursor": "x" })),
        r#"{"surface":"admin","version":{"major":1,"minor":0},"id":"d16.l03.correlated","correlationId":"other","type":"readLog"}"#.to_owned(),
    ] {
        assert!(
            exchange(&endpoint, &document).is_none(),
            "nessuna risposta a una richiesta fuori contratto: {document}"
        );
    }
    // I campi assenti valgono i predefiniti.
    let defaults = read_log(&endpoint, "d16.l03.defaults", None, None);
    assert_eq!(log_codes(&defaults), codes(&scratch));

    shutdown(&endpoint, &mut daemon);
    assert!(
        !any_process_with(&marker),
        "l'adapter è fermato dall'arresto"
    );
    let all_codes = codes(&scratch);
    assert_eq!(all_codes.last().map(String::as_str), Some("daemon.stopped"));

    // Un programma che non esiste: il processo non parte, quindi non c'è
    // `adapter.started` né `adapter.exited`; resta l'attesa del tentativo.
    let missing = Scratch::new("l03-missing");
    let missing_endpoint = missing.endpoint();
    enable_reference_adapter(
        &missing,
        Path::new("/nonexistent/sentinella-percorso/adapter"),
    );
    let mut daemon = Daemon::spawn(&missing);
    daemon.wait_ready();
    wait_for_hub(
        &missing_endpoint,
        "the missing adapter to wait for a new attempt",
        |hub| adapter_of(hub)["state"] == json!("backoff"),
    );
    wait_for_log(
        &missing,
        "adapter.backoff without a started process",
        |found| found.iter().any(|entry| entry.code == "adapter.backoff"),
    );
    let adapter_codes: Vec<String> = entries(&missing)
        .into_iter()
        .filter(|entry| entry.code.starts_with("adapter."))
        .map(|entry| entry.code)
        .collect();
    assert_eq!(adapter_codes, ["adapter.backoff"], "{adapter_codes:?}");
    // Il percorso del programma non compare mai nel log: l'attesa nomina
    // soltanto l'adapter della tabella chiusa.
    assert!(
        entries(&missing)
            .iter()
            .filter(|entry| entry.code.starts_with("adapter."))
            .all(|entry| entry.adapter.as_deref() == Some("reference")),
        "l'attesa nomina soltanto l'adapter della tabella"
    );
    daemon.signal(rustix::process::Signal::TERM);
    let status = daemon.wait_exit();
    assert_stopped(status, &daemon.stderr(), "SIGTERM");
}

/// Con un oggetto estraneo al posto del log il daemon parte senza log: lo
/// dichiara, rifiuta `readLog` con `logUnavailable` e si arresta in ordine
/// senza toccare l'oggetto.
#[test]
fn l04_a_daemon_without_a_log_refuses_read_log_and_still_stops_in_order() {
    let scratch = Scratch::new("l04");
    let endpoint = scratch.endpoint();
    let mut first = Daemon::spawn(&scratch);
    first.wait_ready();
    first.signal(rustix::process::Signal::TERM);
    let status = first.wait_exit();
    assert_stopped(status, &first.stderr(), "SIGTERM");
    drop(first);

    // Il nome riservato è occupato da una directory.
    fs::remove_file(scratch.state().join(CURRENT_FILE)).expect("log rimosso");
    fs::create_dir(scratch.state().join(CURRENT_FILE)).expect("oggetto estraneo");
    let mut daemon = Daemon::spawn(&scratch);
    let stderr = daemon.wait_ready();
    assert!(
        stderr.contains("log non disponibile"),
        "l'apertura fallita è dichiarata prima della prontezza:\n{stderr}"
    );
    let report = status_report(&endpoint);
    assert_eq!(report["log"]["state"], json!("unavailable"), "{report}");

    let mut stream = connect_admin(&endpoint);
    write_frame(
        &mut stream,
        request("d16.l04", "readLog", json!({})).as_bytes(),
    )
    .expect("richiesta scritta");
    let frame = read_frame(&mut stream).expect("rifiuto incorniciato");
    let response = decode(&frame).expect("rifiuto decodificabile");
    assert_eq!(response.envelope.message_type, MessageType::LogError);
    assert_eq!(
        response
            .envelope
            .correlation_id
            .as_ref()
            .map(|value| value.as_str().to_owned())
            .as_deref(),
        Some("d16.l04")
    );
    let Body::Admin(AdminMessage::LogError(error)) = &response.body else {
        panic!("atteso un logError, ricevuto {:?}", response.body);
    };
    assert_eq!(
        serde_json::to_value(error.code).expect("codice"),
        json!("logUnavailable")
    );
    assert!(!error.detail.is_empty());

    // Senza log il daemon si arresta lo stesso in ordine, e l'oggetto
    // estraneo resta al suo posto.
    shutdown(&endpoint, &mut daemon);
    assert!(scratch.state().join(CURRENT_FILE).is_dir());
}

/// Nessun record contiene percorsi, nomi o impronte: con valori sentinella
/// nella configurazione, nel registro e nei percorsi, e con un controller
/// collegato, revocato e una finestra di pairing aperta, ogni riga del log ha
/// soltanto i campi del contratto, codici della tabella e identificativi
/// della tabella chiusa e del registro.
#[test]
fn l05_records_carry_no_path_name_or_fingerprint() {
    let scratch = Scratch::new("l05-sentinella-casa");
    let endpoint = scratch.endpoint();
    let pid_file = scratch.file("adapter.pid");
    let marker = format!("d16-l05-marker-{}", std::process::id());
    let program = reference_adapter(&scratch, &pid_file, &marker);
    let sentinel_program = scratch.path.join("sentinella-percorso");
    fs::create_dir(&sentinel_program).expect("directory sentinella");
    let sentinel_script = sentinel_program.join("adapter.sh");
    fs::copy(&program, &sentinel_script).expect("script copiato");
    enable_reference_adapter(&scratch, &sentinel_script);
    let phone = controller();
    let phone_id = controller_id(0x5e);
    let (mut daemon, port) = started_with_channel(
        &scratch,
        &[(
            phone_id.as_str(),
            "Sentinella Nome Telefono",
            &phone,
            "active",
        )],
    );
    daemon.wait_ready();
    wait_for_hub(&endpoint, "the reference adapter to be ready", |hub| {
        adapter_of(hub)["state"] == json!("ready")
    });

    // Il telefono si collega, riceve la prima consegna e si scollega.
    let pin = scratch.hub_pin();
    let mut client = connect(port, pin, &phone);
    contact(&mut client);
    wait_for_log(&scratch, "controller.connected", |found| {
        found
            .iter()
            .any(|entry| entry.code == "controller.connected")
    });
    drop(client);
    wait_for_log(&scratch, "controller.disconnected", |found| {
        found
            .iter()
            .any(|entry| entry.code == "controller.disconnected")
    });

    // La revoca dal canale e una finestra di pairing aperta.
    let revoked = exchange(
        &endpoint,
        &request(
            "d16.l05.revoke",
            "revokeController",
            json!({ "controllerId": phone_id }),
        ),
    )
    .expect("risposta controllerRevoked");
    assert_eq!(
        revoked.envelope.message_type,
        MessageType::ControllerRevoked
    );
    wait_for_log(&scratch, "controller.revoked", |found| {
        found.iter().any(|entry| entry.code == "controller.revoked")
    });
    let opened = exchange(
        &endpoint,
        &request("d16.l05.pair", "openPairing", json!({})),
    )
    .expect("risposta pairingOpened");
    let Body::Admin(AdminMessage::PairingOpened(opened)) = opened.body else {
        panic!("atteso un pairingOpened");
    };
    wait_for_log(&scratch, "pairing.opened", |found| {
        found.iter().any(|entry| entry.code == "pairing.opened")
    });
    shutdown(&endpoint, &mut daemon);

    let registry: Value =
        serde_json::from_slice(&scratch.read_document(CONTROLLERS_FILE)).expect("registro JSON");
    let credential = registry["controllers"][0]["relayCredential"]
        .as_str()
        .expect("credenziale persistita")
        .to_owned();
    let fingerprint = hex(&Sha256::digest(phone.spki)[..8]);

    // I byte di ogni file di log, confrontati con le sentinelle.
    let mut everything = Vec::new();
    for (name, bytes) in scratch.log_files() {
        assert!(name.starts_with("daemon.log"), "{name}");
        everything.extend_from_slice(&bytes);
    }
    let text = String::from_utf8_lossy(&everything).into_owned();
    for sentinel in [
        "sentinella-casa".to_owned(),
        "sentinella-percorso".to_owned(),
        "Sentinella Nome Telefono".to_owned(),
        "Sentinella".to_owned(),
        hex(&phone.spki),
        fingerprint.clone(),
        credential,
        scratch.path.display().to_string(),
        "/tmp".to_owned(),
        "totum-reference-adapter".to_owned(),
        "hub.local".to_owned(),
        opened.pairing_id.clone(),
        opened.qr.clone(),
        opened.short_code.clone(),
        hex(&pin),
    ] {
        assert!(
            !text.contains(&sentinel),
            "il log contiene la sentinella {sentinel:?}:\n{text}"
        );
    }

    // Ogni riga: un documento con i soli campi del contratto, un codice della
    // tabella, un livello noto e identificativi che sono quelli attesi.
    let mut count = 0;
    let allowed: BTreeSet<&str> = [
        "schemaVersion",
        "timestampMs",
        "level",
        "code",
        "session",
        "request",
        "controller",
        "adapter",
        "project",
    ]
    .into_iter()
    .collect();
    for (_, bytes) in scratch.log_files() {
        for line in bytes.split(|byte| *byte == b'\n') {
            if line.is_empty() {
                continue;
            }
            count += 1;
            let value: Value = serde_json::from_slice(line)
                .unwrap_or_else(|error| panic!("record non valido: {error}"));
            let keys: BTreeSet<&str> = value
                .as_object()
                .expect("oggetto")
                .keys()
                .map(String::as_str)
                .collect();
            assert!(keys.is_subset(&allowed), "campi fuori contratto: {keys:?}");
            assert_eq!(value["schemaVersion"], json!(1));
            let code = value["code"].as_str().expect("codice");
            assert!(
                Event::CODES.contains(&code),
                "codice fuori dalla tabella di D16: {code}"
            );
            assert!(
                ["info", "warn", "error"].contains(&value["level"].as_str().expect("livello")),
                "{value}"
            );
            assert!(value["timestampMs"].as_u64().is_some_and(|value| value > 0));
            match value.get("adapter").and_then(Value::as_str) {
                // Un evento senza adapter non ne porta uno; uno con adapter
                // nomina soltanto l'adapter configurato, dalla tabella chiusa.
                None | Some("reference") => {}
                other => panic!("identificativo dell'adapter inatteso: {other:?}"),
            }
            match value.get("controller").and_then(Value::as_str) {
                None => {}
                Some(id) if id == phone_id => {}
                other => panic!("identificativo del controller inatteso: {other:?}"),
            }
            assert!(
                value.get("session").is_none()
                    && value.get("request").is_none()
                    && value.get("project").is_none(),
                "{value}"
            );
        }
    }
    assert!(count >= 9, "record letti: {count}");

    // Gli eventi di questo avvio, nell'ordine in cui sono accaduti: ogni
    // esecuzione comincia con `daemon.started`, che precede il listener del
    // canale e gli eventi dell'hub.
    let codes = codes(&scratch);
    assert!(
        subsequence(
            &codes,
            &[
                "daemon.started",
                "channel.listening",
                "adapter.started",
                "adapter.ready",
                "controller.connected",
                "controller.disconnected",
                "controller.revoked",
                "pairing.opened",
                "daemon.stop_requested",
                "daemon.stopped",
            ]
        ),
        "{codes:?}"
    );
    assert_eq!(codes.first().map(String::as_str), Some("daemon.started"));
    assert_eq!(codes.last().map(String::as_str), Some("daemon.stopped"));
    for code in [
        "controller.connected",
        "controller.disconnected",
        "controller.revoked",
    ] {
        let entry = entries(&scratch)
            .into_iter()
            .find(|entry| entry.code == code)
            .unwrap_or_else(|| panic!("{code} nel log"));
        assert_eq!(
            entry.controller.as_deref(),
            Some(phone_id.as_str()),
            "{code}"
        );
        assert!(entry.adapter.is_none(), "{code}");
    }
    let opened_entry = entries(&scratch)
        .into_iter()
        .find(|entry| entry.code == "pairing.opened")
        .expect("pairing.opened");
    assert!(opened_entry.controller.is_none() && opened_entry.adapter.is_none());
    assert!(
        !any_process_with(&marker),
        "l'adapter è fermato dall'arresto"
    );
}

/// La finestra di pairing nel residente lascia `pairing.opened` all'apertura,
/// `pairing.declined` quando la conferma locale rifiuta e `pairing.confirmed`
/// con l'identificativo opaco del controller quando l'accetta: mai il nome
/// dichiarato dal telefono.
#[test]
fn l06_pairing_events_follow_the_window() {
    let scratch = Scratch::new("l06");
    let endpoint = scratch.endpoint();
    let mut daemon = Daemon::spawn(&scratch);
    daemon.wait_ready();

    // Rifiuto locale: nessuna associazione e un pairing non confermato.
    let opened = open_window(&endpoint, "d16.l06.decline");
    let handle = controller_on(&opened, false);
    let pending = wait_pending(&endpoint);
    assert_eq!(pending["name"], json!(controller::CONTROLLER_NAME));
    let refused = exchange(
        &endpoint,
        &request(
            "d16.l06.decline.confirm",
            "pairingConfirm",
            json!({ "pairingId": opened.pairing_id, "accepted": false }),
        ),
    )
    .expect("risposta pairingDecision");
    let Body::Admin(AdminMessage::PairingDecision(decision)) = refused.body else {
        panic!("atteso un pairingDecision");
    };
    assert!(!decision.accepted);
    handle.join().expect("controller");
    wait_phase(&endpoint, PairingPhase::Cancelled);
    wait_for_log(&scratch, "pairing.opened and pairing.declined", |found| {
        subsequence(
            &found
                .iter()
                .map(|entry| entry.code.clone())
                .collect::<Vec<_>>(),
            &["pairing.opened", "pairing.declined"],
        )
    });
    assert!(
        !daemon.stderr().contains(controller::CONTROLLER_NAME),
        "il nome del telefono non è sul canale di errore"
    );

    // Conferma locale: l'associazione è scritta e il log nomina il controller
    // con il suo identificativo opaco.
    let opened = open_window(&endpoint, "d16.l06.confirm");
    let handle = controller_on(&opened, true);
    let pending = wait_pending(&endpoint);
    assert_eq!(pending["name"], json!(controller::CONTROLLER_NAME));
    let controller_id = pending["controllerId"]
        .as_str()
        .expect("identificativo del controller")
        .to_owned();
    assert!(controller::is_lower_hex(&controller_id, 32));
    let accepted = exchange(
        &endpoint,
        &request(
            "d16.l06.confirm.decision",
            "pairingConfirm",
            // AD-071: una accettazione dichiara i grant con cui nasce la voce.
            json!({
                "pairingId": opened.pairing_id,
                "accepted": true,
                "grants": { "maxClass": "high", "destinations": [], "kinds": [], "actions": [] },
            }),
        ),
    )
    .expect("risposta pairingDecision");
    let Body::Admin(AdminMessage::PairingDecision(decision)) = accepted.body else {
        panic!("atteso un pairingDecision");
    };
    assert!(decision.accepted);
    handle.join().expect("controller");
    wait_phase(&endpoint, PairingPhase::Confirmed);
    let found = wait_for_log(&scratch, "pairing.confirmed", |found| {
        found.iter().any(|entry| entry.code == "pairing.confirmed")
    });
    let declined = found
        .iter()
        .find(|entry| entry.code == "pairing.declined")
        .expect("pairing.declined");
    assert!(declined.controller.is_none() && declined.adapter.is_none());
    let confirmed = found
        .iter()
        .find(|entry| entry.code == "pairing.confirmed")
        .expect("pairing.confirmed");
    assert_eq!(
        confirmed.controller.as_deref(),
        Some(controller_id.as_str())
    );
    assert!(confirmed.adapter.is_none());

    shutdown(&endpoint, &mut daemon);
    let mut everything = Vec::new();
    for (_, bytes) in scratch.log_files() {
        everything.extend_from_slice(&bytes);
    }
    let text = String::from_utf8_lossy(&everything).into_owned();
    assert!(
        !text.contains(controller::CONTROLLER_NAME) && !text.contains("Pixel"),
        "il nome del telefono non è nel log:\n{text}"
    );
}

// --- adapter di riferimento ------------------------------------------------------

fn reference_adapter(scratch: &Scratch, pid_file: &Path, marker: &str) -> PathBuf {
    let adapter = sibling_binary("totum-reference-adapter");
    let quoted = |path: &Path| {
        let text = path.to_str().expect("percorso UTF-8");
        assert!(
            !text.contains('\''),
            "percorso di prova senza apici: {text}"
        );
        format!("'{text}'")
    };
    scratch.script(
        "adapter.sh",
        &format!(
            "printf '%s\\n' \"$$\" > {}\nexec {} normal {}",
            quoted(pid_file),
            quoted(&adapter),
            marker
        ),
    )
}

/// `adapters.json` schema 1 con il solo adapter di riferimento, scritto a
/// daemon fermo.
fn enable_reference_adapter(scratch: &Scratch, program: &Path) {
    let program = program.to_str().expect("percorso UTF-8");
    let document = format!(
        "{{\"schemaVersion\":1,\"adapters\":[{{\"name\":\"reference\",\"program\":\"{program}\",\"revision\":1}}]}}\n"
    );
    scratch.write_document("adapters.json", document.as_bytes());
}

fn adapter_pid(pid_file: &Path) -> u32 {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Ok(text) = fs::read_to_string(pid_file)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return pid;
        }
        assert!(
            Instant::now() < deadline,
            "identificativo dell'adapter non scritto"
        );
        thread::sleep(POLL);
    }
}

/// Vero se esiste un processo con quell'identificativo il cui comando porta il
/// marcatore: l'identificativo da solo potrebbe essere riusato.
fn process_with(pid: u32, marker: &str) -> bool {
    Command::new("ps")
        .args(["-ax", "-o", "pid=,command="])
        .output()
        .expect("elenco dei processi")
        .stdout
        .split(|byte| *byte == b'\n')
        .any(|line| {
            let line = String::from_utf8_lossy(line);
            let line = line.trim_start();
            line.split_once(' ').is_some_and(|(number, command)| {
                number == pid.to_string() && command.contains(marker)
            })
        })
}

/// Vero se esiste un processo, qualunque sia il suo identificativo, il cui
/// comando porta il marcatore.
fn any_process_with(marker: &str) -> bool {
    String::from_utf8_lossy(
        &Command::new("ps")
            .args(["-ax", "-o", "command="])
            .output()
            .expect("elenco dei processi")
            .stdout,
    )
    .lines()
    .any(|line| line.contains(marker))
}

// --- controller sintetico e client TLS --------------------------------------------

struct Controller {
    der: Vec<u8>,
    key: Vec<u8>,
    spki: [u8; 33],
}

fn controller() -> Controller {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("chiave P-256");
    let mut params = rcgen::CertificateParams::new(Vec::new()).expect("parametri");
    let mut name = rcgen::DistinguishedName::new();
    name.push(rcgen::DnType::CommonName, "Totum Controller");
    params.distinguished_name = name;
    params.is_ca = rcgen::IsCa::NoCa;
    params.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ClientAuth];
    let certificate = params.self_signed(&key).expect("certificato");
    let der = certificate.der().to_vec();
    let spki = compressed_spki(&der);
    Controller {
        der,
        key: key.serialize_der(),
        spki,
    }
}

fn compressed_spki(der: &[u8]) -> [u8; 33] {
    let certificate = ParsedCertificate::from_der(der).expect("DER del controller");
    let spki = certificate.tbs_certificate().subject_public_key_info();
    let point = spki.subject_public_key.raw_bytes();
    assert_eq!(point.len(), 65, "punto P-256 non compresso");
    let mut compressed = [0u8; 33];
    compressed[0] = if point[64] & 1 == 1 { 0x03 } else { 0x02 };
    compressed[1..].copy_from_slice(&point[1..33]);
    compressed
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn controller_id(pair: u8) -> String {
    format!("{pair:02x}").repeat(16)
}

#[derive(Debug)]
struct PinnedHub {
    expected: [u8; 32],
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinnedHub {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let digest: [u8; 32] = Sha256::digest(end_entity.as_ref()).into();
        if digest == self.expected {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::PeerMisbehaved(
            PeerMisbehaved::AttemptedDowngradeToTls12WhenTls13IsSupported,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

type Client = StreamOwned<ClientConnection, TcpStream>;

fn connect(port: u16, pin: [u8; 32], identity: &Controller) -> Client {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("TLS 1.3")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedHub {
            expected: pin,
            algorithms: provider.signature_verification_algorithms,
        }))
        .with_client_auth_cert(
            vec![CertificateDer::from(identity.der.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key.clone())),
        )
        .expect("certificato del client");
    let connection = ClientConnection::new(
        Arc::new(config),
        ServerName::try_from("hub.local").expect("nome"),
    )
    .expect("connessione del client");
    let tcp = channel_loopback::connect(port).expect("connessione al canale");
    tcp.set_read_timeout(Some(Duration::from_secs(10)))
        .expect("scadenza di lettura");
    let mut stream = StreamOwned::new(connection, tcp);
    stream
        .conn
        .complete_io(&mut stream.sock)
        .expect("handshake dal client");
    stream
}

/// Prima consegna: `welcome`, `welcomeAck`, `ackOk`.
fn contact(client: &mut Client) {
    let welcome = read_frame(client).expect("consegna incorniciata");
    let welcome: Value = serde_json::from_slice(&welcome).expect("welcome JSON");
    assert_eq!(welcome["type"], json!("welcome"));
    write_frame(client, br#"{"schemaVersion":1,"type":"welcomeAck"}"#).expect("riscontro");
    let ack = read_frame(client).expect("esito incorniciato");
    let ack: Value = serde_json::from_slice(&ack).expect("ackOk JSON");
    assert_eq!(ack["type"], json!("ackOk"));
}

fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .expect("porta effimera")
        .local_addr()
        .expect("indirizzo")
        .port()
}

/// Avvia il daemon con il canale acceso su una porta effimera e il registro
/// dato, riprovando con una porta nuova se quella scelta è stata occupata.
fn started_with_channel(
    scratch: &Scratch,
    entries: &[(&str, &str, &Controller, &str)],
) -> (Daemon, u16) {
    let grants =
        r#"{"maxClass":"high","destinations":[{"kind":"hub"}],"kinds":["approval","input"]}"#;
    let controllers: Vec<String> = entries
        .iter()
        .map(|(id, name, controller, state)| {
            format!(
                "{{\"id\":\"{id}\",\"name\":\"{name}\",\"state\":\"{state}\",\"revision\":0,\"grants\":{grants},\"publicKey\":\"{}\"}}",
                hex(&controller.spki)
            )
        })
        .collect();
    let registry = format!(
        "{{\"schemaVersion\":3,\"grantRevision\":0,\"controllers\":[{}]}}\n",
        controllers.join(",")
    );
    scratch.write_document(CONTROLLERS_FILE, registry.as_bytes());
    let mut tried = Vec::new();
    let mut last = String::new();
    for _ in 0..5 {
        let mut port = free_port();
        while tried.contains(&port) {
            port = free_port();
        }
        scratch.write_document(
            channel::CHANNEL_FILE,
            format!("{{\"schemaVersion\":1,\"enabled\":true,\"port\":{port}}}\n").as_bytes(),
        );
        tried.push(port);
        let mut daemon = Daemon::spawn(scratch);
        match daemon.attempt_ready() {
            Wait::Ready(_) => return (daemon, port),
            Wait::Exited(detail) => {
                assert!(
                    detail.contains("non aperto"),
                    "avvio non riuscito:\n{detail}"
                );
                last = detail;
            }
        }
    }
    panic!("canale non aperto dopo cinque porte diverse:\n{last}");
}

// --- finestra di pairing dal canale amministrativo ---------------------------------

fn open_window(endpoint: &Path, id: &str) -> PairingOpened {
    let response = exchange(endpoint, &request(id, "openPairing", json!({})))
        .unwrap_or_else(|| panic!("risposta a openPairing {id}"));
    let Body::Admin(AdminMessage::PairingOpened(opened)) = response.body else {
        panic!("atteso un pairingOpened, ricevuto {:?}", response.body);
    };
    opened
}

/// Controller di prova sulla porta del QR; `approve` è l'esito che si attende
/// dalla decisione locale — `confirmed` o `cancelled` —, e il thread termina
/// quando la finestra conclude.
fn controller_on(opened: &PairingOpened, approve: bool) -> thread::JoinHandle<()> {
    let qr = controller::parse_qr(&opened.qr);
    let stream =
        TcpStream::connect(("127.0.0.1", controller::port_of(&qr.addresses[0]))).expect("porta QR");
    let entry = controller::Entry::from_qr(&qr);
    thread::spawn(move || {
        controller::controller(stream, entry, approve);
    })
}

/// Attende il controller in attesa della conferma locale e restituisce la
/// voce `pending` della finestra.
fn wait_pending(endpoint: &Path) -> Value {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let report = pairing_status(endpoint);
        if report["phase"] == json!("awaitingConfirmation") && !report["pending"].is_null() {
            return report["pending"].clone();
        }
        assert!(
            Instant::now() < deadline,
            "nessun controller in attesa della conferma: {report}"
        );
        thread::sleep(POLL);
    }
}

fn wait_phase(endpoint: &Path, expected: PairingPhase) -> Value {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let report = pairing_status(endpoint);
        if report["phase"] == json!(expected) {
            return report;
        }
        assert!(
            Instant::now() < deadline,
            "la finestra non raggiunge {expected:?}: {report}"
        );
        thread::sleep(POLL);
    }
}

fn pairing_status(endpoint: &Path) -> Value {
    let mut stream = connect_admin(endpoint);
    write_frame(
        &mut stream,
        request("d16.pairing.status", "pairingStatus", json!({})).as_bytes(),
    )
    .expect("richiesta scritta");
    let document = read_frame(&mut stream).expect("rapporto incorniciato");
    serde_json::from_slice(&document).expect("pairingStatusReport JSON")
}
