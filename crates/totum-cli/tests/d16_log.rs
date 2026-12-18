//! Prove di processo di `totum log` (D16, AD-058).
//!
//! `totum log` legge il log del daemon dal canale amministrativo quando il
//! daemon risponde e dalla radice di stato, sotto lock, quando è fermo. Le
//! prove avviano il vero `totum-daemon` compilato accanto a `totum`: fanno
//! parte della build del workspace (`cargo test --workspace`). Ogni prova usa
//! una HOME temporanea sotto una base breve in `/tmp` — il percorso di
//! `admin.sock` deve stare entro `sun_path` — e la passa ai processi figli:
//! nessuna prova tocca il profilo reale.
//!
//! Le modifiche applicate a daemon fermo dalla CLI sono scritte nello stesso
//! log come `admin.changed`: le prove verificano che compaiano e che non
//! trasformino uno stop ordinato in un arresto inatteso all'avvio seguente.

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::ffi::c_int;
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use totum_contract::surface_a::LogLevel;
use totum_contract::{AdminMessage, Body, Message, decode};

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const EXIT_PATIENCE: Duration = Duration::from_secs(20);
/// Pazienza di un'attesa su una condizione osservabile: larga, perché la CI
/// su Linux è carica.
const PATIENCE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(20);

const SIGTERM: c_int = 15;

unsafe extern "C" {
    /// Invia un segnale a un processo: la funzione della libreria C del
    /// sistema, stessi numeri dei segnali su macOS e Linux.
    fn kill(pid: c_int, sig: c_int) -> c_int;
}

static NEXT: AtomicU32 = AtomicU32::new(0);

// --- attrezzatura della prova -----------------------------------------------

/// HOME temporanea di una prova, con la radice di stato sotto di essa.
struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-cli-d16");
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
        Scratch { path }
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

    fn log_file(&self) -> PathBuf {
        self.state().join("daemon.log")
    }

    /// Variabili d'ambiente del processo figlio: la HOME della prova, e su
    /// Linux la radice di stato sotto di essa.
    fn environment(&self, command: &mut Command) {
        command.env("HOME", &self.path);
        command.env_remove("XDG_CONFIG_HOME");
        #[cfg(target_os = "linux")]
        command.env("XDG_STATE_HOME", self.path.join("state"));
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_totum"));
        self.environment(&mut command);
        command.args(args).output().expect("totum eseguito")
    }

    /// Nomi delle voci sotto la HOME della prova, a qualunque profondità.
    fn entries(&self) -> Vec<String> {
        fn walk(base: &Path, directory: &Path, names: &mut Vec<String>) {
            let Ok(read) = fs::read_dir(directory) else {
                return;
            };
            for entry in read.flatten() {
                let path = entry.path();
                names.push(
                    path.strip_prefix(base)
                        .expect("dentro la base")
                        .to_string_lossy()
                        .into_owned(),
                );
                if path.is_dir() {
                    walk(base, &path, names);
                }
            }
        }
        let mut names = Vec::new();
        walk(&self.path, &self.path, &mut names);
        names.sort();
        names
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("uscita con codice")
}

fn daemon_binary() -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_totum")).with_file_name("totum-daemon");
    assert!(
        path.is_file(),
        "binario {} assente: esegui `cargo test --workspace` per compilarlo anche il daemon",
        path.display()
    );
    path
}

fn signal(pid: u32, sig: c_int) -> bool {
    let pid = i32::try_from(pid).expect("identificativo di processo");
    // SAFETY: `kill` è una chiamata di sistema; agisce sul processo indicato e
    // non legge né scrive memoria del chiamante.
    unsafe { kill(pid, sig) == 0 }
}

// --- processi ----------------------------------------------------------------

/// Daemon avviato direttamente dalla prova, come figlio: la sua riga di
/// prontezza e il suo codice d'uscita sono leggibili.
struct Running {
    child: Child,
    stderr: PathBuf,
}

