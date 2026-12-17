//! Prove di processo di `totum daemon start|stop` e della correzione di
//! `totum autostart install` (D15, AD-051).
//!
//! `daemon start` avvia il vero `totum-daemon` compilato accanto a `totum`: le
//! prove richiedono la build del workspace (`cargo test --workspace`), non solo
//! del pacchetto CLI. Ogni prova usa una HOME temporanea sotto una base breve
//! in `/tmp` — il percorso di `admin.sock` deve stare entro `sun_path` — e la
//! passa al processo figlio: nessuna prova tocca il profilo reale, e
//! l'avvio automatico è letto e scritto soltanto sotto quella HOME.
//!
//! Il daemon avviato dalla CLI non è un figlio della prova: lo era della CLI,
//! che è uscita dopo la prontezza, e il sistema l'ha adottato. Il suo codice
//! d'uscita non è quindi leggibile da qui — l'uscita 0 dopo `shutdown` è provata
//! dal processo vero in `tests/d15_shutdown.rs` del daemon — e l'arresto
//! ordinato è riconosciuto dagli effetti che soltanto lui produce: il processo
//! termina, `admin.sock` e la sua evidenza spariscono e il riavvio successivo
//! non recupera alcun residuo né ripara il journal. Un daemon lasciato vivo da
//! una prova fallita è fermato dal guardia [`Started`].

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::ffi::c_int;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use totum_daemon::admin::{EVIDENCE_FILE, SOCKET_FILE};
use totum_daemon::autostart::{Autostart, Layout, Status};

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const EXIT_PATIENCE: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(20);
/// Scadenza di `totum daemon start` e `totum daemon stop` (specifica D15).
const DAEMON_TIMEOUT: Duration = Duration::from_secs(15);
/// Quanto una prova concede in più alla scadenza: l'ultima interrogazione può
/// restare in attesa per il limite dello scambio del canale.
const SLACK: Duration = Duration::from_secs(10);

const SIGTERM: c_int = 15;
const SIGKILL: c_int = 9;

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
        let base = Path::new("/tmp/totum-cli-d15");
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

    /// Directory degli oggetti di avvio automatico, ricavata dalla sola HOME
    /// del processo figlio: `XDG_CONFIG_HOME` non è impostata, quindi su Linux
    /// è la CLI a ricavarla da `$HOME/.config`.
    fn autostart_directory(&self) -> PathBuf {
        #[cfg(target_os = "macos")]
        {
            self.path.join("Library/LaunchAgents")
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.path.join(".config/systemd/user")
        }
    }

    fn create_state(&self) -> PathBuf {
        let state = self.state();
        fs::create_dir_all(&state).expect("radice di prova creabile");
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700))
            .expect("permessi della radice");
        state
    }

    /// Variabili d'ambiente del processo figlio: la HOME della prova, e su
    /// Linux la radice di stato sotto di essa, come nelle prove di `totum status`.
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

    /// Esegue una copia scritta da questa prova. Su Linux l'`exec` può
    /// fallire con `ETXTBSY`: il figlio avviato da un'altra prova dello stesso
    /// processo, fra `fork` ed `exec`, tiene ancora una copia del descrittore
    /// di scrittura del file. La finestra si chiude da sola, quindi si ritenta.
    fn run_binary(&self, binary: &Path, args: &[&str]) -> Output {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let mut command = Command::new(binary);
            self.environment(&mut command);
            match command.args(args).output() {
                Err(error)
                    if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                result => return result.expect("totum eseguito"),
            }
        }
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
        "binario {} assente: esegui `cargo test --workspace` per compilare anche il daemon",
        path.display()
    );
    path
}

/// Copia della CLI, da sola in una directory: accanto a lei non c'è alcun
/// `totum-daemon`.
fn cli_copy(scratch: &Scratch) -> PathBuf {
    let directory = scratch.path.join("bin");
    fs::create_dir(&directory).expect("directory della copia");
    let copy = directory.join("totum");
    fs::copy(env!("CARGO_BIN_EXE_totum"), &copy).expect("CLI copiata da sola");
    copy
}

// --- processi ----------------------------------------------------------------

fn signal(pid: u32, sig: c_int) -> bool {
    let pid = i32::try_from(pid).expect("identificativo di processo");
    // SAFETY: `kill` è una chiamata di sistema; agisce sul processo indicato e
    // non legge né scrive memoria del chiamante.
    unsafe { kill(pid, sig) == 0 }
}

