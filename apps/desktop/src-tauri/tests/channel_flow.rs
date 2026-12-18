//! Prova d'integrazione dei cambiamenti che richiedono il daemon fermo (DA4)
//! con il vero `totum-daemon` del workspace. L'ascolto del canale del controller
//! passa da spento ad acceso e ritorno con la sequenza dell'applicazione: il
//! daemon è fermato, `channel.json` è scritto come da `totum channel
//! enable|disable` e il daemon è riavviato dichiarando l'ascolto nuovo. Con il
//! daemon fermo la modifica non lo avvia; senza radice, con un documento
//! rovinato o con il lock di un altro processo è rifiutata senza toccare nulla;
//! l'azzeramento dell'identità cambia la chiave dell'hub, svuota i telefoni e
//! lascia il daemon com'era.
//!
//! La radice di stato nasce da `HOME`, letta a ogni chiamata: la prova si
//! esegue di nuovo come figlio con una `HOME` temporanea — sotto `/tmp`,
//! perché `admin.sock` deve stare entro `sun_path` — e legge il risultato dal
//! suo standard output. Nessuna prova tocca il profilo reale. Il daemon
//! avviato dal figlio è fermato dal guardia anche se una verifica fallisce. La
//! porta dell'ascolto è una libera scelta dalla prova: quella proposta, 7777,
//! potrebbe essere di un altro daemon.
//!
//! Il binario del daemon è `TOTUM_DAEMON_BIN`, se impostata, altrimenti quello
//! accanto alla directory delle prove (`target/debug/totum-daemon`, dove lo
//! mette `cargo build` del workspace). Se manca la prova è saltata, a meno che
//! `TOTUM_REQUIRE_DAEMON_FLOW=1` non la renda obbligatoria.

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::json;
use totum_daemon::platform;
use totum_daemon::{channel as library, identity as library_identity};
use totum_desktop::daemon::{
    self, ChannelConfigView, ChannelView, CommandError, DaemonError, DaemonView, ErrorKind,
    IdentityView, Monitor, phase,
};

const CHILD: &str = "TOTUM_DA4_CHANNEL_CHILD";
const REQUIRED: &str = "TOTUM_REQUIRE_DAEMON_FLOW";
const DOCUMENT: &str = "channel.json";

#[test]
fn the_channel_changes_with_the_daemon_stopped_and_the_identity_resets() {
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
            "the_channel_changes_with_the_daemon_stopped_and_the_identity_resets",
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
    // La sequenza, nell'ordine: senza radice, la radice, l'avvio senza
    // ascolto, la porta proposta, l'accensione e lo spegnimento col daemon
    // riavviato, la modifica a daemon fermo, il documento rovinato col
    // riavvio fallito, il rifiuto del lock, il documento rovinato a daemon
    // fermo e i due azzeramenti.
    let expected = [
        "observed: error(StateAbsent)",
        "config: enabled false, port None",
        "no root: StateAbsent",
        "after the root: stopped",
        "running: channel Off",
        "default port: stopped",
        "enable: running",
        "view: listening ",
        "disable: running",
        "view: Off",
        "stopped enable: stopped",
        "start: running",
        "corrupt while running: ChannelConfig",
        "locked while stopped: StateLocked",
        "corrupt: ChannelConfig",
        "before reset: identity ",
        "reset: identity ",
        "after reset: running",
        "list: 0 controllers",
        "stopped reset: stopped",
        "stop: stopped",
    ];
    let mut position = 0;
    for line in expected {
        let found = stdout[position..].find(line).unwrap_or_else(|| {
            panic!("{line} assente o fuori ordine in:\n{stdout}\nstderr:\n{stderr}")
        });
        position += found + line.len();
    }
    assert!(
        stdout.contains("announced: ["),
        "le transizioni in:\n{stdout}\nstderr:\n{stderr}"
    );
    // Con `--nocapture` il trascritto del figlio è leggibile.
    eprint!("{stdout}");
}

