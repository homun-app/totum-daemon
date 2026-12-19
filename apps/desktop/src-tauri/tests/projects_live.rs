//! Prova d'integrazione di N7 (AD-059) nella pagina Projects: con il daemon
//! acceso l'elenco dei progetti consentiti si legge e si cambia sul canale
//! amministrativo, servito dal thread dell'hub con le funzioni della libreria
//! di `totum projects`.
//!
//! Aggiungere e togliere una cartella con il daemon in esecuzione non lo
//! ferma e non lo riavvia — la modifica ha effetto subito — e il daemon
//! elenca l'elenco com'è rimasto; i rifiuti della libreria arrivano dal
//! daemon nella categoria della modifica a daemon fermo, col percorso indicato
//! e mai uno della radice; da fermo la lettura torna al file su disco.
//!
//! La radice di stato nasce da `HOME`, letta a ogni chiamata: la prova si
//! esegue di nuovo come figlio con una `HOME` temporanea — sotto `/tmp`,
//! perché i socket devono stare entro `sun_path` — e legge il risultato dal
//! suo standard output. Nessuna prova tocca il profilo reale. Il daemon
//! avviato dal figlio è fermato dal guardia anche se una verifica fallisce.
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

use totum_daemon::administration::{PROJECTS_FILE, project_id_for};
use totum_desktop::daemon::{self, CommandError, DaemonView, ErrorKind, Monitor, phase};
use totum_desktop::projects;

const CHILD: &str = "TOTUM_N7_PROJECTS_CHILD";
const REQUIRED: &str = "TOTUM_REQUIRE_DAEMON_FLOW";

