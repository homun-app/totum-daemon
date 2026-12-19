//! Prove dell'avvio al login.
//!
//! Nessuna prova tocca il profilo reale: le registrazioni stanno in cartelle
//! temporanee — il daemon con i `Layout` espliciti della libreria, come nelle
//! sue prove, l'applicazione in un file `totum.desktop` di prova — e su macOS
//! `SMAppService` non viene mai chiamato. Lo stato combinato e le categorie
//! degli errori sono puri e provati su ogni sistema; i flussi con i file veri
//! girano sui sistemi Unix, dove sta il codice dei due meccanismi. Con loro
//! gira la prova dell'interruttore sulle registrazioni finte: lo costruisce
//! con `Autostart::new`, che nelle prove esiste soltanto lì.

use std::path::PathBuf;
#[cfg(unix)]
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use totum_daemon::autostart::AutostartError;
use totum_daemon::platform::PlatformError;

use super::{
    AskedDaemon, AutostartView, DaemonControl, Error, NoDaemon, Part, PartView, Unavailable,
    combine,
};
#[cfg(unix)]
use super::{Autostart, Registration};
use crate::daemon::{CommandError, DaemonError, ErrorKind};

fn registered(program: &str) -> Result<Part, Error> {
    Ok(Part::Registered {
        program: PathBuf::from(program),
    })
}

fn absent() -> Result<Part, Error> {
    Ok(Part::Absent)
}

fn failed() -> Result<Part, Error> {
    Err(Error::Detail("guasto".to_owned()))
}

#[test]
fn the_switch_is_on_if_anything_is_registered_and_partial_if_one_is_missing() {
    let off = combine(&absent(), &absent());
    assert!(!off.enabled && !off.partial);

    let on = combine(&registered("/d"), &registered("/a"));
    assert!(on.enabled && !on.partial);
    assert_eq!(on.daemon, PartView::Registered);
    assert_eq!(on.app, PartView::Registered);

    // Ne manca una, da un lato o dall'altro: acceso e da riparare.
    for (daemon, app) in [(registered("/d"), absent()), (absent(), registered("/a"))] {
        let partial = combine(&daemon, &app);
        assert!(partial.enabled && partial.partial, "{partial:?}");
    }

    // Spenta nelle impostazioni di sistema: esiste, quindi è accesa, con la
    // sua riga — e non manca.
    let approval = combine(&registered("/d"), &Ok(Part::RequiresApproval));
    assert!(approval.enabled && !approval.partial);
    assert_eq!(approval.app, PartView::RequiresApproval);
    let only_approval = combine(&absent(), &Ok(Part::RequiresApproval));
    assert!(only_approval.enabled && only_approval.partial);

    // Ciò che qui non si può avere non manca: non c'è nulla da riparare.
    let unavailable = combine(
        &registered("/d"),
        &Ok(Part::Unavailable(Unavailable::NotInBundle)),
    );
    assert!(unavailable.enabled && !unavailable.partial);
    assert_eq!(
        unavailable.app,
        PartView::Unavailable {
            reason: Unavailable::NotInBundle
        }
    );
    let nothing = combine(
        &Ok(Part::Unavailable(Unavailable::UnsupportedSystem)),
        &absent(),
    );
    assert!(!nothing.enabled && !nothing.partial);

    // La registrazione di una versione precedente (DA7e): presente — l'interruttore
    // è acceso — e da riparare.
    let legacy = || {
        Ok(Part::Legacy {
            detail: "/d/app.homun.totum.daemon.plist".to_owned(),
        })
    };
    let old = combine(&legacy(), &absent());
    assert!(old.enabled && old.partial, "{old:?}");
    assert_eq!(
        old.daemon,
        PartView::Legacy {
            detail: "/d/app.homun.totum.daemon.plist".to_owned()
        }
    );
    // Con l'altra registrazione presente non smette di essere da riparare.
    let both = combine(&legacy(), &registered("/a"));
    assert!(both.enabled && both.partial, "{both:?}");
    assert!(
        !both.stops_daemon,
        "lo dice la registrazione, non il confronto"
    );

    // Al posto di una registrazione c'è un oggetto che non si riconosce —
    // estraneo, o di Totum ma incompleto: manca quanto basta perché accendere
    // lo rifaccia, e la diagnosi arriva alla webview.
    let incompatible = |detail: &str| {
        Ok(Part::Incompatible {
            detail: detail.to_owned(),
        })
    };
    let partial = combine(&registered("/d"), &incompatible("x"));
    assert!(partial.enabled && partial.partial, "{partial:?}");
    assert_eq!(
        partial.app,
        PartView::Incompatible {
            detail: "x".to_owned()
        }
    );
    let partial = combine(&incompatible("x"), &registered("/a"));
    assert!(partial.enabled && partial.partial, "{partial:?}");
    let none = combine(&incompatible("x"), &absent());
    assert!(!none.enabled && !none.partial, "{none:?}");
}