/// Ciò che il figlio fa: le funzioni sotto i comandi `set_channel`,
/// `channel_config` e `reset_identity`.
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
    let binary_of = || Ok::<PathBuf, DaemonError>(binary.clone());
    let port = free_port();

    // 1. Radice mai usata: nessun ascolto e la modifica è rifiutata senza che
    // l'applicazione crei alcunché.
    let before = monitor.current();
    println!("observed: {}", describe(&before));
    assert!(matches!(
        before,
        DaemonView::Error {
            kind: ErrorKind::StateAbsent,
            ..
        }
    ));
    println!(
        "config: {}",
        summary(&daemon::channel_config().expect("lettura"))
    );
    assert_eq!(
        daemon::channel_config().expect("lettura"),
        ChannelConfigView {
            enabled: false,
            port: None
        }
    );
    let refused = daemon::set_channel(&monitor, binary_of, true).expect_err("senza radice");
    let category = kind(refused);
    println!("no root: {category}");
    assert_eq!(category, "StateAbsent");
    assert!(!state_root().exists(), "l'applicazione non crea la radice");

    // 2. La radice, come farebbe un installer.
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

    // 3. Il primo avvio: nessun `channel.json`, ascolto spento.
    let started = daemon::start(&monitor, &binary).expect("avvio");
    println!("running: channel {}", channel_text(&started));
    assert_eq!(channel_port(&started), None);
    assert_eq!(
        daemon::channel_config().expect("lettura"),
        ChannelConfigView {
            enabled: false,
            port: None
        }
    );

    // 4. A daemon fermo, senza documento: la porta è quella proposta e il
    // daemon resta fermo.
    daemon::stop(&monitor).expect("arresto");
    let view = daemon::set_channel(&monitor, never, true).expect("porta proposta");
    println!("default port: {}", phase(&view));
    assert_eq!(view, DaemonView::Stopped);
    assert_eq!(document(), enabled(true, 7777));
    assert_eq!(
        daemon::channel_config().expect("lettura"),
        ChannelConfigView {
            enabled: true,
            port: Some(7777)
        }
    );

    // 5. La prova sceglie una porta libera, come `totum channel disable --port`:
    // l'ascolto resta spento finché la prova non lo accende.
    write(&enabled(false, port));
    daemon::start(&monitor, &binary).expect("avvio");

    // 6. L'accensione: il daemon si ferma, il documento è scritto con la porta
    // configurata e il daemon riparte dichiarando l'ascolto.
    let view = daemon::set_channel(&monitor, binary_of, true).expect("accensione");
    println!("enable: {}", phase(&view));
    assert!(matches!(view, DaemonView::Running { .. }));
    assert_eq!(channel_port(&view), Some(port));
    println!("view: listening {port}");
    assert_eq!(document(), enabled(true, port));

    // 7. Lo spegnimento: la porta resta nel documento, l'ascolto se ne va.
    let view = daemon::set_channel(&monitor, binary_of, false).expect("spegnimento");
    println!("disable: {}", phase(&view));
    assert!(matches!(view, DaemonView::Running { .. }));
    assert_eq!(channel_port(&view), None);
    println!("view: Off");
    assert_eq!(document(), enabled(false, port));

    // 8. A daemon fermo la modifica non lo avvia.
    daemon::stop(&monitor).expect("arresto");
    let view = daemon::set_channel(&monitor, never, true).expect("daemon fermo");
    println!("stopped enable: {}", phase(&view));
    assert_eq!(view, DaemonView::Stopped);
    assert_eq!(document(), enabled(true, port));
    let view = daemon::start(&monitor, &binary).expect("avvio");
    println!("start: {}", phase(&view));
    assert_eq!(channel_port(&view), Some(port));

    // 9. Un documento rovinato mentre il daemon è in esecuzione — l'utente lo
    // ha toccato a mano —: la modifica è rifiutata e, col documento com'è,
    // nemmeno il riavvio riesce. L'errore è quello del rifiuto e dice anche il
    // riavvio fallito: l'utente sa che il daemon è fermo.
    std::fs::write(state_root().join(DOCUMENT), b"{ rovinato").expect("documento rovinato");
    let refused = daemon::set_channel(&monitor, binary_of, false).expect_err("documento rovinato");
    let error = CommandError::from(refused);
    println!("corrupt while running: {:?}", error.kind);
    assert_eq!(error.kind, ErrorKind::ChannelConfig);
    assert!(
        error.message.contains("exit code 1"),
        "il dettaglio dice anche il riavvio: {}",
        error.message
    );
    assert_eq!(
        std::fs::read_to_string(state_root().join(DOCUMENT)).expect("documento"),
        "{ rovinato"
    );
    assert!(
        !matches!(monitor.current(), DaemonView::Running { .. }),
        "il daemon non è ripartito: {:?}",
        monitor.current()
    );

    // 10. Il lock di un altro processo, a daemon fermo: rifiutato, il documento
    // è intatto e il daemon resta fermo.
    write(&enabled(true, port));
    let lock = platform::lock(open_root().expect("radice di prova")).expect("lock della prova");
    let refused = daemon::set_channel(&monitor, never, false).expect_err("lock altrui");
    assert!(matches!(
        &refused,
        DaemonError::Platform(platform::PlatformError::AlreadyRunning { .. })
    ));
    let category = kind(refused);
    println!("locked while stopped: {category}");
    assert_eq!(category, "StateLocked");
    drop(lock);
    assert_eq!(document(), enabled(true, port));
    assert_eq!(monitor.current(), DaemonView::Stopped);

    // 11. Un documento rovinato a daemon fermo: rifiutato e intatto; anche la
    // lettura lo dice.
    std::fs::write(state_root().join(DOCUMENT), b"{ rovinato").expect("documento rovinato");
    let refused = daemon::set_channel(&monitor, never, true).expect_err("documento rovinato");
    let category = kind(refused);
    println!("corrupt: {category}");
    assert_eq!(category, "ChannelConfig");
    assert_eq!(
        std::fs::read_to_string(state_root().join(DOCUMENT)).expect("documento"),
        "{ rovinato"
    );
    assert!(daemon::channel_config().is_err());
    assert_eq!(monitor.current(), DaemonView::Stopped);

    // 12. L'azzeramento con il daemon in esecuzione: la chiave dell'hub
    // cambia, i telefoni sono zero e il daemon riparte col canale com'era.
    write(&enabled(true, port));
    let started = daemon::start(&monitor, &binary).expect("avvio");
    let previous = fingerprint(&started);
    println!("before reset: identity {previous}");
    let reset = daemon::reset_identity(&monitor, binary_of).expect("azzeramento");
    println!("reset: identity {}", reset.fingerprint);
    assert_eq!(reset.fingerprint.len(), 16);
    assert_ne!(reset.fingerprint, previous);
    let current = monitor.current();
    println!("after reset: {}", phase(&current));
    assert_eq!(fingerprint(&current), reset.fingerprint);
    assert_eq!(channel_port(&current), Some(port));
    assert_eq!(document(), enabled(true, port));
    let list = daemon::list_controllers().expect("elenco");
    println!("list: {} controllers", list.controllers.len());
    assert!(list.controllers.is_empty());

    // 13. L'azzeramento a daemon fermo: riesce e il daemon resta fermo.
    daemon::stop(&monitor).expect("arresto");
    let reset_stopped =
        daemon::reset_identity(&monitor, never).expect("azzeramento a daemon fermo");
    println!("stopped reset: {}", phase(&monitor.current()));
    assert_eq!(monitor.current(), DaemonView::Stopped);
    assert_ne!(reset_stopped.fingerprint, reset.fingerprint);

    // L'archivio dell'identità è quello della chiave nuova: la webview non lo
    // vede, ma la prova sì.
    let root = open_root().expect("radice di prova");
    assert_eq!(
        library_identity::fingerprint_hex(
            &library_identity::classify(&root)
                .expect("classificazione")
                .archive
                .fingerprint()
                .expect("archivio presente")
        ),
        reset_stopped.fingerprint
    );
    assert_eq!(
        library::load(&root).expect("configurazione leggibile"),
        Some(library::Settings::new(true, port).expect("porta valida"))
    );

    let stopped = daemon::shutdown(Duration::from_secs(15));
    println!("stop: {}", phase(&monitor.current()));
    assert!(stopped.is_ok());
    let announced = announced.lock().unwrap_or_else(PoisonError::into_inner);
    // Le fasi transitorie dei flussi: il daemon in esecuzione passa da
    // `stopping`, quello fermo torna a `starting`, e non esiste un passaggio
    // diretto da `running` a `stopped` — che sarebbe una notifica.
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
fn never() -> Result<PathBuf, DaemonError> {
    panic!("a daemon fermo il binario non serve")
}

