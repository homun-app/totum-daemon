//! Prova d'integrazione della finestra di pairing (DA3, AD-070) con il vero
//! `totum-daemon` del workspace: l'apertura restituisce l'URI del QR, il codice
//! breve e la scadenza; lo stato è `listening` con lo stesso identificativo.
//!
//! Il QR che l'applicazione mostra è quello della finestra davvero aperta
//! (dal feedback del 22 dicembre 2026): la seconda apertura — il benvenuto e
//! «Pair a phone» — riceve la stessa finestra, lo stesso codice; dopo un
//! riavvio del daemon il codice di prima non vale più — la sua porta è chiusa
//! — e l'apertura dà una finestra nuova; `cancelPairing` chiude quella
//! orfana e la richiesta successiva apre una nuova. Una conferma prima che un
//! telefono si proponga è rifiutata come fuori fase, e una conferma porta i
//! permessi della scelta (AD-071).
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
//! `TOTUM_REQUIRE_DAEMON_FLOW=1` non la renda obbligatoria.

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use std::net::TcpStream;

use totum_contract::GrantSet;
use totum_contract::surface_a::{PairingPhase, PairingReason};
use totum_desktop::daemon::{self, DaemonError, DaemonView, Monitor, phase};
use totum_desktop::pairing::{self, PairingOpenedView, qr};
use totum_desktop::permissions::PermissionChoice;

const CHILD: &str = "TOTUM_DA3_PAIRING_CHILD";
const REQUIRED: &str = "TOTUM_REQUIRE_DAEMON_FLOW";

#[test]
fn the_shown_code_is_the_open_window_and_an_open_window_never_blocks() {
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
            "the_shown_code_is_the_open_window_and_an_open_window_never_blocks",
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
    // La sequenza, nell'ordine: radice mai usata, nessuna finestra, apertura,
    // ascolto, la seconda apertura ritrova la stessa finestra, la conferma
    // fuori fase, il riavvio del daemon chiude la porta di prima e dà un
    // codice nuovo, l'annullamento e la finestra nuova, l'arresto.
    let expected = [
        "observed: error(StateAbsent)",
        "before: no window",
        "opened: id ",
        "view: svg yes, port None",
        "status: Listening",
        "second open: same window, same code: true",
        "early confirm: Pairing { reason: WrongPhase",
        "stop: stopped",
        "open with the daemon gone: true",
        "restarted: new window, new code: true",
        "the old port is closed: true",
        "cancel: Cancelled",
        "open after the cancel: new window: true",
        "final stop: stopped",
    ];
    let mut position = 0;
    for line in expected {
        let found = stdout[position..].find(line).unwrap_or_else(|| {
            panic!("{line} assente o fuori ordine in:\n{stdout}\nstderr:\n{stderr}")
        });
        position += found + line.len();
    }
    eprint!("{stdout}");
}

