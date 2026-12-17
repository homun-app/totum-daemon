//! Prove supplementari di M3.2 sull'endpoint del controller: le stesse
//! protezioni del canale amministrativo, generalizzate sul nome del file
//! (AD-032). Specifica: `docs/m3-controller.md`, sezione M3.2.
//!
//! Ogni prova avvia il binario reale `totum-daemon` con una HOME temporanea
//! sotto `/tmp`, dove il percorso di `controller.sock` sta entro `sun_path`.
//! Nessuna prova tocca il profilo reale. Il rifiuto di un peer di un altro
//! account si prova soltanto con l'attrezzatura TB-08 in CI.

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use totum_daemon::admin;
use totum_daemon::controller;

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const EXIT_TIMEOUT: Duration = Duration::from_secs(30);
const PATIENCE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(20);

static NEXT: AtomicU32 = AtomicU32::new(0);

// --- attrezzatura -----------------------------------------------------------

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-m32e");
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
        fs::create_dir_all(&state).expect("radice creabile");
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

    fn socket(&self) -> PathBuf {
        self.state().join(controller::SOCKET_FILE)
    }

    fn evidence(&self) -> PathBuf {
        self.state().join(controller::EVIDENCE_FILE)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    fn environment(&self, command: &mut Command) {
        command.env("HOME", &self.path);
        if cfg!(not(target_os = "macos")) {
            command.env("XDG_STATE_HOME", self.path.join("state"));
            command.env("XDG_CONFIG_HOME", self.path.join("config"));
        }
    }

    /// Esegue `totum` con una scadenza, così una prova non resta appesa.
    fn run(&self, args: &[&str]) -> Output {
        let mut command = Command::new(sibling_binary("totum"));
        self.environment(&mut command);
        let mut child = command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("totum avviato");
        let deadline = Instant::now() + PATIENCE;
        loop {
            if child.try_wait().expect("stato del figlio").is_some() {
                return child.wait_with_output().expect("uscita di totum");
            }
            assert!(
                Instant::now() < deadline,
                "totum {args:?} non termina entro {PATIENCE:?}"
            );
            std::thread::sleep(POLL);
        }
    }

    /// Stato inizializzato, senza adapter, e `local-test` abilitato o no:
    /// tutto a daemon fermo.
    fn prepare(&self, local_test: bool) {
        let mut first = Running::spawn(self);
        first.wait_ready();
        first.terminate();
        if local_test {
            let output = self.run(&["controllers", "local-test", "enable", "--confirm"]);
            assert_eq!(
                output.status.code(),
                Some(0),
                "abilitazione: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn sibling_binary(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_totum-daemon")).with_file_name(name);
    assert!(
        path.is_file(),
        "binario {} assente: esegui `cargo test --workspace`",
        path.display()
    );
    path
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

struct Running {
    child: Child,
    stderr: PathBuf,
}

impl Running {
    fn spawn(scratch: &Scratch) -> Self {
        let stderr = scratch.file(&format!(
            "daemon-{}.err",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut command = Command::new(env!("CARGO_BIN_EXE_totum-daemon"));
        scratch.environment(&mut command);
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(File::create(&stderr).expect("log")))
            .spawn()
            .expect("daemon avviato");
        Running { child, stderr }
    }

    fn stderr(&self) -> String {
        fs::read_to_string(&self.stderr).unwrap_or_default()
    }

    fn wait_ready(&mut self) -> String {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let stderr = self.stderr();
            if let Some(marker) = stderr.find(" pronto:")
                && stderr[marker..].contains('\n')
            {
                return stderr;
            }
            if let Some(status) = self.child.try_wait().expect("stato del figlio") {
                panic!("daemon terminated before readiness: {status}\nstderr:\n{stderr}");
            }
            assert!(
                Instant::now() < deadline,
                "daemon not ready within {READY_TIMEOUT:?}\nstderr:\n{stderr}"
            );
            std::thread::sleep(POLL);
        }
    }

    /// Arresto non ordinato: socket ed evidenze restano nel filesystem.
    fn kill(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Arresto ordinato con SIGTERM (D15, AD-051): socket ed evidenze sono
    /// rilasciati e il processo esce con 0.
    fn terminate(mut self) -> ExitStatus {
        let _ = rustix::process::kill_process(
            rustix::process::Pid::from_raw(
                i32::try_from(self.child.id()).expect("PID del figlio valido"),
            )
            .expect("PID del figlio valido"),
            rustix::process::Signal::TERM,
        );
        self.child.wait().expect("attesa del figlio")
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

/// Avvia il daemon e ne attende la fine, con una scadenza.
fn run_to_exit(scratch: &Scratch) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_totum-daemon"));
    scratch.environment(&mut command);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("daemon avviato");
    let deadline = Instant::now() + EXIT_TIMEOUT;
    loop {
        if child.try_wait().expect("stato del figlio").is_some() {
            return child.wait_with_output().expect("uscita del daemon");
        }
        assert!(
            Instant::now() < deadline,
            "il daemon non termina entro {EXIT_TIMEOUT:?}"
        );
        std::thread::sleep(POLL);
    }
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path)
        .expect("metadati")
        .permissions()
        .mode()
        & 0o7777
}

fn inode(path: &Path) -> u64 {
    fs::symlink_metadata(path).expect("metadati").ino()
}

fn names(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(directory)
        .expect("directory leggibile")
        .map(|entry| {
            entry
                .expect("voce")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

// --- prove ------------------------------------------------------------------

const STREAM_OPEN: &str = r#"{"surface":"controller","version":{"major":1,"minor":0},"id":"m32.endpoint.open","type":"streamOpen"}"#;

fn frame(document: &[u8]) -> Vec<u8> {
    let mut frame = u32::try_from(document.len())
        .expect("lunghezza")
        .to_be_bytes()
        .to_vec();
    frame.extend_from_slice(document);
    frame
}

/// Legge un frame e ne restituisce il documento; `None` alla chiusura.
fn read_frame(stream: &mut UnixStream) -> Option<Vec<u8>> {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("scadenza");
    let mut header = [0u8; 4];
    stream.read_exact(&mut header).ok()?;
    let mut document = vec![0u8; u32::from_be_bytes(header) as usize];
    stream.read_exact(&mut document).ok()?;
    Some(document)
}

#[test]
fn an_over_limit_connection_writes_then_reads_the_end_of_the_stream() {
    let scratch = Scratch::new("limit");
    scratch.prepare(true);
    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();

    let mut held = Vec::new();
    for _ in 0..controller::MAX_CONTROLLER_CONNECTIONS {
        let mut stream = UnixStream::connect(scratch.socket()).expect("connessione");
        stream
            .write_all(&frame(STREAM_OPEN.as_bytes()))
            .expect("streamOpen scritto");
        let document = read_frame(&mut stream).expect("la connessione è servita");
        assert!(document.starts_with(b"{"), "un documento JSON");
        held.push(stream);
    }

    // Oltre il limite: per più connessioni di quante il listener trattiene,
    // la scrittura riesce sempre e a seguire c'è il fine connessione, senza
    // alcuna risposta.
    for _ in 0..32 {
        let mut stream = UnixStream::connect(scratch.socket()).expect("connessione");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("scadenza");
        stream
            .write_all(&frame(STREAM_OPEN.as_bytes()))
            .expect("il socket oltre il limite accetta la scrittura");
        let mut byte = [0u8; 1];
        assert_eq!(
            stream.read(&mut byte).expect("fine connessione"),
            0,
            "chiusa senza risposta"
        );
    }
    drop(held);
    daemon.terminate();
}

#[test]
fn a_first_message_other_than_stream_open_closes_the_connection_without_a_reply() {
    let scratch = Scratch::new("first");
    scratch.prepare(true);
    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();
    let other = r#"{"surface":"controller","version":{"major":1,"minor":0},"id":"m32.endpoint.lookup","type":"commandLookup","commandId":"cmd-1"}"#;
    let mut stream = UnixStream::connect(scratch.socket()).expect("connessione");
    stream.write_all(&frame(other.as_bytes())).expect("scritto");
    assert!(
        read_frame(&mut stream).is_none(),
        "un primo messaggio diverso da streamOpen chiude la connessione"
    );

    // Anche un documento che il contratto rifiuta, o di un'altra superficie.
    for document in [
        "non un documento".to_owned(),
        r#"{"surface":"admin","version":{"major":1,"minor":0},"id":"m32.endpoint.status","type":"getStatus"}"#.to_owned(),
        r#"{"surface":"controller","version":{"major":2,"minor":0},"id":"m32.endpoint.open","type":"streamOpen"}"#.to_owned(),
    ] {
        let mut stream = UnixStream::connect(scratch.socket()).expect("connessione");
        stream.write_all(&frame(document.as_bytes())).expect("scritto");
        assert!(read_frame(&mut stream).is_none(), "{document}");
    }

    // Un frame troncato: il daemon chiude alla scadenza, senza attendere per
    // sempre; le connessioni occupate tornano libere.
    let mut stalled = UnixStream::connect(scratch.socket()).expect("connessione");
    stalled.write_all(&[0, 0]).expect("intestazione parziale");
    let mut buffer = [0u8; 8];
    let started = Instant::now();
    let ended = loop {
        match stalled.read(&mut buffer) {
            Ok(0) => break true,
            Ok(_) => {}
            Err(error) => panic!("il client bloccato non è stato chiuso: {error}"),
        }
    };
    assert!(ended);
    assert!(
        started.elapsed() >= Duration::from_secs(4),
        "chiude alla scadenza di 5 secondi: {:?}",
        started.elapsed()
    );

    // L'endpoint resta in servizio.
    let output = scratch.run(&["watch", "--once"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    daemon.terminate();
}

#[test]
fn the_controller_endpoint_is_protected_and_recovered_after_a_kill() {
    let scratch = Scratch::new("recover");
    scratch.prepare(true);
    let socket = scratch.socket();
    let evidence = scratch.evidence();

    let mut daemon = Running::spawn(&scratch);
    let log = daemon.wait_ready();
    assert!(
        log.contains(&format!(
            "endpoint del controller {} (al massimo {} connessioni contemporanee)",
            socket.display(),
            controller::MAX_CONTROLLER_CONNECTIONS
        )),
        "la prontezza dichiara l'endpoint del controller:\n{log}"
    );
    assert!(
        log.find("endpoint del controller")
            .expect("riga dell'endpoint")
            < log.find(" pronto:").expect("prontezza"),
        "l'endpoint è dichiarato prima della prontezza:\n{log}"
    );
    let metadata = fs::symlink_metadata(&socket).expect("controller.sock");
    assert!(metadata.file_type().is_socket(), "è un socket");
    assert_eq!(mode(&socket), 0o600, "protetto a 0600");
    assert_eq!(mode(&evidence), 0o600, "evidenza a 0600");
    let controller_evidence = fs::read(&evidence).expect("evidenza del controller");
    assert!(
        controller_evidence.starts_with(b"totum-controller-sock v1 "),
        "l'evidenza ha il magico del controller: {controller_evidence:?}"
    );
    let admin_evidence =
        fs::read(scratch.state().join(admin::EVIDENCE_FILE)).expect("evidenza amministrativa");
    assert!(
        admin_evidence.starts_with(b"totum-admin-sock v1 "),
        "l'evidenza amministrativa è invariata: {admin_evidence:?}"
    );
    assert_ne!(controller_evidence, admin_evidence);

    // La CLI trova l'endpoint con la stessa scoperta in sola lettura di
    // `status`, con la HOME della prova.
    let output = scratch.run(&["watch", "--once"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "Snapshot: 0 sessioni, 0 richieste aperte\n"
    );

    // Arresto non ordinato: socket ed evidenze restano.
    daemon.kill();
    assert!(
        fs::symlink_metadata(&socket)
            .expect("il residuo resta")
            .file_type()
            .is_socket()
    );
    assert!(evidence.is_file(), "l'evidenza sopravvive al processo");
    assert!(matches!(
        controller::Client::connect(&socket),
        Err(controller::ControllerError::EndpointAbsent { .. })
    ));

    // Il riavvio recupera entrambi i residui, ciascuno con la propria regola,
    // e ricrea il socket del controller.
    let mut restarted = Running::spawn(&scratch);
    let log = restarted.wait_ready();
    assert!(
        log.contains(&format!(
            "endpoint del controller residuo rimosso: {}",
            socket.display()
        )),
        "il recupero del residuo del controller è dichiarato:\n{log}"
    );
    assert!(
        log.contains(&format!(
            "endpoint amministrativo residuo rimosso: {}",
            scratch.state().join(admin::SOCKET_FILE).display()
        )),
        "il recupero del residuo amministrativo è dichiarato:\n{log}"
    );
    // Il numero di inode non prova la ricreazione: Linux può riassegnare
    // subito l'inode appena liberato. La rimozione del residuo è dichiarata
    // nel log qui sopra; qui basta che al suo posto ci sia un socket nuovo.
    assert!(
        fs::symlink_metadata(&socket)
            .expect("socket ricreato")
            .file_type()
            .is_socket(),
        "il socket è ricreato"
    );
    assert!(
        fs::read(&evidence)
            .expect("evidenza")
            .starts_with(b"totum-controller-sock v1 ")
    );
    let output = scratch.run(&["watch", "--once"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));

    // Con l'arresto ordinato del D15 (AD-051) il processo rilascia ciò che ha
    // creato: `controller.sock` con la sua evidenza, come `admin.sock`, non
    // resta nel filesystem e il riavvio non ha residui da recuperare.
    let status = restarted.terminate();
    assert_eq!(status.code(), Some(0), "arresto ordinato: {status}");
    assert!(
        fs::symlink_metadata(&socket).is_err(),
        "l'endpoint del controller è rilasciato dall'arresto ordinato"
    );
    assert!(
        !evidence.exists(),
        "l'evidenza del controller è rilasciata con il socket"
    );
    let mut third = Running::spawn(&scratch);
    let log = third.wait_ready();
    assert!(
        !log.contains("residuo rimosso"),
        "nessun residuo dopo un arresto ordinato:\n{log}"
    );
    assert!(
        fs::symlink_metadata(&socket)
            .expect("socket ricreato")
            .file_type()
            .is_socket()
    );
    let output = scratch.run(&["watch", "--once"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let status = third.terminate();
    assert_eq!(status.code(), Some(0), "arresto ordinato: {status}");
}

#[test]
fn a_foreign_file_in_place_of_the_controller_socket_is_refused_intact() {
    let scratch = Scratch::new("foreign");
    scratch.prepare(true);
    let socket = scratch.socket();
    fs::write(&socket, b"non un socket").expect("file preesistente");
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).expect("modalità");
    let before = inode(&socket);

    let finished = run_to_exit(&scratch);
    assert_eq!(
        finished.status.code(),
        Some(1),
        "uscita operativa:\n{}",
        stderr(&finished)
    );
    assert!(
        stderr(&finished)
            .contains("avvio non riuscito: apertura dell'endpoint del controller fallita"),
        "la diagnosi nomina l'endpoint del controller:\n{}",
        stderr(&finished)
    );
    assert!(
        stderr(&finished).contains("endpoint del controller inatteso"),
        "{}",
        stderr(&finished)
    );
    assert!(
        stderr(&finished).contains("nessuna rimozione"),
        "{}",
        stderr(&finished)
    );
    assert!(
        !stderr(&finished).contains(" pronto:"),
        "nessuna prontezza:\n{}",
        stderr(&finished)
    );
    assert!(finished.stdout.is_empty(), "standard output vuoto");
    assert_eq!(inode(&socket), before, "la voce non è sostituita");
    assert_eq!(fs::read(&socket).unwrap(), b"non un socket");
    assert!(
        !scratch.evidence().exists(),
        "il rifiuto non crea un'evidenza per una voce altrui"
    );

    // Con `local-test` disabilitato la voce estranea non ferma il daemon,
    // perché l'endpoint del controller non viene creato.
    let output = scratch.run(&["controllers", "local-test", "disable"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();
    assert_eq!(
        fs::read(&socket).unwrap(),
        b"non un socket",
        "la voce resta intatta"
    );
    let output = scratch.run(&["watch", "--once"]);
    assert_eq!(output.status.code(), Some(3), "{}", stderr(&output));
    daemon.terminate();
}

#[test]
fn the_admin_evidence_cannot_vouch_for_the_controller_socket() {
    // Dopo un arresto non ordinato l'evidenza amministrativa viene copiata
    // sopra quella del controller: il magico è quello dell'altro endpoint, la
    // provenienza non è dimostrata e l'avvio fallisce senza rimuovere nulla.
    let scratch = Scratch::new("swapped");
    scratch.prepare(true);
    let socket = scratch.socket();
    let evidence = scratch.evidence();
    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();
    daemon.kill();
    let admin_evidence =
        fs::read(scratch.state().join(admin::EVIDENCE_FILE)).expect("evidenza amministrativa");
    fs::write(&evidence, &admin_evidence).expect("evidenza scambiata");
    let socket_before = inode(&socket);
    let evidence_before = inode(&evidence);

    let finished = run_to_exit(&scratch);
    assert_eq!(
        finished.status.code(),
        Some(1),
        "uscita operativa:\n{}",
        stderr(&finished)
    );
    assert!(
        stderr(&finished).contains("endpoint del controller di provenienza ignota"),
        "{}",
        stderr(&finished)
    );
    assert!(
        stderr(&finished).contains("contenuto dell'evidenza non riconosciuto"),
        "{}",
        stderr(&finished)
    );
    assert!(
        stderr(&finished).contains("nessuna rimozione"),
        "{}",
        stderr(&finished)
    );
    assert!(
        !stderr(&finished).contains(" pronto:"),
        "nessuna prontezza:\n{}",
        stderr(&finished)
    );
    assert_eq!(inode(&socket), socket_before, "il socket resta");
    assert_eq!(inode(&evidence), evidence_before, "l'evidenza resta");
    assert_eq!(fs::read(&evidence).unwrap(), admin_evidence, "e invariata");

    // L'endpoint amministrativo, creato prima del rifiuto, viene rilasciato
    // con il processo: all'uscita non resta in ascolto.
    assert!(
        !scratch.state().join(admin::SOCKET_FILE).exists(),
        "l'endpoint amministrativo creato prima del rifiuto è rilasciato"
    );
    assert!(
        !scratch.state().join(admin::EVIDENCE_FILE).exists(),
        "e con lui la sua evidenza"
    );
}

#[test]
fn an_orphan_controller_evidence_with_foreign_content_blocks_the_startup() {
    let scratch = Scratch::new("orphan");
    scratch.prepare(true);
    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();
    daemon.kill();
    let socket = scratch.socket();
    let evidence = scratch.evidence();
    fs::remove_file(&socket).expect("socket rimosso dalla prova");
    fs::write(&evidence, b"contenuto estraneo\n").expect("evidenza estranea");
    let before = inode(&evidence);

    let finished = run_to_exit(&scratch);
    assert_eq!(
        finished.status.code(),
        Some(1),
        "uscita operativa:\n{}",
        stderr(&finished)
    );
    assert!(
        stderr(&finished).contains("evidenza dell'endpoint del controller inattesa"),
        "{}",
        stderr(&finished)
    );
    assert!(
        stderr(&finished).contains("nessuna rimozione"),
        "{}",
        stderr(&finished)
    );
    assert!(
        !stderr(&finished).contains(" pronto:"),
        "nessuna prontezza:\n{}",
        stderr(&finished)
    );
    assert_eq!(inode(&evidence), before, "l'evidenza resta al suo posto");
    assert_eq!(fs::read(&evidence).unwrap(), b"contenuto estraneo\n");
    assert!(
        fs::symlink_metadata(&socket).is_err(),
        "nessun socket viene creato"
    );

    // Rimossa a mano dall'utente, l'evidenza estranea consente il riavvio.
    fs::remove_file(&evidence).expect("evidenza rimossa");
    let mut restarted = Running::spawn(&scratch);
    restarted.wait_ready();
    assert!(
        fs::symlink_metadata(&socket)
            .expect("socket ricreato")
            .file_type()
            .is_socket()
    );
    let output = scratch.run(&["watch", "--once"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let status = restarted.terminate();
    assert_eq!(status.code(), Some(0), "arresto ordinato: {status}");
    // Dal D15 (AD-051) l'arresto ordinato rilascia l'endpoint del controller
    // con la sua evidenza: dopo non resta nessuna voce `controller.sock`.
    let leftovers: Vec<String> = names(&scratch.state())
        .into_iter()
        .filter(|name| name.starts_with("controller.sock"))
        .collect();
    assert_eq!(leftovers, Vec::<String>::new(), "{leftovers:?}");
}

#[test]
fn an_orphan_controller_evidence_with_a_valid_content_lets_the_startup_continue() {
    // L'evidenza valida di un socket rimosso viene letta, convalidata e
    // rimossa prima del `bind`: il daemon riparte e riscrive la sua.
    let scratch = Scratch::new("orphan-valid");
    scratch.prepare(true);
    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();
    daemon.kill();
    let socket = scratch.socket();
    let evidence = scratch.evidence();
    fs::remove_file(&socket).expect("socket rimosso dalla prova");
    assert!(
        fs::read(&evidence)
            .expect("evidenza valida")
            .starts_with(b"totum-controller-sock v1 ")
    );

    let mut restarted = Running::spawn(&scratch);
    let log = restarted.wait_ready();
    assert!(
        !log.contains("endpoint del controller residuo rimosso"),
        "senza socket non c'è un residuo da recuperare:\n{log}"
    );
    assert!(
        fs::symlink_metadata(&socket)
            .expect("socket ricreato")
            .file_type()
            .is_socket()
    );
    assert!(
        fs::read(&evidence)
            .expect("evidenza nuova")
            .starts_with(b"totum-controller-sock v1 ")
    );
    let output = scratch.run(&["watch", "--once"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    restarted.terminate();
}

#[test]
fn without_local_test_the_daemon_leaves_no_controller_files() {
    let scratch = Scratch::new("disabled");
    scratch.prepare(false);
    let mut daemon = Running::spawn(&scratch);
    let log = daemon.wait_ready();
    assert!(!log.contains("endpoint del controller"), "{log}");
    assert!(!scratch.socket().exists());
    assert!(!scratch.evidence().exists());
    let output = scratch.run(&["watch", "--once"]);
    assert_eq!(output.status.code(), Some(3), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("local-test"),
        "{}",
        stderr(&output)
    );
    assert!(
        stderr(&output).contains("endpoint del controller assente"),
        "{}",
        stderr(&output)
    );
    daemon.terminate();
    assert!(
        !names(&scratch.state())
            .iter()
            .any(|name| name.starts_with("controller.sock")),
        "senza `local-test` non nasce nulla dell'endpoint del controller: {:?}",
        names(&scratch.state())
    );
}