fn open_root() -> Result<totum_daemon::platform::VerifiedRoot, platform::PlatformError> {
    platform::open_root_readonly(&state_root())?
        .ok_or(platform::PlatformError::FileAbsent { path: state_root() })
}

/// Il documento dell'ascolto, come lo scrivono le funzioni della libreria.
fn enabled(enabled: bool, port: u16) -> serde_json::Value {
    json!({ "schemaVersion": 1, "enabled": enabled, "port": port })
}

fn document() -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(state_root().join(DOCUMENT)).expect("documento"))
        .expect("documento JSON")
}

fn write(document: &serde_json::Value) {
    std::fs::write(state_root().join(DOCUMENT), format!("{document}\n")).expect("documento scritto")
}

fn kind(error: DaemonError) -> String {
    format!("{:?}", CommandError::from(error).kind)
}

fn describe(view: &DaemonView) -> String {
    match view {
        DaemonView::Error { kind, message } => format!("error({kind:?}) {message}"),
        other => phase(other).to_owned(),
    }
}

fn summary(config: &ChannelConfigView) -> String {
    format!("enabled {}, port {:?}", config.enabled, config.port)
}

fn channel_text(view: &DaemonView) -> String {
    match view {
        DaemonView::Running { channel, .. } => match channel {
            Some(ChannelView::Listening { port }) => format!("listening {port}"),
            Some(ChannelView::Off) => "Off".to_owned(),
            None => "not reported".to_owned(),
        },
        other => phase(other).to_owned(),
    }
}

fn channel_port(view: &DaemonView) -> Option<u16> {
    match view {
        DaemonView::Running {
            channel: Some(ChannelView::Listening { port }),
            ..
        } => Some(*port),
        _ => None,
    }
}

fn fingerprint(view: &DaemonView) -> String {
    match view {
        DaemonView::Running {
            identity: IdentityView::Present { fingerprint },
            ..
        } => fingerprint.clone(),
        other => panic!("l'identità non è dichiarata: {other:?}"),
    }
}

/// Una porta libera, scelta dal sistema: 7777 potrebbe essere di un altro
/// daemon.
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("porta libera")
        .local_addr()
        .expect("indirizzo")
        .port()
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
    let base = Path::new("/tmp/totum-desktop-da4");
    std::fs::create_dir_all(base).expect("directory base");
    let home = base.join(format!("channel-{}", std::process::id()));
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
