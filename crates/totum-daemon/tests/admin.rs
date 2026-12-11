//! Prove d'integrazione del canale amministrativo locale (D5.1 su macOS,
//! D5.2 su Linux).
//!
//! Ogni prova avvia il binario reale `totum-daemon` con `HOME` (macOS) o
//! `XDG_STATE_HOME` (Linux) reindirizzato sotto una base breve in `/tmp`: il
//! percorso di `admin.sock` deve stare entro `sun_path` (103 byte su macOS,
//! 107 su Linux), quindi una base profonda sotto `target/` non è utilizzabile.
//! Il client è quello di libreria (`admin::query_status`); la CLI di processo
//! è provata in `crates/totum-cli/tests/status.rs`.
//!
//! I rifiuti per account diverso non sono riproducibili con un solo UID: le due
//! classificazioni restano provate dalle prove di unità su ingressi costruiti,
//! mentre la verifica nativa dello stesso account è esercitata qui da ogni
//! scambio riuscito. Nessuna prova tocca il profilo reale.

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use totum_contract::{AdminMessage, Body, MAX_MESSAGE_BYTES, MessageType, decode};
use totum_daemon::admin::{self, AdminError, EVIDENCE_FILE, EXCHANGE_TIMEOUT, SOCKET_FILE};
use totum_daemon::config::CONFIG_FILE;
use totum_daemon::identity::{CONTROLLERS_FILE, IDENTITY_FILE};

const IDENTITY_INITIAL: &[u8] = b"{\"schemaVersion\":1,\"state\":\"notInitialized\"}\n";
const CONTROLLERS_INITIAL: &[u8] =
    b"{\"schemaVersion\":1,\"grantRevision\":0,\"controllers\":[]}\n";
const CONFIG_INITIAL: &[u8] = b"{\"schemaVersion\":1,\"revision\":0}\n";

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const EXIT_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(10);
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-adm");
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

    fn base(&self) -> &Path {
        &self.path
    }

    fn state(&self) -> PathBuf {
        state_under(&self.path)
    }

    /// Radice e documenti iniziali già conformi, senza avviare il daemon.
    fn create_initial_state(&self) -> PathBuf {
        let state = self.state();
        fs::create_dir_all(&state).expect("radice creabile");
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700))
            .expect("permessi della radice");
        for (name, bytes) in [
            (IDENTITY_FILE, IDENTITY_INITIAL),
            (CONTROLLERS_FILE, CONTROLLERS_INITIAL),
            (CONFIG_FILE, CONFIG_INITIAL),
        ] {
            let path = state.join(name);
            fs::write(&path, bytes).expect("documento scritto");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
                .expect("permessi del documento");
        }
        state
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Radice di stato per account sotto una base di prova.
fn state_under(base: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        base.join("Library/Application Support/Totum")
    }
    #[cfg(target_os = "linux")]
    {
        base.join("state/totum")
    }
}

/// Limite effettivo di `sun_path`, terminatore escluso.
#[cfg(target_os = "macos")]
const SUN_PATH_LIMIT: usize = 103;
#[cfg(target_os = "linux")]
const SUN_PATH_LIMIT: usize = 107;

fn daemon_command(base: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_totum-daemon"));
    command.env("HOME", base);
    #[cfg(target_os = "linux")]
    command.env("XDG_STATE_HOME", base.join("state"));
    command
}

struct Running {
    child: Child,
    stderr: PathBuf,
}