#[test]
fn what_cannot_be_read_is_shown_and_is_not_mistaken_for_missing() {
    let one = combine(&registered("/d"), &failed());
    assert!(one.enabled && !one.partial, "un guasto non è un'assenza");
    assert_eq!(
        one.app,
        PartView::Failed {
            kind: ErrorKind::Autostart,
            message: "guasto".to_owned()
        }
    );
    let both = combine(&failed(), &failed());
    assert!(!both.enabled && !both.partial);
    let none = combine(&absent(), &failed());
    assert!(!none.enabled && !none.partial);
}

#[test]
fn the_view_is_serialized_in_camel_case() {
    let view = combine(
        &registered("/d"),
        &Err(Error::Foreign {
            path: PathBuf::from("/x/totum.desktop"),
            detail: "non è di Totum".to_owned(),
        }),
    );
    assert_eq!(
        serde_json::to_value(&view).expect("serializzabile"),
        json!({
            "enabled": true,
            "partial": false,
            "stopsDaemon": false,
            "daemon": { "state": "registered" },
            "app": {
                "state": "failed",
                "kind": "autostartForeign",
                "message": "/x/totum.desktop: non è di Totum"
            }
        })
    );
    for (part, expected) in [
        (PartView::Absent, json!({ "state": "absent" })),
        (
            PartView::Unavailable {
                reason: Unavailable::NotInBundle,
            },
            json!({ "state": "unavailable", "reason": "notInBundle" }),
        ),
        (
            PartView::Unavailable {
                reason: Unavailable::UnsupportedSystem,
            },
            json!({ "state": "unavailable", "reason": "unsupportedSystem" }),
        ),
        (
            PartView::RequiresApproval,
            json!({ "state": "requiresApproval" }),
        ),
        (
            PartView::Incompatible {
                detail: "/x: manca la riga".to_owned(),
            },
            json!({ "state": "incompatible", "detail": "/x: manca la riga" }),
        ),
        (
            PartView::Legacy {
                detail: "/x/app.homun.totum.daemon.plist".to_owned(),
            },
            json!({
                "state": "legacy",
                "detail": "/x/app.homun.totum.daemon.plist"
            }),
        ),
    ] {
        let view = AutostartView {
            enabled: false,
            partial: false,
            daemon: PartView::Registered,
            app: part,
            stops_daemon: false,
        };
        assert_eq!(
            serde_json::to_value(&view).expect("serializzabile")["app"],
            expected
        );
    }
}

