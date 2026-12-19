//! Prova d'integrazione della disinstallazione (DA6) con il vero
//! `totum-daemon` del workspace e un `claude` finto che registra gli argomenti.
//!
//! Su un account mai usato la disinstallazione riesce senza creare nulla. Poi,
//! con il daemon in esecuzione, Claude Code collegato, l'avvio al login
//! registrato e le preferenze scritte, togliere `claude` dal computer ferma la
//! disinstallazione al passo degli hook — dopo i telefoni e l'arresto, prima
//! di tutto il resto — e «Try again», con `claude` al suo posto, riprende da
//! quel passo senza rifare ciò che era fatto. Alla fine non restano il Launch
//! Agent, le voci in `adapters.json`, la cartella del marketplace, l'identità
//! e i log precedenti né le preferenze; la cartella di stato resta, con ciò che
//! le funzioni della libreria non tolgono. Un secondo giro con «Keep my
//! settings» lascia `settings.json` al suo posto.
//!
//! La radice di stato e le registrazioni nascono da `HOME`, letta a ogni
//! chiamata: la prova si esegue di nuovo come figlio con una `HOME` temporanea
//! — sotto `/tmp`, perché i socket devono stare entro `sun_path` — e legge il
//! risultato dal suo standard output. Nella `HOME` di prova ci sono il `claude`
//! finto in `~/.local/bin`, un pacchetto di ZCode finto in `~/Applications` e i
//! binari finti degli adapter: nessuna prova tocca il profilo reale, `~/.claude`,
//! `/Applications`, il `~/Library/LaunchAgents` dell'account vero né un `claude`
//! vero.
//!
//! Il binario del daemon è `TOTUM_DAEMON_BIN`, se impostata, altrimenti quello
//! accanto alla directory delle prove (`target/debug/totum-daemon`, dove lo
//! mette `cargo build` del workspace). Se manca la prova è saltata, a meno che
//! `TOTUM_REQUIRE_DAEMON_FLOW=1` non la renda obbligatoria.

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use totum_daemon::administration;
use totum_daemon::identity as library_identity;
use totum_daemon::platform;
use totum_desktop::agents::{self, Agent, Places, Support};
use totum_desktop::autostart;
use totum_desktop::daemon::{
    self, DaemonError, DaemonView, ErrorKind, Monitor, Presence, Step, phase,
};
use totum_desktop::uninstall::{Choices, Removal, StepProgress, StepState, UninstallStep, run};

const CHILD: &str = "TOTUM_DA6_UNINSTALL_CHILD";
const REQUIRED: &str = "TOTUM_REQUIRE_DAEMON_FLOW";

/// Il `claude` finto: registra gli argomenti e risponde come Claude Code, con
/// i due esiti che per Totum valgono «già tolto».
const FAKE_CLAUDE: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> '@LOG@'
case " $* " in
  *" plugin uninstall "*) echo '{"command":"uninstall","outcome":"failed","message":"Plugin \"totum@totum-local\" not found in installed plugins","failureCode":"not_installed"}'; exit 1 ;;
  *" plugin marketplace remove "*) echo '{"command":"marketplace-remove","outcome":"failed","message":"Marketplace totum-local not found","failureCode":"not_configured"}'; exit 1 ;;
  *) echo '{"outcome":"ok"}' ;;
esac
"#;