impl Running {
    fn spawn(base: &Path, label: &str) -> Self {
        let logs = base.join("logs");
        fs::create_dir_all(&logs).expect("directory dei log creabile");
        let stderr = logs.join(format!("{label}.err"));
        let child = daemon_command(base)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(
                File::create(&stderr).expect("log standard error"),
            ))
            .spawn()
            .expect("daemon avviato");
        Running { child, stderr }
    }

    fn wait_ready(&mut self) -> String {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let stderr = read_text(&self.stderr);
            // La scrittura su standard error può essere letta a metà: la
            // prontezza vale solo quando la riga che la contiene è completa.
            if let Some(marker) = stderr.find(" pronto:")
                && stderr[marker..].contains('\n')
            {
                return stderr;
            }
            if let Some(status) = self.child.try_wait().expect("stato del figlio") {
                panic!("il daemon è terminato prima della prontezza: {status}\nstderr:\n{stderr}");
            }
            if Instant::now() >= deadline {
                panic!("il daemon non è pronto entro {READY_TIMEOUT:?}\nstderr:\n{stderr}");
            }
            std::thread::sleep(POLL);
        }
    }

    fn stop(mut self) -> ExitStatus {
        signal(&self.child, rustix::process::Signal::TERM);
        self.child.wait().expect("attesa del figlio")
    }

    fn kill(mut self) -> ExitStatus {
        signal(&self.child, rustix::process::Signal::KILL);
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

fn signal(child: &Child, signal: rustix::process::Signal) {
    let pid = i32::try_from(child.id()).expect("PID del figlio valido");
    rustix::process::kill_process(
        rustix::process::Pid::from_raw(pid).expect("PID del figlio valido"),
        signal,
    )
    .expect("segnale inviato");
}

fn read_text(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

struct Finished {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

fn run_to_exit(base: &Path) -> Finished {
    let mut child = daemon_command(base)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("processo avviato");
    let deadline = Instant::now() + EXIT_TIMEOUT;
    let status = loop {
        match child.try_wait().expect("stato del figlio") {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("il processo non è terminato entro {EXIT_TIMEOUT:?}");
            }
            None => std::thread::sleep(POLL),
        }
    };
    let mut stdout = String::new();
    let mut stderr = String::new();
    child
        .stdout
        .take()
        .expect("standard output del figlio")
        .read_to_string(&mut stdout)
        .expect("lettura dello standard output");
    child
        .stderr
        .take()
        .expect("standard error del figlio")
        .read_to_string(&mut stderr)
        .expect("lettura dello standard error");
    Finished {
        status,
        stdout,
        stderr,
    }
}

fn endpoint(state: &Path) -> PathBuf {
    state.join(SOCKET_FILE)
}

fn status_request(id: &str) -> String {
    format!(
        r#"{{"surface":"admin","version":{{"major":1,"minor":0}},"id":"{id}","type":"getStatus"}}"#
    )
}

fn framed(document: &str) -> Vec<u8> {
    let mut frame = Vec::with_capacity(4 + document.len());
    frame.extend_from_slice(&(document.len() as u32).to_be_bytes());
    frame.extend_from_slice(document.as_bytes());
    frame
}

/// Invia un frame e legge fino alla chiusura entro [`REPLY_TIMEOUT`].
fn exchange(endpoint: &Path, frame: &[u8]) -> Vec<u8> {
    let mut stream = UnixStream::connect(endpoint).expect("connessione al daemon");
    stream
        .set_read_timeout(Some(REPLY_TIMEOUT))
        .expect("scadenza di lettura");
    stream.write_all(frame).expect("frame inviato");
    // Un frame completo può essere già stato rifiutato e chiuso dal daemon:
    // `shutdown` su un peer chiuso non è un guasto della prova.
    if let Err(error) = stream.shutdown(std::net::Shutdown::Write) {
        assert_eq!(
            error.kind(),
            std::io::ErrorKind::NotConnected,
            "fine invio: {error}"
        );
    }
    stream
        .set_read_timeout(Some(REPLY_TIMEOUT))
        .expect("scadenza di lettura");
    let mut reply = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => reply.extend_from_slice(&buffer[..read]),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                panic!("il daemon non ha chiuso la connessione ostile entro {REPLY_TIMEOUT:?}");
            }
            Err(error) => panic!("lettura della risposta fallita: {error}"),
        }
    }
    reply
}

fn assert_daemon_alive(running: &mut Running) {
    assert!(
        matches!(running.child.try_wait(), Ok(None)),
        "il daemon deve restare in servizio"
    );
}

