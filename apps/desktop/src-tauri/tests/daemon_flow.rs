//! Prova d'integrazione del flusso del daemon nell'applicazione (DA2): la
//! vista passa da `stopped` a `running` con l'avvio e torna a `stopped` con
//! l'arresto, attraverso le stesse funzioni dei comandi Tauri e con il vero
//! `totum-daemon` del workspace.
//!
//! La radice di stato nasce da `HOME`, letta a ogni chiamata: la prova si
//! esegue di nuovo come figlio con una `HOME` temporanea — sotto `/tmp`,
//! perché `admin.sock` deve stare entro `sun_path` — e legge il risultato dal
//! suo standard output. Nessuna prova tocca il profilo reale. Il daemon
//! avviato dal figlio è fermato dal guardia anche se una verifica fallisce.
//!
//! Il binario del daemon è `TOTUM_DAEMON_BIN`, se impostata, altrimenti quello
//! accanto alla directory delle prove (`target/debug/totum-daemon`, dove lo
//! mette `cargo build` del workspace). Se manca la prova è saltata, a meno che
//! `TOTUM_REQUIRE_DAEMON_FLOW=1` non la renda obbligatoria: sul binario che
//! non c'è non c'è nulla da verificare.

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};

use totum_desktop::daemon::{self, CommandError, DaemonView, Monitor, phase};

const CHILD: &str = "TOTUM_DA2_FLOW_CHILD";
const REQUIRED: &str = "TOTUM_REQUIRE_DAEMON_FLOW";

#[test]
fn the_view_goes_from_stopped_to_running_and_back() {
    if std::env::var_os(CHILD).is_some() {
        child();
        return;
    }
    let daemon = match daemon_binary() {
        Some(path) => path,
        None => return,
    };
    let home = scratch();
    let output = Command::new(std::env::current_exe().expect("prova corrente"))
        .args([
            "--exact",
            "the_view_goes_from_stopped_to_running_and_back",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .env("HOME", &home)
        .env_remove("XDG_STATE_HOME")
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
    // La sequenza, nell'ordine: la radice manca, poi la radice c'è senza
    // daemon, poi l'avvio, l'elenco, la revoca rifiutata e l'arresto.
    let expected = [
        "observed: error(StateAbsent)",
        "after the root: stopped",
        "start: running",
        "running: hub 0.1.0, adapters 0",
        "list: 0 controllers",
        "revoke: UnknownController",
        "stop: stopped",
        "observed again: stopped",
    ];
    let mut position = 0;
    for line in expected {
        let found = stdout[position..].find(line).unwrap_or_else(|| {
            panic!("{line} assente o fuori ordine in:\n{stdout}\nstderr:\n{stderr}")
        });
        position += found + line.len();
    }
    assert!(
        stdout.contains("announced: [(\"error\", \"stopped\"), (\"stopped\", \"starting\"), (\"starting\", \"running\"), (\"running\", \"stopping\"), (\"stopping\", \"stopped\")]"),
        "transizioni inattese in:\n{stdout}"
    );
    // Con `--nocapture` il trascritto del figlio è leggibile.
    eprint!("{stdout}");
}

/// Ciò che il figlio fa: le funzioni sotto i comandi `daemon_start`,
/// `list_controllers`, `revoke_controller` e `daemon_stop`.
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

    let binary = daemon::daemon_binary().expect("TOTUM_DAEMON_BIN è un file");
    let before = monitor.current();
    println!("observed: {}", describe(&before));
    assert!(matches!(
        before,
        DaemonView::Error {
            kind: daemon::ErrorKind::StateAbsent,
            ..
        }
    ));

    // Come `totum daemon start` su una radice mai usata: la prova crea la
    // directory, come farebbe un installer, e la vista diventa `stopped`.
    let state = state_root();
    std::fs::create_dir_all(&state).expect("radice di prova creata");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700))
            .expect("0700 alla radice di prova");
    }
    monitor.observe();
    println!("after the root: {}", phase(&monitor.current()));
    assert_eq!(monitor.current(), DaemonView::Stopped);

    let started = daemon::start(&monitor, &binary).expect("avvio");
    println!("start: {}", phase(&started));
    let DaemonView::Running {
        hub_version,
        hub,
        channel,
        ..
    } = &started
    else {
        panic!("dopo l'avvio la vista è in esecuzione: {started:?}");
    };
    let adapters = hub.as_ref().map_or(0, |hub| hub.adapters.len());
    println!("running: hub {hub_version}, adapters {adapters}");
    assert!(channel.is_some(), "il residente dichiara il canale");

    let list = daemon::list_controllers().expect("elenco");
    println!("list: {} controllers", list.controllers.len());
    assert!(
        list.controllers.is_empty(),
        "una radice nuova non ha telefoni"
    );

    let refused = daemon::revoke("00000000000000000000000000000000")
        .expect_err("nessun controller con questo identificativo");
    println!("revoke: {:?}", CommandError::from(refused).kind);

    let stopped = daemon::stop(&monitor).expect("arresto");
    println!("stop: {}", phase(&stopped));
    assert_eq!(stopped, DaemonView::Stopped);

    monitor.observe();
    println!("observed again: {}", phase(&monitor.current()));
    println!(
        "announced: {:?}",
        announced.lock().unwrap_or_else(PoisonError::into_inner)
    );
}

struct Cleanup;

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = daemon::shutdown(std::time::Duration::from_secs(15));
    }
}

fn describe(view: &DaemonView) -> String {
    match view {
        DaemonView::Error { kind, .. } => format!("error({kind:?})"),
        other => phase(other).to_owned(),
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
    let base = Path::new("/tmp/totum-desktop-da2");
    std::fs::create_dir_all(base).expect("directory base");
    let home = base.join(format!("flow-{}", std::process::id()));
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