/// Stato e riga di comando del processo come li riporta `ps`; `None` se non
/// esiste. Lo stato `Z` è un processo terminato e non ancora raccolto.
fn process(pid: u32) -> Option<(String, String)> {
    let output = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "stat=,command="])
        .output()
        .expect("ps eseguito");
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let line = text.lines().next()?.trim();
    if line.is_empty() {
        return None;
    }
    let (state, command) = line.split_once(char::is_whitespace)?;
    Some((state.to_owned(), command.trim().to_owned()))
}

/// Vero se esiste un processo vivo con quell'identificativo.
fn alive(pid: u32) -> bool {
    process(pid).is_some_and(|(state, _)| !state.starts_with('Z'))
}

/// Vero se il processo è ancora quel daemon: la riga di comando è il percorso
/// con cui la CLI l'ha avviato, o la sua forma canonica.
fn is_daemon(pid: u32, daemon: &Path) -> bool {
    let Some((state, command)) = process(pid) else {
        return false;
    };
    if state.starts_with('Z') {
        return false;
    }
    let given = daemon.to_string_lossy();
    command == given || fs::canonicalize(daemon).is_ok_and(|real| command == real.to_string_lossy())
}

/// Attende, con una scadenza, che il processo non esista più.
fn wait_gone(pid: u32, what: &str) {
    let deadline = Instant::now() + EXIT_PATIENCE;
    while alive(pid) {
        assert!(
            Instant::now() < deadline,
            "{what} (pid {pid}) è ancora vivo dopo {EXIT_PATIENCE:?}"
        );
        thread::sleep(POLL);
    }
}

/// Arresto di un processo della prova rimasto vivo: SIGTERM — per il daemon
/// l'arresto ordinato — e, se non basta entro la pazienza, SIGKILL.
fn terminate(pid: u32, still_running: impl Fn() -> bool) {
    signal(pid, SIGTERM);
    let deadline = Instant::now() + EXIT_PATIENCE;
    while still_running() {
        if Instant::now() >= deadline {
            signal(pid, SIGKILL);
            return;
        }
        thread::sleep(POLL);
    }
}

/// Daemon avviato dalla CLI e non ancora fermato.
///
/// L'identificativo da solo non basta, perché può essere riususo: il guardia
/// ferma soltanto un processo che sia ancora quel daemon.
struct Started {
    pid: u32,
    daemon: PathBuf,
    stopped: bool,
}

impl Started {
    fn new(pid: u32) -> Self {
        Self {
            pid,
            daemon: daemon_binary(),
            stopped: false,
        }
    }

    fn running(&self) -> bool {
        is_daemon(self.pid, &self.daemon)
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        if !self.stopped && self.running() {
            terminate(self.pid, || self.running());
        }
    }
}

/// Un processo qualunque avviato da una prova, da fermare se resta vivo.
struct Process(u32);

impl Drop for Process {
    fn drop(&mut self) {
        if alive(self.0) {
            terminate(self.0, || alive(self.0));
        }
    }
}

/// Identificativo riportato dalla CLI fra `open` e `close`.
fn reported_pid(text: &str, open: &str, close: &str) -> u32 {
    let rest = text
        .split_once(open)
        .unwrap_or_else(|| panic!("identificativo di processo assente in: {text}"))
        .1;
    rest.split_once(close)
        .unwrap_or_else(|| panic!("identificativo di processo senza fine in: {text}"))
        .0
        .trim()
        .parse()
        .expect("identificativo di processo")
}

/// Daemon avviato direttamente dalla prova, come figlio: la sua riga di
/// prontezza e il suo codice d'uscita sono leggibili.
struct Running {
    child: Child,
    stderr: PathBuf,
}