#[test]
fn every_error_takes_its_category_and_its_diagnosis() {
    let path = PathBuf::from("/x");
    let cases: Vec<(Error, ErrorKind, &str)> = vec![
        (
            Error::Daemon(AutostartError::ElevatedExecution),
            ErrorKind::Elevated,
            "elevata",
        ),
        (
            Error::Daemon(AutostartError::Platform(PlatformError::ElevatedExecution)),
            ErrorKind::Elevated,
            "elevata",
        ),
        (
            Error::Daemon(AutostartError::IncompatibleObject {
                path: path.clone(),
                detail: "estraneo".to_owned(),
            }),
            ErrorKind::AutostartForeign,
            "estraneo",
        ),
        (
            Error::Daemon(AutostartError::UnsafeObject {
                path: path.clone(),
                detail: "non sicuro".to_owned(),
            }),
            ErrorKind::AutostartForeign,
            "non sicuro",
        ),
        (
            Error::Daemon(AutostartError::Unavailable {
                detail: "systemd non rilevato".to_owned(),
            }),
            ErrorKind::Unsupported,
            "systemd",
        ),
        (
            Error::Daemon(AutostartError::UnsupportedPlatform),
            ErrorKind::Unsupported,
            "",
        ),
        (
            Error::Daemon(AutostartError::MissingEnvironment { variable: "HOME" }),
            ErrorKind::Autostart,
            "HOME",
        ),
        (
            Error::Daemon(AutostartError::InvalidProgram {
                path: path.clone(),
                reason: "relativo".to_owned(),
            }),
            ErrorKind::Autostart,
            "relativo",
        ),
        (
            Error::BinaryMissing { path: path.clone() },
            ErrorKind::BinaryMissing,
            "/x",
        ),
        (
            Error::Foreign {
                path: path.clone(),
                detail: "non è di Totum".to_owned(),
            },
            ErrorKind::AutostartForeign,
            "/x: non è di Totum",
        ),
        (
            Error::Program {
                path: path.clone(),
                detail: "relativo".to_owned(),
            },
            ErrorKind::Autostart,
            "/x: relativo",
        ),
        (
            Error::Environment {
                variable: "HOME",
                reason: "assente",
            },
            ErrorKind::Autostart,
            "HOME: assente",
        ),
        (
            Error::Detail("rifiutato".to_owned()),
            ErrorKind::Autostart,
            "rifiutato",
        ),
        (
            Error::Current(std::io::Error::other("illeggibile")),
            ErrorKind::Autostart,
            "illeggibile",
        ),
        (
            Error::Io {
                path: path.clone(),
                source: std::io::Error::other("disco"),
            },
            ErrorKind::Autostart,
            "/x: disco",
        ),
        (
            Error::Platform(PlatformError::ElevatedExecution),
            ErrorKind::Elevated,
            "elevata",
        ),
        (
            Error::Platform(PlatformError::UnsupportedPlatform),
            ErrorKind::Unsupported,
            "",
        ),
        (
            Error::Platform(PlatformError::AlreadyRunning { path }),
            ErrorKind::Platform,
            "detiene il lock",
        ),
        (
            Error::AgentMissing,
            ErrorKind::AgentMissing,
            "com.homun.totum.daemon.plist",
        ),
        (
            Error::AgentDenied,
            ErrorKind::AutostartApproval,
            "elementi di accesso",
        ),
        (Error::AgentSignature, ErrorKind::AgentSignature, "firma"),
        (
            Error::Stop(Box::new(DaemonError::StillRunning {
                timeout: Duration::from_secs(15),
            })),
            // La categoria è quella dell'arresto fallito, non quella dell'avvio
            // al login: dice che cosa non ha funzionato.
            ErrorKind::StillRunning,
            "15 s",
        ),
    ];
    for (error, kind, text) in cases {
        let command = CommandError::from(DaemonError::Autostart(error));
        assert_eq!(command.kind, kind, "{command:?}");
        assert!(command.message.contains(text), "{command:?}");
        assert_eq!(command.reason, None);
        assert_eq!(command.step, None);
    }
}

/// Una registrazione che ricorda ciò che le si chiede: se il daemon le è
/// stato passato, e che cosa le è stato fatto.
#[cfg(unix)]
struct Probe {
    shared: Arc<Log>,
    /// Il cambio della registrazione non riesce.
    refuse: bool,
    /// Se la registrazione, togliendosi, ferma il daemon (DA7e).
    stops: bool,
}

#[cfg(unix)]
#[derive(Default)]
struct Log {
    changes: Mutex<Vec<(bool, bool)>>,
    calls: Mutex<Vec<&'static str>>,
}

#[cfg(unix)]
impl Probe {
    fn new(shared: Arc<Log>, refuse: bool) -> Self {
        Self {
            shared,
            refuse,
            stops: false,
        }
    }

    fn stopping(shared: Arc<Log>) -> Self {
        Self {
            shared,
            refuse: false,
            stops: true,
        }
    }

    fn calls(shared: &Arc<Log>) -> Vec<&'static str> {
        shared.calls.lock().expect("registro").clone()
    }
}

#[cfg(unix)]
impl Registration for Probe {
    fn status(&self) -> Result<Part, Error> {
        Ok(Part::Absent)
    }

    fn install(&self) -> Result<(), Error> {
        self.shared.calls.lock().expect("registro").push("install");
        Ok(())
    }

    fn remove(&self) -> Result<(), Error> {
        self.shared.calls.lock().expect("registro").push("remove");
        Ok(())
    }

    fn set(&self, enabled: bool, daemon: &mut dyn DaemonControl) -> Result<(), Error> {
        self.shared
            .changes
            .lock()
            .expect("registro")
            .push((enabled, daemon.occupied()));
        if self.refuse {
            return Err(Error::Detail("il cambio non riesce".to_owned()));
        }
        if enabled {
            self.install()
        } else {
            self.remove()
        }
    }