impl Running {
    fn spawn(scratch: &Scratch) -> Self {
        let stderr = scratch.path.join(format!(
            "daemon-{}.err",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut command = Command::new(daemon_binary());
        scratch.environment(&mut command);
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(
                File::create(&stderr).expect("log standard error"),
            ))
            .spawn()
            .expect("daemon avviato");
        Running { child, stderr }
    }

    fn log(&self) -> String {
        fs::read_to_string(&self.stderr).unwrap_or_default()
    }

    fn wait_ready(&mut self) -> String {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let log = self.log();
            // La lettura può avvenire a metà scrittura: la riga deve essere completa.
            if let Some(marker) = log.find(" pronto:")
                && log[marker..].contains('\n')
            {
                return log;
            }
            if let Some(status) = self.child.try_wait().expect("stato del figlio") {
                panic!("il daemon è terminato prima della prontezza: {status}\n{log}");
            }
            assert!(
                Instant::now() < deadline,
                "il daemon non è pronto entro {READY_TIMEOUT:?}\n{log}"
            );
            thread::sleep(POLL);
        }
    }

    /// Arresto ordinato con SIGTERM e attesa dell'uscita, che deve essere 0.
    fn terminate(&mut self) -> ExitStatus {
        assert!(signal(self.child.id(), SIGTERM), "SIGTERM al daemon");
        let status = self.wait_exit();
        assert_eq!(
            status.code(),
            Some(0),
            "arresto ordinato: {status}\n{}",
            self.log()
        );
        status
    }

    fn wait_exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + EXIT_PATIENCE;
        loop {
            if let Some(status) = self.child.try_wait().expect("stato del figlio") {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "il daemon non termina entro {EXIT_PATIENCE:?}\n{}",
                self.log()
            );
            thread::sleep(POLL);
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

// --- letture -------------------------------------------------------------------

/// Codici dei record nelle righe di `totum log` in formato testo: l'ora, il
/// fuso, il livello e poi il codice.
fn text_codes(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| line.contains(" UTC "))
        .filter_map(|line| line.split_whitespace().nth(3))
        .map(str::to_owned)
        .collect()
}

/// Il corpo stampato con `--json`, chiuso in un messaggio del contratto e
/// decodificato: la forma è quella di `logRecords` sul filo.
fn json_records(text: &str) -> totum_contract::surface_a::LogRecords {
    let body = text.trim();
    assert!(body.starts_with('{') && body.ends_with('}'), "{text}");
    let inner = &body[1..body.len() - 1];
    let document = format!(
        r#"{{"surface":"admin","version":{{"major":1,"minor":0}},"id":"log.1","correlationId":"log.1","type":"logRecords",{inner}}}"#
    );
    let message: Message = decode(document.as_bytes()).unwrap_or_else(|error| {
        panic!("il corpo non è un logRecords del contratto: {error}: {text}")
    });
    let Body::Admin(AdminMessage::LogRecords(records)) = message.body else {
        panic!("atteso un logRecords");
    };
    records
}

fn record_codes(records: &totum_contract::surface_a::LogRecords) -> Vec<String> {
    records
        .records
        .iter()
        .map(|record| record.code.clone())
        .collect()
}

/// Attende che `totum log` mostri almeno `count` record con il codice dato:
/// il log è scritto da un thread del daemon e una lettura subito dopo un
/// evento può non vederlo.
fn wait_for_code(scratch: &Scratch, expected: &str, count: usize) -> Output {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let output = scratch.run(&["log"]);
        assert_eq!(code(&output), 0, "{}", stderr(&output));
        let found = text_codes(&stdout(&output))
            .iter()
            .filter(|found| found.as_str() == expected)
            .count();
        if found >= count {
            return output;
        }
        assert!(
            Instant::now() < deadline,
            "tempo esaurito in attesa di {count} record {expected} nel log (ne ha {found}):\n{}",
            stdout(&output)
        );
        thread::sleep(POLL);
    }
}