#[test]
fn the_daemon_reports_its_own_version_and_the_initial_identity() {
    let scratch = Scratch::new("report");
    let state = scratch.state();
    let mut running = Running::spawn(scratch.base(), "report");
    let stderr = running.wait_ready();
    let endpoint = endpoint(&state);
    assert!(
        stderr.contains(&format!(
            "endpoint amministrativo {} (al massimo {} connessioni contemporanee)",
            endpoint.display(),
            admin::MAX_CONNECTIONS
        )),
        "la prontezza dichiara l'endpoint protetto e il limite effettivo:\n{stderr}"
    );

    let report = admin::query_status(&endpoint).expect("risposta dal daemon");
    assert_eq!(report.hub_version, env!("CARGO_PKG_VERSION"));
    // D11: la prima esecuzione genera l'archivio delle chiavi, quindi
    // l'identità è presente già alla prontezza, con un'impronta esadecimale
    // minuscola di sedici cifre.
    let admin::IdentityState::Present { fingerprint } = &report.identity else {
        panic!("attesa un'identità presente, trovato {:?}", report.identity);
    };
    assert_eq!(fingerprint.as_str().len(), 16);
    assert!(
        fingerprint
            .as_str()
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "impronta non esadecimale minuscola: {fingerprint}"
    );

    let stderr_log = running.stderr.clone();
    running.stop();
    let stderr = read_text(&stderr_log);
    assert!(
        !stderr.contains("residuo rimosso"),
        "un primo avvio non recupera residui:\n{stderr}"
    );
    assert!(
        matches!(
            admin::query_status(&endpoint),
            Err(AdminError::EndpointAbsent { .. })
        ),
        "dopo la terminazione l'endpoint non risponde"
    );
}

#[test]
fn a_fragmented_request_is_reassembled_and_answered() {
    let scratch = Scratch::new("fragmented");
    let state = scratch.state();
    let mut running = Running::spawn(scratch.base(), "fragmented");
    running.wait_ready();
    let endpoint = endpoint(&state);

    let mut stream = UnixStream::connect(&endpoint).expect("connessione al daemon");
    // La scadenza va impostata prima che il daemon risponda e chiuda: su macOS
    // `set_read_timeout` fallisce con EINVAL su un socket già disconnesso.
    stream
        .set_read_timeout(Some(REPLY_TIMEOUT))
        .expect("scadenza di lettura");
    let frame = framed(&status_request("status.fragmented.1"));
    for byte in frame {
        stream.write_all(&[byte]).expect("byte inviato");
        std::thread::sleep(Duration::from_millis(2));
    }
    // Il frame è completo: il daemon risponde senza attendere la chiusura
    // dell'invio, che su macOS potrebbe già trovare il peer chiuso.
    let mut header = [0u8; 4];
    stream
        .read_exact(&mut header)
        .expect("intestazione della risposta");
    let length = u32::from_be_bytes(header) as usize;
    let mut document = vec![0u8; length];
    stream
        .read_exact(&mut document)
        .expect("corpo della risposta");

    let message = decode(&document).expect("risposta decodificabile");
    assert_eq!(message.envelope.message_type, MessageType::StatusReport);
    assert_eq!(
        message
            .envelope
            .correlation_id
            .as_ref()
            .map(|id| id.as_str()),
        Some("status.fragmented.1")
    );
    let Body::Admin(AdminMessage::StatusReport(report)) = &message.body else {
        panic!("atteso uno statusReport");
    };
    assert_eq!(report.hub_version, env!("CARGO_PKG_VERSION"));
    running.stop();
}

#[test]
fn hostile_frames_close_only_their_connection() {
    let scratch = Scratch::new("hostile");
    let state = scratch.state();
    let mut running = Running::spawn(scratch.base(), "hostile");
    running.wait_ready();
    let endpoint = endpoint(&state);

    let mut cases: Vec<(&str, Vec<u8>)> = vec![
        ("frame vuoto", vec![0, 0, 0, 0]),
        (
            "oltre il limite",
            (u32::try_from(MAX_MESSAGE_BYTES + 1).expect("limite rappresentabile"))
                .to_be_bytes()
                .to_vec(),
        ),
        ("troncato", {
            let mut frame = 50u32.to_be_bytes().to_vec();
            frame.extend_from_slice(b"12345");
            frame
        }),
        ("documento non JSON", framed("non un documento")),
        (
            "superficie diversa",
            framed(
                r#"{"surface":"adapter","version":{"major":1,"minor":0},"id":"x.1","type":"getStatus"}"#,
            ),
        ),
        (
            "tipo non servito",
            framed(
                r#"{"surface":"admin","version":{"major":1,"minor":0},"id":"x.2","type":"getHubIdentity"}"#,
            ),
        ),
        (
            "versione incompatibile",
            framed(
                r#"{"surface":"admin","version":{"major":2,"minor":0},"id":"x.3","type":"getStatus"}"#,
            ),
        ),
    ];
    cases.push((
        "intestazione troncata",
        // Tre dei quattro byte di lunghezza: il daemon chiude alla scadenza.
        vec![0, 0, 0],
    ));

    for (label, frame) in cases {
        let reply = exchange(&endpoint, &frame);
        assert!(
            reply.is_empty(),
            "nessuna risposta di successo per il caso {label}: {reply:?}"
        );
        assert_daemon_alive(&mut running);
        let report = admin::query_status(&endpoint).expect("il daemon resta utilizzabile");
        assert!(matches!(
            report.identity,
            admin::IdentityState::Present { .. }
        ));
    }
    running.stop();
}