    fn stops_daemon(&self) -> bool {
        self.stops
    }
}

/// Sui sistemi Unix, come i flussi: l'interruttore nasce da `Autostart::new`,
/// che nelle prove esiste soltanto lì. Su Windows, senza la prova, non restano
/// né `Probe` e `Log` né i loro import.
#[cfg(unix)]
#[test]
fn the_switch_hands_the_daemon_to_the_daemon_registration_when_it_changes() {
    let daemon_log = Arc::new(Log::default());
    let app_log = Arc::new(Log::default());
    let autostart = Autostart::new(
        Box::new(Probe::new(Arc::clone(&daemon_log), false)),
        Box::new(Probe::new(Arc::clone(&app_log), false)),
    );

    // Il daemon risponde: la registrazione del daemon lo sa mentre cambia, e
    // cambia davvero. Quella dell'applicazione non lo sa — non tocca il
    // daemon — e cambia lo stesso.
    let mut running = AskedDaemon::new(true);
    autostart.set(true, &mut running).expect("accensione");
    assert_eq!(
        daemon_log.changes.lock().expect("registro").as_slice(),
        [(true, true)]
    );
    assert!(app_log.changes.lock().expect("registro").is_empty());
    assert_eq!(Probe::calls(&daemon_log), ["install"]);
    assert_eq!(Probe::calls(&app_log), ["install"]);

    // Non risponde: lo sa lo stesso.
    autostart.set(false, &mut NoDaemon).expect("spegnimento");
    assert_eq!(
        daemon_log.changes.lock().expect("registro").as_slice(),
        [(true, true), (false, false)]
    );
    assert_eq!(Probe::calls(&daemon_log), ["install", "remove"]);
    assert_eq!(Probe::calls(&app_log), ["install", "remove"]);

    // Una registrazione del daemon che non cambia: l'errore è quello — la
    // categoria del servizio — e l'altra registrazione è tentata lo stesso,
    // come sempre.
    let app_log = Arc::new(Log::default());
    let autostart = Autostart::new(
        Box::new(Probe::new(Arc::default(), true)),
        Box::new(Probe::new(Arc::clone(&app_log), false)),
    );
    let error = autostart
        .set(false, &mut running)
        .expect_err("il cambio non riesce");
    assert_eq!(
        CommandError::from(DaemonError::Autostart(error)).kind,
        ErrorKind::Autostart
    );
    assert_eq!(Probe::calls(&app_log), ["remove"]);
    assert_eq!(
        running.stops(),
        0,
        "fermarlo è il compito della registrazione che lo chiede"
    );

    // La didascalia dell'interruttore viene dalla registrazione del daemon.
    let plain = Autostart::new(
        Box::new(Probe::new(Arc::default(), false)),
        Box::new(Probe::stopping(Arc::default())),
    );
    assert!(!plain.status().stops_daemon);
    let stopping = Autostart::new(
        Box::new(Probe::stopping(Arc::default())),
        Box::new(Probe::new(Arc::default(), false)),
    );
    assert!(stopping.status().stops_daemon);
}

#[test]
fn a_change_that_carries_the_daemon_stops_it_first_and_puts_it_back_if_nothing_changed() {
    use super::change_with_daemon;

    let refused = || Err::<(), Error>(Error::Detail("firma non valida".to_owned()));
    // Il daemon risponde: è fermato prima, in modo ordinato, poi il cambio.
    let mut daemon = AskedDaemon::new(true);
    change_with_daemon(true, &mut daemon, || Ok(())).expect("cambio");
    assert_eq!((daemon.stops(), daemon.starts()), (1, 0));

    // Non risponde: non c'è nulla da fermare.
    let mut daemon = AskedDaemon::new(false);
    change_with_daemon(true, &mut daemon, refused).expect_err("cambio");
    assert_eq!((daemon.stops(), daemon.starts()), (0, 0));

    // Il cambio non riesce dopo averlo fermato: la registrazione è com'era, e
    // il daemon torna com'era.
    let mut daemon = AskedDaemon::new(true);
    let error = change_with_daemon(true, &mut daemon, refused).expect_err("cambio");
    assert!(matches!(error, Error::Detail(_)));
    assert_eq!((daemon.stops(), daemon.starts()), (1, 1));

    // Un cambio che non porta con sé il daemon non lo tocca, riesca o no.
    let mut daemon = AskedDaemon::new(true);
    change_with_daemon(false, &mut daemon, refused).expect_err("cambio");
    assert_eq!((daemon.stops(), daemon.starts()), (0, 0));

    // Se non si ferma, nulla cambia — nemmeno si prova — e l'errore è quello
    // dell'arresto.
    struct Stubborn;
    impl DaemonControl for Stubborn {
        fn occupied(&self) -> bool {
            true
        }
        fn stop(&mut self) -> Result<(), DaemonError> {
            Err(DaemonError::StillRunning {
                timeout: Duration::from_secs(15),
            })
        }
        fn start(&mut self) -> Result<(), DaemonError> {
            Ok(())
        }
        fn await_occupied(&mut self, _timeout: Duration) -> bool {
            true
        }
    }
    let mut called = false;
    let error = change_with_daemon(true, &mut Stubborn, || {
        called = true;
        Ok(())
    })
    .expect_err("il daemon non si ferma");
    assert!(matches!(error, Error::Stop(_)));
    assert!(!called);
}