impl Running {
    fn spawn(scratch: &Scratch) -> Self {
        let stderr = scratch.path.join("daemon.err");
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

    /// Arresto ordinato con SIGTERM e attesa dell'uscita.
    fn terminate(&mut self) -> ExitStatus {
        assert!(signal(self.child.id(), SIGTERM), "SIGTERM al daemon",);
        self.wait_exit()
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

    /// Arresto non ordinato: `SIGKILL`, con lo stato d'uscita.
    fn kill(mut self) -> ExitStatus {
        self.child.kill().expect("SIGKILL inviato");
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

// --- canale amministrativo ---------------------------------------------------

fn framed(document: &str) -> Vec<u8> {
    let mut frame = Vec::with_capacity(4 + document.len());
    frame.extend_from_slice(&(document.len() as u32).to_be_bytes());
    frame.extend_from_slice(document.as_bytes());
    frame
}

fn read_frame(stream: &mut std::os::unix::net::UnixStream) -> io::Result<Vec<u8>> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut header = [0u8; 4];
    stream.read_exact(&mut header)?;
    let length = u32::from_be_bytes(header) as usize;
    let mut document = vec![0u8; length];
    stream.read_exact(&mut document)?;
    Ok(document)
}

/// Tipo di un messaggio del contratto, letto dal documento senza decodificarlo.
fn message_type(document: &[u8]) -> String {
    let text = String::from_utf8_lossy(document).into_owned();
    let rest = text.split_once("\"type\":\"").expect("tipo nel documento");
    rest.1.split_once('"').expect("fine del tipo").0.to_owned()
}

/// Un `statusReport` con una correlazione diversa da quella della richiesta:
/// una risposta che il client della CLI non accetta.
const WRONG_CORRELATION: &str = r#"{"surface":"admin","version":{"major":1,"minor":0},"id":"reply.1","type":"statusReport","correlationId":"other.message","hubVersion":"9.9.9","identity":{"state":"notInitialized"}}"#;

/// Server finto sull'endpoint amministrativo: risponde a ogni richiesta con
/// una risposta dalla correlazione diversa e registra il tipo di ogni
/// richiesta ricevuta.
struct Foreign {
    endpoint: PathBuf,
    requests: Arc<Mutex<Vec<String>>>,
    halt: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Foreign {
    fn bind(endpoint: &Path) -> Self {
        let listener = UnixListener::bind(endpoint).expect("server finto in ascolto");
        fs::set_permissions(endpoint, fs::Permissions::from_mode(0o600))
            .expect("modalità del socket finto");
        listener
            .set_nonblocking(true)
            .expect("listener non bloccante");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let halt = Arc::new(AtomicBool::new(false));
        let (queue, stop, listener) = (Arc::clone(&requests), Arc::clone(&halt), listener);
        let worker = thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // Su BSD e macOS lo stato non bloccante del listener è
                        // ereditato dal socket accettato: la connessione torna
                        // bloccante, perché si legge e si scrive una volta.
                        stream
                            .set_nonblocking(false)
                            .expect("connessione bloccante");
                        if let Ok(request) = read_frame(&mut stream) {
                            queue
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .push(message_type(&request));
                            let _ = stream.write_all(&framed(WRONG_CORRELATION));
                        }
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(error) => panic!("accettazione del server finto: {error}"),
                }
            }
        });
        Self {
            endpoint: endpoint.to_path_buf(),
            requests,
            halt,
            worker: Some(worker),
        }
    }

    fn requests(&self) -> Vec<String> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for Foreign {
    fn drop(&mut self) {
        self.halt.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            worker.join().expect("server finto terminato");
        }
        let _ = fs::remove_file(&self.endpoint);
    }
}

// --- avvio automatico --------------------------------------------------------

fn autostart_layout(directory: PathBuf) -> Layout {
    #[cfg(target_os = "macos")]
    {
        Layout::launch_agent(directory)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Layout::systemd_user(directory, true)
    }
}

/// Programma registrato nell'avvio automatico della HOME della prova, letto
/// con la libreria del daemon; `None` se non c'è alcuna registrazione.
fn registration(scratch: &Scratch) -> Option<PathBuf> {
    let autostart = Autostart::new(autostart_layout(scratch.autostart_directory()));
    match autostart.status().expect("stato leggibile") {
        Status::Registered { program } => Some(program),
        Status::Absent => None,
        other => panic!("registrazione inattesa: {other:?}"),
    }
}

/// Testo dell'oggetto di avvio automatico della HOME della prova, come lo
/// scrive la CLI.
fn registration_text(scratch: &Scratch) -> String {
    #[cfg(target_os = "macos")]
    {
        fs::read_to_string(
            scratch
                .autostart_directory()
                .join("app.homun.totum.daemon.plist"),
        )
        .expect("Launch Agent scritto")
    }
    #[cfg(not(target_os = "macos"))]
    {
        let unit = fs::read_to_string(scratch.autostart_directory().join("totum-daemon.service"))
            .expect("unità scritta");
        let link = fs::read_link(
            scratch
                .autostart_directory()
                .join("default.target.wants/totum-daemon.service"),
        )
        .expect("collegamento scritto");
        assert_eq!(link, Path::new("../totum-daemon.service"));
        unit
    }
}