/// Attende che l'adapter del riepilogo stampato da `totum status` si trovi
/// nello stato dato.
fn wait_for_adapter(scratch: &Scratch, state: &str) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let output = scratch.run(&["status"]);
        assert_eq!(code(&output), 0, "{}", stderr(&output));
        let text = stdout(&output);
        if text.contains(&format!("Adapter reference: {state},")) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "tempo esaurito in attesa dell'adapter {state}:\n{text}"
        );
        thread::sleep(POLL);
    }
}

/// `adapters.json` schema 1 con il solo adapter di riferimento e il programma
/// dato, scritto nella radice di prova prima del primo avvio.
fn enable_reference_adapter(scratch: &Scratch, program: &str) {
    let state = scratch.state();
    fs::create_dir_all(&state).expect("radice creata");
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700))
        .expect("protezione della radice");
    let document = format!(
        "{{\"schemaVersion\":1,\"adapters\":[{{\"name\":\"reference\",\"program\":\"{program}\",\"revision\":1}}]}}\n"
    );
    let path = state.join("adapters.json");
    fs::write(&path, document).expect("adapters.json scritto");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
        .expect("protezione del documento");
}

/// Porta libera scelta dal sistema per il canale del controller.
fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .expect("porta effimera")
        .local_addr()
        .expect("indirizzo")
        .port()
}

// --- prove ---------------------------------------------------------------------

/// Un uso non valido esce con 2 prima di toccare lo stato: limiti e livelli
/// fuori contratto, argomenti e opzioni sconosciuti.
#[test]
fn c01_invalid_usage_exits_two_without_touching_state() {
    let scratch = Scratch::new("c01");
    for args in [
        vec!["log", "extra"],
        vec!["log", "--limit"],
        vec!["log", "--limit", "0"],
        vec!["log", "--limit", "501"],
        vec!["log", "--limit", "-1"],
        vec!["log", "--limit", "abc"],
        vec!["log", "--limit", "2.5"],
        vec!["log", "--level"],
        vec!["log", "--level", "debug"],
        vec!["log", "--level", "verbose"],
        vec!["log", "--level", "INFO"],
        vec!["log", "--json", "extra"],
        vec!["log", "--unknown", "x"],
        vec!["log", "--json=1"],
        vec!["log", "extra", "--json"],
    ] {
        let output = scratch.run(&args);
        assert_eq!(code(&output), 2, "argomenti {args:?}: {}", stderr(&output));
        assert!(stdout(&output).is_empty(), "argomenti {args:?}");
        assert!(
            stderr(&output).contains("Uso: totum"),
            "argomenti {args:?}: {}",
            stderr(&output)
        );
    }
    // I due estremi del limite sono ammessi, e `--limit=<n>` è la stessa
    // opzione.
    for args in [
        vec!["log", "--limit", "1"],
        vec!["log", "--limit", "500"],
        vec!["log", "--limit=3", "--level=warn"],
        vec!["log", "--json", "--level", "error"],
    ] {
        let output = scratch.run(&args);
        assert_eq!(code(&output), 0, "argomenti {args:?}: {}", stderr(&output));
    }
    // Nessuno stato è nato sotto la HOME della prova.
    assert!(
        scratch.entries().is_empty(),
        "uso non valido e prima esecuzione non creano stato: {:?}",
        scratch.entries()
    );
}

