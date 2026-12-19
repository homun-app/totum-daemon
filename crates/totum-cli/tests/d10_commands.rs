//! Prove di processo delle voci D10 di `totum`: `controllers`, `policy`,
//! `agents`, `autostart` e `doctor`.
//!
//! Ogni prova usa una HOME temporanea sotto `/tmp`: nessun comando tocca il
//! profilo reale. Le letture non richiedono il lock; le modifiche lo acquisiscono
//! e pubblicano `controllerChanged` nel journal della stessa radice.

#![cfg(unix)]

use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use totum_daemon::identity;
use totum_daemon::journal::Journal;
use totum_daemon::platform;
use totum_daemon::streaming::{self, Decoded};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// Coordinazione dell'harness fra avvio dei processi figli e lock della radice,
/// come in `tests/lock.rs` e `tests/journal.rs` del daemon.
///
/// Un figlio forchettato eredita i descrittori aperti del padre finché non
/// esegue, e `flock` è legato alla open file description: un riferimento
/// ereditato tiene il lock anche dopo che il padre ha chiuso il proprio
/// descrittore, finché il figlio non lo chiude a `exec`. Le prove di questo
/// binario girano in thread paralleli e ciascuna prepara la propria radice
/// tenendone il lock, poi avvia `totum`, che deve riprenderlo: un figlio avviato
/// da un'altra prova mentre la radice veniva preparata, e che il sistema
/// impiega a far eseguire, fa vedere alla CLI un lock altrui. Chi prende e
/// rilascia un lock prende questo mutex, che ogni `spawn` tiene finché `exec`
/// non è avvenuto: nessun avvio di un figlio può cadere mentre un lock è
/// detenuto. Non è un'attesa e non disattiva il parallelismo delle prove.
static FORKS: Mutex<()> = Mutex::new(());

