//! Prove di processo D15: arresto ordinato del daemon (AD-051).
//!
//! Ogni prova avvia il binario reale `totum-daemon` con una HOME temporanea
//! sotto `/tmp` — il percorso di `admin.sock` deve stare entro `sun_path` — e
//! lo ferma con il messaggio `shutdown` del canale amministrativo oppure con un
//! segnale. Verifica la risposta `shutdownAccepted`, l'uscita con 0, le righe
//! di inizio e di fine su standard error, l'assenza di `admin.sock` e della sua
//! evidenza e il riavvio senza recupero del residuo.
//!
//! Nessuna attesa misura un esito: ogni attesa ha una scadenza e osserva una
//! condizione — una riga sul log, un riepilogo dell'hub, la fine di un processo
//! o la chiusura di una connessione. Nessun profilo reale è toccato e nessuna
//! prova usa `sudo`, account o script di CI.
//!
//! Le prove con l'adapter di riferimento richiedono anche
//! `totum-reference-adapter` compilato accanto al daemon
//! (`cargo build --workspace`), come quelle di M2.3.

#![cfg(any(target_os = "macos", target_os = "linux"))]

#[path = "support/channel_loopback.rs"]
mod channel_loopback;

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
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
use totum_contract::surface_a::ShutdownAccepted;
use totum_contract::{AdminMessage, Body, CorrelationId, Message, MessageType, decode, encode};
use totum_daemon::admin::{self, AdminError, EVIDENCE_FILE, SOCKET_FILE};
use totum_daemon::channel::{self, cert::HUB_CERT_FILE};
use totum_daemon::controller_registry::CONTROLLERS_FILE;
use totum_daemon::shutdown::DEADLINE;
use x509_cert::Certificate as ParsedCertificate;
use x509_cert::der::Decode;

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const EXIT_PATIENCE: Duration = Duration::from_secs(20);
/// Pazienza di un'attesa su una condizione osservabile.
const PATIENCE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(20);
/// Attesa perché una connessione aperta venga accettata dal daemon: il suo
/// ciclo di accettazione riprende almeno ogni 50 millisecondi. Non misura
/// l'esito di alcuna prova: prepara la condizione iniziale.
const ACCEPTED: Duration = Duration::from_millis(300);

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
        let base = Path::new("/tmp/totum-d15");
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
        self.state().join(SOCKET_FILE)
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