#[test]
fn with_the_daemon_running_the_list_changes_on_the_admin_channel_without_a_restart() {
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
            "with_the_daemon_running_the_list_changes_on_the_admin_channel_without_a_restart",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .env("HOME", &home)
        .env_remove("XDG_STATE_HOME")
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
        "start: running",
        "list: 0 projects, limit 64",
        "add inside with the daemon running: running",
        "projects.json: revision 1, 1 project, prj.",
        "the daemon lists it: revision 1, 1 project",
        "restarts after the add: 0",
        "list: 1 project; inside at ",
        "add inside again: running, revision 1, restarts 0",
        "add a missing folder: ProjectsConfig, revision 1",
        "remove a malformed identifier: ProjectsConfig, revision 1",
        "remove with the daemon running: running, revision 2",
        "the daemon lists it: revision 2, 0 projects",
        "restarts after the remove: 0",
        "list: 0 projects, limit 64",
        "stop: stopped",
        "list from the file with the daemon stopped: 0 projects, revision 2",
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

/// Ciò che il figlio fa: le funzioni sotto i comandi `projects_list`,
/// `projects_add` e `projects_remove` e i tre colloqui con il daemon.
fn child() {
    let announced = Arc::new(Mutex::new(Vec::new()));
    let monitor = Arc::new({
        let announced = Arc::clone(&announced);
        Monitor::new(Box::new(move |previous, next| {
            announced
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((phase(previous).to_owned(), phase(next).to_owned()));
        }))
    });
    monitor.spawn_observer();
    // Qualunque cosa succeda, il daemon avviato qui non resta acceso.
    let _guard = Cleanup;

    let home = PathBuf::from(std::env::var_os("HOME").expect("HOME del figlio"));
    let inside = home.join("Projects/inside");
    std::fs::create_dir_all(&inside).expect("cartella di prova");
    let binary = daemon::daemon_binary().expect("TOTUM_DAEMON_BIN è un file");
    // Con il daemon acceso la modifica non ferma e non riavvia nulla: il
    // binario non serve, e chiederlo sarebbe un errore della prova.
    let never = || -> Result<PathBuf, daemon::DaemonError> {
        panic!("a daemon acceso la modifica non ha bisogno del binario")
    };
    // Quante volte un daemon in esecuzione è stato fermato da una modifica.
    let restarts = || {
        announced
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(from, to)| from == "running" && to == "stopping")
            .count()
    };
    let show = |error: &CommandError| format!("{:?}", error.kind);
    let inside_text = inside.display().to_string();
    let canonical = inside.canonicalize().expect("canonica");
    let id = project_id_for(&canonical.display().to_string());

    // 1. La radice, come farebbe un installer, e il primo avvio: identità e
    //    registro nascono dal daemon.
    create_root();
    let started = daemon::start(&monitor, &binary).expect("primo avvio");
    println!("start: {}", phase(&started));

    // 2. L'elenco vuoto viene dal daemon.
    let view = projects::list().expect("lettura");
    println!(
        "list: {} projects, limit {}",
        view.projects.len(),
        view.limit
    );
    assert!(view.projects.is_empty());

    // 3. Aggiungere con il daemon in esecuzione: la voce è scritta dal
    //    thread dell'hub, sul canale amministrativo — senza binario, senza
    //    fermare nulla —, e il daemon elenca l'elenco com'è rimasto.
    let view = projects::add(&monitor, &inside_text, never).expect("aggiunta");
    println!("add inside with the daemon running: {}", phase(&view));
    assert!(matches!(view, DaemonView::Running { .. }));
    let document = projects_document();
    println!(
        "projects.json: revision {}, {} project, {}",
        document["revision"],
        document["projects"].as_array().expect("voci").len(),
        document["projects"][0]["projectId"]
            .as_str()
            .expect("identificativo")
            .split_at(4)
            .0
    );
    assert_eq!(document["revision"], 1);
    assert_eq!(document["projects"][0]["projectId"], id);
    assert_eq!(
        document["projects"][0]["path"],
        canonical.display().to_string()
    );
    let listed = daemon::list_projects().expect("elenco dal daemon");
    println!(
        "the daemon lists it: revision {}, {} project",
        listed.revision,
        listed.projects.len()
    );
    assert_eq!(listed.revision, 1);
    assert_eq!(listed.projects.len(), 1);
    assert_eq!(listed.projects[0].project_id, id);
    assert_eq!(listed.projects[0].path, canonical.display().to_string());
    assert_eq!(listed.projects[0].label, "inside");
    println!("restarts after the add: {}", restarts());
    assert_eq!(
        restarts(),
        0,
        "l'aggiunta a daemon acceso non ferma il daemon"
    );

    // La pagina rilegge l'elenco dal daemon.
    let view = projects::list().expect("lettura");
    let [project] = view.projects.as_slice() else {
        panic!("un progetto: {:?}", view.projects)
    };
    println!(
        "list: 1 project; {} at {}, outside {:?}",
        project.label, project.path, project.outside
    );
    assert_eq!(project.project_id, id);
    assert!(project.outside.is_empty());

    // 4. La stessa cartella ancora: nulla cambia.
    let view = projects::add(&monitor, &inside_text, never).expect("identica");
    println!(
        "add inside again: {}, revision {}, restarts {}",
        phase(&view),
        projects_document()["revision"],
        restarts()
    );
    assert!(matches!(view, DaemonView::Running { .. }));
    assert_eq!(projects_document()["revision"], 1);

    // 5. I rifiuti della libreria arrivano dal daemon nella categoria della
    //    modifica a daemon fermo: una cartella che non c'è, col percorso
    //    indicato, e un identificativo fuori formato. Nulla è scritto.
    let missing = home.join("Projects/missing");
    let refused = daemon::add_project(&missing.display().to_string(), None)
        .expect_err("cartella che non c'è");
    let error = CommandError::from(refused);
    println!(
        "add a missing folder: {}, revision {}",
        show(&error),
        projects_document()["revision"]
    );
    assert_eq!(error.kind, ErrorKind::ProjectsConfig);
    assert!(
        error.message.contains("missing"),
        "il dettaglio nomina la cartella indicata: {}",
        error.message
    );
    let refused = daemon::remove_project("prz.0123456789abcdef").expect_err("fuori formato");
    let error = CommandError::from(refused);
    println!(
        "remove a malformed identifier: {}, revision {}",
        show(&error),
        projects_document()["revision"]
    );
    assert_eq!(error.kind, ErrorKind::ProjectsConfig);
    assert_eq!(projects_document()["revision"], 1);

    // 6. Togliere con il daemon in esecuzione: stessa via, stesso effetto
    //    subito.
    let view = projects::remove(&monitor, &id, never).expect("rimozione");
    println!(
        "remove with the daemon running: {}, revision {}",
        phase(&view),
        projects_document()["revision"]
    );
    assert!(matches!(view, DaemonView::Running { .. }));
    assert_eq!(projects_document()["revision"], 2);
    let listed = daemon::list_projects().expect("elenco dal daemon");
    println!(
        "the daemon lists it: revision {}, {} projects",
        listed.revision,
        listed.projects.len()
    );
    assert_eq!(listed.revision, 2);
    assert!(listed.projects.is_empty());
    println!("restarts after the remove: {}", restarts());
    assert_eq!(
        restarts(),
        0,
        "la rimozione a daemon acceso non ferma il daemon"
    );
    let view = projects::list().expect("lettura");
    println!(
        "list: {} projects, limit {}",
        view.projects.len(),
        view.limit
    );
    assert!(view.projects.is_empty());

    // 7. Fermo il daemon, la lettura torna al file su disco.
    daemon::stop(&monitor).expect("arresto");
    println!("stop: {}", phase(&monitor.current()));
    monitor.observe();
    let from_file = projects::list().expect("lettura da fermo");
    println!(
        "list from the file with the daemon stopped: {} projects, revision {}",
        from_file.projects.len(),
        projects_document()["revision"]
    );
    assert!(from_file.projects.is_empty());
    // Un solo arresto annunciato, quello esplicito della prova: le modifiche
    // all'elenco non hanno mai fermato il daemon.
    let announced = announced.lock().unwrap_or_else(PoisonError::into_inner);
    let stops = announced
        .iter()
        .filter(|(from, to)| from == "running" && to == "stopping")
        .count();
    assert_eq!(stops, 1, "{announced:?}");
}

struct Cleanup;

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = daemon::shutdown(Duration::from_secs(15));
    }
}

fn projects_document_path() -> PathBuf {
    state_root().join(PROJECTS_FILE)
}

fn projects_document() -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(projects_document_path()).expect("projects.json"))
        .expect("projects.json JSON")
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
    let base = Path::new("/tmp/totum-desktop-n7");
    std::fs::create_dir_all(base).expect("directory base");
    let home = base.join(format!("projects-{}", std::process::id()));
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