#[test]
fn no_daemon_governs_nothing() {
    let mut none = NoDaemon;
    assert!(!none.occupied());
    none.stop().expect("nulla da fermare");
    assert!(!none.await_occupied(Duration::from_secs(15)));
    assert!(none.start().is_err());
}

/// I flussi con i file veri, sui sistemi in cui vivono i due meccanismi
/// Unix: il daemon con le primitive della libreria su un `Layout` temporaneo,
/// l'applicazione su un file `totum.desktop` temporaneo.
#[cfg(unix)]
mod flows {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use totum_daemon::autostart::Layout;

    use super::super::{
        Autostart, Error, NoDaemon, PartView, daemon::Daemon, desktop::DesktopFile,
    };
    use crate::daemon::{CommandError, DaemonError, ErrorKind};

    const DAEMON: &str = "/Applications/Totum.app/Contents/MacOS/totum-daemon";
    const APP: &str = "/Applications/Totum.app/Contents/MacOS/totum-desktop";

    /// I due meccanismi Unix della libreria: entrambi hanno lo stesso codice
    /// e le prove girano anche dove solo uno è di produzione.
    #[derive(Clone, Copy)]
    enum Mechanism {
        LaunchAgent,
        Systemd,
    }

    const MECHANISMS: [Mechanism; 2] = [Mechanism::LaunchAgent, Mechanism::Systemd];

    static NEXT: AtomicU32 = AtomicU32::new(0);

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "totum-desktop-login-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("cartella di prova");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                .expect("0700 alla cartella di prova");
            Self { path }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    /// Il file della registrazione del daemon per il meccanismo, come lo
    /// nomina la libreria.
    fn daemon_file(scratch: &Scratch, mechanism: Mechanism) -> PathBuf {
        match mechanism {
            Mechanism::LaunchAgent => scratch
                .path
                .join("Library/LaunchAgents/app.homun.totum.daemon.plist"),
            Mechanism::Systemd => scratch
                .path
                .join(".config/systemd/user/totum-daemon.service"),
        }
    }

    fn app_file(scratch: &Scratch) -> PathBuf {
        scratch.path.join(".config/autostart/totum.desktop")
    }

    /// Le due registrazioni su cartelle temporanee: il daemon trova il suo
    /// binario fisso, l'applicazione è il file di prova.
    fn pair(scratch: &Scratch, mechanism: Mechanism) -> Autostart {
        let layout = match mechanism {
            Mechanism::LaunchAgent => {
                Layout::launch_agent(scratch.path.join("Library/LaunchAgents"))
            }
            Mechanism::Systemd => {
                Layout::systemd_user(scratch.path.join(".config/systemd/user"), true)
            }
        };
        let daemon = Daemon::new(
            layout,
            Arc::new(|| Ok::<PathBuf, DaemonError>(PathBuf::from(DAEMON))),
        );
        let app = DesktopFile::new(scratch.path.join(".config/autostart"), Path::new(APP));
        Autostart::new(Box::new(daemon), Box::new(app))
    }