fn fork_window() -> MutexGuard<'static, ()> {
    FORKS.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let base = Path::new("/tmp/totum-cli-d10");
        fs::create_dir_all(base).expect("directory base creabile");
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

    fn create_state(&self) -> PathBuf {
        let state = self.state();
        fs::create_dir_all(&state).expect("radice di prova creabile");
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700))
            .expect("permessi della radice di prova");
        state
    }

    fn initialize(&self) -> PathBuf {
        let state = self.create_state();
        // Il lock è preso e rilasciato dentro la guardia: `locked` esce prima
        // di `_forks`.
        {
            let _forks = fork_window();
            let verified = platform::prepare_root(&state).expect("radice verificata");
            let mut locked = platform::lock(verified).expect("lock della radice");
            identity::initialize(&mut locked).expect("identità inizializzata");
        }
        state
    }

    fn seed_registry(&self, state: &Path) {
        let json = concat!(
            r#"{"schemaVersion":2,"grantRevision":1,"controllers":[{"id":"ctrl-1","#,
            r#""name":"Telefono","state":"active","revision":1,"grants":{"maxClass":"medium","#,
            r#""destinations":[{"kind":"hub"}],"kinds":["approval","input"]}}]}"#
        );
        let verified = platform::prepare_root(state).expect("radice verificata");
        let _ = fs::remove_file(state.join("controllers.json"));
        let mut file = verified
            .create_file(OsStr::new("controllers.json"))
            .expect("registro di prova");
        file.write_all(json.as_bytes()).expect("scrittura registro");
    }

    fn totum(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_totum"));
        command.env("HOME", &self.path);
        if cfg!(not(target_os = "macos")) {
            command.env("XDG_STATE_HOME", self.path.join("state"));
            command.env("XDG_CONFIG_HOME", self.path.join("config"));
        }
        command
    }

    /// Esegue `totum` e ne attende l'uscita, con standard input nullo e le
    /// altre due condutture raccolte come `Command::output`. La guardia copre
    /// soltanto la `spawn`, che ritorna quando il figlio ha eseguito: l'attesa
    /// dell'uscita resta fuori e le prove restano in parallelo.
    fn run(&self, args: &[&str]) -> Output {
        let child = {
            let _forks = fork_window();
            self.totum()
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("totum eseguito")
        };
        child.wait_with_output().expect("totum terminato")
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

fn entries(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(root)
        .expect("radice leggibile")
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

/// Payload degli eventi del flusso presenti nel journal della radice.
fn journal_events(state: &Path) -> Vec<String> {
    // Anche questo lock vive e muore dentro la guardia: `journal` esce prima
    // di `_forks`.
    let _forks = fork_window();
    let verified = platform::prepare_root(state).expect("radice verificata");
    let locked = platform::lock(verified).expect("lock della radice");
    let shared = locked.share();
    let (journal, _) = Journal::open(shared).expect("journal");
    journal
        .read_after(0, 16)
        .expect("lettura del journal")
        .iter()
        .filter_map(|event| match streaming::decode(&event.payload) {
            Ok(Decoded::Event(event)) => Some(event.payload),
            Ok(Decoded::Foreign) => None,
            Err(error) => panic!("evento del flusso non valido: {error}"),
        })
        .collect()
}

#[test]
fn doctor_reports_the_root_and_creates_nothing() {
    let scratch = Scratch::new("doctor");
    let state = scratch.initialize();
    let before = entries(&state);

    let output = scratch.run(&["doctor"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let report = stdout(&output);
    assert!(report.contains("[ok] radice: modo"), "{report}");
    assert!(report.contains("controllers.json"), "{report}");
    assert!(report.contains("journal.redb"), "{report}");
    assert_eq!(entries(&state), before, "doctor non deve creare file");
}

/// Senza radice di stato il referto è una nota di prima esecuzione e nomina
/// comunque gli endpoint locali — che sulla radice vivono, quindi assenti —,
/// senza creare nulla: è lo stesso referto che, su Windows, nomina le pipe.
#[test]
fn doctor_reports_an_absent_root_with_the_local_endpoints_and_creates_nothing() {
    let scratch = Scratch::new("doctor-absent");
    let output = scratch.run(&["doctor"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let report = stdout(&output);
    assert!(
        report.contains("[nota] radice: assente, prima esecuzione"),
        "{report}"
    );
    assert!(report.contains("[nota] admin.sock: assente"), "{report}");
    assert!(
        report.contains("[nota] controller.sock: assente"),
        "{report}"
    );
    assert!(
        !scratch.state().exists(),
        "doctor non deve creare la radice"
    );
}

#[test]
fn controllers_list_shows_the_registered_controller() {
    let scratch = Scratch::new("list");
    let state = scratch.initialize();
    scratch.seed_registry(&state);

    let output = scratch.run(&["controllers"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let listing = stdout(&output);
    assert!(listing.contains("ctrl-1"), "{listing}");
    assert!(listing.contains("Telefono"), "{listing}");
    assert!(listing.contains("maxClass=medium"), "{listing}");
    assert!(listing.contains("destinations=hub"), "{listing}");

    let output = scratch.run(&["controllers", "list"]);
    assert_eq!(code(&output), 0);
    assert!(stdout(&output).contains("ctrl-1"));
}

#[test]
fn widening_grants_require_confirmation_and_publish_controller_changed() {
    let scratch = Scratch::new("grants");
    let state = scratch.initialize();
    scratch.seed_registry(&state);
    let registry = state.join("controllers.json");
    let before = fs::read(&registry).expect("registro seminato");

    let widened = [
        "controllers",
        "grants",
        "ctrl-1",
        "--max-class",
        "high",
        "--destinations",
        "hub",
        "--kinds",
        "approval,input",
    ];
    let output = scratch.run(&widened);
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("conferma esplicita richiesta"));
    assert_eq!(fs::read(&registry).expect("registro intatto"), before);
    assert!(journal_events(&state).is_empty());

    let mut confirmed = widened.to_vec();
    confirmed.push("--confirm");
    let output = scratch.run(&confirmed);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let updated = fs::read_to_string(&registry).expect("registro aggiornato");
    assert!(updated.contains("\"maxClass\":\"high\""), "{updated}");

    let published = journal_events(&state);
    assert!(
        published.iter().any(|payload| {
            payload.contains("\"controllerChanged\"")
                && payload.contains("\"ctrl-1\"")
                && payload.contains("\"grantsChanged\"")
        }),
        "atteso controllerChanged: {published:?}"
    );
}

#[test]
fn policy_shows_and_requires_confirmation_to_relax() {
    let scratch = Scratch::new("policy");
    let state = scratch.initialize();

    let output = scratch.run(&["policy"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("minimo approvazioni: high"));

    let output = scratch.run(&["policy", "--minimum", "approval", "--class", "low"]);
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("conferma esplicita richiesta"));
    assert!(!state.join("policy.json").exists());

    let output = scratch.run(&[
        "policy",
        "--minimum",
        "approval",
        "--class",
        "low",
        "--confirm",
    ]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("Policy aggiornata."));

    let output = scratch.run(&["policy"]);
    assert!(stdout(&output).contains("minimo approvazioni: low"));

    let output = scratch.run(&["policy", "--minimum", "approval", "--class", "high"]);
    assert_eq!(code(&output), 0, "un inasprimento non richiede conferma");
    let output = scratch.run(&["policy", "--minimum", "approval", "--class", "high"]);
    assert!(stdout(&output).contains("Policy invariata."));

    let output = scratch.run(&["policy", "--bogus"]);
    assert_eq!(code(&output), 2);
}

#[test]
fn agents_list_and_enable_requires_confirmation() {
    let scratch = Scratch::new("agents");
    let state = scratch.initialize();
    let program = scratch.path.join("reference-adapter");
    let program = program.to_str().expect("percorso UTF-8");

    let output = scratch.run(&["agents"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("Nessun adapter configurato."));

    let output = scratch.run(&["agents", "--enable-adapter", program]);
    assert_eq!(code(&output), 1, "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("conferma esplicita richiesta"));
    assert!(!state.join("adapters.json").exists());

    let output = scratch.run(&["agents", "--enable-adapter", program, "--confirm"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("Adapter reference abilitato"));
    assert!(state.join("adapters.json").exists());

    let output = scratch.run(&["agents"]);
    let listing = stdout(&output);
    assert!(listing.contains("reference configured"), "{listing}");
    assert!(listing.contains(program), "{listing}");
    assert!(listing.contains("linked e controllable non sono disponibili"));

    let output = scratch.run(&["agents", "--confirm"]);
    assert_eq!(code(&output), 2);
}

#[test]
fn agents_enable_claude_code_writes_schema_2_with_its_arguments() {
    let scratch = Scratch::new("agents-schema-2");
    let state = scratch.initialize();
    let program = scratch.path.join("claude adapter");
    let program = program.to_str().expect("percorso UTF-8");

    let enable = [
        "agents",
        "enable",
        "claude-code",
        "--program",
        program,
        "--product",
        "claude-code",
        "--surface",
        "cli",
        "--arg",
        "--claude",
        "--arg",
        "/opt/totum test/claude",
        "--arg",
        "a,b",
        "--confirm",
    ];
    let output = scratch.run(&enable);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("Adapter claude-code abilitato"));

    let document = fs::read_to_string(state.join("adapters.json")).expect("adapters.json");
    assert!(document.contains("\"schemaVersion\":2"), "{document}");
    assert!(
        document.contains("\"product\":\"claude-code\""),
        "{document}"
    );
    assert!(document.contains("\"surface\":\"cli\""), "{document}");
    assert!(
        document.contains("\"arguments\":[\"--claude\",\"/opt/totum test/claude\",\"a,b\"]"),
        "gli argomenti passano verbatim, virgole comprese: {document}"
    );

    let output = scratch.run(&["agents"]);
    let listing = stdout(&output);
    for needle in [
        "claude-code configured",
        "product=claude-code",
        "surface=cli",
        "arguments=3",
    ] {
        assert!(listing.contains(needle), "{needle} assente: {listing}");
    }

    // Una voce identica non richiede conferma e non cambia nulla.
    let output = scratch.run(&enable[..enable.len() - 1]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("Adapter claude-code già configurato"));

    // Prodotto o superficie in contraddizione con il nome: uso non valido.
    let output = scratch.run(&[
        "agents",
        "enable",
        "claude-code",
        "--program",
        program,
        "--product",
        "reference",
        "--confirm",
    ]);
    assert_eq!(code(&output), 2);
    assert!(stderr(&output).contains("prodotto"));
    let output = scratch.run(&[
        "agents",
        "enable",
        "claude-code",
        "--program",
        program,
        "--surface",
        "synthetic",
        "--confirm",
    ]);
    assert_eq!(code(&output), 2);
    assert!(stderr(&output).contains("superficie"));
}

/// N4 (AD-059): `gemini-cli`, l'adapter ACP, entra nella tabella chiusa.
/// `totum agents enable` scrive la voce con prodotto `gemini-cli` e
/// superficie `acp`, che sono impliciti nel nome.
#[test]
fn agents_enable_gemini_cli_writes_schema_2_with_the_acp_surface() {
    let scratch = Scratch::new("agents-gemini-cli");
    let state = scratch.initialize();
    let program = scratch.path.join("totum adapter acp");
    let program = program.to_str().expect("percorso UTF-8");

    let enable = [
        "agents",
        "enable",
        "gemini-cli",
        "--program",
        program,
        "--product",
        "gemini-cli",
        "--surface",
        "acp",
        "--arg",
        "--profile",
        "--arg",
        "gemini",
        "--arg",
        "--agent",
        "--arg",
        "/opt/gemini test/cli.js",
        "--confirm",
    ];
    let output = scratch.run(&enable);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("Adapter gemini-cli abilitato"));

    let document = fs::read_to_string(state.join("adapters.json")).expect("adapters.json");
    assert!(document.contains("\"schemaVersion\":2"), "{document}");
    assert!(
        document.contains("\"product\":\"gemini-cli\""),
        "{document}"
    );
    assert!(document.contains("\"surface\":\"acp\""), "{document}");
    assert!(
        document.contains(
            "\"arguments\":[\"--profile\",\"gemini\",\"--agent\",\"/opt/gemini test/cli.js\"]"
        ),
        "gli argomenti passano verbatim, spazi compresi: {document}"
    );

    let output = scratch.run(&["agents"]);
    let listing = stdout(&output);
    for needle in [
        "gemini-cli configured",
        "product=gemini-cli",
        "surface=acp",
        "arguments=4",
    ] {
        assert!(listing.contains(needle), "{needle} assente: {listing}");
    }

    // Una voce identica non richiede conferma e non cambia nulla.
    let output = scratch.run(&enable[..enable.len() - 1]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("Adapter gemini-cli già configurato"));

    // Una superficie in contraddizione col nome: uso non valido.
    let output = scratch.run(&[
        "agents",
        "enable",
        "gemini-cli",
        "--program",
        program,
        "--surface",
        "cli",
        "--confirm",
    ]);
    assert_eq!(code(&output), 2);
    assert!(stderr(&output).contains("superficie"));

    // E si toglie come gli altri.
    let output = scratch.run(&["agents", "disable", "gemini-cli"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(
        stdout(&output).contains("Adapter gemini-cli disabilitato, revisione 2."),
        "{}",
        stdout(&output)
    );
    assert!(
        scratch
            .run(&["agents", "disable", "gemini-cli"])
            .status
            .success()
    );
}

/// AD-054: `totum agents disable <nome>` toglie la voce dal documento, non
/// richiede conferma, pubblica un solo `adapterChanged` e ripeterlo non
/// cambia nulla.
#[test]
fn agents_disable_removes_the_entry_without_confirmation_and_is_idempotent() {
    let scratch = Scratch::new("agents-disable");
    let state = scratch.initialize();
    let program = scratch.path.join("claude adapter");
    let program = program.to_str().expect("percorso UTF-8");

    // Un adapter mai configurato non è un errore e non scrive nulla.
    let output = scratch.run(&["agents", "disable", "claude-code"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("Adapter claude-code non era configurato."));
    assert!(!state.join("adapters.json").exists());
    assert!(journal_events(&state).is_empty());

    let enabled = scratch.run(&[
        "agents",
        "enable",
        "claude-code",
        "--program",
        program,
        "--arg",
        "--claude",
        "--confirm",
    ]);
    assert_eq!(code(&enabled), 0, "stderr: {}", stderr(&enabled));
    let before = fs::read_to_string(state.join("adapters.json")).expect("adapters.json");

    let output = scratch.run(&["agents", "disable", "claude-code"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(
        stdout(&output).contains("Adapter claude-code disabilitato, revisione 2."),
        "{}",
        stdout(&output)
    );
    let document = fs::read_to_string(state.join("adapters.json")).expect("adapters.json");
    assert!(document.contains("\"schemaVersion\":2"), "{document}");
    assert!(document.contains("\"adapters\":[]"), "{document}");

    // Una sola pubblicazione per la rimozione, oltre a quella dell'abilitazione.
    let published = journal_events(&state);
    let removals: Vec<&String> = published
        .iter()
        .filter(|payload| payload.contains("\"adapterChanged\""))
        .collect();
    assert_eq!(
        removals.len(),
        2,
        "attesi due adapterChanged: {published:?}"
    );
    assert!(removals[1].contains("\"claude-code\""));
    assert!(removals[1].contains("\"revision\":2"));

    // Il daemon fermo legge l'elenco vuoto; ripetere la disabilitazione non
    // pubblica altro.
    let output = scratch.run(&["agents"]);
    assert!(stdout(&output).contains("Nessun adapter configurato."));
    let output = scratch.run(&["agents", "disable", "claude-code"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("non era configurato"));
    assert_eq!(journal_events(&state).len(), published.len());
    assert_ne!(before, document, "la voce è uscita dal documento");
}

#[test]
fn autostart_status_install_and_remove() {
    let scratch = Scratch::new("autostart");
    scratch.create_state();
    // Dal D15 `install` registra `totum-daemon` accanto alla CLI, non la CLI:
    // la prova richiede anche quel binario, compilato dalla build del
    // workspace (`cargo test --workspace`).
    let daemon = Path::new(env!("CARGO_BIN_EXE_totum")).with_file_name("totum-daemon");
    assert!(
        daemon.is_file(),
        "binario {} assente: esegui `cargo test --workspace` per compilare anche il daemon",
        daemon.display()
    );

    let output = scratch.run(&["autostart", "status"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let status = stdout(&output);
    if status.contains("Unavailable") {
        return;
    }
    assert!(status.contains("Absent"), "{status}");

    let output = scratch.run(&["autostart", "install"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(
        stdout(&output).contains(&format!(
            "Avvio automatico registrato verso {}.",
            daemon.display()
        )),
        "{}",
        stdout(&output)
    );

    let output = scratch.run(&["autostart", "status"]);
    assert!(
        stdout(&output).contains("Registered"),
        "{}",
        stdout(&output)
    );

    let output = scratch.run(&["autostart", "remove"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("Avvio automatico rimosso"));

    let output = scratch.run(&["autostart", "status"]);
    assert!(stdout(&output).contains("Absent"));
}

#[test]
fn unknown_arguments_exit_two_without_touching_state() {
    let scratch = Scratch::new("usage");
    let state = scratch.initialize();
    let before = entries(&state);

    for args in [
        vec!["controllers", "frobnicate"],
        vec!["policy", "--action", "0123456789abcdef", "--class", "bogus"],
        vec!["agents", "--enable-adapter"],
        vec!["agents", "enable"],
        vec!["agents", "enable", "claude-code"],
        vec!["agents", "enable", "other", "--program", "/opt/adapter"],
        vec!["agents", "disable"],
        vec!["agents", "disable", "other"],
        vec!["agents", "disable", "claude-code", "--confirm"],
        vec!["agents", "disable", "claude-code", "extra"],
        vec!["autostart"],
        vec!["doctor", "extra"],
        vec!["unknown"],
    ] {
        let output = scratch.run(&args);
        assert_eq!(code(&output), 2, "argomenti {args:?}: {}", stderr(&output));
    }

    assert_eq!(entries(&state), before, "nessun accesso allo stato");
}