#[test]
fn a_slow_client_is_bounded_and_does_not_block_a_valid_request() {
    let scratch = Scratch::new("slow");
    let state = scratch.state();
    let mut running = Running::spawn(scratch.base(), "slow");
    running.wait_ready();
    let endpoint = endpoint(&state);

    let mut slow = UnixStream::connect(&endpoint).expect("connessione lenta");
    slow.set_read_timeout(Some(EXCHANGE_TIMEOUT + Duration::from_secs(3)))
        .expect("scadenza di lettura");
    slow.write_all(&[0]).expect("byte parziale");
    let started = Instant::now();
    admin::query_status(&endpoint).expect("il client valido riceve la risposta");
    assert!(
        started.elapsed() < EXCHANGE_TIMEOUT,
        "il client valido non attende il client lento: {:?}",
        started.elapsed()
    );

    let mut buffer = [0u8; 64];
    loop {
        match slow.read(&mut buffer) {
            Ok(0) => break,
            Ok(_) => continue,
            Err(error) => panic!("il client lento non è stato chiuso dal daemon: {error}"),
        }
    }
    assert!(
        started.elapsed() >= EXCHANGE_TIMEOUT - Duration::from_secs(1)
            && started.elapsed() < EXCHANGE_TIMEOUT + Duration::from_secs(3),
        "la connessione lenta è chiusa alla scadenza: {:?}",
        started.elapsed()
    );
    assert_daemon_alive(&mut running);
    admin::query_status(&endpoint).expect("il daemon resta utilizzabile");
    running.stop();
}

#[test]
fn a_killed_daemon_leaves_a_socket_that_the_next_start_recovers() {
    let scratch = Scratch::new("residual");
    let state = scratch.state();
    let mut running = Running::spawn(scratch.base(), "residual");
    running.wait_ready();
    let endpoint = endpoint(&state);
    admin::query_status(&endpoint).expect("risposta dal primo daemon");

    let status = running.kill();
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(9), "terminazione forzata: {status}");
    }
    let metadata = fs::symlink_metadata(&endpoint).expect("il socket residuo resta");
    assert!(
        metadata.file_type().is_socket(),
        "il residuo è ancora un socket"
    );
    let evidence = state.join(EVIDENCE_FILE);
    assert!(
        evidence.exists(),
        "l'evidenza della creazione sopravvive al processo terminato"
    );
    assert!(
        matches!(
            admin::query_status(&endpoint),
            Err(AdminError::EndpointAbsent { .. })
        ),
        "un socket senza listener non è un daemon raggiungibile"
    );

    // Un collegamento fisico di prova tiene occupato l'inode del residuo: il
    // filesystem non può riassegnarlo al nuovo socket (ext4 riusa subito
    // l'inode appena liberato) e il confronto degli inode resta deterministico.
    let keeper = scratch.base().join("socket-tenuto");
    fs::hard_link(&endpoint, &keeper).expect("collegamento fisico di prova");

    let mut restarted = Running::spawn(scratch.base(), "residual-restart");
    let stderr = restarted.wait_ready();
    assert!(
        stderr.contains(&format!(
            "endpoint amministrativo residuo rimosso: {}",
            endpoint.display()
        )),
        "il recupero del residuo è dichiarato:\n{stderr}"
    );
    admin::query_status(&endpoint).expect("il nuovo daemon risponde");
    let rotated = fs::symlink_metadata(&endpoint).expect("il nuovo socket è presente");
    assert_ne!(
        rotated.ino(),
        metadata.ino(),
        "il socket è stato ricreato, non riutilizzato"
    );
    assert!(
        evidence.exists(),
        "la nuova istanza persiste un'evidenza per il socket ricreato"
    );
    restarted.stop();
}

