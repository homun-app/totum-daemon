//! Prova d'integrazione della pagina Projects (N6, AD-059) con il vero
//! `totum-daemon` del workspace e la vera libreria di `totum projects`.
//!
//! Aggiungere una cartella scrive `projects.json` con le funzioni di
//! `administration` — con il daemon fermo la modifica è scritta sotto lock e
//! vale dal prossimo avvio; con il daemon in esecuzione, da N7 (AD-059), la
//! scrive il thread dell'hub sul canale amministrativo, con effetto subito e
//! senza riavvio —, nella stessa forma canonica della CLI; toglierla fa
//! l'inverso, senza conferma. La stessa cartella due volte non cambia nulla; un
//! percorso rifiutato dalla libreria lo è prima di toccare chiunque. L'avviso
//! per una cartella fuori dalla radice osservata nasce da `adapters.json`: una
//! voce con `--observe-root` dice da dove quell'agente non può partire. Nella
//! tabella dei telefoni i permessi si cambiano a caldo (AD-071): dal canale
//! amministrativo, col daemon acceso, senza riavvio — l'azione `startSession`
//! è una delle due scelte del controllo, e `local-test` e un telefono
//! sconosciuto sono rifiutati.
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

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::Value;
use totum_daemon::administration::project_id_for;
use totum_daemon::platform;
use totum_desktop::daemon::{self, CommandError, DaemonView, ErrorKind, Monitor, phase};
use totum_desktop::permissions::PermissionChoice;
use totum_desktop::projects;

const CHILD: &str = "TOTUM_N6_PROJECTS_CHILD";
const REQUIRED: &str = "TOTUM_REQUIRE_DAEMON_FLOW";

#[test]
fn projects_are_added_listed_and_removed_with_the_real_library_and_the_daemon_restarted() {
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
            "projects_are_added_listed_and_removed_with_the_real_library_and_the_daemon_restarted",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .env("HOME", &home)
        .env_remove("XDG_STATE_HOME")
        // Né il `PATH` né la cartella delle applicazioni contano: nessuno
        // strumento vero può essere trovato.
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
        "list without a root: 0 projects, limit 64",
        "inspect without a root: inside, listed false, outside []",
        "add without a root: StateAbsent; projects.json false, root false",
        "start: running",
        "stop: stopped",
        "seeded registry: 1 controller",
        "start: running",
        "list: 0 projects, limit 64",
        "add inside with the daemon running: running",
        "projects.json: revision 1, 1 project, prj.",
        "the document is the canonical one of the library: true",
        "list: 1 project; inside at ",
        "inspect inside: listed true, outside []",
        "add inside again: running, revision 1, restarts ",
        "stop: stopped",
        "add outside with the daemon stopped: stopped, revision 2",
        "enable zcode with --observe-root: stopped, schema 2",
        "list: inside outside []; outside outside [\"zcode\"]",
        "inspect the outside folder: listed true, outside [\"zcode\"]",
        "add relative: ProjectsConfig, revision 2",
        "add a missing folder: ProjectsConfig, revision 2",
        "add a file: ProjectsConfig, revision 2",
        "add locked: StateLocked, revision 2",
        "start: running",
        "set permissions with the daemon running: running, changed true, actions [startSession], restarts ",
        "set the same permissions again: running, changed false, restarts ",
        "set permissions on local-test: UnsupportedController",
        "set permissions on an unknown phone: UnknownController",
        "stop: stopped",
        "set permissions with the daemon stopped: NotRunning, stored actions [startSession]",
        "start: running",
        "reduce with the daemon running: running, changed true, actions []",
        "list_controllers after the reduction: actions []",
        "remove with the daemon running: running, revision 3, 1 project",
        "remove an absent project: running, revision 3",
        "final stop: stopped",
        "announced: [",
    ];
    let mut position = 0;
    for line in expected {
        let found = stdout[position..].find(line).unwrap_or_else(|| {
            panic!("{line} assente o fuori ordine in:\n{stdout}\nstderr:\n{stderr}")
        });
        position += found + line.len();
    }
    // Il daemon è stato fermato e riavviato dalla prova stessa; le modifiche
    // all'elenco e i permessi dei telefoni a daemon acceso passano dal canale
    // amministrativo, senza riavvio.
    for pair in ["(\"running\", \"stopping\")", "(\"stopped\", \"starting\")"] {
        assert!(
            stdout.contains(pair),
            "manca {pair} in:\n{stdout}\nstderr:\n{stderr}"
        );
    }
    // Con `--nocapture` il trascritto del figlio è leggibile.
    eprint!("{stdout}");
}