#[test]
fn the_uninstall_stops_at_a_failed_step_and_resumes_without_leaving_anything() {
    if std::env::var_os(CHILD).is_some() {
        child();
        return;
    }
    let Some(daemon) = daemon_binary() else {
        return;
    };
    let home = scratch();
    let output = Command::new(std::env::current_exe().expect("prova corrente"))
        .args([
            "--exact",
            "the_uninstall_stops_at_a_failed_step_and_resumes_without_leaving_anything",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .env("HOME", &home)
        .env_remove("XDG_STATE_HOME")
        // Anche la configurazione dell'account — dove Linux tiene il file
        // `.desktop` e l'unità systemd — è quella di prova.
        .env("XDG_CONFIG_HOME", home.join("xdg-config"))
        // Né il `PATH` né le cartelle delle applicazioni contano: gli
        // strumenti sono quelli finti della `HOME` di prova.
        .env_remove("PATH")
        .env("TOTUM_DAEMON_BIN", &daemon)
        .output()
        .expect("figlio eseguito");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let _ = std::fs::remove_dir_all(&home);

    assert!(
        output.status.success(),
        "il figlio è uscito con {:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status.code()
    );
    // La sequenza, nell'ordine.
    let expected = [
        "never used: finished true, phones Some(0)",
        "connected: claude commands 2, adapters [",
        "first run: stopped at Hooks, step Some(Plugin) / AgentNotFound, daemon stopped",
        "after the failure: entry true, settings true, identity unchanged, login item unchanged",
        "first run: 6 announcements",
        "resumed: finished true",
        "resumed: 8 announcements",
        "after: adapters []",
        "after: claude commands 4",
        "after: identity changed true, registry 0 controllers, log false",
        "after: settings false, marketplace false, login item off",
        "kept settings: finished true, settings true",
    ];
    let mut position = 0;
    for line in expected {
        let found = stdout[position..].find(line).unwrap_or_else(|| {
            panic!("{line} assente o fuori ordine in:\n{stdout}\nstderr:\n{stderr}")
        });
        position += found + line.len();
    }
    // Con `--nocapture` il trascritto del figlio è leggibile.
    eprint!("{stdout}");
}

/// Ciò che il figlio fa: la funzione sotto il comando `uninstall_run`.
fn child() {
    let monitor = Arc::new(Monitor::new(Box::new(|_, _| {})));
    monitor.spawn_observer();
    // Qualunque cosa succeda, il daemon avviato qui non resta acceso.
    let _guard = Cleanup;

    let home = PathBuf::from(std::env::var_os("HOME").expect("HOME del figlio"));
    let binary = daemon::daemon_binary().expect("TOTUM_DAEMON_BIN è un file");
    let binary_of = move || Ok::<PathBuf, DaemonError>(binary.clone());
    let places = places(&home);
    let settings = home.join("config/settings.json");
    let claude = home.join(".local/bin/claude");
    let claude_away = home.join("fake/claude.away");
    let claude_log = home.join("fake/claude.log");
    executable(
        &claude,
        &FAKE_CLAUDE.replace("@LOG@", &claude_log.display().to_string()),
    );
    let marketplace = places
        .data
        .as_deref()
        .expect("area dati")
        .join(agents::MARKETPLACE_DIRECTORY);
    let announced: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let announce = {
        let announced = Arc::clone(&announced);
        move |step: &StepProgress| {
            announced
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(format!("{:?} {:?}", step.step, step.state));
        }
    };
    let announcements =
        || std::mem::take(&mut *announced.lock().unwrap_or_else(PoisonError::into_inner));
    let daemon_binary = daemon::daemon_binary;
    let mut removal = Removal {
        monitor: &monitor,
        places: &places,
        binary: &daemon_binary,
        settings: &settings,
    };

    // 1. Un account mai usato: ogni passo non ha nulla da fare e riesce; la
    //    radice di stato non nasce.
    let progress = run(Choices::default(), None, &mut removal, &announce);
    println!(
        "never used: finished {}, phones {:?}",
        progress.finished, progress.steps[0].count
    );
    assert!(progress.finished);
    assert_eq!(progress.steps[0].count, Some(0));
    assert!(!state_root().exists(), "l'applicazione non crea la radice");
    // Ogni passo annunciato due volte, in corso e concluso, nell'ordine.
    let announced = announcements();
    assert_eq!(announced.len(), 12, "{announced:?}");
    for (index, step) in UninstallStep::ALL.iter().enumerate() {
        assert_eq!(announced[index * 2], format!("{step:?} Running"));
        assert_eq!(announced[index * 2 + 1], format!("{step:?} Done"));
    }

    // 2. La preparazione: il daemon, Claude Code — e ZCode dove ha il suo
    //    adapter —, l'avvio al login, le preferenze.
    create_root();
    daemon::start_with(&monitor, &binary_of).expect("avvio");
    let mut connected = vec![Agent::ClaudeCode];
    if Agent::ZCode.support() == Support::Supported {
        connected.push(Agent::ZCode);
    }
    for agent in &connected {
        agents::connect(&monitor, &places, *agent, &binary_of).expect("collegamento");
    }
    let autostart = autostart::Autostart::current(daemon::daemon_binary).expect("registrazioni");
    autostart
        .set(true, &mut autostart::NoDaemon)
        .expect("avvio al login");
    let login_before = autostart.status().enabled;
    write_settings(&settings);
    println!(
        "connected: claude commands {}, adapters {}",
        lines(&claude_log).len(),
        adapters_document()["adapters"]
    );
    assert!(matches!(monitor.current(), DaemonView::Running { .. }));
    for agent in &connected {
        assert!(
            has_entry(agent.adapter_name()),
            "la voce di {}",
            agent.tool()
        );
    }
    assert!(marketplace.join("totum/bin/totum-claude-hook").is_file());
    assert!(settings.is_file());
    let previous = fingerprint();

    // 3. Senza `claude` sul computer lo scollegamento si ferma al plugin:
    //    dopo i telefoni e l'arresto del daemon, prima di tutto il resto.
    std::fs::rename(&claude, &claude_away).expect("claude via");
    let progress = run(Choices::default(), None, &mut removal, &announce);
    let failed = progress.failed().expect("un passo è fallito");
    let error = failed.error.as_ref().expect("l'errore del passo");
    println!(
        "first run: stopped at {:?}, step {:?} / {:?}, daemon {}",
        failed.step,
        error.step,
        error.kind,
        phase(&monitor.current())
    );
    assert_eq!(failed.step, UninstallStep::Hooks);
    assert_eq!(
        (error.step, error.kind),
        (Some(Step::Plugin), ErrorKind::AgentNotFound)
    );
    assert!(!progress.finished);
    assert_eq!(
        states(&progress),
        [
            (UninstallStep::Phones, StepState::Done),
            (UninstallStep::Stop, StepState::Done),
            (UninstallStep::Hooks, StepState::Failed),
            (UninstallStep::Login, StepState::Pending),
            (UninstallStep::Identity, StepState::Pending),
            (UninstallStep::Settings, StepState::Pending),
        ]
    );
    // Il daemon è fermo, e basta: ciò che viene dopo non è stato toccato.
    assert!(matches!(daemon::presence(), Presence::Absent));
    let after_failure = format!(
        "after the failure: entry {}, settings {}, identity {}, login item {}",
        has_entry("claude-code"),
        settings.exists(),
        if fingerprint() == previous {
            "unchanged"
        } else {
            "changed"
        },
        if autostart.status().enabled == login_before {
            "unchanged"
        } else {
            "changed"
        }
    );
    println!("{after_failure}");
    assert_eq!(
        after_failure,
        "after the failure: entry true, settings true, identity unchanged, login item unchanged"
    );
    assert_eq!(lines(&claude_log).len(), 2, "senza `claude` nessun comando");
    assert!(marketplace.exists(), "la cartella del marketplace resta");
    let first = announcements();
    println!("first run: {} announcements", first.len());
    assert_eq!(
        first,
        [
            "Phones Running",
            "Phones Done",
            "Stop Running",
            "Stop Done",
            "Hooks Running",
            "Hooks Failed"
        ]
    );

    // 4. «Try again», con `claude` al suo posto: dal passo fallito, senza
    //    rifare i telefoni e l'arresto.
    std::fs::rename(&claude_away, &claude).expect("claude di nuovo");
    let progress = run(
        Choices::default(),
        Some(UninstallStep::Hooks),
        &mut removal,
        &announce,
    );
    println!("resumed: finished {}", progress.finished);
    assert!(progress.finished);
    assert!(
        progress
            .steps
            .iter()
            .all(|step| step.state == StepState::Done)
    );
    let resumed = announcements();
    println!("resumed: {} announcements", resumed.len());
    assert_eq!(
        resumed,
        [
            "Hooks Running",
            "Hooks Done",
            "Login Running",
            "Login Done",
            "Identity Running",
            "Identity Done",
            "Settings Running",
            "Settings Done"
        ]
    );

    // 5. Che cosa resta: ciò che la libreria non toglie.
    println!("after: adapters {}", adapters_document()["adapters"]);
    assert_eq!(adapters_document()["adapters"], json!([]));
    println!("after: claude commands {}", lines(&claude_log).len());
    assert_eq!(
        lines(&claude_log)[2..],
        [
            "plugin uninstall totum@totum-local --scope user --json",
            "plugin marketplace remove totum-local --json",
        ]
    );
    println!(
        "after: identity changed {}, registry {} controllers, log {}",
        fingerprint() != previous,
        registry().controllers().len(),
        state_root().join("daemon.log").exists()
    );
    assert_ne!(fingerprint(), previous);
    assert!(registry().controllers().is_empty());
    assert!(!state_root().join("daemon.log").exists());
    println!(
        "after: settings {}, marketplace {}, login item {}",
        settings.exists(),
        marketplace.exists(),
        if autostart.status().enabled {
            "on"
        } else {
            "off"
        }
    );
    assert!(!settings.exists());
    assert!(!marketplace.exists());
    assert!(!autostart.status().enabled);
    assert!(matches!(daemon::presence(), Presence::Absent));
    // La cartella di stato non si cancella per intero: resta ciò che le
    // funzioni della libreria non sanno togliere.
    assert!(state_root().is_dir());
    assert!(state_root().join("config.json").is_file());
    assert!(state_root().join("journal.redb").is_file());

    // 6. Con le preferenze tenute: un secondo giro, dopo un nuovo avvio.
    daemon::start_with(&monitor, &binary_of).expect("secondo avvio");
    write_settings(&settings);
    let kept = Choices {
        keep_settings: true,
        ..Choices::default()
    };
    let progress = run(kept, None, &mut removal, &announce);
    println!(
        "kept settings: finished {}, settings {}",
        progress.finished,
        settings.exists()
    );
    assert!(progress.finished);
    assert!(
        !progress
            .steps
            .iter()
            .any(|step| step.step == UninstallStep::Settings)
    );
    assert!(settings.is_file());
    assert!(matches!(daemon::presence(), Presence::Absent));
}

/// Gli stati dei passi, nell'ordine.
fn states(progress: &totum_desktop::uninstall::Progress) -> Vec<(UninstallStep, StepState)> {
    progress
        .steps
        .iter()
        .map(|step| (step.step, step.state))
        .collect()
}

fn write_settings(settings: &Path) {
    std::fs::create_dir_all(settings.parent().expect("cartella")).expect("cartella");
    std::fs::write(settings, b"{\"schemaVersion\":1,\"language\":\"it\"}\n").expect("preferenze");
}

/// Vero se `adapters.json` ha la voce dell'adapter.
fn has_entry(name: &str) -> bool {
    adapters_document()["adapters"]
        .as_array()
        .is_some_and(|entries| entries.iter().any(|entry| entry["name"] == name))
}

/// L'impronta dell'identità di questo computer, dalla radice di prova.
fn fingerprint() -> String {
    let root = open_root().expect("radice di prova");
    let classification = library_identity::classify(&root).expect("classificazione");
    match classification.archive {
        library_identity::ArchiveObservation::Valid { fingerprint } => {
            library_identity::fingerprint_hex(&fingerprint)
        }
        other => panic!("archivio dell'identità inatteso: {other:?}"),
    }
}

/// Il registro dei controller, dalla radice di prova.
fn registry() -> totum_daemon::controller_registry::Registry {
    administration::load_registry(&open_root().expect("radice di prova")).expect("registro")
}

struct Cleanup;

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = daemon::shutdown(Duration::from_secs(15));
    }
}