#[test]
fn a_pre_existing_entry_in_place_of_the_socket_is_refused_intact() {
    // Un file regolare e un collegamento non sono mai rimossi: il daemon si
    // ferma prima della prontezza e la voce resta quella trovata.
    for variant in ["file", "link"] {
        let scratch = Scratch::new(&format!("occupied-{variant}"));
        let state = scratch.create_initial_state();
        let entry = endpoint(&state);
        let victim = scratch.base().join("vittima");
        fs::write(&victim, b"contenuto intatto").expect("file vittima creato");
        match variant {
            "file" => fs::write(&entry, b"non un socket").expect("file preesistente"),
            "link" => std::os::unix::fs::symlink(&victim, &entry).expect("collegamento creato"),
            _ => unreachable!(),
        }
        let before = fs::symlink_metadata(&entry).expect("voce presente");
        let victim_before = fs::read(&victim).expect("vittima leggibile");

        let finished = run_to_exit(scratch.base());
        assert_eq!(
            finished.status.code(),
            Some(1),
            "uscita operativa:\n{}",
            finished.stderr
        );
        assert!(
            finished
                .stderr
                .contains("avvio non riuscito: apertura dell'endpoint amministrativo fallita"),
            "la diagnosi nomina l'endpoint:\n{}",
            finished.stderr
        );
        assert!(
            finished.stderr.contains("endpoint amministrativo inatteso"),
            "la voce è classificata come inattesa:\n{}",
            finished.stderr
        );
        assert!(
            finished.stderr.contains("nessuna rimozione"),
            "il rifiuto dichiara di non rimuovere:\n{}",
            finished.stderr
        );
        assert!(
            !finished.stderr.contains(" pronto:"),
            "nessuna prontezza dopo il rifiuto:\n{}",
            finished.stderr
        );
        assert!(finished.stdout.is_empty(), "standard output vuoto");

        let after = fs::symlink_metadata(&entry).expect("la voce resta al suo posto");
        assert_eq!(after.ino(), before.ino(), "la voce non è sostituita");
        match variant {
            "file" => {
                assert!(after.file_type().is_file(), "resta un file regolare");
                assert_eq!(fs::read(&entry).unwrap(), b"non un socket");
            }
            "link" => {
                assert!(after.file_type().is_symlink(), "resta un collegamento");
                let target = fs::read_link(&entry).expect("destinazione leggibile");
                assert_eq!(target, victim);
            }
            _ => unreachable!(),
        }
        assert_eq!(
            fs::read(&victim).expect("vittima leggibile"),
            victim_before,
            "la destinazione non è toccata"
        );
    }
}