    /// L'errore dell'interruttore verso la webview.
    fn kind(error: Error) -> ErrorKind {
        CommandError::from(DaemonError::Autostart(error)).kind
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).expect("metadati").permissions().mode() & 0o777
    }

    #[test]
    fn turning_it_on_registers_both_and_turning_it_off_removes_both() {
        for mechanism in MECHANISMS {
            let scratch = Scratch::new();
            let autostart = pair(&scratch, mechanism);
            let view = autostart.status();
            assert!(!view.enabled && !view.partial, "{view:?}");
            assert_eq!(view.daemon, PartView::Absent);
            assert_eq!(view.app, PartView::Absent);
            assert!(!daemon_file(&scratch, mechanism).exists());
            assert!(!app_file(&scratch).exists());

            autostart.set(true, &mut NoDaemon).expect("accensione");
            let view = autostart.status();
            assert!(view.enabled && !view.partial, "{view:?}");
            assert_eq!(view.daemon, PartView::Registered);
            assert_eq!(view.app, PartView::Registered);
            let daemon = fs::read_to_string(daemon_file(&scratch, mechanism)).expect("daemon");
            assert!(daemon.contains(DAEMON), "{daemon}");
            assert_eq!(mode(&daemon_file(&scratch, mechanism)), 0o600);
            assert!(
                fs::read_to_string(app_file(&scratch))
                    .expect("app")
                    .contains(APP)
            );

            // Ripetere non cambia nulla.
            let before = fs::read(daemon_file(&scratch, mechanism)).expect("daemon");
            autostart
                .set(true, &mut NoDaemon)
                .expect("seconda accensione");
            assert_eq!(
                fs::read(daemon_file(&scratch, mechanism)).expect("daemon"),
                before
            );
            assert!(!autostart.status().partial);

            autostart.set(false, &mut NoDaemon).expect("spegnimento");
            assert!(!daemon_file(&scratch, mechanism).exists());
            assert!(!app_file(&scratch).exists());
            let view = autostart.status();
            assert!(!view.enabled && !view.partial);
            autostart
                .set(false, &mut NoDaemon)
                .expect("secondo spegnimento");
        }
    }

    #[test]
    fn a_missing_registration_is_partial_and_repairing_redoes_only_that_one() {
        for mechanism in MECHANISMS {
            let scratch = Scratch::new();
            let autostart = pair(&scratch, mechanism);
            autostart.set(true, &mut NoDaemon).expect("accensione");

            // L'utente ha tolto il file dell'applicazione a mano.
            fs::remove_file(app_file(&scratch)).expect("via");
            let view = autostart.status();
            assert!(view.enabled && view.partial, "{view:?}");
            assert_eq!(view.daemon, PartView::Registered);
            assert_eq!(view.app, PartView::Absent);
            let daemon_before = fs::read(daemon_file(&scratch, mechanism)).expect("daemon");
            autostart.set(true, &mut NoDaemon).expect("riparazione");
            let view = autostart.status();
            assert!(view.enabled && !view.partial, "{view:?}");
            assert_eq!(
                fs::read(daemon_file(&scratch, mechanism)).expect("daemon"),
                daemon_before,
                "la registrazione che c'era non si riscrive"
            );
            assert!(app_file(&scratch).is_file());

            // Il contrario: manca quella del daemon. Con systemd il
            // collegamento in `default.target.wants` è rimasto: la libreria
            // legge una registrazione incompleta, che vale come mancante.
            fs::remove_file(daemon_file(&scratch, mechanism)).expect("via");
            let view = autostart.status();
            assert!(view.enabled && view.partial, "{view:?}");
            match mechanism {
                Mechanism::LaunchAgent => assert_eq!(view.daemon, PartView::Absent),
                Mechanism::Systemd => {
                    assert!(
                        matches!(view.daemon, PartView::Incompatible { .. }),
                        "{view:?}"
                    );
                }
            }
            assert_eq!(view.app, PartView::Registered);
            let app_before = fs::read(app_file(&scratch)).expect("app");
            autostart.set(true, &mut NoDaemon).expect("riparazione");
            assert!(!autostart.status().partial);
            assert!(daemon_file(&scratch, mechanism).is_file());
            assert_eq!(fs::read(app_file(&scratch)).expect("app"), app_before);
        }
    }

    #[test]
    fn a_file_not_written_by_totum_is_an_error_and_the_other_registration_still_happens() {
        for mechanism in MECHANISMS {
            let scratch = Scratch::new();
            let autostart = pair(&scratch, mechanism);
            let foreign = "[Desktop Entry]\nExec=/usr/bin/other\n";
            fs::create_dir_all(app_file(&scratch).parent().expect("cartella")).expect("cartella");
            fs::write(app_file(&scratch), foreign).expect("file estraneo");

            // Accendere: il daemon si registra, l'applicazione no, e l'errore
            // lo dice.
            let error = autostart
                .set(true, &mut NoDaemon)
                .expect_err("file estraneo");
            assert_eq!(kind(error), ErrorKind::AutostartForeign);
            // L'oggetto non riconosciuto conta come mancante: da riparare, e
            // la diagnosi dice che cosa c'è al suo posto.
            let view = autostart.status();
            assert!(view.enabled && view.partial, "{view:?}");
            assert_eq!(view.daemon, PartView::Registered);
            assert!(
                matches!(&view.app, PartView::Incompatible { detail } if detail.contains("totum.desktop")),
                "{view:?}"
            );
            assert_eq!(
                fs::read_to_string(app_file(&scratch)).expect("file"),
                foreign
            );

            // Spegnere: il daemon si toglie, il file estraneo resta e
            // l'errore lo dice.
            let error = autostart
                .set(false, &mut NoDaemon)
                .expect_err("file estraneo");
            assert_eq!(kind(error), ErrorKind::AutostartForeign);
            assert!(!daemon_file(&scratch, mechanism).exists());
            assert_eq!(
                fs::read_to_string(app_file(&scratch)).expect("file"),
                foreign
            );
            let view = autostart.status();
            assert!(!view.enabled && !view.partial);

            // Dal lato del daemon: un oggetto estraneo al posto della
            // registrazione, e l'applicazione si registra lo stesso.
            let scratch = Scratch::new();
            let autostart = pair(&scratch, mechanism);
            let file = daemon_file(&scratch, mechanism);
            fs::create_dir_all(file.parent().expect("cartella")).expect("cartella");
            fs::write(&file, "non è un plist di Totum").expect("oggetto estraneo");
            fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).expect("modalità");
            let error = autostart
                .set(true, &mut NoDaemon)
                .expect_err("oggetto estraneo");
            assert_eq!(kind(error), ErrorKind::AutostartForeign);
            assert!(app_file(&scratch).is_file());
            let view = autostart.status();
            assert!(view.enabled && view.partial, "{view:?}");
            assert!(
                matches!(&view.daemon, PartView::Incompatible { .. }),
                "{view:?}"
            );
            let error = autostart
                .set(false, &mut NoDaemon)
                .expect_err("oggetto estraneo");
            assert_eq!(kind(error), ErrorKind::AutostartForeign);
            assert!(!app_file(&scratch).exists());
            assert_eq!(
                fs::read_to_string(&file).expect("oggetto estraneo"),
                "non è un plist di Totum"
            );
        }
    }

    #[test]
    fn without_the_daemon_binary_only_the_application_is_registered() {
        for mechanism in MECHANISMS {
            let scratch = Scratch::new();
            let layout = match mechanism {
                Mechanism::LaunchAgent => {
                    Layout::launch_agent(scratch.path.join("Library/LaunchAgents"))
                }
                Mechanism::Systemd => {
                    Layout::systemd_user(scratch.path.join(".config/systemd/user"), true)
                }
            };
            let missing = PathBuf::from("/Applications/Totum.app/Contents/MacOS/totum-daemon");
            let daemon = Daemon::new(
                layout,
                Arc::new(move || {
                    Err(DaemonError::BinaryMissing {
                        path: missing.clone(),
                    })
                }),
            );
            let app = DesktopFile::new(scratch.path.join(".config/autostart"), Path::new(APP));
            let autostart = Autostart::new(Box::new(daemon), Box::new(app));

            let error = autostart
                .set(true, &mut NoDaemon)
                .expect_err("senza il binario");
            assert_eq!(kind(error), ErrorKind::BinaryMissing);
            // Niente viene scritto per il daemon; l'applicazione sì, e lo
            // stato è quello da riparare.
            assert!(!daemon_file(&scratch, mechanism).exists());
            assert!(app_file(&scratch).is_file());
            let view = autostart.status();
            assert!(view.enabled && view.partial, "{view:?}");
            assert_eq!(view.daemon, PartView::Absent);

            // Spegnere toglie ciò che c'è.
            autostart.set(false, &mut NoDaemon).expect("spegnimento");
            assert!(!app_file(&scratch).exists());
        }
    }
}