/// Un oggetto del profilo reale come lo lascia una registrazione: dimensione,
/// data di modifica in nanosecondi dall'epoca e contenuto.
#[derive(Debug, PartialEq)]
struct Object(u64, i128, Vec<u8>);

/// Gli oggetti di avvio automatico di Totum nel profilo reale della prova
/// (dimensione, data di modifica e contenuto), letti e mai scritti: servono a
/// dimostrare che la CLI ha usato la HOME del processo figlio.
#[derive(Debug, PartialEq)]
struct RealProfile(Vec<(PathBuf, Option<Object>)>);

impl RealProfile {
    fn snapshot() -> Self {
        let mut paths = Vec::new();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        #[cfg(target_os = "macos")]
        if let Some(home) = home {
            paths.push(home.join("Library/LaunchAgents/app.homun.totum.daemon.plist"));
        }
        #[cfg(not(target_os = "macos"))]
        {
            if let Some(config) = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from) {
                paths.push(config.join("systemd/user/totum-daemon.service"));
            }
            if let Some(home) = home {
                paths.push(home.join(".config/systemd/user/totum-daemon.service"));
                paths.push(
                    home.join(".config/systemd/user/default.target.wants/totum-daemon.service"),
                );
            }
        }
        RealProfile(
            paths
                .into_iter()
                .map(|path| {
                    let state = fs::symlink_metadata(&path).ok().map(|metadata| {
                        let modified = metadata
                            .modified()
                            .ok()
                            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|elapsed| elapsed.as_nanos() as i128)
                            .unwrap_or_default();
                        let bytes = if metadata.is_file() {
                            fs::read(&path).unwrap_or_default()
                        } else {
                            Vec::new()
                        };
                        Object(metadata.len(), modified, bytes)
                    });
                    (path, state)
                })
                .collect(),
        )
    }
}

// --- prove -------------------------------------------------------------------