/// Senza stato il log è vuoto e la lettura non crea nulla: `totum log` esce
/// con 0 e stampa `Nessun record.`; con `--json` il corpo vuoto.
#[test]
fn c02_without_state_the_log_is_empty_and_nothing_is_created() {
    let scratch = Scratch::new("c02");
    let output = scratch.run(&["log"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(stdout(&output).trim(), "Nessun record.");
    assert!(stderr(&output).is_empty(), "{}", stderr(&output));

    let output = scratch.run(&["log", "--json"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(
        stdout(&output).trim(),
        r#"{"records":[],"truncated":false}"#
    );
    assert!(scratch.entries().is_empty(), "{:?}", scratch.entries());
}

/// Con il daemon acceso `totum log` passa dal canale amministrativo; con il
/// daemon fermo legge dalla radice e mostra gli stessi record, compreso
/// l'arresto. Le opzioni rispettano limite e livello, in testo e in JSON.
#[test]
fn c03_log_reads_from_the_running_daemon_and_from_the_root() {
    let scratch = Scratch::new("c03");
    // Un adapter il cui programma manca: la supervisione lo attende con un
    // tentativo fallito alle spalle, e il log conserva dei record `warn`. I
    // tentativi si ripetono con l'attesa crescente, quindi finché il daemon
    // vive il log cresce: le letture confrontano soltanto proprietà che non
    // dipendono da quanti tentativi sono già accaduti.
    enable_reference_adapter(&scratch, "/nonexistent/percorso/dell/adapter");
    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();
    // Il secondo tentativo fallito segue il primo dopo un secondo.
    wait_for_adapter(&scratch, "in attesa di riavvio");
    wait_for_code(&scratch, "adapter.backoff", 2);

    let output = scratch.run(&["log"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let text = stdout(&output);
    let codes = text_codes(&text);
    assert_eq!(
        codes.first().map(String::as_str),
        Some("daemon.started"),
        "{text}"
    );
    assert!(codes.len() >= 2, "{text}");
    assert!(
        codes[1..].iter().all(|code| code == "adapter.backoff"),
        "{text}"
    );
    assert!(
        text.lines().next().is_some_and(|line| {
            line.ends_with(" UTC  info  daemon.started")
                && line.starts_with(|character: char| character.is_ascii_digit())
        }),
        "una riga per record, con l'ora in UTC: {text}"
    );
    assert!(
        text.contains(" UTC  warn  adapter.backoff  adapter=reference\n"),
        "la riga dell'attesa porta il livello e l'identificativo: {text}"
    );
    assert!(
        !text.contains("nonexistent") && !text.contains("percorso"),
        "il programma dell'adapter non è nel log: {text}"
    );
    assert!(!text.contains("Elenco accorciato"), "{text}");

    // `--level warn` lascia i soli record di livello almeno `warn`, e un
    // livello che nessun record ha lascia un elenco vuoto.
    let output = scratch.run(&["log", "--level", "warn"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let codes = text_codes(&stdout(&output));
    assert!(!codes.is_empty());
    assert!(codes.iter().all(|code| code == "adapter.backoff"));
    let output = scratch.run(&["log", "--level", "error"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(stdout(&output).trim(), "Nessun record.");

    // `--limit` conta dal più recente e l'accorciamento è dichiarato.
    let output = scratch.run(&["log", "--limit", "1"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let text = stdout(&output);
    assert_eq!(text_codes(&text), ["adapter.backoff"]);
    assert!(
        text.contains("Elenco accorciato: il log conserva altri record."),
        "{text}"
    );
    let output = scratch.run(&["log", "--limit", "2"]);
    assert_eq!(
        text_codes(&stdout(&output)),
        ["adapter.backoff", "adapter.backoff"]
    );

    // `--json` è il corpo `logRecords` del contratto, con il tempo esatto e
    // i campi facoltativi assenti quando mancano.
    let output = scratch.run(&["log", "--json"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let records = json_records(&stdout(&output));
    assert!(!records.truncated);
    assert!(records.records.len() >= 2);
    let first = &records.records[0];
    assert_eq!(first.code, "daemon.started");
    assert_eq!(first.level, LogLevel::Info);
    assert!(first.timestamp_ms > 0);
    assert!(first.adapter.is_none() && first.controller.is_none());
    let second = &records.records[1];
    assert_eq!(second.code, "adapter.backoff");
    assert_eq!(second.level, LogLevel::Warn);
    assert_eq!(second.adapter.as_deref(), Some("reference"));
    assert!(
        records.records[1..]
            .iter()
            .all(|record| record.level == LogLevel::Warn)
    );
    let text = stdout(&output);
    assert!(text.contains(r#""code":"daemon.started"}"#), "{text}");
    assert!(
        text.contains(r#""level":"warn","code":"adapter.backoff","adapter":"reference"}"#),
        "{text}"
    );
    assert!(text.trim_end().ends_with("\"truncated\":false}"));
    let records = json_records(&stdout(
        &scratch.run(&["log", "--json", "--level", "error"]),
    ));
    assert!(records.records.is_empty() && !records.truncated);
    let records = json_records(&stdout(&scratch.run(&["log", "--json", "--limit", "1"])));
    assert!(records.truncated);
    assert_eq!(record_codes(&records), ["adapter.backoff"]);

    // A daemon fermo il log non cambia più: la stessa lettura passa dalla
    // radice, sotto lock, e il testo, il JSON e il file concordano, con
    // l'arresto ordinato come ultimo record.
    daemon.terminate();
    let output = scratch.run(&["log"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let text = stdout(&output);
    let codes = text_codes(&text);
    assert_eq!(
        codes.last().map(String::as_str),
        Some("daemon.stopped"),
        "{text}"
    );
    assert!(
        codes.contains(&"daemon.stop_requested".to_owned()),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|line| line.ends_with(" info  daemon.stopped")),
        "{text}"
    );
    assert!(!text.contains("Elenco accorciato"), "{text}");
    let records = json_records(&stdout(&scratch.run(&["log", "--json"])));
    assert!(!records.truncated);
    assert_eq!(record_codes(&records), codes);
    let file = fs::read_to_string(scratch.log_file()).expect("log");
    assert_eq!(file.lines().count(), codes.len(), "{text}");
    assert!(
        file.ends_with("\"code\":\"daemon.stopped\"}\n"),
        "l'ultimo record del file è l'arresto: {file}"
    );
    // Nessuna delle letture ha cambiato il file, e con il daemon fermo la
    // lettura è passata dalla radice: nessun daemon risponde.
    assert_eq!(fs::read_to_string(scratch.log_file()).expect("log"), file);
    let status = scratch.run(&["status"]);
    assert_eq!(code(&status), 1, "il daemon è fermo: {}", stdout(&status));
}

/// Una modifica applicata a daemon fermo è scritta nel log come
/// `admin.changed` con il soggetto della modifica, e non trasforma lo stop
/// ordinato in un arresto inatteso all'avvio seguente.
#[test]
fn c04_offline_changes_are_written_to_the_log() {
    let scratch = Scratch::new("c04");
    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();
    daemon.terminate();

    let enabled = scratch.run(&[
        "agents",
        "--enable-adapter",
        "/nonexistent/percorso/dell/adapter",
        "--confirm",
    ]);
    assert_eq!(code(&enabled), 0, "{}", stderr(&enabled));
    // Con l'adapter configurato ma senza programma, l'avvio seguente lascia
    // il log libero di crescere: qui interessa soltanto ciò che la CLI scrive
    // a daemon fermo.
    let removed = scratch.run(&["agents", "disable", "reference"]);
    assert_eq!(code(&removed), 0, "{}", stderr(&removed));
    let port = free_port().to_string();
    let channel = scratch.run(&["channel", "enable", "--confirm", "--port", &port]);
    assert_eq!(code(&channel), 0, "{}", stderr(&channel));
    let local = scratch.run(&["controllers", "local-test", "enable", "--confirm"]);
    assert_eq!(code(&local), 0, "{}", stderr(&local));
    let policy = scratch.run(&[
        "policy",
        "--minimum",
        "approval",
        "--class",
        "low",
        "--confirm",
    ]);
    assert_eq!(code(&policy), 0, "{}", stderr(&policy));

    let output = scratch.run(&["log"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let text = stdout(&output);
    let codes = text_codes(&text);
    assert_eq!(
        codes,
        [
            "daemon.started",
            "daemon.stop_requested",
            "daemon.stopped",
            "admin.changed",
            "admin.changed",
            "admin.changed",
            "admin.changed",
            "admin.changed",
        ],
        "{text}"
    );
    let changes: Vec<&str> = text
        .lines()
        .filter(|line| line.contains("  admin.changed"))
        .collect();
    assert_eq!(changes.len(), 5, "{text}");
    assert!(
        changes[0].ends_with(" info  admin.changed  adapter=reference"),
        "l'abilitazione: {}",
        changes[0]
    );
    assert!(
        changes[1].ends_with(" info  admin.changed  adapter=reference"),
        "la rimozione: {}",
        changes[1]
    );
    assert!(
        changes[2].ends_with(" info  admin.changed"),
        "il canale non ha soggetto: {}",
        changes[2]
    );
    assert!(
        changes[3].ends_with(" info  admin.changed  controller=local-test"),
        "{}",
        changes[3]
    );
    assert!(
        changes[4].ends_with(" info  admin.changed"),
        "la policy non ha soggetto: {}",
        changes[4]
    );
    assert!(
        !text.contains("nonexistent") && !text.contains(&port),
        "né il programma né la porta sono nel log: {text}"
    );
    // Le modifiche identiche non lasciano traccia, come non pubblicano eventi.
    let again = scratch.run(&[
        "policy",
        "--minimum",
        "approval",
        "--class",
        "low",
        "--confirm",
    ]);
    assert_eq!(code(&again), 0, "{}", stderr(&again));
    assert_eq!(text_codes(&stdout(&scratch.run(&["log"]))), codes);

    // Una modifica richiesta con il daemon in esecuzione resta rifiutata, e
    // il log non cambia.
    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();
    let refused = scratch.run(&["agents", "disable", "reference"]);
    assert_eq!(code(&refused), 1, "{}", stderr(&refused));
    assert!(stderr(&refused).contains("il daemon è in esecuzione?"));
    let output = scratch.run(&["log"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let codes = text_codes(&stdout(&output));
    assert_eq!(codes.len(), 10, "{:?}", codes);
    assert!(
        !codes.iter().any(|code| code == "daemon.unclean_stop"),
        "una modifica a daemon fermo non è un arresto inatteso: {codes:?}"
    );
    // Con il canale acceso l'avvio dichiara il listener nel log, subito dopo
    // `daemon.started`: ogni esecuzione comincia con quel record.
    assert_eq!(
        codes[8..],
        ["daemon.started", "channel.listening"],
        "{codes:?}"
    );
    // La revoca a daemon fermo è scritta come la revoca dal vivo.
    daemon.terminate();
    let revoked = scratch.run(&["controllers", "revoke", "local-test"]);
    assert_eq!(code(&revoked), 0, "{}", stderr(&revoked));
    let output = scratch.run(&["log"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let codes = text_codes(&stdout(&output));
    assert_eq!(codes.last().map(String::as_str), Some("controller.revoked"));
    assert!(
        stdout(&output)
            .lines()
            .any(|line| line.ends_with(" info  controller.revoked  controller=local-test")),
        "{}",
        stdout(&output)
    );
}

/// Quando il daemon gira senza log — un oggetto estraneo occupa il nome
/// riservato — `totum log` esce con 1 e dice che il log non è disponibile.
#[test]
fn c05_a_daemon_without_a_log_makes_totum_log_exit_one() {
    let scratch = Scratch::new("c05");
    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();
    daemon.terminate();
    fs::remove_file(scratch.log_file()).expect("log rimosso");
    fs::create_dir(scratch.log_file()).expect("oggetto estraneo");

    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();
    let output = scratch.run(&["log"]);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    assert!(stdout(&output).is_empty());
    assert!(
        stderr(&output).contains("log non disponibile (logUnavailable)"),
        "{}",
        stderr(&output)
    );
    assert!(
        daemon.log().contains("log non disponibile"),
        "il daemon dichiara il log mancante:\n{}",
        daemon.log()
    );
    daemon.terminate();
    // A daemon fermo l'oggetto estraneo rende la lettura impossibile: uscita 1.
    let output = scratch.run(&["log"]);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    assert!(
        scratch.log_file().is_dir(),
        "l'oggetto estraneo non è toccato"
    );
}