fn places(home: &Path) -> Places {
    std::fs::create_dir_all(home.join("fake")).expect("cartella degli strumenti finti");
    let app = home.join("Applications/ZCode.app");
    for file in ["Contents/MacOS/ZCode", "Contents/Resources/glm/zcode.cjs"] {
        executable(&app.join(file), "#!/bin/sh\nexit 0\n");
    }
    let adapters = home.join("adapters");
    for binary in [
        "totum-adapter-claude-code",
        "totum-claude-hook",
        "totum-adapter-zcode",
    ] {
        executable(&adapters.join(binary), "#!/bin/sh\nexit 1\n");
    }
    Places {
        home: home.to_path_buf(),
        data: Some(home.join("data")),
        state_root: state_root(),
        applications: home.join("System Applications"),
        // Nessuna cartella di sistema: un `claude` vero non si trova mai.
        system_directories: Vec::new(),
        path: None,
        adapters_variable: Some(adapters.into_os_string()),
        executable_directory: None,
    }
}

fn executable(path: &Path, content: &str) {
    std::fs::create_dir_all(path.parent().expect("cartella")).expect("cartella di prova");
    std::fs::write(path, content).expect("file di prova");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .expect("eseguibile di prova");
    }
}

fn lines(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn adapters_document() -> Value {
    serde_json::from_str(
        &std::fs::read_to_string(state_root().join("adapters.json")).expect("adapters.json"),
    )
    .expect("adapters.json JSON")
}

fn create_root() {
    let state = state_root();
    std::fs::create_dir_all(&state).expect("radice di prova creata");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700))
            .expect("0700 alla radice di prova");
    }
}