/// Il ciclo completo: `stop` senza daemon, `start` con il pid, un secondo
/// `start` già in esecuzione, `stop` con l'arresto ordinato, un secondo `stop`
/// non in esecuzione e un nuovo avvio sulla stessa radice.
#[test]
fn start_launches_the_daemon_and_stop_stops_it_in_order() {
    let scratch = Scratch::new("cycle");
    let state = scratch.state();

    let output = scratch.run(&["daemon", "stop"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "Il daemon non è in esecuzione.\n");
    assert!(output.stderr.is_empty(), "stderr vuoto");
    assert!(!state.exists(), "nessuno stato creato da `daemon stop`");

    let output = scratch.run(&["daemon", "start"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(output.stderr.is_empty(), "stderr vuoto");
    let out = stdout(&output);
    let pid = reported_pid(&out, "Daemon avviato (pid ", ").\n");
    assert_eq!(out, format!("Daemon avviato (pid {pid}).\n"));
    let mut started = Started::new(pid);
    let daemon = started.daemon.display().to_string();
    assert!(
        started.running(),
        "il pid riportato {pid} è il processo {daemon}"
    );

    let output = scratch.run(&["status"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("Daemon: raggiungibile"));

    let output = scratch.run(&["daemon", "start"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "Il daemon è già in esecuzione.\n");
    assert!(output.stderr.is_empty(), "stderr vuoto");
    assert!(
        started.running(),
        "il secondo avvio non tocca il daemon in esecuzione"
    );

    let began = Instant::now();
    let output = scratch.run(&["daemon", "stop"]);
    assert!(
        began.elapsed() < DAEMON_TIMEOUT + SLACK,
        "`daemon stop` rispetta la scadenza: {:?}",
        began.elapsed()
    );
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "Daemon fermato.\n");
    assert!(output.stderr.is_empty(), "stderr vuoto");
    started.stopped = true;

    // L'arresto è stato ordinato: il processo termina e l'endpoint con la sua
    // evidenza sono rimossi — soltanto l'arresto ordinato lo fa — quindi un
    // nuovo `stop` non trova più nessuno in ascolto.
    wait_gone(pid, "il daemon fermato");
    assert!(
        fs::symlink_metadata(state.join(SOCKET_FILE)).is_err(),
        "admin.sock non resta nel filesystem"
    );
    assert!(
        fs::symlink_metadata(state.join(EVIDENCE_FILE)).is_err(),
        "l'evidenza non resta nel filesystem"
    );
    let output = scratch.run(&["daemon", "stop"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "Il daemon non è in esecuzione.\n");
    let output = scratch.run(&["status"]);
    assert_eq!(code(&output), 1);

    // Il journal è stato chiuso dall'arresto ordinato e nessun residuo è
    // rimasto: un riavvio diretto, di cui si legge lo standard error, non
    // ripara il motore né recupera l'endpoint, e il processo esce con 0.
    let mut restarted = Running::spawn(&scratch);
    let log = restarted.wait_ready();
    assert!(
        !log.contains("ripristino del motore") && !log.contains("residuo rimosso"),
        "riavvio pulito dopo `totum daemon stop`:\n{log}"
    );
    assert_eq!(
        restarted.terminate().code(),
        Some(0),
        "uscita ordinata:\n{}",
        restarted.log()
    );

    // Sulla stessa radice la CLI avvia e ferma di nuovo.
    let output = scratch.run(&["daemon", "start"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let out = stdout(&output);
    let again = reported_pid(&out, "Daemon avviato (pid ", ").\n");
    assert_ne!(again, pid, "un processo nuovo");
    let mut second = Started::new(again);
    assert!(second.running());
    let output = scratch.run(&["daemon", "stop"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "Daemon fermato.\n");
    wait_gone(again, "il secondo daemon fermato");
    second.stopped = true;
}

/// Dopo una morte non ordinata il socket residuo è ancora sul disco e nessun
/// daemon è in ascolto: `stop` dice che non è in esecuzione senza toccare il
/// residuo — è il riavvio a recuperarlo — e `start` riparte da quello stato.
#[test]
fn stop_after_an_unorderly_death_reports_not_running_and_leaves_the_residue() {
    let scratch = Scratch::new("residue");
    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();
    let state = scratch.state();
    // `kill` invia SIGKILL: socket ed evidenza restano nel filesystem.
    assert_eq!(daemon.kill().signal(), Some(9));
    let socket = fs::symlink_metadata(state.join(SOCKET_FILE)).expect("socket residuo");
    let inode = std::os::unix::fs::MetadataExt::ino(&socket);

    let output = scratch.run(&["daemon", "stop"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "Il daemon non è in esecuzione.\n");
    assert!(output.stderr.is_empty(), "stderr vuoto");
    assert_eq!(
        std::os::unix::fs::MetadataExt::ino(
            &fs::symlink_metadata(state.join(SOCKET_FILE)).expect("il residuo resta")
        ),
        inode,
        "`daemon stop` non rimuove il residuo"
    );

    let output = scratch.run(&["daemon", "start"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let out = stdout(&output);
    let mut started = Started::new(reported_pid(&out, "Daemon avviato (pid ", ").\n"));
    assert!(started.running());
    // Il numero di inode non distingue il socket nuovo dal residuo: Linux può
    // riassegnare subito l'inode appena liberato. Che l'endpoint sia del
    // processo nuovo lo prova `status`, che riceve una risposta valida.
    assert!(
        fs::symlink_metadata(state.join(SOCKET_FILE))
            .expect("endpoint del daemon nuovo")
            .file_type()
            .is_socket(),
        "il daemon nuovo ha ricreato l'endpoint"
    );
    let output = scratch.run(&["status"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let output = scratch.run(&["daemon", "stop"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "Daemon fermato.\n");
    started.stopped = true;
}

/// Un daemon che non riesce a partire è riportato con il suo codice d'uscita e
/// con il suggerimento di eseguirlo in primo piano o di usare `totum doctor`,
/// subito e non dopo la scadenza.
#[test]
fn start_reports_a_daemon_that_exits_before_readiness() {
    let scratch = Scratch::new("early");
    let state = scratch.create_state();
    // Uno schema futuro della configurazione ferma l'avvio con codice 1.
    let config = state.join("config.json");
    fs::write(&config, b"{\"schemaVersion\":2}\n").expect("configurazione di prova");
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).expect("0600");

    let began = Instant::now();
    let output = scratch.run(&["daemon", "start"]);
    let elapsed = began.elapsed();
    assert_eq!(code(&output), 1);
    assert!(output.stdout.is_empty(), "nessun avvio dichiarato");
    let err = stderr(&output);
    for needle in [
        "è terminato prima di diventare pronto (codice 1)",
        "in primo piano",
        "totum doctor",
    ] {
        assert!(err.contains(needle), "{needle} assente: {err}");
    }
    assert!(
        err.contains(&daemon_binary().display().to_string()),
        "il messaggio nomina il daemon cercato: {err}"
    );
    assert!(
        elapsed < DAEMON_TIMEOUT,
        "l'uscita del figlio è riportata senza attendere la scadenza: {elapsed:?}"
    );
    let output = scratch.run(&["daemon", "stop"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "Il daemon non è in esecuzione.\n");
}

/// Un processo avviato che non diventa mai pronto: dopo la scadenza l'uscita è
/// 1 e il processo non viene ucciso.
#[test]
fn start_leaves_a_process_that_never_becomes_ready_alive() {
    let scratch = Scratch::new("silent");
    let cli = cli_copy(&scratch);
    let fake = cli.with_file_name("totum-daemon");
    fs::write(&fake, b"#!/bin/sh\nexec sleep 300\n").expect("finto daemon scritto");
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).expect("eseguibile");

    let began = Instant::now();
    let output = scratch.run_binary(&cli, &["daemon", "start"]);
    let elapsed = began.elapsed();
    // Subito il guardia: da qui in poi il processo avviato non resta vivo se
    // una verifica fallisce.
    let process = Process(reported_pid(&stderr(&output), "(pid ", ")"));
    assert_eq!(code(&output), 1);
    assert!(output.stdout.is_empty(), "nessun avvio dichiarato");
    let err = stderr(&output);
    assert!(
        err.contains("entro 15 secondi") && err.contains("lasciato in esecuzione"),
        "{err}"
    );
    assert!(
        DAEMON_TIMEOUT <= elapsed && elapsed < DAEMON_TIMEOUT + SLACK,
        "l'attesa è quella della scadenza: {elapsed:?}"
    );
    assert!(alive(process.0), "il processo avviato non è stato ucciso");
    assert!(
        !scratch.state().exists(),
        "il finto daemon non crea lo stato"
    );
}

/// Un endpoint che c'è ma non dà una risposta valida non è né un daemon in
/// esecuzione né un daemon fermo: entrambi i comandi escono con 1 e la
/// diagnosi, senza avviare né fermare nulla; `stop` non invia mai `shutdown`.
#[test]
fn an_endpoint_without_a_valid_answer_is_reported_and_nothing_is_started_or_stopped() {
    let scratch = Scratch::new("foreign");
    let state = scratch.create_state();
    let foreign = Foreign::bind(&state.join(SOCKET_FILE));
    // La CLI è sola: se `start` arrivasse ad avviare, lo direbbe con un
    // errore diverso, quello del daemon non trovato accanto.
    let cli = cli_copy(&scratch);

    let output = scratch.run_binary(&cli, &["daemon", "stop"]);
    assert_eq!(code(&output), 1);
    assert!(output.stdout.is_empty(), "nessun fermo dichiarato");
    let err = stderr(&output);
    assert!(
        err.contains("canale amministrativo non disponibile")
            && err.contains("correlazione della risposta assente o diversa"),
        "{err}"
    );

    let output = scratch.run_binary(&cli, &["daemon", "start"]);
    assert_eq!(code(&output), 1);
    assert!(output.stdout.is_empty(), "nessun avvio dichiarato");
    let err = stderr(&output);
    assert!(
        err.contains("canale amministrativo non disponibile") && !err.contains("non trovato"),
        "la CLI non è arrivata ad avviare: {err}"
    );

    assert_eq!(
        foreign.requests(),
        ["getStatus", "getStatus"],
        "una domanda per comando e nessun `shutdown`"
    );
    drop(foreign);

    // Una radice non utilizzabile non è un daemon fermo: nessuno dei due
    // comandi lo dichiara e nulla viene creato.
    let blocked = Scratch::new("blocked");
    let component = blocked.path.join(if cfg!(target_os = "macos") {
        "Library"
    } else {
        "state"
    });
    fs::write(&component, b"non una directory").expect("file al posto di un antenato");
    for args in [["daemon", "stop"], ["daemon", "start"]] {
        let output = blocked.run(&args);
        assert_eq!(code(&output), 1, "{args:?}: {}", stderr(&output));
        assert!(output.stdout.is_empty(), "{args:?}");
        assert!(
            stderr(&output).contains("canale amministrativo non disponibile"),
            "{args:?}"
        );
    }
    assert_eq!(fs::read(&component).unwrap(), b"non una directory");
}

/// Senza `totum-daemon` accanto alla CLI, `daemon start` e `autostart install`
/// escono con 1 e il percorso cercato, prima di qualunque scrittura.
#[test]
fn start_and_autostart_install_require_the_daemon_beside_the_cli() {
    let scratch = Scratch::new("alone");
    let cli = cli_copy(&scratch);
    let real = RealProfile::snapshot();

    let output = scratch.run_binary(&cli, &["daemon", "start"]);
    assert_eq!(code(&output), 1);
    assert!(output.stdout.is_empty());
    let err = stderr(&output);
    assert!(
        err.contains("totum-daemon non trovato accanto a questo eseguibile")
            && err.contains("/bin/totum-daemon"),
        "{err}"
    );
    assert!(!scratch.state().exists(), "nessuno stato creato");

    let output = scratch.run_binary(&cli, &["autostart", "install"]);
    assert_eq!(code(&output), 1);
    assert!(output.stdout.is_empty());
    let err = stderr(&output);
    assert!(
        err.contains("totum-daemon non trovato accanto a questo eseguibile")
            && err.contains("/bin/totum-daemon"),
        "{err}"
    );
    assert!(
        !scratch.autostart_directory().exists(),
        "nessuna scrittura prima dell'errore"
    );
    assert_eq!(RealProfile::snapshot(), real, "il profilo reale è intatto");
}

/// `totum autostart install` registra `totum-daemon` — accanto alla CLI, non
/// la CLI — nella HOME del processo figlio; `remove` lo elimina.
#[test]
fn autostart_install_registers_the_daemon_and_not_the_cli() {
    let scratch = Scratch::new("autostart");
    let daemon = daemon_binary();
    let cli = Path::new(env!("CARGO_BIN_EXE_totum"));
    let real = RealProfile::snapshot();

    let output = scratch.run(&["autostart", "status"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let status = stdout(&output);
    if status.contains("Unavailable") {
        if cfg!(target_os = "macos") {
            panic!("su macOS il Launch Agent è sempre disponibile: {status}");
        }
        // Senza systemd il meccanismo non è disponibile, come nelle prove di
        // D10: la registrazione non è possibile.
        return;
    }
    assert!(status.contains("Absent"), "{status}");

    let output = scratch.run(&["autostart", "install"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let out = stdout(&output);
    assert!(
        out.contains(&format!(
            "Avvio automatico registrato verso {}.",
            daemon.display()
        )),
        "{out}"
    );
    // Il programma registrato, letto con la libreria, è il daemon; il CLI
    // path è un prefisso di quello del daemon, quindi il confronto è sul
    // programma decodificato e sull'elemento intero del documento.
    assert_eq!(registration(&scratch).as_deref(), Some(daemon.as_path()));
    let text = registration_text(&scratch);
    assert!(text.contains(&daemon.display().to_string()), "{text}");
    assert!(
        !text.contains(&format!("{}</string>", cli.display()))
            && !text.contains(&format!("\"{}\"", cli.display())),
        "la CLI non è il programma registrato: {text}"
    );
    let output = scratch.run(&["autostart", "status"]);
    assert!(
        stdout(&output).contains("Registered"),
        "{}",
        stdout(&output)
    );
    assert_eq!(RealProfile::snapshot(), real, "il profilo reale è intatto");

    let output = scratch.run(&["autostart", "remove"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("Avvio automatico rimosso"));
    assert_eq!(registration(&scratch), None);
    assert_eq!(RealProfile::snapshot(), real, "il profilo reale è intatto");
}

/// Usi errati: uscita 2 prima di toccare lo stato.
#[test]
fn daemon_rejects_unknown_arguments_without_touching_state() {
    let scratch = Scratch::new("usage");
    for args in [
        vec!["daemon"],
        vec!["daemon", "status"],
        vec!["daemon", "start", "now"],
        vec!["daemon", "stop", "--force"],
        vec!["daemon", "start", "stop"],
    ] {
        let output = scratch.run(&args);
        assert_eq!(code(&output), 2, "{args:?}: {}", stderr(&output));
        assert!(output.stdout.is_empty(), "{args:?}");
    }
    assert!(!scratch.state().exists(), "nessun accesso allo stato");
}