/// Ciò che il figlio fa: le funzioni sotto i comandi `projects_list`,
/// `projects_pick_folder`, `projects_add`, `projects_remove` e
/// `set_controller_permissions`.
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
    let scratch = home.parent().expect("cartella di prova").to_path_buf();
    let inside = home.join("Projects/inside");
    std::fs::create_dir_all(&inside).expect("cartella dentro la radice osservata");
    let outside = scratch.join("outside");
    std::fs::create_dir_all(&outside).expect("cartella fuori dalla radice osservata");
    let binary = daemon::daemon_binary().expect("TOTUM_DAEMON_BIN è un file");
    let binary_of = || Ok::<PathBuf, daemon::DaemonError>(binary.clone());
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
    let outside_text = outside.display().to_string();

    // 1. Senza radice di stato l'elenco è vuoto e una cartella si può
    //    guardare, ma non si aggiunge: l'applicazione non crea la radice.
    let view = projects::list().expect("lettura senza radice");
    println!(
        "list without a root: {} projects, limit {}",
        view.projects.len(),
        view.limit
    );
    assert!(view.projects.is_empty());
    assert_eq!(view.limit, 64);
    let picked = projects::inspect(&inside_text).expect("cartella guardata");
    println!(
        "inspect without a root: {}, listed {}, outside {:?}",
        picked.label, picked.listed, picked.outside
    );
    assert_eq!(picked.label, "inside");
    assert!(!picked.listed);
    assert!(picked.outside.is_empty());
    assert_eq!(
        picked.path,
        inside
            .canonicalize()
            .expect("canonica")
            .display()
            .to_string()
    );
    let refused = projects::add(&monitor, &inside_text, never).expect_err("senza radice");
    let error = CommandError::from(refused);
    println!(
        "add without a root: {}; projects.json {}, root {}",
        show(&error),
        projects_document_path().exists(),
        state_root().exists()
    );
    assert_eq!(error.kind, ErrorKind::StateAbsent);
    assert!(!projects_document_path().exists(), "nessun file scritto");
    assert!(!state_root().exists(), "l'applicazione non crea la radice");

    // 2. La radice, come farebbe un installer, e il primo avvio: identità e
    //    registro nascono dal daemon. Poi il registro riceve un telefono.
    create_root();
    let started = daemon::start(&monitor, &binary).expect("primo avvio");
    println!("start: {}", phase(&started));
    daemon::stop(&monitor).expect("arresto");
    println!("stop: {}", phase(&monitor.current()));
    seed_registry();
    println!("seeded registry: 1 controller");
    let started = daemon::start(&monitor, &binary).expect("secondo avvio");
    println!("start: {}", phase(&started));

    // 3. L'elenco vuoto con la radice.
    let view = projects::list().expect("lettura");
    println!(
        "list: {} projects, limit {}",
        view.projects.len(),
        view.limit
    );
    assert!(view.projects.is_empty());

    // 4. Aggiungere con il daemon in esecuzione: da N7 la voce è scritta dal
    //    thread dell'hub sul canale amministrativo — con effetto subito — e il
    //    daemon non si ferma e non riparte.
    let before_add = restarts();
    let view = projects::add(&monitor, &inside_text, binary_of).expect("aggiunta");
    println!("add inside with the daemon running: {}", phase(&view));
    assert!(matches!(view, DaemonView::Running { .. }));
    assert_eq!(
        restarts(),
        before_add,
        "l'aggiunta a daemon acceso non ferma il daemon"
    );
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
    assert_eq!(document["schemaVersion"], 1);
    assert_eq!(document["revision"], 1);
    let canonical = inside.canonicalize().expect("canonica");
    let id = project_id_for(&canonical.display().to_string());
    assert_eq!(
        document,
        serde_json::json!({
            "schemaVersion": 1,
            "revision": 1,
            "projects": [{"projectId": id, "path": canonical.display().to_string()}]
        })
    );
    let canonical_form = format!(
        "{{\"schemaVersion\":1,\"revision\":1,\"projects\":[{{\"projectId\":\"{id}\",\"path\":{}}}]}}\n",
        Value::String(canonical.display().to_string())
    );
    let written = std::fs::read_to_string(projects_document_path()).expect("projects.json");
    println!(
        "the document is the canonical one of the library: {}",
        written == canonical_form
    );
    assert_eq!(
        written, canonical_form,
        "l'applicazione non riscrive il file"
    );

    let view = projects::list().expect("lettura");
    let [project] = view.projects.as_slice() else {
        panic!("un progetto: {:?}", view.projects)
    };
    println!(
        "list: 1 project; {} at {}, outside {:?}",
        project.label, project.path, project.outside
    );
    assert_eq!(project.project_id, id);
    assert_eq!(project.label, "inside");
    assert_eq!(project.path, canonical.display().to_string());
    assert!(
        project.outside.is_empty(),
        "nessun adapter ancora collegato"
    );

    let picked = projects::inspect(&inside_text).expect("cartella guardata");
    println!(
        "inspect inside: listed {}, outside {:?}",
        picked.listed, picked.outside
    );
    assert!(picked.listed);
    assert_eq!(picked.path, canonical.display().to_string());

    // 5. La stessa cartella ancora: nulla cambia e il daemon non è toccato.
    let view = projects::add(&monitor, &inside_text, never).expect("identica");
    println!(
        "add inside again: {}, revision {}, restarts {}",
        phase(&view),
        projects_document()["revision"],
        restarts()
    );
    assert!(matches!(view, DaemonView::Running { .. }));
    assert_eq!(projects_document()["revision"], 1);
    assert_eq!(
        restarts(),
        before_add,
        "la stessa cartella non tocca il daemon"
    );

    // 6. A daemon fermo l'aggiunta lo lascia fermo.
    daemon::stop(&monitor).expect("arresto");
    println!("stop: {}", phase(&monitor.current()));
    let view = projects::add(&monitor, &outside_text, never).expect("aggiunta fuori");
    println!(
        "add outside with the daemon stopped: {}, revision {}",
        phase(&view),
        projects_document()["revision"]
    );
    assert_eq!(view, DaemonView::Stopped);
    assert_eq!(projects_document()["revision"], 2);

    // 7. Un adapter con la radice osservata: la cartella fuori riceve
    //    l'avviso, quella dentro no.
    let program = scratch.join("adapters/totum-adapter-zcode");
    executable(&program);
    let home_text = home.display().to_string();
    let view = daemon::enable_adapter(
        &monitor,
        never,
        "zcode",
        &program.display().to_string(),
        &["--observe-root".to_owned(), home_text.clone()],
    )
    .expect("adapter abilitato");
    println!(
        "enable zcode with --observe-root: {}, schema {}",
        phase(&view),
        adapters_document()["schemaVersion"]
    );
    assert_eq!(view, DaemonView::Stopped);
    assert_eq!(adapters_document()["schemaVersion"], 2);
    // L'elenco è in ordine di identificativo, che dipende dai percorsi: le
    // righe si cercano per etichetta e il trascritto le stampa in quell'ordine.
    let view = projects::list().expect("lettura");
    let agents_of = |label: &str| -> Vec<String> {
        view.projects
            .iter()
            .find(|project| project.label == label)
            .unwrap_or_else(|| panic!("manca {label} in {:?}", view.projects))
            .outside
            .iter()
            .map(|entry| entry.agent.clone())
            .collect()
    };
    let mut lines: Vec<String> = ["inside", "outside"]
        .map(|label| format!("{label} outside {:?}", agents_of(label)))
        .to_vec();
    lines.sort();
    println!("list: {}", lines.join("; "));
    assert_eq!(view.projects.len(), 2);
    assert_eq!(
        agents_of("inside"),
        Vec::<String>::new(),
        "dentro la radice"
    );
    assert_eq!(
        agents_of("outside"),
        ["zcode".to_owned()],
        "fuori dalla radice"
    );
    let outside_entry = view
        .projects
        .iter()
        .find(|project| project.label == "outside")
        .expect("la cartella fuori")
        .outside[0]
        .clone();
    assert_eq!(outside_entry.agent, "zcode");
    assert_eq!(
        outside_entry.root, home_text,
        "la radice com'è scritta nella voce"
    );
    let picked = projects::inspect(&outside_text).expect("cartella guardata");
    println!(
        "inspect the outside folder: listed {}, outside {:?}",
        picked.listed,
        picked
            .outside
            .iter()
            .map(|entry| entry.agent.as_str())
            .collect::<Vec<_>>()
    );
    assert!(picked.listed);
    assert_eq!(picked.outside.len(), 1);
    assert_eq!(picked.outside[0].root, home_text);

    // 8. Ciò che la libreria rifiuta è rifiutato prima di fermare chiunque:
    //    un percorso relativo, una cartella che non c'è, un file.
    for (what, path) in [
        ("relative", "relative".to_owned()),
        (
            "a missing folder",
            scratch.join("missing").display().to_string(),
        ),
        ("a file", program.display().to_string()),
    ] {
        let refused = projects::add(&monitor, &path, never).expect_err(what);
        let error = CommandError::from(refused);
        println!(
            "add {}: {}, revision {}",
            what,
            show(&error),
            projects_document()["revision"]
        );
        assert_eq!(error.kind, ErrorKind::ProjectsConfig, "{what}");
        assert_eq!(projects_document()["revision"], 2);
    }
    // E il lock di un altro processo rifiuta la scrittura di una cartella
    // nuova; una già in elenco non ci arriva (la prova passa `never`).
    let fresh = home.join("Projects/fresh");
    std::fs::create_dir_all(&fresh).expect("cartella nuova");
    let lock = take_root_lock();
    let refused =
        projects::add(&monitor, &fresh.display().to_string(), never).expect_err("lock altrui");
    drop(lock);
    let error = CommandError::from(refused);
    println!(
        "add locked: {}, revision {}",
        show(&error),
        projects_document()["revision"]
    );
    assert_eq!(error.kind, ErrorKind::StateLocked);
    assert_eq!(projects_document()["revision"], 2);

    // 9. I permessi di un telefono si cambiano a caldo (AD-071): dal canale
    //    amministrativo, col thread dell'hub che li applica subito. Il daemon
    //    non si ferma e non riparte; l'elenco lo dice. La scelta predefinita
    //    del controllo è un ampliamento — l'azione `startSession` — e la
    //    conferma esplicita l'ha data il foglio.
    let started = daemon::start(&monitor, &binary).expect("avvio");
    println!("start: {}", phase(&started));
    let before = restarts();
    let applied = daemon::set_permissions("ctrl-1", &PermissionChoice::DEFAULT.grants())
        .expect("permessi cambiati");
    println!(
        "set permissions with the daemon running: {}, changed {}, actions {}, restarts {}",
        phase(&monitor.current()),
        applied.changed,
        shown(&controller_actions()),
        restarts()
    );
    assert!(applied.changed);
    assert!(matches!(monitor.current(), DaemonView::Running { .. }));
    assert_eq!(controller_actions(), ["startSession"]);
    assert_eq!(
        restarts(),
        before,
        "il cambio dei permessi a daemon acceso non ferma il daemon"
    );
    // Gli stessi permessi un'altra volta: nulla è scritto.
    let applied = daemon::set_permissions("ctrl-1", &PermissionChoice::DEFAULT.grants())
        .expect("permessi di nuovo");
    println!(
        "set the same permissions again: {}, changed {}, restarts {}",
        phase(&monitor.current()),
        applied.changed,
        restarts()
    );
    assert!(!applied.changed);
    assert_eq!(restarts(), before);
    // I grant fissi di `local-test` e un telefono sconosciuto sono rifiutati.
    for (what, controller, kind) in [
        ("local-test", "local-test", ErrorKind::UnsupportedController),
        ("an unknown phone", "ctrl-9", ErrorKind::UnknownController),
    ] {
        let refused = daemon::set_permissions(controller, &PermissionChoice::DEFAULT.grants())
            .expect_err(what);
        let error = CommandError::from(refused);
        println!("set permissions on {}: {}", what, show(&error));
        assert_eq!(error.kind, kind, "{what}");
    }

    // 10. I permessi non si cambiano mai fermando il daemon: da fermo il
    //     canale non c'è, e nulla è scritto.
    daemon::stop(&monitor).expect("arresto");
    println!("stop: {}", phase(&monitor.current()));
    let refused = daemon::set_permissions("ctrl-1", &PermissionChoice::NONE.grants())
        .expect_err("daemon fermo");
    let error = CommandError::from(refused);
    println!(
        "set permissions with the daemon stopped: {}, stored actions {}",
        show(&error),
        shown(&stored_actions())
    );
    assert_eq!(error.kind, ErrorKind::NotRunning);
    assert_eq!(
        stored_actions(),
        ["startSession"],
        "rifiutato senza scrivere"
    );

    // 11. Il daemon riavviato rilegge il registro; una riduzione a caldo —
    //     via l'avvio delle sessioni — vale subito, senza conferma.
    let started = daemon::start(&monitor, &binary).expect("avvio");
    println!("start: {}", phase(&started));
    assert_eq!(controller_actions(), ["startSession"]);
    let before_reduce = restarts();
    let choice = PermissionChoice {
        start_sessions: false,
        ..PermissionChoice::DEFAULT
    };
    let applied = daemon::set_permissions("ctrl-1", &choice.grants()).expect("riduzione");
    println!(
        "reduce with the daemon running: {}, changed {}, actions {}, restarts ",
        phase(&monitor.current()),
        applied.changed,
        shown(&controller_actions())
    );
    assert!(applied.changed);
    assert_eq!(
        restarts(),
        before_reduce,
        "la riduzione non ferma il daemon"
    );
    let listed = daemon::list_controllers().expect("elenco dal daemon");
    println!(
        "list_controllers after the reduction: actions {}",
        shown(&controller_actions())
    );
    assert_eq!(listed.controllers.len(), 1);
    assert!(listed.controllers[0].actions.is_empty());

    // 12. Togliere con il daemon in esecuzione, da N7, passa dal canale
    //     amministrativo senza fermarlo; togliere ciò che non c'è nemmeno.
    let outside_id = project_id_for(
        &outside
            .canonicalize()
            .expect("canonica")
            .display()
            .to_string(),
    );
    let before = restarts();
    let view = projects::remove(&monitor, &outside_id, binary_of).expect("rimozione");
    println!(
        "remove with the daemon running: {}, revision {}, {} project",
        phase(&view),
        projects_document()["revision"],
        projects_document()["projects"]
            .as_array()
            .expect("voci")
            .len()
    );
    assert!(matches!(view, DaemonView::Running { .. }));
    assert_eq!(projects_document()["revision"], 3);
    let view = projects::list().expect("lettura");
    assert_eq!(view.projects.len(), 1);
    assert_eq!(view.projects[0].project_id, id);
    let view = projects::remove(&monitor, &outside_id, never).expect("assente");
    println!(
        "remove an absent project: {}, revision {}",
        phase(&view),
        projects_document()["revision"]
    );
    assert!(matches!(view, DaemonView::Running { .. }));
    assert_eq!(
        restarts(),
        before,
        "la modifica dell'elenco a daemon acceso non ha fermato il daemon"
    );

    // La vista si aggiorna da sé entro un giro di osservazione: la prova la
    // rilegge subito, come fa il test dell'arresto.
    let stopped = daemon::shutdown(Duration::from_secs(15));
    monitor.observe();
    println!("final stop: {}", phase(&monitor.current()));
    assert!(stopped.is_ok());
    let announced = announced.lock().unwrap_or_else(PoisonError::into_inner);
    for (from, to) in [
        ("running", "stopping"),
        ("stopping", "stopped"),
        ("stopped", "starting"),
        ("starting", "running"),
    ] {
        assert!(
            announced.iter().any(|(a, b)| a == from && b == to),
            "manca {from} → {to} in {announced:?}"
        );
    }
    println!("announced: {announced:?}");
}