/// Ciò che il figlio fa: le funzioni sotto i comandi `pairing_open`,
/// `pairing_confirm` e `daemon_stop`.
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

    let before = monitor.current();
    println!("observed: {}", describe(&before));
    assert!(matches!(
        before,
        DaemonView::Error {
            kind: daemon::ErrorKind::StateAbsent,
            ..
        }
    ));
    // Con il daemon fermo non c'è nessuna finestra da leggere.
    let gone = pairing::status().expect_err("nessun daemon");
    println!(
        "before: no window, the daemon is gone: {}",
        gone.daemon_gone()
    );
    assert!(gone.daemon_gone());

    // Come `totum daemon start` su una radice mai usata: la prova crea la
    // directory, come farebbe un installer.
    let state = state_root();
    std::fs::create_dir_all(&state).expect("radice di prova creata");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700))
            .expect("0700 alla radice di prova");
    }

    let binary = daemon::daemon_binary().expect("TOTUM_DAEMON_BIN è un file");
    let started = daemon::start(&monitor, &binary).expect("avvio");
    assert!(matches!(started, DaemonView::Running { .. }));

    // L'apertura: l'URI del QR, il codice breve e la scadenza, com'al console.
    let opened = pairing::open().expect("finestra aperta");
    println!("opened: id {}", short(&opened.pairing_id));
    assert_eq!(opened.pairing_id.len(), 32);
    assert!(
        opened
            .pairing_id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "{}",
        opened.pairing_id
    );
    assert!(opened.qr.starts_with("totum://pair/1?id="), "{}", opened.qr);
    assert!(opened.qr.contains("&code="));
    assert!(opened.qr.contains("&salt="));
    assert!(opened.qr.contains("&exp="));
    assert!(
        !opened.qr.contains("&tls="),
        "senza canale niente porta nel QR"
    );
    assert_eq!(opened.short_code.len(), 6);
    assert!(opened.short_code.bytes().all(|byte| byte.is_ascii_digit()));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("dopo l'epoca")
        .as_millis() as u64;
    assert!(opened.expires_at_ms > now);
    assert!(
        opened.expires_at_ms <= now + 130_000,
        "la finestra dura due minuti"
    );

    // La vista verso la webview: il QR disegnato, nient'altro dell'URI.
    let view = PairingOpenedView::new(&opened, qr::svg(&opened.qr).expect("SVG"));
    println!(
        "view: svg {}, port {:?}",
        if view.qr_svg.starts_with("<svg") {
            "yes"
        } else {
            "no"
        },
        view.channel_port
    );
    assert_eq!(view.pairing_id, opened.pairing_id);
    assert_eq!(view.channel_port, None);

    // Lo stato: in ascolto, la stessa finestra.
    let report = pairing::status().expect("stato");
    println!("status: {:?}", report.phase);
    assert_eq!(report.phase, PairingPhase::Listening);
    assert_eq!(
        report.pairing_id.as_deref(),
        Some(opened.pairing_id.as_str())
    );
    assert_eq!(report.expires_at_ms, Some(opened.expires_at_ms));
    assert!(report.pending.is_none());
    assert!(report.reason.is_none());

    // AD-070: una seconda apertura — il benvenuto e «Pair a phone» — ritrova
    // la stessa finestra: lo stesso identificativo, lo stesso QR e lo stesso
    // codice breve, così nessuno scansiona un codice che non vale.
    let again = pairing::open().expect("la stessa finestra");
    let same = again.pairing_id == opened.pairing_id
        && again.qr == opened.qr
        && again.short_code == opened.short_code
        && again.expires_at_ms == opened.expires_at_ms;
    println!("second open: same window, same code: {same}");
    assert!(same, "la finestra in ascolto è la stessa per chi la chiede");

    // Una conferma prima che un telefono si proponga è fuori fase.
    let early = pairing::confirm(&opened.pairing_id, true, PermissionChoice::DEFAULT)
        .expect_err("nessun telefono");
    println!("early confirm: {early:?}");
    assert!(matches!(
        early,
        DaemonError::Pairing {
            reason: PairingReason::WrongPhase,
            ..
        }
    ));

    // Un riavvio del daemon chiude la finestra: con il daemon fermo non c'è
    // nulla da aprire, e quella che si apre dopo è un'altra — un altro codice,
    // un'altra porta — e la porta di prima non ascolta più.
    let first = opened;
    let first_port = qr::manual_port(&first.qr).expect("la porta del QR");
    let stopped = daemon::stop(&monitor).expect("arresto");
    println!("stop: {}", phase(&stopped));
    assert_eq!(stopped, DaemonView::Stopped);
    let gone = pairing::open().is_err();
    println!("open with the daemon gone: {gone}");
    assert!(gone, "senza daemon nessuna finestra si apre");
    let started = daemon::start(&monitor, &binary).expect("secondo avvio");
    assert!(matches!(started, DaemonView::Running { .. }));
    let second = pairing::open().expect("finestra dopo il riavvio");
    let fresh = second.pairing_id != first.pairing_id
        && second.short_code != first.short_code
        && qr::manual_port(&second.qr) != Some(first_port);
    println!("restarted: new window, new code: {fresh}");
    assert!(
        fresh,
        "il codice di prima non è quello della finestra nuova"
    );
    let report = pairing::status().expect("stato");
    assert_eq!(
        report.pairing_id.as_deref(),
        Some(second.pairing_id.as_str())
    );
    assert_eq!(report.phase, PairingPhase::Listening);
    let closed = TcpStream::connect(("127.0.0.1", first_port)).is_err();
    println!("the old port is closed: {closed}");
    assert!(closed, "la porta della finestra di prima non ascolta più");

    // Una finestra orfana non blocca mai: `cancelPairing` la chiude dal
    // computer e la richiesta successiva apre una finestra nuova.
    let cancelled = pairing::cancel().expect("annullamento");
    println!("cancel: {:?}", cancelled.phase);
    assert_eq!(cancelled.phase, PairingPhase::Cancelled);
    assert_eq!(
        cancelled.reason,
        Some(PairingReason::Cancelled),
        "annullata da questo computer"
    );
    let third = pairing::open().expect("finestra dopo l'annullamento");
    let another = third.pairing_id != second.pairing_id;
    println!("open after the cancel: new window: {another}");
    assert!(another);

    // AD-071: i permessi della scelta sono quelli del contratto.
    let grants: GrantSet = PermissionChoice::DEFAULT.grants();
    println!(
        "the choice of the sheet: {:?}, {:?}, {:?}, {:?}",
        grants.max_class, grants.destinations, grants.kinds, grants.actions
    );
    assert_eq!(grants.destinations, ["hub"]);

    let stopped = daemon::stop(&monitor).expect("arresto");
    println!("final stop: {}", phase(&stopped));
    assert_eq!(stopped, DaemonView::Stopped);
    println!(
        "announced: {:?}",
        announced.lock().unwrap_or_else(PoisonError::into_inner)
    );
}

fn short(pairing_id: &str) -> &str {
    &pairing_id[..2.min(pairing_id.len())]
}

struct Cleanup;

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = daemon::shutdown(Duration::from_secs(15));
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
    let base = std::path::Path::new("/tmp/totum-desktop-da3");
    std::fs::create_dir_all(base).expect("directory base");
    let home = base.join(format!("pairing-{}", std::process::id()));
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
                .and_then(std::path::Path::parent)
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