/// Marcatore univoco della prova nella riga di comando dell'adapter.
fn marker(label: &str) -> String {
    format!(
        "d15-{label}-marker-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// Programma dell'adapter di riferimento che, prima di eseguirsi, scrive il
/// proprio identificativo di processo e porta un marcatore nella riga di
/// comando: sono i due modi con cui la prova accerta se il processo è vivo.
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
/// daemon fermo come farebbe l'amministrazione locale.
fn enable_reference_adapter(scratch: &Scratch, program: &Path) {
    let program = program.to_str().expect("percorso UTF-8");
    let document = format!(
        "{{\"schemaVersion\":1,\"adapters\":[{{\"name\":\"reference\",\"program\":\"{program}\",\"revision\":1}}]}}\n"
    );
    scratch.write_document("adapters.json", document.as_bytes());
}

/// Vero se esiste un processo con quell'identificativo il cui comando porta il
/// marcatore: l'identificativo da solo potrebbe essere stato riusato.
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

fn adapter_pid(pid_file: &Path) -> u32 {
    fs::read_to_string(pid_file)
        .expect("identificativo dell'adapter scritto")
        .trim()
        .parse()
        .expect("identificativo di processo")
}

fn send_signal(pid: u32, signal: rustix::process::Signal) {
    rustix::process::kill_process(
        rustix::process::Pid::from_raw(i32::try_from(pid).expect("PID valido"))
            .expect("PID valido"),
        signal,
    )
    .expect("segnale inviato");
}

/// Esito dell'attesa della prontezza: il log con la riga dichiarata, oppure
/// il motivo dell'uscita.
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
    /// dell'uscita al chiamante, che decide se riprovare.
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
            std::thread::sleep(POLL);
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
            std::thread::sleep(POLL);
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

    /// Fine della prova: un daemon ancora vivo è terminato con `SIGKILL`.
    fn stop(mut self) -> ExitStatus {
        if self.exited().is_none() {
            let _ = self.child.kill();
        }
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

// --- canale amministrativo ---------------------------------------------------

/// Richiesta amministrativa senza corpo, come documento JSON.
fn request(id: &str, kind: &str) -> String {
    format!(
        r#"{{"surface":"admin","version":{{"major":1,"minor":0}},"id":"{id}","type":"{kind}"}}"#
    )
}

/// Apre una connessione al canale, con una scadenza di lettura.
fn connect_admin(endpoint: &Path) -> UnixStream {
    let stream = UnixStream::connect(endpoint).expect("connessione ad admin.sock");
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

/// `statusReport` del daemon, come documento JSON.
fn status_report(endpoint: &Path) -> Value {
    let mut stream = connect_admin(endpoint);
    write_frame(&mut stream, request("d15.status", "getStatus").as_bytes())
        .expect("richiesta scritta");
    let document = read_frame(&mut stream).expect("rapporto incorniciato");
    let report: Value = serde_json::from_slice(&document).expect("rapporto JSON");
    assert_eq!(report["type"], json!("statusReport"), "{report}");
    report
}

/// Riepilogo `hub` del daemon residente, finché `done` non è soddisfatto;
/// ogni riepilogo letto passa anche a `seen`.
fn wait_for_hub(
    endpoint: &Path,
    what: &str,
    mut seen: impl FnMut(&Value),
    done: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let report = status_report(endpoint);
        let hub = report
            .get("hub")
            .unwrap_or_else(|| panic!("il daemon residente riporta `hub`: {report}"))
            .clone();
        seen(&hub);
        if done(&hub) {
            return hub;
        }
        assert!(
            Instant::now() < deadline,
            "tempo esaurito in attesa di: {what}; ultimo riepilogo: {hub}"
        );
        std::thread::sleep(POLL);
    }
}

fn adapter_of(hub: &Value) -> &Value {
    let adapters = hub["adapters"].as_array().expect("adapters");
    assert_eq!(adapters.len(), 1, "un solo adapter configurato: {hub}");
    assert_eq!(adapters[0]["name"], json!("reference"), "{hub}");
    &adapters[0]
}

fn assert_shutdown_accepted(response: &Message, id: &str) {
    assert_eq!(
        response.envelope.message_type,
        MessageType::ShutdownAccepted
    );
    assert_eq!(
        response.envelope.message_type.wire_name(),
        "shutdownAccepted"
    );
    assert_eq!(
        response
            .envelope
            .correlation_id
            .as_ref()
            .map(CorrelationId::as_str),
        Some(id),
        "la risposta porta la correlazione della richiesta"
    );
    assert_eq!(
        response.body,
        Body::Admin(AdminMessage::ShutdownAccepted(ShutdownAccepted {}))
    );
    // Nessun campo oltre all'envelope e alla correlazione.
    let encoded = encode(response).expect("risposta codificabile");
    let fields: Value = serde_json::from_str(&encoded).expect("risposta JSON");
    assert_eq!(
        fields
            .as_object()
            .expect("oggetto")
            .keys()
            .collect::<Vec<_>>(),
        ["correlationId", "id", "surface", "type", "version"]
    );
}

/// Verifiche comuni a ogni arresto ordinato dopo la prontezza: uscita 0, riga
/// di avvio con la sorgente dopo la prontezza e riga finale, nessun passo
/// fallito, `admin.sock` ed evidenza assenti.
fn assert_orderly(status: ExitStatus, stderr: &str, source: &str) {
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
    assert!(
        stderr[requested..].starts_with(&format!("{REQUESTED}{source})\n")),
        "la sorgente è {source}:\n{stderr}"
    );
    let completed = stderr
        .find(COMPLETED)
        .unwrap_or_else(|| panic!("riga finale assente:\n{stderr}"));
    assert!(
        ready < requested && requested < completed,
        "avvio dell'arresto fra prontezza e riga finale:\n{stderr}"
    );
    assert!(
        !stderr.contains(" fallito: ")
            && !stderr[completed + COMPLETED.len()..].contains("arresto"),
        "nessun passo fallito e nessuna scadenza:\n{stderr}"
    );
    assert!(
        stderr
            .lines()
            .filter(|line| line.contains("arresto ordinato richiesto"))
            .count()
            == 1,
        "una sola riga di avvio, qualunque sia il numero di richieste:\n{stderr}"
    );
}

/// Un secondo daemon sulla stessa radice parte e diventa pronto senza
/// recupero del residuo: restituisce il daemon ancora in esecuzione, avviato
/// e atteso da `start`.
fn restarted(scratch: &Scratch, start: impl FnOnce(&Scratch) -> Daemon) -> Daemon {
    let state = scratch.state();
    assert!(
        fs::symlink_metadata(state.join(SOCKET_FILE)).is_err(),
        "admin.sock non resta nel filesystem"
    );
    assert!(
        fs::symlink_metadata(state.join(EVIDENCE_FILE)).is_err(),
        "l'evidenza non resta nel filesystem"
    );
    assert!(
        matches!(
            admin::query_status(&scratch.endpoint()),
            Err(AdminError::EndpointAbsent { .. })
        ),
        "dopo l'arresto l'endpoint non risponde"
    );
    let second = start(scratch);
    let log = second.stderr();
    assert!(
        !log.contains("residuo rimosso"),
        "nessun recupero del residuo dopo un arresto ordinato:\n{log}"
    );
    admin::query_status(&scratch.endpoint()).expect("il secondo daemon risponde");
    second
}

/// Un secondo daemon sulla stessa radice, senza il canale acceso, parte e
/// diventa pronto; restituisce il daemon ancora in esecuzione.
fn restart_without_residue(scratch: &Scratch) -> Daemon {
    restarted(scratch, |scratch| {
        let mut second = Daemon::spawn(scratch);
        second.wait_ready();
        second
    })
}

/// Come [`restart_without_residue`], con il canale acceso sulla porta `port`:
/// il secondo daemon riparte con la configurazione lasciata dal primo e, se
/// quella porta non si apre, con una porta nuova come
/// [`started_with_channel`].
fn restart_with_channel(scratch: &Scratch, port: u16) -> Daemon {
    restarted(scratch, |scratch| {
        started_on_a_channel_port(scratch, Some(port)).0
    })
}

// --- prove -------------------------------------------------------------------

/// `shutdown` dal canale: risposta `shutdownAccepted` con la correlazione,
/// uscita 0, righe di inizio e di fine, endpoint ed evidenza assenti, riavvio
/// senza recupero. Una richiesta fuori contratto non è servita; un secondo
/// `shutdown` su una connessione già accettata riceve ancora la risposta mentre
/// l'arresto è in corso.
#[test]
fn s01_shutdown_from_the_admin_channel_stops_the_daemon_in_order() {
    let scratch = Scratch::new("s01");
    let endpoint = scratch.endpoint();
    let mut daemon = Daemon::spawn(&scratch);
    daemon.wait_ready();

    // Un campo sconosciuto o una correlazione vietata non sono il `shutdown`
    // del contratto: la connessione si chiude senza risposta, l'arresto non
    // parte e il daemon resta in servizio.
    for document in [
        r#"{"surface":"admin","version":{"major":1,"minor":0},"id":"d15.s01.extra","type":"shutdown","force":true}"#.to_owned(),
        r#"{"surface":"admin","version":{"major":1,"minor":0},"id":"d15.s01.correlated","correlationId":"other","type":"shutdown"}"#.to_owned(),
    ] {
        assert!(
            exchange(&endpoint, &document).is_none(),
            "nessuna risposta a una richiesta fuori contratto: {document}"
        );
    }
    assert_eq!(status_report(&endpoint)["type"], json!("statusReport"));
    assert!(
        !daemon.stderr().contains("arresto ordinato"),
        "una richiesta rifiutata non avvia l'arresto:\n{}",
        daemon.stderr()
    );

    // Due connessioni aperte e accettate prima dell'arresto: la seconda
    // riceve la risposta anche se la richiesta arriva a arresto in corso.
    let mut held = connect_admin(&endpoint);
    std::thread::sleep(ACCEPTED);

    let began = Instant::now();
    let response =
        exchange(&endpoint, &request("d15.s01", "shutdown")).expect("risposta shutdownAccepted");
    assert_shutdown_accepted(&response, "d15.s01");

    // Arresto in corso: una connessione già accettata riceve ancora la
    // risposta, con la propria correlazione.
    write_frame(&mut held, request("d15.s01.again", "shutdown").as_bytes())
        .expect("secondo shutdown scritto durante l'arresto");
    let frame = read_frame(&mut held).expect("risposta al secondo shutdown");
    assert_shutdown_accepted(
        &decode(&frame).expect("risposta decodificabile"),
        "d15.s01.again",
    );

    let status = daemon.wait_exit();
    assert!(
        began.elapsed() < DEADLINE,
        "l'arresto è completato entro la scadenza: {:?}",
        began.elapsed()
    );
    assert_orderly(status, &daemon.stderr(), "canale amministrativo");

    // Il client di libreria ottiene la stessa risposta e ferma il secondo
    // daemon.
    let mut second = restart_without_residue(&scratch);
    admin::request_shutdown(&endpoint).expect("shutdownAccepted al client di libreria");
    assert_orderly(
        second.wait_exit(),
        &second.stderr(),
        "canale amministrativo",
    );
}

/// SIGTERM: stesse verifiche, con la sorgente corretta nella riga di avvio.
#[test]
fn s02_sigterm_stops_the_daemon_in_order() {
    let scratch = Scratch::new("s02");
    let mut daemon = Daemon::spawn(&scratch);
    daemon.wait_ready();
    assert!(!daemon.stderr().contains("arresto"), "{}", daemon.stderr());

    let began = Instant::now();
    daemon.signal(rustix::process::Signal::TERM);
    let status = daemon.wait_exit();
    assert!(began.elapsed() < DEADLINE, "{:?}", began.elapsed());
    assert_orderly(status, &daemon.stderr(), "SIGTERM");

    let mut second = restart_without_residue(&scratch);
    second.signal(rustix::process::Signal::TERM);
    let status = second.wait_exit();
    assert_orderly(status, &second.stderr(), "SIGTERM");
}

/// SIGINT: stesse verifiche, con la sorgente corretta nella riga di avvio.
#[test]
fn s03_sigint_stops_the_daemon_in_order() {
    let scratch = Scratch::new("s03");
    let mut daemon = Daemon::spawn(&scratch);
    daemon.wait_ready();

    daemon.signal(rustix::process::Signal::INT);
    let status = daemon.wait_exit();
    assert_orderly(status, &daemon.stderr(), "SIGINT");

    let mut second = restart_without_residue(&scratch);
    second.signal(rustix::process::Signal::INT);
    let status = second.wait_exit();
    assert_orderly(status, &second.stderr(), "SIGINT");
}

/// SIGHUP ha la sua sorgente nella riga di avvio.
#[test]
fn s03b_sighup_stops_the_daemon_in_order() {
    let scratch = Scratch::new("s03b");
    let mut daemon = Daemon::spawn(&scratch);
    daemon.wait_ready();

    daemon.signal(rustix::process::Signal::HUP);
    let status = daemon.wait_exit();
    assert_orderly(status, &daemon.stderr(), "SIGHUP");

    let second = restart_without_residue(&scratch);
    second.stop();
}

/// Adapter di riferimento abilitato: un adapter figlio non eredita la maschera
/// bloccata — un SIGTERM lo termina e l'hub ne avvia una generazione nuova — e
/// dopo l'arresto ordinato nessun processo dell'adapter è ancora vivo.
#[test]
fn s04_the_adapter_child_does_not_inherit_the_mask_and_is_stopped() {
    let scratch = Scratch::new("s04");
    let pid_file = scratch.file("adapter.pid");
    let marker = marker("s04");
    enable_reference_adapter(&scratch, &reference_adapter(&scratch, &pid_file, &marker));
    let endpoint = scratch.endpoint();

    let mut daemon = Daemon::spawn(&scratch);
    daemon.wait_ready();
    let ready = |hub: &Value| adapter_of(hub)["state"] == json!("ready");
    let hub = wait_for_hub(
        &endpoint,
        "the reference adapter to be ready",
        |_| {},
        |hub| ready(hub) && adapter_of(hub)["generation"] == json!(1),
    );
    assert_eq!(hub["state"], json!("running"), "{hub}");
    let first = adapter_pid(&pid_file);
    assert!(
        process_with(first, &marker),
        "la prima generazione dell'adapter è viva"
    );

    // L'adapter riceve SIGTERM come qualunque processo dell'account: se
    // ereditasse la maschera bloccata del daemon il segnale resterebbe in
    // attesa, il processo resterebbe vivo e la generazione non cambierebbe.
    send_signal(first, rustix::process::Signal::TERM);
    let hub = wait_for_hub(
        &endpoint,
        "a SIGTERM on the adapter to end its generation",
        |_| {},
        |hub| {
            ready(hub)
                && adapter_of(hub)["generation"]
                    .as_u64()
                    .is_some_and(|generation| generation >= 2)
        },
    );
    assert!(
        !process_with(first, &marker),
        "la generazione terminata da SIGTERM non è più viva: {hub}"
    );
    let current = adapter_pid(&pid_file);
    assert_ne!(current, first, "la generazione nuova è un processo nuovo");
    assert!(process_with(current, &marker));

    admin::request_shutdown(&endpoint).expect("shutdownAccepted");
    let status = daemon.wait_exit();
    assert_orderly(status, &daemon.stderr(), "canale amministrativo");
    assert!(
        !any_process_with(&marker),
        "dopo l'arresto ordinato nessun processo dell'adapter è vivo"
    );
    let second = restart_without_residue(&scratch);
    second.stop();
}

/// Journal: dopo l'arresto ordinato il daemon riparte senza la riga di
/// ripristino del motore redb; il controllo negativo è un `SIGKILL`, dopo il
/// quale il ripristino è dichiarato.
#[test]
fn s05_an_orderly_shutdown_closes_the_journal_without_a_repair() {
    let scratch = Scratch::new("s05");
    let pid_file = scratch.file("adapter.pid");
    let marker = marker("s05");
    enable_reference_adapter(&scratch, &reference_adapter(&scratch, &pid_file, &marker));
    let endpoint = scratch.endpoint();

    let mut daemon = Daemon::spawn(&scratch);
    daemon.wait_ready();
    wait_for_hub(
        &endpoint,
        "the reference adapter to be ready",
        |_| {},
        |hub| adapter_of(hub)["state"] == json!("ready"),
    );
    admin::request_shutdown(&endpoint).expect("shutdownAccepted");
    assert_orderly(
        daemon.wait_exit(),
        &daemon.stderr(),
        "canale amministrativo",
    );
    assert!(
        !any_process_with(&marker),
        "l'adapter è fermato dall'arresto"
    );

    // Il journal è stato chiuso dal thread dell'hub: la riapertura è pulita.
    let mut second = Daemon::spawn(&scratch);
    let log = second.wait_ready();
    assert!(
        !log.contains("ripristino del motore"),
        "nessun ripristino dopo un arresto ordinato:\n{log}"
    );

    // Controllo negativo: dopo un arresto non ordinato il motore si ripristina.
    let killed = second.kill();
    assert_eq!(killed.signal(), Some(9), "arresto non ordinato: {killed}");
    let mut third = Daemon::spawn(&scratch);
    let log = third.wait_ready();
    assert!(
        log.contains("ripristino del motore"),
        "dopo un SIGKILL il ripristino del motore è dichiarato:\n{log}"
    );
    third.signal(rustix::process::Signal::TERM);
    assert_orderly(third.wait_exit(), &third.stderr(), "SIGTERM");
    assert!(!any_process_with(&marker), "nessun adapter resta vivo");
}

// --- canale TLS ---------------------------------------------------------------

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

type Client = StreamOwned<ClientConnection, std::net::TcpStream>;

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

/// Porta effimera scelta dal sistema, diversa da quelle già provate: un
/// tentativo con una porta «nuova» non ripete una che ha già rifiutato.
fn fresh_port(tried: &[u16]) -> u16 {
    loop {
        let port = free_port();
        if !tried.contains(&port) {
            return port;
        }
    }
}

/// `channel.json` con il canale acceso sulla porta indicata.
fn channel_document(port: u16) -> Vec<u8> {
    format!("{{\"schemaVersion\":1,\"enabled\":true,\"port\":{port}}}\n").into_bytes()
}

/// Avvia il daemon con il registro e il canale acceso.
fn started_with_channel(scratch: &Scratch, controller: &Controller) -> (Daemon, u16) {
    let grants =
        r#"{"maxClass":"high","destinations":[{"kind":"hub"}],"kinds":["approval","input"]}"#;
    let registry = format!(
        "{{\"schemaVersion\":3,\"grantRevision\":0,\"controllers\":[{{\"id\":\"{}\",\"name\":\"Telefono\",\"state\":\"active\",\"revision\":0,\"grants\":{grants},\"publicKey\":\"{}\"}}]}}\n",
        "aa".repeat(16),
        hex(&controller.spki)
    );
    scratch.write_document(CONTROLLERS_FILE, registry.as_bytes());
    started_on_a_channel_port(scratch, None)
}

/// Avvia il daemon con il canale acceso, ne attende la prontezza e restituisce
/// la porta effettiva. Senza `current` ogni tentativo sceglie una porta nuova
/// e la scrive in `channel.json`; con `current` il primo tentativo usa la
/// porta già scritta — alla riapertura è quella lasciata dal daemon
/// precedente — e soltanto dopo un rifiuto ne viene scritta una nuova.
///
/// Si riprova — al massimo cinque volte, mai con una porta già provata —
/// soltanto quando l'avvio fallisce con la diagnosi di un ascolto non aperto:
/// una porta occupata da un'altra istanza fra la scelta e il bind, oppure
/// quella della connessione che il daemon precedente ha chiuso per primo e
/// che su Linux resta in `FIN_WAIT_2` finché l'altro capo non chiude. Ogni
/// altro rifiuto è un guasto.
fn started_on_a_channel_port(scratch: &Scratch, current: Option<u16>) -> (Daemon, u16) {
    let mut tried = Vec::new();
    let mut last = String::new();
    for attempt in 0..5 {
        let port = match current {
            Some(port) if attempt == 0 => port,
            _ => {
                let port = fresh_port(&tried);
                scratch.write_document(channel::CHANNEL_FILE, channel_document(port).as_slice());
                port
            }
        };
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

/// Un `shutdown` durante una connessione del canale TLS acceso chiude la
/// connessione e il processo esce con 0.
#[test]
fn s06_shutdown_closes_an_open_channel_connection() {
    let scratch = Scratch::new("s06");
    let endpoint = scratch.endpoint();
    let phone = controller();
    let (mut daemon, port) = started_with_channel(&scratch, &phone);
    let mut client = connect(port, scratch.hub_pin(), &phone);
    contact(&mut client);

    let response =
        exchange(&endpoint, &request("d15.s06", "shutdown")).expect("risposta shutdownAccepted");
    assert_shutdown_accepted(&response, "d15.s06");

    // La connessione TLS si chiude: fine dei dati o errore di trasporto, mai
    // una scadenza di lettura.
    let began = Instant::now();
    let mut rest = Vec::new();
    match client.read_to_end(&mut rest) {
        Ok(_) => {}
        Err(error) => assert!(
            !matches!(
                error.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ),
            "la connessione TLS non è rimasta aperta: {error}"
        ),
    }
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "la chiusura segue subito l'arresto: {:?}",
        began.elapsed()
    );
    assert!(
        rest.is_empty(),
        "nessun byte applicativo oltre la risposta del canale: {rest:?}"
    );

    let status = daemon.wait_exit();
    assert_orderly(status, &daemon.stderr(), "canale amministrativo");
    assert!(
        channel_loopback::connect(port).is_err(),
        "dopo l'uscita il canale non è più in ascolto"
    );
    // Il client di prova tiene ancora aperta la propria estremità della
    // connessione chiusa dal daemon: su Linux la porta resta occupata e il
    // riavvio passa a una nuova.
    let second = restart_with_channel(&scratch, port);
    second.stop();
}

/// Un secondo segnale ricevuto durante l'arresto termina subito con codice 1.
#[test]
fn s07_a_second_signal_during_the_shutdown_exits_with_one() {
    let scratch = Scratch::new("s07");
    let endpoint = scratch.endpoint();
    let mut daemon = Daemon::spawn(&scratch);
    daemon.wait_ready();

    // Una connessione accettata con un frame incompleto trattiene l'arresto
    // ordinato — le connessioni in corso concludono entro il limite dello
    // scambio — così il secondo segnale arriva certamente durante l'arresto.
    let mut stalled = connect_admin(&endpoint);
    stalled.write_all(&[0, 0, 0]).expect("prefisso incompleto");
    std::thread::sleep(ACCEPTED);

    let began = Instant::now();
    daemon.signal(rustix::process::Signal::TERM);
    // Il primo segnale è letto quando l'arresto risulta richiesto: un secondo
    // segnale inviato prima sarebbe fuso con il primo, che è ancora in attesa.
    let deadline = Instant::now() + EXIT_PATIENCE;
    while !daemon.stderr().contains(REQUESTED) {
        assert!(
            daemon.exited().is_none(),
            "l'arresto è trattenuto dalla connessione in corso:\n{}",
            daemon.stderr()
        );
        assert!(
            Instant::now() < deadline,
            "il primo segnale non avvia l'arresto:\n{}",
            daemon.stderr()
        );
        std::thread::sleep(POLL);
    }
    daemon.signal(rustix::process::Signal::TERM);
    let status = daemon.wait_exit();
    assert!(
        began.elapsed() < Duration::from_secs(3),
        "il secondo segnale non attende la fine della sequenza: {:?}",
        began.elapsed()
    );
    assert_eq!(status.code(), Some(1), "uscita con 1:\n{}", daemon.stderr());
    let stderr = daemon.stderr();
    assert!(
        stderr.contains(&format!("{REQUESTED}SIGTERM)\n")),
        "il primo segnale ha avviato l'arresto:\n{stderr}"
    );
    assert!(
        stderr.contains("secondo segnale di arresto ricevuto durante l'arresto ordinato"),
        "il secondo segnale è dichiarato:\n{stderr}"
    );
    assert!(
        !stderr.contains(COMPLETED),
        "l'arresto non risulta completato:\n{stderr}"
    );
    drop(stalled);

    // L'uscita immediata non ha completato la sequenza: come dopo un arresto
    // non ordinato, il residuo è recuperato dal riavvio.
    let mut second = Daemon::spawn(&scratch);
    let log = second.wait_ready();
    assert!(
        log.contains("residuo rimosso"),
        "il residuo dell'uscita immediata è recuperato:\n{log}"
    );
    second.signal(rustix::process::Signal::TERM);
    assert_orderly(second.wait_exit(), &second.stderr(), "SIGTERM");
}

/// Un SIGTERM ricevuto durante l'avvio porta a un'uscita ordinata con codice 0
/// senza dichiarare la prontezza.
#[test]
fn s08_a_signal_during_startup_exits_in_order_without_readiness() {
    for attempt in 0..3 {
        let scratch = Scratch::new(&format!("s08-{attempt}"));
        let state = scratch.state();
        let mut daemon = Daemon::spawn(&scratch);
        // La prima esecuzione crea l'archivio delle chiavi prima di journal,
        // endpoint e hub: da lì alla prontezza restano scritture sincronizzate.
        let deadline = Instant::now() + READY_TIMEOUT;
        while !state.join("keys.json").exists() {
            if let Some(status) = daemon.exited() {
                panic!(
                    "daemon terminato prima del segnale: {status}\n{}",
                    daemon.stderr()
                );
            }
            assert!(
                Instant::now() < deadline,
                "l'avvio non produce lo stato entro {READY_TIMEOUT:?}:\n{}",
                daemon.stderr()
            );
        }
        daemon.signal(rustix::process::Signal::TERM);
        let status = daemon.wait_exit();
        let stderr = daemon.stderr();
        if stderr.contains(" pronto:") {
            // Il segnale è arrivato dopo la prontezza: questo tentativo non
            // dimostra nulla e la prova riprova su uno stato nuovo.
            assert_eq!(status.code(), Some(0), "{stderr}");
            eprintln!("s08: segnale arrivato dopo la prontezza, nuovo tentativo");
            continue;
        }
        assert_eq!(status.code(), Some(0), "uscita ordinata:\n{stderr}");
        assert!(
            stderr.contains(&format!("{REQUESTED}SIGTERM)\n")) && stderr.contains(COMPLETED),
            "righe di avvio e di fine:\n{stderr}"
        );
        let requested = stderr.find(REQUESTED).expect("riga di avvio");
        let completed = stderr.find(COMPLETED).expect("riga finale");
        assert!(
            requested < completed && !stderr[completed + COMPLETED.len()..].contains("arresto"),
            "nessun passo fallito:\n{stderr}"
        );
        assert!(
            fs::symlink_metadata(scratch.endpoint()).is_err(),
            "l'endpoint creato dall'avvio è stato rilasciato:\n{stderr}"
        );
        assert!(
            fs::symlink_metadata(state.join(EVIDENCE_FILE)).is_err(),
            "l'evidenza creata dall'avvio è stata rilasciata:\n{stderr}"
        );
        return;
    }
    panic!("s08: il segnale è sempre arrivato dopo la prontezza");
}

/// Una voce diversa al posto di `admin.sock` non viene toccata: l'arresto
/// ordinato lo dichiara, non è un errore d'uscita e il processo esce con 0.
#[test]
fn s09_a_foreign_entry_in_place_of_the_socket_is_left_untouched() {
    let scratch = Scratch::new("s09");
    let state = scratch.state();
    let mut daemon = Daemon::spawn(&scratch);
    daemon.wait_ready();

    // Il nome dell'endpoint viene occupato da un socket di prova: quello del
    // daemon, ancora in ascolto sul proprio descrittore, perde il nome.
    let other = state.join("other.sock");
    let listener = std::os::unix::net::UnixListener::bind(&other).expect("socket di prova");
    fs::set_permissions(&other, fs::Permissions::from_mode(0o600)).expect("modalità 0600");
    let foreign = fs::symlink_metadata(&other).expect("voce di prova").ino();
    drop(listener);
    fs::rename(&other, scratch.endpoint()).expect("voce sostituita");
    let evidence = fs::symlink_metadata(state.join(EVIDENCE_FILE))
        .expect("l'evidenza del daemon è presente prima dell'arresto")
        .ino();

    daemon.signal(rustix::process::Signal::TERM);
    let status = daemon.wait_exit();
    let stderr = daemon.stderr();
    assert_eq!(
        status.code(),
        Some(0),
        "una voce estranea non è un errore d'uscita:\n{stderr}"
    );
    assert!(
        stderr.contains(&format!("{REQUESTED}SIGTERM)\n")) && stderr.contains(COMPLETED),
        "righe di avvio e di fine:\n{stderr}"
    );
    assert!(
        stderr.contains("endpoint amministrativo inatteso")
            && stderr.contains("la voce non coincide più con quella creata da questo processo"),
        "la voce estranea è dichiarata e non toccata:\n{stderr}"
    );
    assert!(!stderr.contains(" fallito: "), "{stderr}");
    let after = fs::symlink_metadata(scratch.endpoint()).expect("la voce estranea resta");
    assert_eq!(after.ino(), foreign, "la voce estranea è intatta");
    assert!(
        fs::symlink_metadata(state.join(EVIDENCE_FILE))
            .expect("l'evidenza resta accanto a una voce che non è più del daemon")
            .ino()
            == evidence,
        "l'evidenza non viene rimossa sopra una voce estranea"
    );
}