struct Cleanup;

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = daemon::shutdown(Duration::from_secs(15));
    }
}

/// Un binario che non serve: la modifica non deve arrivare a riavviare.
fn never() -> Result<PathBuf, daemon::DaemonError> {
    panic!("a daemon fermo il binario non serve")
}

fn executable(path: &Path) {
    std::fs::create_dir_all(path.parent().expect("cartella")).expect("cartella di prova");
    std::fs::write(path, "#!/bin/sh\nexit 1\n").expect("file di prova");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .expect("eseguibile di prova");
    }
}

fn projects_document_path() -> PathBuf {
    state_root().join("projects.json")
}

fn projects_document() -> Value {
    serde_json::from_str(&std::fs::read_to_string(projects_document_path()).expect("projects.json"))
        .expect("projects.json JSON")
}

fn adapters_document() -> Value {
    serde_json::from_str(
        &std::fs::read_to_string(state_root().join("adapters.json")).expect("adapters.json"),
    )
    .expect("adapters.json JSON")
}

/// Un elenco di nomi come lo scrive il trascritto della prova: `[a, b]`.
fn shown(names: &[String]) -> String {
    format!("[{}]", names.join(", "))
}

/// Le azioni del telefono `ctrl-1` come le elenca il daemon in esecuzione, coi
/// nomi del filo.
fn controller_actions() -> Vec<String> {
    daemon::list_controllers()
        .expect("elenco dal daemon")
        .controllers
        .iter()
        .find(|controller| controller.controller_id == "ctrl-1")
        .expect("il telefono seminato")
        .actions
        .iter()
        .map(|action| action.wire_name().to_owned())
        .collect()
}