fn open_root() -> Result<platform::VerifiedRoot, platform::PlatformError> {
    platform::open_root_readonly(&state_root())?
        .ok_or(platform::PlatformError::FileAbsent { path: state_root() })
}

/// Radice di stato della `HOME` di questo processo, come la risolve il daemon.
fn state_root() -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").expect("HOME del figlio"));
    #[cfg(target_os = "macos")]
    {
        home.join("Library/Application Support/Totum")
    }
    #[cfg(not(target_os = "macos"))]
    {
        home.join(".local/state/totum")
    }
}

/// Una `HOME` temporanea breve, per `sun_path`.
fn scratch() -> PathBuf {
    let base = Path::new("/tmp/totum-desktop-da6-uninstall");
    std::fs::create_dir_all(base).expect("directory base");
    let home = base.join(format!("uninstall-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir(&home).expect("HOME di prova");
    home
}

/// Il binario del daemon: la variabile se c'è, altrimenti `target/debug`.
fn daemon_binary() -> Option<PathBuf> {
    let candidates = [
        std::env::var_os("TOTUM_DAEMON_BIN").map(PathBuf::from),
        std::env::current_exe().ok().and_then(|path| {
            path.parent()
                .and_then(Path::parent)
                .map(|dir| dir.join("totum-daemon"))
        }),
    ];
    let found = candidates.into_iter().flatten().find(|path| path.is_file());
    if found.is_none() && std::env::var_os(REQUIRED).is_some() {
        panic!(
            "`totum-daemon` assente: compila il workspace del daemon o imposta TOTUM_DAEMON_BIN"
        );
    }
    if found.is_none() {
        eprintln!(
            "totum-daemon assente: prova del flusso saltata (TOTUM_REQUIRE_DAEMON_FLOW=1 la rende obbligatoria)"
        );
    }
    found
}
