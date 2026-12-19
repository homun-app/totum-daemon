//! Prove di processo N7 dei comandi `totum projects` con il daemon acceso
//! (AD-059).
//!
//! Da N7 i tre comandi passano dal daemon quando risponde — `listLocalProjects`,
//! `addProject` e `removeProject` sul canale amministrativo — e dal file su
//! disco quando è fermo, come `totum controllers` (D14). Con il daemon in
//! esecuzione la modifica ha effetto subito e lo dice; valgono le regole di N2:
//! senza `--confirm` l'uscita è 1 e nulla è scritto, una cartella non assoluta
//! o che non c'è è rifiutata, togliere non richiede conferma, e gli usi non
//! validi escono con 2 prima di qualunque accesso allo stato. Il log del
//! processo porta `admin.changed` col solo identificativo, come a daemon
//! fermo, e `daemon.started` una volta sola: il daemon non si riavvia.
//!
//! Ogni prova usa una HOME temporanea sotto `/tmp` — il percorso di
//! `admin.sock` deve stare entro `sun_path` — e avvia il vero `totum-daemon`
//! compilato accanto a `totum`: le prove richiedono la build del workspace.
//! Nessun comando tocca il profilo reale, e un daemon lasciato vivo da una
//! prova fallita è fermato dal guardia [`Running`].

#![cfg(any(target_os = "macos", target_os = "linux"))]

#[path = "support/harness.rs"]
mod harness;

use std::ffi::c_int;
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use totum_daemon::administration::{PROJECTS_FILE, project_id_for};

const READY_TIMEOUT: Duration = Duration::from_secs(30);
const EXIT_PATIENCE: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(50);
const SIGTERM: c_int = 15;