/// Le stesse azioni come stanno nel registro su disco: senza il campo, nessuna.
fn stored_actions() -> Vec<String> {
    let document: Value = serde_json::from_str(
        &std::fs::read_to_string(state_root().join("controllers.json")).expect("registro"),
    )
    .expect("registro JSON");
    document["controllers"]
        .as_array()
        .expect("voci")
        .iter()
        .find(|controller| controller["id"] == "ctrl-1")
        .expect("il telefono seminato")["grants"]["actions"]
        .as_array()
        .map(|actions| {
            actions
                .iter()
                .map(|action| action.as_str().unwrap_or_default().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// Un telefono nel registro, come lo lascia un pairing: attivo, con `hub` e
/// senza azioni. Il file nasce con le primitive della piattaforma, 0600.
///
/// La prova prende il lock della radice e scrive sotto quel lock: l'arresto
/// ordinato chiude l'endpoint — da lì `daemon::stop` è già tornato — e rilascia
/// il lock soltanto dopo, così un avvio immediato potrebbe perderla; come
/// l'applicazione, che ferma, modifica sotto lock e riavvia, la prova aspetta
/// che il daemon fermo abbia lasciato il lock.
fn seed_registry() {
    let _lock = take_root_lock();
    let registry = state_root().join("controllers.json");
    std::fs::remove_file(&registry).expect("registro iniziale via");
    let verified = platform::prepare_root(&state_root()).expect("radice verificata");
    let mut file = verified
        .create_file(OsStr::new("controllers.json"))
        .expect("registro di prova");
    file.write_all(
        concat!(
            r#"{"schemaVersion":4,"grantRevision":1,"controllers":[{"id":"ctrl-1","#,
            r#""name":"Telefono","state":"active","revision":1,"grants":{"maxClass":"high","#,
            r#""destinations":[{"kind":"hub"}],"kinds":["approval","input"]}}]}"#
        )
        .as_bytes(),
    )
    .expect("scrittura del registro");
}

/// Il lock esclusivo della radice di prova, aspettando finché un daemon che si
/// sta fermando lo tiene ancora.
fn take_root_lock() -> platform::LockedRoot {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        match platform::lock(open_root().expect("radice di prova")) {
            Ok(locked) => return locked,
            Err(platform::PlatformError::AlreadyRunning { path })
                if std::time::Instant::now() < deadline =>
            {
                eprintln!(
                    "totum-desktop: la prova aspetta il lock di {}",
                    path.display()
                );
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => panic!("lock della radice di prova: {error}"),
        }
    }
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
    let base = Path::new("/tmp/totum-desktop-n6");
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