#[test]
fn a_socket_without_evidence_is_preserved_and_startup_fails() {
    // Un socket creato dallo stesso utente, protetto 0600 e chiuso ha lo stato
    // di un residuo, ma nessuna evidenza che Totum lo abbia creato.
    let scratch = Scratch::new("no-evidence");
    let state = scratch.create_initial_state();
    let entry = endpoint(&state);
    let listener = UnixListener::bind(&entry).expect("socket di prova creato");
    fs::set_permissions(&entry, fs::Permissions::from_mode(0o600))
        .expect("modalità 0600 del socket");
    drop(listener);

    let before = fs::symlink_metadata(&entry).expect("la voce resta");
    assert!(before.file_type().is_socket(), "la prova lascia un socket");
    let evidence = state.join(EVIDENCE_FILE);
    assert!(!evidence.exists(), "nessuna evidenza persistita");

    let finished = run_to_exit(scratch.base());
    assert_eq!(
        finished.status.code(),
        Some(1),
        "uscita operativa:\n{}",
        finished.stderr
    );
    assert!(
        finished
            .stderr
            .contains("avvio non riuscito: apertura dell'endpoint amministrativo fallita"),
        "la diagnosi nomina l'endpoint:\n{}",
        finished.stderr
    );
    assert!(
        finished.stderr.contains("provenienza ignota"),
        "l'assenza di evidenza è dichiarata:\n{}",
        finished.stderr
    );
    assert!(
        finished.stderr.contains("nessuna rimozione"),
        "il rifiuto dichiara di non rimuovere:\n{}",
        finished.stderr
    );
    assert!(
        !finished.stderr.contains(" pronto:"),
        "nessuna prontezza dopo il rifiuto:\n{}",
        finished.stderr
    );
    assert!(finished.stdout.is_empty(), "standard output vuoto");

    let after = fs::symlink_metadata(&entry).expect("la voce resta al suo posto");
    assert_eq!(after.ino(), before.ino(), "la voce non è sostituita");
    assert_eq!(
        after.dev(),
        before.dev(),
        "la voce è sullo stesso dispositivo"
    );
    assert!(after.file_type().is_socket(), "resta un socket");
    assert!(
        !evidence.exists(),
        "il rifiuto non crea un'evidenza per una voce altrui"
    );
}

#[test]
fn a_socket_with_invalid_evidence_is_preserved_and_startup_fails() {
    // L'evidenza esiste ma il contenuto non è riconosciuto: la provenienza non
    // è dimostrata e né la voce né il file vengono toccati.
    let scratch = Scratch::new("invalid-evidence");
    let state = scratch.create_initial_state();
    let entry = endpoint(&state);
    let listener = UnixListener::bind(&entry).expect("socket di prova creato");
    fs::set_permissions(&entry, fs::Permissions::from_mode(0o600))
        .expect("modalità 0600 del socket");
    drop(listener);

    let evidence = state.join(EVIDENCE_FILE);
    fs::write(&evidence, b"non un'evidenza\n").expect("evidenza estranea scritta");
    fs::set_permissions(&evidence, fs::Permissions::from_mode(0o600))
        .expect("modalità 0600 dell'evidenza");

    let socket_before = fs::symlink_metadata(&entry).expect("socket presente");
    let evidence_before = fs::symlink_metadata(&evidence).expect("evidenza presente");

    let finished = run_to_exit(scratch.base());
    assert_eq!(
        finished.status.code(),
        Some(1),
        "uscita operativa:\n{}",
        finished.stderr
    );
    assert!(
        finished
            .stderr
            .contains("contenuto dell'evidenza non riconosciuto"),
        "l'invalidità è dichiarata:\n{}",
        finished.stderr
    );
    assert!(
        finished.stderr.contains("nessuna rimozione"),
        "il rifiuto dichiara di non rimuovere:\n{}",
        finished.stderr
    );
    assert!(
        !finished.stderr.contains(" pronto:"),
        "nessuna prontezza dopo il rifiuto:\n{}",
        finished.stderr
    );

    let socket_after = fs::symlink_metadata(&entry).expect("il socket resta");
    assert_eq!(
        socket_after.ino(),
        socket_before.ino(),
        "il socket non cambia"
    );
    let evidence_after = fs::symlink_metadata(&evidence).expect("l'evidenza resta");
    assert_eq!(
        evidence_after.ino(),
        evidence_before.ino(),
        "l'evidenza non viene rimossa né riscritta"
    );
}