unsafe extern "C" {
    /// Invia un segnale a un processo: la funzione della libreria C del
    /// sistema, stesso numero del segnale su macOS e Linux.
    fn kill(pid: c_int, sig: c_int) -> c_int;
}

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-cli-n7");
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

    /// Una cartella di progetto esistente sotto la HOME di prova.
    fn folder(&self, name: &str) -> PathBuf {
        let path = self.path.join(name);
        fs::create_dir(&path).expect("cartella di prova creata");
        path.canonicalize().expect("percorso canonico")
    }

    fn environment(&self, command: &mut Command) {
        command.env("HOME", &self.path);
        if cfg!(not(target_os = "macos")) {
            command.env("XDG_STATE_HOME", self.path.join("state"));
            command.env("XDG_CONFIG_HOME", self.path.join("config"));
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_totum"));
        self.environment(&mut command);
        harness::output(command.args(args)).expect("totum eseguito")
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

fn text(path: &Path) -> String {
    path.to_str().expect("percorso UTF-8").to_owned()
}

fn daemon_binary() -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_totum")).with_file_name("totum-daemon");
    assert!(
        path.is_file(),
        "binario {} assente: esegui `cargo test --workspace` per compilarlo",
        path.display()
    );
    path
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
        let child = harness::spawn(command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(
            Stdio::from(File::create(&stderr).expect("log standard error")),
        ))
        .expect("daemon avviato");
        Running { child, stderr }
    }

    fn log(&self) -> String {
        fs::read_to_string(&self.stderr).unwrap_or_default()
    }

    fn wait_ready(&mut self) {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let log = self.log();
            // La lettura può avvenire a metà scrittura: la riga deve essere completa.
            if let Some(marker) = log.find(" pronto:")
                && log[marker..].contains('\n')
            {
                return;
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
    fn terminate(&mut self) {
        // SAFETY: `kill` è una chiamata di sistema; agisce sul processo
        // indicato e non legge né scrive memoria del chiamante.
        let sent = unsafe { kill(i32::try_from(self.child.id()).expect("pid"), SIGTERM) == 0 };
        assert!(sent, "SIGTERM al daemon");
        let status = self.wait_exit();
        assert_eq!(
            status.code(),
            Some(0),
            "arresto ordinato: {status}\n{}",
            self.log()
        );
    }

    fn wait_exit(&mut self) -> std::process::ExitStatus {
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

/// L'identificativo che `totum projects add` ha stampato: `Progetto <id> …`.
fn added_id(output: &Output) -> String {
    let listing = stdout(output);
    let id = listing
        .strip_prefix("Progetto ")
        .and_then(|rest| rest.split(' ').next())
        .unwrap_or_else(|| panic!("riga dell'aggiunta inattesa: {listing}"));
    assert!(
        id.strip_prefix("prj.").is_some_and(|hex| hex.len() == 16),
        "identificativo fuori formato: {id}"
    );
    id.to_owned()
}

#[test]
fn projects_pass_through_the_running_daemon_and_have_effect_at_once() {
    let scratch = Scratch::new("live");
    let state = harness::initialize(&scratch.state());
    let folder = scratch.folder("totum-daemon");
    let other = scratch.folder("altro");
    let canonical = text(&folder);
    let projects = state.join(PROJECTS_FILE);
    let mut daemon = Running::spawn(&scratch);
    daemon.wait_ready();

    // L'elenco vuoto viene dal daemon, e la lettura non crea nulla.
    let output = scratch.run(&["projects"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("Nessun progetto configurato."));
    assert!(!projects.exists(), "la lettura non crea nulla");

    // L'aggiunta passa dal daemon: ha effetto subito, lo dice, e scrive il
    // file nella forma di sempre — con la protezione di ogni documento della
    // radice — mentre il lock è detenuto dal daemon.
    let label = "Totum daemon";
    let output = scratch.run(&["projects", "add", &canonical, "--label", label, "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let id = added_id(&output);
    let listing = stdout(&output);
    assert!(
        listing.contains(&format!(
            "Progetto {id} aggiunto, revisione 1; ha effetto subito."
        )),
        "{listing}"
    );
    assert!(!listing.contains("prossimo avvio"), "{listing}");
    let document = fs::read_to_string(&projects).expect("projects.json");
    assert!(document.contains("\"revision\":1"), "{document}");
    assert!(document.contains(&id) && document.contains(&canonical));
    assert!(document.contains(&format!("\"label\":\"{label}\"")));
    assert_eq!(
        fs::metadata(&projects)
            .expect("protezioni")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    // L'elenco, con e senza `list`, mostra identificativo, etichetta e percorso.
    for args in [vec!["projects"], vec!["projects", "list"]] {
        let output = scratch.run(&args);
        assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
        assert!(
            stdout(&output).contains(&format!("{id} label={label} path={canonical}")),
            "{}",
            stdout(&output)
        );
    }

    // La stessa cartella, senza conferma: nulla cambia.
    let before = fs::read(&projects).expect("elenco");
    let output = scratch.run(&["projects", "add", &canonical]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains(&format!("Progetto {id} già presente.")));
    assert_eq!(fs::read(&projects).expect("elenco"), before);

    // Senza conferma una cartella nuova è rifiutata dal daemon: uscita 1,
    // il codice del rifiuto, e nulla è scritto.
    let other_text = text(&other);
    let output = scratch.run(&["projects", "add", &other_text]);
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("ConfirmationRequired"),
        "{}",
        stderr(&output)
    );
    assert!(!stdout(&output).contains("Progetto"), "{}", stdout(&output));
    assert_eq!(fs::read(&projects).expect("elenco intatto"), before);

    // Una cartella non assoluta è rifiutata dalla libreria, con lo stesso
    // testo di `totum projects add` a daemon fermo, prima di chiedere al
    // daemon: il contratto non porta un percorso che non sia assoluto.
    let output = scratch.run(&["projects", "add", "relativa", "--confirm"]);
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("assoluto"), "{}", stderr(&output));
    assert_eq!(fs::read(&projects).expect("elenco intatto"), before);

    // Gli usi non validi escono con 2, prima di qualunque accesso allo stato.
    for args in [
        vec!["projects", "add"],
        vec!["projects", "add", &canonical, "--bogus", "x", "--confirm"],
        vec!["projects", "add", &canonical, "--label"],
        vec!["projects", "remove", "not-an-identifier"],
        vec!["projects", "list", "--confirm"],
        vec!["projects", "bogus"],
    ] {
        let output = scratch.run(&args);
        assert_eq!(code(&output), 2, "argomenti {args:?}: {}", stderr(&output));
    }

    // Togliere non richiede conferma; ripeterlo non è un errore.
    let output = scratch.run(&["projects", "remove", &id]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output).trim(),
        format!("Progetto {id} rimosso, revisione 2; ha effetto subito.")
    );
    let document = fs::read_to_string(&projects).expect("projects.json");
    assert!(document.contains("\"revision\":2") && document.contains("\"projects\":[]"));
    let output = scratch.run(&["projects", "remove", &id]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output).trim(),
        format!("Progetto {id} non era configurato.")
    );

    // Il log del processo, letto dal daemon: le due modifiche col solo
    // identificativo — la traccia della modifica a daemon fermo —, un solo
    // avvio — nessun riavvio — e nessun percorso.
    let output = scratch.run(&["log"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let log = stdout(&output);
    let changes: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("admin.changed"))
        .collect();
    assert_eq!(changes.len(), 2, "{log}");
    assert!(
        changes
            .iter()
            .all(|line| line.contains(&format!("project={id}"))),
        "{log}"
    );
    assert_eq!(
        log.lines()
            .filter(|line| line.contains("daemon.started"))
            .count(),
        1,
        "nessun riavvio: {log}"
    );
    assert!(!log.contains(&canonical) && !log.contains(label), "{log}");

    // Arresto ordinato, e da fermo la stessa aggiunta torna al file: vale dal
    // prossimo avvio.
    daemon.terminate();
    let output = scratch.run(&["projects", "add", &canonical, "--label", label, "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let listing = stdout(&output);
    assert!(
        listing.contains(&format!("Progetto {id} aggiunto, revisione 3"))
            && listing.contains("dal prossimo avvio"),
        "{listing}"
    );
    assert!(id.starts_with("prj."));
    assert_eq!(
        project_id_for(&canonical),
        id,
        "la stessa cartella ha lo stesso identificativo, da fermo e dal vivo"
    );
}

/// Senza un daemon che risponde i comandi restano quelli di N2: la lettura e
/// le modifiche passano al file su disco, e la modifica vale dal prossimo
/// avvio.
#[test]
fn without_a_daemon_the_commands_stay_on_the_file() {
    let scratch = Scratch::new("absent");
    harness::initialize(&scratch.state());
    let output = scratch.run(&["projects"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("Nessun progetto configurato."));
    let folder = scratch.folder("totum-daemon");
    let output = scratch.run(&["projects", "add", &text(&folder), "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("dal prossimo avvio"));
}