#[test]
fn a_stale_evidence_with_foreign_content_is_preserved_and_startup_fails() {
    // `admin.sock` è assente: l'evidenza è orfana. Il contenuto estraneo non
    // supera la lettura protetta e la convalida del formato, quindi il file non
    // viene rimosso e l'avvio fallisce prima della prontezza.
    let scratch = Scratch::new("orphan-foreign-evidence");
    let state = scratch.create_initial_state();
    let entry = endpoint(&state);
    assert!(!entry.exists(), "la prova parte senza socket");
    let evidence = state.join(EVIDENCE_FILE);
    fs::write(&evidence, b"contenuto estraneo\n").expect("evidenza estranea scritta");
    fs::set_permissions(&evidence, fs::Permissions::from_mode(0o600))
        .expect("modalità 0600 dell'evidenza");

    let before = fs::symlink_metadata(&evidence).expect("evidenza presente");
    let bytes_before = fs::read(&evidence).expect("contenuto leggibile");

    let finished = run_to_exit(scratch.base());
    assert_eq!(
        finished.status.code(),
        Some(1),
        "uscita operativa:\n{}",
        finished.stderr
    );
    assert!(
        finished
            .stderr
            .contains("avvio non riuscito: apertura dell'endpoint amministrativo fallita"),
        "la diagnosi nomina l'endpoint:\n{}",
        finished.stderr
    );
    assert!(
        finished
            .stderr
            .contains("evidenza dell'endpoint amministrativo inattesa"),
        "l'evidenza orfana è classificata come inattesa:\n{}",
        finished.stderr
    );
    assert!(
        finished
            .stderr
            .contains("contenuto dell'evidenza non riconosciuto"),
        "l'invalidità è dichiarata:\n{}",
        finished.stderr
    );
    assert!(
        finished.stderr.contains("nessuna rimozione"),
        "il rifiuto dichiara di non rimuovere:\n{}",
        finished.stderr
    );
    assert!(
        !finished.stderr.contains(" pronto:"),
        "nessuna prontezza dopo il rifiuto:\n{}",
        finished.stderr
    );
    assert!(finished.stdout.is_empty(), "standard output vuoto");

    assert!(
        fs::symlink_metadata(&entry).is_err(),
        "nessun socket viene creato"
    );
    let after = fs::symlink_metadata(&evidence).expect("l'evidenza resta al suo posto");
    assert_eq!(after.ino(), before.ino(), "l'evidenza non è sostituita");
    assert_eq!(
        after.dev(),
        before.dev(),
        "l'evidenza è sullo stesso dispositivo"
    );
    assert!(after.file_type().is_file(), "resta un file regolare");
    assert_eq!(
        fs::read(&evidence).expect("contenuto leggibile"),
        bytes_before,
        "il contenuto dell'evidenza non cambia"
    );
}

#[test]
fn a_socket_with_mismatched_evidence_is_preserved_and_startup_fails() {
    // L'evidenza descrive il socket del daemon terminato con SIGKILL; una voce
    // con identità diversa ne occupa il nome. L'identità discordante produce un
    // rifiuto e la voce sostitutiva resta.
    let scratch = Scratch::new("stale-evidence");
    let mut first = Running::spawn(scratch.base(), "stale-first");
    first.wait_ready();
    let state = scratch.state();
    let entry = endpoint(&state);
    let evidence = state.join(EVIDENCE_FILE);
    assert!(
        evidence.exists(),
        "l'avvio persiste l'evidenza accanto al socket"
    );
    let status = first.kill();
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(9), "terminazione forzata: {status}");
    }

    // La voce sostitutiva viene creata accanto e poi rinominata sul nome: i due
    // inode coesistono, quindi il nuovo non può coincidere con quello descritto
    // dall'evidenza. La sostituzione non è compiuta da Totum.
    let other = state.join("other.sock");
    let listener = UnixListener::bind(&other).expect("socket sostitutivo creato");
    fs::set_permissions(&other, fs::Permissions::from_mode(0o600))
        .expect("modalità 0600 del socket sostitutivo");
    drop(listener);
    let replacement = fs::symlink_metadata(&other)
        .expect("sostituto presente")
        .ino();
    fs::rename(&other, &entry).expect("voce sostituita");
    let before = fs::symlink_metadata(&entry).expect("sostituto al suo posto");
    assert_eq!(before.ino(), replacement, "il nome indica il sostituto");

    let finished = run_to_exit(scratch.base());
    assert_eq!(
        finished.status.code(),
        Some(1),
        "uscita operativa:\n{}",
        finished.stderr
    );
    assert!(
        finished.stderr.contains("discordante dall'evidenza"),
        "l'identità discordante è dichiarata:\n{}",
        finished.stderr
    );
    assert!(
        finished.stderr.contains("nessuna rimozione"),
        "il rifiuto dichiara di non rimuovere:\n{}",
        finished.stderr
    );
    assert!(
        !finished.stderr.contains(" pronto:"),
        "nessuna prontezza dopo il rifiuto:\n{}",
        finished.stderr
    );

    let after = fs::symlink_metadata(&entry).expect("il sostituto resta");
    assert_eq!(after.ino(), replacement, "la voce sostitutiva è intatta");
    assert!(after.file_type().is_socket(), "resta un socket");
    assert!(evidence.exists(), "l'evidenza resta per la revisione");
}

#[test]
fn a_too_long_endpoint_path_is_reported_before_readiness() {
    // `sun_path` è 103 byte su macOS e 107 su Linux: una base profonda rende
    // impossibile l'endpoint. L'avvio è rifiutato con la diagnosi del limite e
    // senza prontezza, e nessun nome viene accorciato.
    let scratch = Scratch::new("long-path");
    let deep = scratch.base().join("h".repeat(SUN_PATH_LIMIT));
    fs::create_dir(&deep).expect("directory profonda creabile");
    let state = state_under(&deep);
    let entry = endpoint(&state);
    assert!(
        entry.as_os_str().len() > SUN_PATH_LIMIT,
        "il percorso deve superare sun_path: {}",
        entry.display()
    );

    let finished = run_to_exit(&deep);
    assert_eq!(
        finished.status.code(),
        Some(1),
        "uscita operativa:\n{}",
        finished.stderr
    );
    assert!(
        finished
            .stderr
            .contains("percorso dell'endpoint troppo lungo per il sistema"),
        "la diagnosi nomina il limite:\n{}",
        finished.stderr
    );
    assert!(
        finished
            .stderr
            .contains(&format!("limite {SUN_PATH_LIMIT}")),
        "la diagnosi riporta il limite effettivo:\n{}",
        finished.stderr
    );
    assert!(
        !finished.stderr.contains(" pronto:"),
        "nessuna prontezza dopo il rifiuto:\n{}",
        finished.stderr
    );
    assert!(
        fs::symlink_metadata(&entry).is_err(),
        "nessuna voce sostitutiva al posto dell'endpoint"
    );
}

#[test]
fn a_second_instance_is_refused_while_the_first_still_answers() {
    let scratch = Scratch::new("second-instance");
    let state = scratch.state();
    let mut first = Running::spawn(scratch.base(), "first");
    first.wait_ready();
    let endpoint = endpoint(&state);
    admin::query_status(&endpoint).expect("il primo daemon risponde");

    let second = run_to_exit(scratch.base());
    assert_eq!(second.status.code(), Some(1), "stderr:\n{}", second.stderr);
    assert!(
        second.stderr.contains("un'altra istanza detiene il lock"),
        "la seconda istanza è esclusa dal lock:\n{}",
        second.stderr
    );
    assert!(
        !second.stderr.contains(" pronto:"),
        "la seconda istanza non dichiara la prontezza:\n{}",
        second.stderr
    );
    assert_daemon_alive(&mut first);
    admin::query_status(&endpoint).expect("il primo daemon resta raggiungibile dopo il rifiuto");
    first.stop();
}

#[test]
fn status_queries_leave_the_persisted_state_unchanged() {
    let scratch = Scratch::new("read-only");
    let state = scratch.state();
    let mut running = Running::spawn(scratch.base(), "read-only");
    running.wait_ready();
    let endpoint = endpoint(&state);

    let before = snapshot(&state);
    for _ in 0..3 {
        admin::query_status(&endpoint).expect("risposta dal daemon");
    }
    assert_eq!(
        snapshot(&state),
        before,
        "le interrogazioni non modificano documenti, journal o lock"
    );
    running.stop();
}

type Snapshot = Vec<(String, u64, u32, Option<Vec<u8>>)>;

fn snapshot(directory: &Path) -> Snapshot {
    let mut names: Vec<String> = fs::read_dir(directory)
        .expect("directory leggibile")
        .map(|entry| {
            entry
                .expect("voce leggibile")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let metadata = fs::symlink_metadata(directory.join(&name)).expect("metadati");
            let bytes = if metadata.is_file() {
                Some(fs::read(directory.join(&name)).expect("contenuto leggibile"))
            } else {
                None
            };
            (name, metadata.ino(), metadata.mode(), bytes)
        })
        .collect()
}
