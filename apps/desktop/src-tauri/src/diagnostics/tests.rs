//! Le prove della diagnostica: i controlli, il problema in evidenza e il
//! report sono puri, da letture fintefatte. Nessuna prova legge la cartella di stato
//! dell'account: quella vera si tocca soltanto in `tests/diagnostics_flow.rs`,
//! dentro una `HOME` temporanea.

use totum_contract::surface_a::{AdapterSummaryState, LogLevel};
use totum_daemon::doctor::Level;

use super::{
    AdminChannelDetail, AgentsDetail, CHECKS_IN_ORDER, Check, DaemonDetail, Headline, Inputs,
    PhoneChannelDetail, StateFolder, StateFolderDetail, Status, compose, is_protection, name,
    version,
};
use crate::autostart::{AutostartView, PartView, Unavailable};
use crate::daemon::{
    self, AdapterState, ChannelConfigView, ChannelView, DaemonView, ErrorKind, HubState, HubView,
    IdentityView, SessionCountsView,
};

/// Una cartella di stato finta con le protezioni al loro posto: i controlli di
/// `totum doctor` che la riguardano e i loro livelli veri.
pub(super) fn protected() -> Vec<(String, Level)> {
    vec![
        ("radice".to_owned(), Level::Ok),
        ("radice: modo".to_owned(), Level::Ok),
        ("state.lock: modo".to_owned(), Level::Ok),
        ("identity.json: modo".to_owned(), Level::Ok),
        ("controllers.json: modo".to_owned(), Level::Note),
        ("keys.json: modo".to_owned(), Level::Ok),
        ("journal.redb: modo".to_owned(), Level::Ok),
        // Su Windows al posto dei modi c'è una nota.
        ("protezioni".to_owned(), Level::Note),
    ]
}

/// Un'esecuzione in corso dopo una caduta senza motivo, com'è nel log.
pub(super) fn log() -> Vec<totum_contract::surface_a::LogRecord> {
    let record = |timestamp_ms: u64, code: &str, adapter: Option<&str>| {
        totum_contract::surface_a::LogRecord {
            timestamp_ms,
            level: LogLevel::Info,
            code: code.to_owned(),
            session: None,
            request: None,
            controller: None,
            adapter: adapter.map(str::to_owned),
            project: None,
        }
    };
    vec![
        record(1_765_449_000_000, "daemon.started", None),
        record(1_765_449_500_000, "daemon.stopped", None),
        record(1_765_449_600_000, "daemon.started", None),
        record(1_765_450_000_000, "daemon.unclean_stop", None),
        record(1_765_450_000_001, "daemon.started", None),
        record(1_765_450_000_002, "adapter.ready", Some("claude-code")),
    ]
}

/// Un daemon in esecuzione con due adapter, di cui uno aspetta un nuovo
/// tentativo, il canale in ascolto e l'avvio al login acceso. Le letture che
/// potrebbero portare un percorso o un nome portano valori sentinella.
pub(super) fn sample() -> Inputs {
    let hub = HubView {
        state: HubState::Running,
        adapters: vec![
            daemon::AdapterView {
                name: "claude-code".to_owned(),
                state: AdapterState::Ready,
                generation: 3,
                consecutive_failures: 0,
            },
            daemon::AdapterView {
                name: "zcode".to_owned(),
                state: AdapterState::Backoff,
                generation: 5,
                consecutive_failures: 3,
            },
        ],
        sessions: SessionCountsView {
            total: 0,
            ended: 0,
            by_state: Vec::new(),
        },
    };
    Inputs {
        view: DaemonView::Running {
            hub_version: "0.1.0".to_owned(),
            identity: IdentityView::Present {
                fingerprint: "SENTINELFINGERPRINT".to_owned(),
            },
            hub: Some(hub),
            channel: Some(ChannelView::Listening { port: 7777 }),
            build_id: None,
        },
        start_failure: None,
        state_folder: StateFolder::Checked(protected()),
        channel: Ok(ChannelConfigView {
            enabled: true,
            port: Some(7777),
        }),
        phones: Some(2),
        login: Ok(on()),
        log: Ok(log()),
        checked_at_ms: 1_765_800_000_000,
    }
}

pub(super) fn on() -> AutostartView {
    AutostartView {
        enabled: true,
        partial: false,
        daemon: PartView::Registered,
        app: PartView::Registered,
        stops_daemon: false,
    }
}

fn status(status: Status) -> &'static str {
    match status {
        Status::Ok => "ok",
        Status::Note => "note",
        Status::Warning => "warning",
        Status::Failure => "failure",
    }
}

fn stopped() -> DaemonView {
    DaemonView::Stopped
}

/// Il daemon in esecuzione di `sample`.
fn running() -> DaemonView {
    sample().view
}

#[test]
fn a_daemon_in_order_has_its_checks_ok_and_no_problem_to_show() {
    let mut inputs = sample();
    if let Some(hub) = hub_of_mut(&mut inputs.view) {
        hub.adapters[1].state = AdapterState::Ready;
        hub.adapters[1].consecutive_failures = 0;
    }
    let diagnostics = compose(&inputs);
    let checks = &diagnostics.view.checks;
    assert_eq!(
        checks.daemon,
        Check {
            status: Status::Ok,
            detail: DaemonDetail::Running
        }
    );
    assert_eq!(
        checks.admin_channel,
        Check {
            status: Status::Ok,
            detail: AdminChannelDetail::Reachable
        }
    );
    assert_eq!(
        checks.state_folder,
        Check {
            status: Status::Ok,
            detail: StateFolderDetail::OwnerOnly
        }
    );
    assert_eq!(
        checks.phone_channel,
        Check {
            status: Status::Ok,
            detail: PhoneChannelDetail::Listening { port: 7777 }
        }
    );
    assert_eq!(
        checks.agents,
        Check {
            status: Status::Ok,
            detail: AgentsDetail::Count {
                ready: 2,
                total: 2,
                retrying: 0
            }
        }
    );
    assert_eq!(checks.login.status, Status::Ok);
    assert_eq!(diagnostics.view.headline, Headline::None);
    assert!(diagnostics.view.log_available);
    assert_eq!(diagnostics.phones, Some(2));
    assert_eq!(diagnostics.view.daemon_version.as_deref(), Some("0.1.0"));
    assert_eq!(diagnostics.view.app_version, super::APP_VERSION);
    assert_eq!(
        diagnostics.view.unexpected_stop.map(|stop| stop.cause),
        Some(None)
    );
}

#[test]
fn the_waiting_agent_is_a_warning_and_the_problem_in_evidence() {
    let diagnostics = compose(&sample());
    let check = &diagnostics.view.checks.agents;
    assert_eq!(check.status, Status::Warning);
    assert_eq!(
        check.detail,
        AgentsDetail::Count {
            ready: 1,
            total: 2,
            retrying: 1
        }
    );
    assert_eq!(
        diagnostics.view.headline,
        Headline::AgentBackoff { retrying: 1 }
    );
    assert_eq!(diagnostics.view.adapters.len(), 2);
    assert_eq!(diagnostics.view.adapters[1].name, "zcode");
    assert_eq!(diagnostics.view.adapters[1].consecutive_failures, 3);

    // Anche chi sta ancora avviando, con gli altri pronti, non è «tutto
    // pronto».
    let mut inputs = sample();
    if let Some(hub) = hub_of_mut(&mut inputs.view) {
        hub.adapters[1].state = AdapterState::Starting;
    }
    let diagnostics = compose(&inputs);
    assert_eq!(
        diagnostics.view.checks.agents,
        Check {
            status: Status::Warning,
            detail: AgentsDetail::Count {
                ready: 1,
                total: 2,
                retrying: 0
            }
        }
    );
    assert_eq!(
        diagnostics.view.headline,
        Headline::AgentBackoff { retrying: 0 }
    );
}

#[test]
fn without_a_summary_or_without_adapters_the_agents_are_not_counted() {
    let mut inputs = sample();
    inputs.view = DaemonView::Running {
        hub_version: "0.1.0".to_owned(),
        identity: IdentityView::NotInitialized,
        hub: None,
        channel: None,
        build_id: None,
    };
    let diagnostics = compose(&inputs);
    assert_eq!(
        diagnostics.view.checks.agents,
        Check {
            status: Status::Note,
            detail: AgentsDetail::NotRunning
        }
    );
    assert!(diagnostics.view.adapters.is_empty());
    assert_eq!(
        diagnostics.view.checks.phone_channel,
        Check {
            status: Status::Note,
            detail: PhoneChannelDetail::NotReported
        }
    );

    // Con il riepilogo ma senza adapter, «nessuno»: non si dice che il daemon
    // non sta girando.
    inputs.view = DaemonView::Running {
        hub_version: "0.1.0".to_owned(),
        identity: IdentityView::NotInitialized,
        build_id: None,
        hub: Some(HubView {
            state: HubState::Running,
            adapters: Vec::new(),
            sessions: SessionCountsView {
                total: 0,
                ended: 0,
                by_state: Vec::new(),
            },
        }),
        channel: None,
    };
    let diagnostics = compose(&inputs);
    assert_eq!(
        diagnostics.view.checks.agents,
        Check {
            status: Status::Note,
            detail: AgentsDetail::None
        }
    );
    assert_eq!(diagnostics.view.headline, Headline::None);
}

#[test]
fn a_stopped_daemon_is_a_warning_and_the_problem_in_evidence() {
    let mut inputs = sample();
    inputs.view = stopped();
    let diagnostics = compose(&inputs);
    assert_eq!(
        diagnostics.view.checks.daemon,
        Check {
            status: Status::Warning,
            detail: DaemonDetail::Stopped
        }
    );
    assert_eq!(
        diagnostics.view.checks.admin_channel,
        Check {
            status: Status::Note,
            detail: AdminChannelDetail::DaemonStopped
        }
    );
    assert_eq!(
        diagnostics.view.checks.phone_channel,
        Check {
            status: Status::Note,
            detail: PhoneChannelDetail::Configured { port: 7777 }
        }
    );
    assert_eq!(diagnostics.view.headline, Headline::DaemonStopped);
    assert_eq!(diagnostics.view.daemon_version, None);
    assert_eq!(diagnostics.report().daemon.state, "stopped");

    // Le fasi transitorie non sono problemi.
    for (view, detail) in [
        (DaemonView::Starting, DaemonDetail::Starting),
        (DaemonView::Stopping, DaemonDetail::Stopping),
    ] {
        inputs.view = view;
        let diagnostics = compose(&inputs);
        assert_eq!(
            diagnostics.view.checks.daemon,
            Check {
                status: Status::Note,
                detail
            }
        );
        assert_eq!(diagnostics.view.headline, Headline::None);
    }
}

#[test]
fn a_daemon_that_did_not_start_is_the_problem_even_what_the_channel_says_now() {
    // Dopo un avvio fallito il canale dice «fermo»: il controllo dice perché.
    let mut inputs = sample();
    inputs.view = stopped();
    inputs.start_failure = Some(ErrorKind::ExitedBeforeReady);
    let diagnostics = compose(&inputs);
    assert_eq!(
        diagnostics.view.checks.daemon,
        Check {
            status: Status::Failure,
            detail: DaemonDetail::WontStart {
                kind: ErrorKind::ExitedBeforeReady
            }
        }
    );
    assert_eq!(
        diagnostics.view.headline,
        Headline::DaemonWontStart {
            kind: ErrorKind::ExitedBeforeReady
        }
    );
    assert_eq!(diagnostics.report().daemon.state, "wontStart");

    // E prevale su ciò che l'endpoint risponde: un errore di trasporto dopo
    // un avvio che non ha raggiunto la prontezza è ancora «non parte».
    inputs.view = DaemonView::Error {
        kind: ErrorKind::Transport,
        message: "SENTINELPATH".to_owned(),
    };
    inputs.start_failure = Some(ErrorKind::NotReady);
    let diagnostics = compose(&inputs);
    assert_eq!(
        diagnostics.view.checks.daemon.detail,
        DaemonDetail::WontStart {
            kind: ErrorKind::NotReady
        }
    );
    // Ma non appena il daemon risponde, il fallimento è acqua passata.
    let mut running = sample();
    running.start_failure = Some(ErrorKind::SpawnFailed);
    assert_eq!(
        compose(&running).view.checks.daemon,
        Check {
            status: Status::Ok,
            detail: DaemonDetail::Running
        }
    );
    assert_eq!(
        compose(&running).view.headline,
        Headline::AgentBackoff { retrying: 1 }
    );
}

#[test]
fn a_daemon_that_cannot_be_read_is_a_failure_of_the_daemon_and_of_the_channel() {
    let mut inputs = sample();
    for kind in [
        ErrorKind::Transport,
        ErrorKind::Timeout,
        ErrorKind::InvalidResponse,
    ] {
        inputs.view = DaemonView::Error {
            kind,
            message: "/Users/SENTINELPATH/Library/Application Support/Totum".to_owned(),
        };
        let diagnostics = compose(&inputs);
        assert_eq!(
            diagnostics.view.checks.daemon,
            Check {
                status: Status::Failure,
                detail: DaemonDetail::Error { kind }
            },
            "{kind:?}"
        );
        assert_eq!(
            diagnostics.view.checks.admin_channel,
            Check {
                status: Status::Failure,
                detail: AdminChannelDetail::Unreachable { kind }
            }
        );
        assert_eq!(diagnostics.view.headline, Headline::DaemonError { kind });
        assert_eq!(diagnostics.report().daemon.state, "error");
    }

    // Un daemon di un altro account: la verifica del client lo dice.
    inputs.view = DaemonView::Error {
        kind: ErrorKind::ForeignServer,
        message: String::new(),
    };
    let diagnostics = compose(&inputs);
    assert_eq!(
        diagnostics.view.checks.admin_channel,
        Check {
            status: Status::Failure,
            detail: AdminChannelDetail::ForeignAccount
        }
    );
    assert_eq!(
        diagnostics.view.headline,
        Headline::DaemonError {
            kind: ErrorKind::ForeignServer
        }
    );

    // Mai avviato su questo account: non è un errore, è «Start daemon».
    inputs.view = DaemonView::Error {
        kind: ErrorKind::StateAbsent,
        message: "/Users/SENTINELPATH/Library/Application Support/Totum".to_owned(),
    };
    let diagnostics = compose(&inputs);
    assert_eq!(
        diagnostics.view.checks.daemon,
        Check {
            status: Status::Warning,
            detail: DaemonDetail::NotSetUp
        }
    );
    assert_eq!(
        diagnostics.view.checks.admin_channel,
        Check {
            status: Status::Note,
            detail: AdminChannelDetail::NotSetUp
        }
    );
    assert_eq!(diagnostics.view.headline, Headline::DaemonStopped);
    assert_eq!(diagnostics.report().daemon.state, "notSetUp");

    inputs.view = DaemonView::Error {
        kind: ErrorKind::Unsupported,
        message: String::new(),
    };
    assert_eq!(
        compose(&inputs).view.checks.admin_channel,
        Check {
            status: Status::Note,
            detail: AdminChannelDetail::Unsupported
        }
    );
}

#[test]
fn the_state_folder_is_read_from_the_levels_of_doctor_never_from_its_detail() {
    let mut inputs = sample();
    inputs.state_folder = StateFolder::NotSetUp;
    assert_eq!(
        compose(&inputs).view.checks.state_folder,
        Check {
            status: Status::Note,
            detail: StateFolderDetail::NotSetUp
        }
    );

    inputs.state_folder = StateFolder::Unreadable(ErrorKind::Platform);
    assert_eq!(
        compose(&inputs).view.checks.state_folder,
        Check {
            status: Status::Failure,
            detail: StateFolderDetail::Unreadable {
                kind: ErrorKind::Platform
            }
        }
    );

    // La piattaforma rifiuta la radice prima di `totum doctor`: se lo dice per
    // le protezioni — proprietario, modalità, ACL, o una che non si può
    // verificare — è il caso della specifica, il problema in evidenza; ogni
    // altro rifiuto è una cartella che non si può controllare.
    use std::path::Path;
    use totum_daemon::platform::PlatformError;
    for cause in [
        PlatformError::WrongOwner {
            path: Path::new("/stato").to_path_buf(),
            expected: "501".to_owned(),
            actual: "0".to_owned(),
        },
        PlatformError::WrongMode {
            path: Path::new("/stato").to_path_buf(),
            expected: 0o700,
            actual: 0o755,
        },
        PlatformError::AclViolation {
            path: Path::new("/stato").to_path_buf(),
            detail: "everyone read".to_owned(),
        },
        PlatformError::UnverifiableProtection {
            path: Path::new("/stato").to_path_buf(),
            detail: "xattr".to_owned(),
        },
    ] {
        assert!(super::is_wrong_protection(&cause), "{cause:?}");
        let refused = super::refused(&crate::daemon::DaemonError::Platform(cause));
        assert_eq!(refused, StateFolder::WrongProtections);
        inputs.state_folder = refused;
        assert_eq!(
            compose(&inputs).view.checks.state_folder,
            Check {
                status: Status::Failure,
                detail: StateFolderDetail::WrongProtections
            }
        );
        assert_eq!(compose(&inputs).view.headline, Headline::StateProtections);
    }
    for (cause, kind) in [
        (
            PlatformError::AlreadyRunning {
                path: Path::new("/stato/state.lock").to_path_buf(),
            },
            ErrorKind::StateLocked,
        ),
        (
            PlatformError::NotADirectory {
                path: Path::new("/stato").to_path_buf(),
            },
            ErrorKind::Platform,
        ),
    ] {
        assert!(!super::is_wrong_protection(&cause), "{cause:?}");
        assert_eq!(
            super::refused(&crate::daemon::DaemonError::Platform(cause)),
            StateFolder::Unreadable(kind)
        );
    }
    assert_eq!(
        super::refused(&crate::daemon::DaemonError::internal("guasto")),
        StateFolder::Unreadable(ErrorKind::Internal)
    );

    // Le protezioni sbagliate sono il problema più grave, anche col daemon
    // fermo: spiegazione sola, la correzione è dell'utente.
    inputs.view = stopped();
    let mut wrong = protected();
    wrong[2] = ("state.lock: modo".to_owned(), Level::Failure);
    inputs.state_folder = StateFolder::Checked(wrong);
    let diagnostics = compose(&inputs);
    assert_eq!(
        diagnostics.view.checks.state_folder,
        Check {
            status: Status::Failure,
            detail: StateFolderDetail::WrongProtections
        }
    );
    assert_eq!(diagnostics.view.headline, Headline::StateProtections);
    // Il dettaglio di `doctor` — `0644, atteso 0600`, il percorso — non c'è:
    // nel documento entra il solo esito.
    let json = serde_json::to_string(&diagnostics.report()).expect("serializzabile");
    assert!(!json.contains("radice") && !json.contains("modo"), "{json}");

    let mut warned = protected();
    warned[0] = ("radice".to_owned(), Level::Warning);
    inputs.state_folder = StateFolder::Checked(warned);
    assert_eq!(
        compose(&inputs).view.checks.state_folder,
        Check {
            status: Status::Warning,
            detail: StateFolderDetail::WrongProtections
        }
    );
    // Su Windows i modi non si leggono: una nota, e le protezioni restano
    // quelle verificate dalle primitive della piattaforma.
    inputs.state_folder = StateFolder::Checked(vec![("protezioni".to_owned(), Level::Note)]);
    assert_eq!(
        compose(&inputs).view.checks.state_folder,
        Check {
            status: Status::Ok,
            detail: StateFolderDetail::OwnerOnly
        }
    );
}

#[test]
fn only_the_checks_on_the_state_folder_and_its_protections_are_read() {
    for name in [
        "radice",
        "radice: modo",
        "state.lock: modo",
        "identity.json: modo",
        "controllers.json: modo",
        "keys.json: modo",
        "journal.redb: modo",
        "admin.sock: modo",
        "protezioni",
    ] {
        assert!(is_protection(name), "{name}");
    }
    // Gli altri controlli di `totum doctor` hanno la loro riga altrove o non
    // riguardano le protezioni; i loro dettagli nominano percorsi.
    for name in [
        "identità",
        "identity.json",
        "controllers.json",
        "keys.json",
        "config.json",
        "log",
        "journal.redb",
        "admin.sock",
        "controller.sock",
        "canale amministrativo",
        "avvio automatico",
    ] {
        assert!(!is_protection(name), "{name}");
    }
}

#[test]
fn the_phone_channel_follows_the_daemon_then_the_configuration() {
    let mut inputs = sample();
    if let DaemonView::Running { channel, .. } = &mut inputs.view {
        *channel = Some(ChannelView::Off);
    }
    assert_eq!(
        compose(&inputs).view.checks.phone_channel,
        Check {
            status: Status::Note,
            detail: PhoneChannelDetail::Off
        }
    );

    // A daemon fermo vale quanto è configurato per il prossimo avvio.
    inputs.view = stopped();
    inputs.channel = Ok(ChannelConfigView {
        enabled: false,
        port: Some(7777),
    });
    assert_eq!(
        compose(&inputs).view.checks.phone_channel,
        Check {
            status: Status::Note,
            detail: PhoneChannelDetail::Off
        }
    );
    inputs.channel = Ok(ChannelConfigView {
        enabled: true,
        port: None,
    });
    assert_eq!(
        compose(&inputs).view.checks.phone_channel.detail,
        PhoneChannelDetail::Off
    );
    // Un documento dell'ascolto inutilizzabile lo dice, senza il dettaglio.
    inputs.channel = Err(ErrorKind::ChannelConfig);
    assert_eq!(
        compose(&inputs).view.checks.phone_channel,
        Check {
            status: Status::Failure,
            detail: PhoneChannelDetail::Unreadable {
                kind: ErrorKind::ChannelConfig
            }
        }
    );
}

#[test]
fn the_login_item_is_the_combined_state_of_da5_as_it_shows_in_settings() {
    let mut inputs = sample();
    inputs.login = Ok(crate::autostart::AutostartView {
        enabled: true,
        partial: true,
        daemon: PartView::Incompatible {
            detail: "/Users/SENTINELPATH/Library/LaunchAgents/x.plist".to_owned(),
        },
        app: PartView::Registered,
        stops_daemon: false,
    });
    let diagnostics = compose(&inputs);
    assert_eq!(
        diagnostics.view.checks.login,
        Check {
            status: Status::Warning,
            detail: super::LoginDetail::Partial
        }
    );
    // La diagnosi dell'oggetto estraneo, col percorso, resta fuori.
    assert!(
        !serde_json::to_string(&diagnostics.report())
            .expect("serializzabile")
            .contains("SENTINELPATH")
    );

    // Il Launch Agent di DA5 accanto all'agente (DA7e) è un'impostazione
    // parziale, e il suo percorso resta fuori dal rapporto come l'altro.
    inputs.login = Ok(AutostartView {
        enabled: true,
        partial: true,
        daemon: PartView::Legacy {
            detail: "/Users/SENTINELPATH/Library/LaunchAgents/app.homun.totum.daemon.plist"
                .to_owned(),
        },
        app: PartView::Registered,
        stops_daemon: true,
    });
    let diagnostics = compose(&inputs);
    assert_eq!(
        diagnostics.view.checks.login,
        Check {
            status: Status::Warning,
            detail: super::LoginDetail::Partial
        }
    );
    assert!(
        !serde_json::to_string(&diagnostics.report())
            .expect("serializzabile")
            .contains("SENTINELPATH")
    );

    // Spento nelle impostazioni di sistema: vale per l'applicazione e per
    // l'agente del daemon, che da DA7e si spegne separatamente.
    for (daemon, app) in [
        (PartView::Registered, PartView::RequiresApproval),
        (PartView::RequiresApproval, PartView::Registered),
    ] {
        inputs.login = Ok(AutostartView {
            enabled: true,
            partial: false,
            daemon: daemon.clone(),
            app: app.clone(),
            stops_daemon: false,
        });
        assert_eq!(
            compose(&inputs).view.checks.login,
            Check {
                status: Status::Warning,
                detail: super::LoginDetail::RequiresApproval
            }
        );
    }

    inputs.login = Ok(AutostartView {
        enabled: true,
        partial: false,
        daemon: PartView::Registered,
        app: PartView::RequiresApproval,
        stops_daemon: false,
    });
    assert_eq!(
        compose(&inputs).view.checks.login.detail,
        super::LoginDetail::RequiresApproval
    );
    assert_eq!(compose(&inputs).view.checks.login.status, Status::Warning);

    inputs.login = Ok(AutostartView {
        enabled: false,
        partial: false,
        daemon: PartView::Absent,
        app: PartView::Absent,
        stops_daemon: false,
    });
    assert_eq!(
        compose(&inputs).view.checks.login,
        Check {
            status: Status::Note,
            detail: super::LoginDetail::Off
        }
    );

    inputs.login = Ok(AutostartView {
        enabled: false,
        partial: false,
        daemon: PartView::Unavailable {
            reason: Unavailable::UnsupportedSystem,
        },
        app: PartView::Unavailable {
            reason: Unavailable::UnsupportedSystem,
        },
        stops_daemon: false,
    });
    assert_eq!(
        compose(&inputs).view.checks.login.detail,
        super::LoginDetail::Unavailable {
            reason: Unavailable::UnsupportedSystem
        }
    );

    inputs.login = Ok(crate::autostart::AutostartView {
        enabled: true,
        partial: false,
        daemon: PartView::Failed {
            kind: ErrorKind::Platform,
            message: "protezione non verificabile: SENTINELPATH".to_owned(),
        },
        app: PartView::Unavailable {
            reason: Unavailable::NotInBundle,
        },
        stops_daemon: false,
    });
    assert_eq!(
        compose(&inputs).view.checks.login,
        Check {
            status: Status::Failure,
            detail: super::LoginDetail::Unreadable {
                kind: ErrorKind::Platform
            }
        }
    );

    // L'applicazione fuori dal pacchetto non manca: l'interruttore è acceso.
    inputs.login = Ok(AutostartView {
        enabled: true,
        partial: false,
        daemon: PartView::Registered,
        app: PartView::Unavailable {
            reason: Unavailable::NotInBundle,
        },
        stops_daemon: false,
    });
    assert_eq!(
        compose(&inputs).view.checks.login,
        Check {
            status: Status::Ok,
            detail: super::LoginDetail::On
        }
    );

    inputs.login = Err(ErrorKind::Autostart);
    assert_eq!(
        compose(&inputs).view.checks.login,
        Check {
            status: Status::Failure,
            detail: super::LoginDetail::Unreadable {
                kind: ErrorKind::Autostart
            }
        }
    );
    // Nessuno di questi stati è un problema in evidenza.
    assert_eq!(
        compose(&inputs).view.headline,
        Headline::AgentBackoff { retrying: 1 }
    );
}

#[test]
fn the_problem_in_evidence_is_the_most_severe_and_the_order_is_fixed() {
    let mut inputs = sample();
    // Tutto insieme: protezioni sbagliate, daemon che non parte e agente in
    // attesa. Vince la cosa più grave, una alla volta.
    inputs.view = stopped();
    inputs.start_failure = Some(ErrorKind::BinaryMissing);
    let mut wrong = protected();
    wrong[1] = ("radice: modo".to_owned(), Level::Failure);
    inputs.state_folder = StateFolder::Checked(wrong);
    assert_eq!(compose(&inputs).view.headline, Headline::StateProtections);

    inputs.state_folder = StateFolder::Checked(protected());
    assert_eq!(
        compose(&inputs).view.headline,
        Headline::DaemonWontStart {
            kind: ErrorKind::BinaryMissing
        }
    );

    inputs.start_failure = None;
    assert_eq!(compose(&inputs).view.headline, Headline::DaemonStopped);

    inputs.view = DaemonView::Error {
        kind: ErrorKind::Timeout,
        message: String::new(),
    };
    assert_eq!(
        compose(&inputs).view.headline,
        Headline::DaemonError {
            kind: ErrorKind::Timeout
        }
    );

    inputs.view = stopped();
    inputs.start_failure = None;
    assert_eq!(compose(&inputs).view.headline, Headline::DaemonStopped);

    inputs.view = running();
    assert_eq!(
        compose(&inputs).view.headline,
        Headline::AgentBackoff { retrying: 1 }
    );
    if let Some(hub) = hub_of_mut(&mut inputs.view) {
        hub.adapters[1].state = AdapterState::Ready;
    }
    assert_eq!(compose(&inputs).view.headline, Headline::None);

    // Sul filo il problema è etichettato, e `none` è un caso come gli altri.
    inputs.view = DaemonView::Error {
        kind: ErrorKind::ForeignServer,
        message: String::new(),
    };
    let json = serde_json::to_value(compose(&inputs).view).expect("serializzabile");
    assert_eq!(
        json["headline"],
        serde_json::json!({ "problem": "daemonError", "kind": "foreignServer" })
    );
    inputs.view = stopped();
    let json = serde_json::to_value(compose(&inputs).view).expect("serializzabile");
    assert_eq!(
        json["headline"],
        serde_json::json!({ "problem": "daemonStopped" })
    );
    inputs.view = running();
    let json = serde_json::to_value(compose(&inputs).view).expect("serializzabile");
    assert_eq!(
        json["headline"],
        serde_json::json!({ "problem": "agentBackoff", "retrying": 1 })
    );
    assert_eq!(json["appVersion"], super::APP_VERSION);
    assert_eq!(json["daemonVersion"], "0.1.0");
    assert_eq!(json["checkedAtMs"], 1_765_800_000_000_u64);
    assert_eq!(json["logAvailable"], true);
    assert_eq!(json["system"]["os"], std::env::consts::OS);
    assert_eq!(json["system"]["arch"], std::env::consts::ARCH);
}

#[test]
fn the_view_is_typed_in_camel_case_and_carries_no_path_name_nor_fingerprint() {
    let diagnostics = compose(&sample());
    let json = serde_json::to_string(&diagnostics.view).expect("serializzabile");
    for sentinel in ["SENTINELFINGERPRINT", "/Users/", "Fabio"] {
        assert!(
            !json.contains(sentinel),
            "{sentinel} è nella vista:\n{json}"
        );
    }
    let json: serde_json::Value = serde_json::from_str(&json).expect("JSON");
    assert_eq!(
        json["checks"]["daemon"],
        serde_json::json!({ "status": "ok", "detail": { "state": "running" } })
    );
    assert_eq!(
        json["checks"]["stateFolder"],
        serde_json::json!({ "status": "ok", "detail": { "state": "ownerOnly" } })
    );
    assert_eq!(
        json["checks"]["agents"],
        serde_json::json!({ "status": "warning", "detail": { "state": "count", "ready": 1, "total": 2, "retrying": 1 } })
    );
    assert_eq!(
        json["unexpectedStop"],
        serde_json::json!({ "atMs": 1_765_450_000_000_u64, "cause": null })
    );
    // `Value` elenca le chiavi in ordine alfabetico.
    let keys: Vec<&str> = json
        .as_object()
        .expect("oggetto")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "adapters",
            "appVersion",
            "checkedAtMs",
            "checks",
            "daemonVersion",
            "headline",
            "logAvailable",
            "system",
            "unexpectedStop"
        ]
    );
    // `Value` elenca le chiavi in ordine alfabetico: l'ordine vero del
    // documento è quello di `CHECKS_IN_ORDER`.
    let mut expected = CHECKS_IN_ORDER;
    expected.sort();
    let checks: Vec<&str> = json["checks"]
        .as_object()
        .expect("oggetto")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(checks, expected);
    let document = serde_json::to_string(&compose(&sample()).view).expect("serializzabile");
    let positions: Vec<usize> = CHECKS_IN_ORDER
        .iter()
        .map(|check| {
            document
                .find(&format!("\"{check}\":"))
                .expect("il controllo c'è")
        })
        .collect();
    let mut sorted = positions.clone();
    sorted.sort_unstable();
    assert_eq!(positions, sorted, "{document}");
    // L'identità — l'impronta — non è un controllo del report: la vista della
    // pagina non la porta affatto.
    assert!(!json.to_string().contains("identity"));
}

#[test]
fn a_log_that_cannot_be_read_is_declared_and_the_stop_is_absent() {
    let mut inputs = sample();
    inputs.log = Err(());
    let diagnostics = compose(&inputs);
    assert!(!diagnostics.view.log_available);
    assert_eq!(diagnostics.view.unexpected_stop, None);
    assert!(diagnostics.codes.is_empty());
    // La causa dell'arresto inatteso è quella dell'ultima esecuzione caduta.
    inputs.log = Ok(vec![
        record(1, "daemon.started"),
        record(2, "journal.write_failed"),
        record(3, "admin.changed"),
        record(4, "daemon.unclean_stop"),
    ]);
    let diagnostics = compose(&inputs);
    assert_eq!(
        diagnostics.view.unexpected_stop.map(|stop| stop.cause),
        Some(Some(super::Cause::Journal))
    );
    assert_eq!(diagnostics.codes.len(), 4);
    inputs.log = Ok(Vec::new());
    assert_eq!(compose(&inputs).view.unexpected_stop, None);
    assert!(compose(&inputs).codes.is_empty());
}

#[test]
fn a_version_and_a_name_leave_the_process_only_if_they_are_ones() {
    assert_eq!(version("0.1.0").as_deref(), Some("0.1.0"));
    assert_eq!(
        version("1.2.3-beta.1+build.5").as_deref(),
        Some("1.2.3-beta.1+build.5")
    );
    assert_eq!(version("0"), Some("0".to_owned()));
    for refused in [
        "",
        "v0.1.0",
        "fabio",
        "/Users/fabio",
        "0.1.0/../etc",
        "0.1 0",
        "0..1",
        "0.1.0\n",
        "0.1.0/SENTINEL",
    ] {
        assert_eq!(version(refused), None, "{refused:?}");
    }
    let long = format!("1.{}", "1".repeat(40));
    assert_eq!(
        version(&long),
        None,
        "oltre trentadue caratteri non è una versione"
    );

    assert_eq!(name("claude-code"), "claude-code");
    assert_eq!(name("zcode"), "zcode");
    assert_eq!(name("reference"), "reference");
    assert_eq!(name("gemini.cli_acp"), "gemini.cli_acp");
    for refused in [
        "/Users/fabio",
        "Claude Code",
        "",
        "1st",
        "x/y",
        "sentinel\n",
    ] {
        assert_eq!(name(refused), "unknown", "{refused:?}");
    }
    assert_eq!(name(&"a".repeat(65)), "unknown");

    // Un adapter dal nome strano resta nel riassunto come «unknown», con il
    // suo stato: non si inventa un nome e non si perde il conto.
    let mut inputs = sample();
    if let Some(hub) = hub_of_mut(&mut inputs.view) {
        hub.adapters[0].name = "/Users/SENTINELPATH".to_owned();
    }
    let diagnostics = compose(&inputs);
    assert_eq!(diagnostics.view.adapters[0].name, "unknown");
    assert_eq!(diagnostics.view.adapters[0].state, AdapterState::Ready);
    assert!(
        !serde_json::to_string(&diagnostics.report())
            .expect("serializzabile")
            .contains("SENTINELPATH")
    );
    assert_eq!(status(Status::Failure), "failure");
    assert_eq!(status(Status::Warning), "warning");
    assert_eq!(status(Status::Note), "note");
    assert_eq!(status(Status::Ok), "ok");
    assert!(
        Status::Ok < Status::Note
            && Status::Note < Status::Warning
            && Status::Warning < Status::Failure
    );
}

#[test]
fn an_adapter_summary_of_the_contract_keeps_its_short_state_in_the_report() {
    // La conversione dal riepilogo del contratto è quella di DA2: qui si
    // controlla che nel report lo stato sia il nome corto della vista, non
    // quello del contratto.
    let report = totum_contract::surface_a::HubSummary {
        state: totum_contract::surface_a::HubSummaryState::Running,
        adapters: vec![totum_contract::surface_a::AdapterSummary {
            name: "reference".to_owned(),
            state: AdapterSummaryState::Backoff,
            generation: 1,
            consecutive_failures: 7,
        }],
        sessions: totum_contract::surface_a::SessionCounts {
            total: 0,
            ended: 0,
            by_state: Vec::new(),
        },
    };
    let mut inputs = sample();
    inputs.view = DaemonView::Running {
        hub_version: "0.1.0".to_owned(),
        identity: IdentityView::NotInitialized,
        hub: Some(crate::daemon::HubView::from(&report)),
        channel: None,
        build_id: None,
    };
    let json = serde_json::to_value(compose(&inputs).report()).expect("serializzabile");
    assert_eq!(
        json["adapters"],
        serde_json::json!([{ "name": "reference", "state": "backoff", "consecutiveFailures": 7 }])
    );
    assert_eq!(
        compose(&inputs).view.checks.agents.detail,
        AgentsDetail::Count {
            ready: 0,
            total: 1,
            retrying: 1
        }
    );
}

fn hub_of_mut(view: &mut DaemonView) -> Option<&mut crate::daemon::HubView> {
    match view {
        DaemonView::Running { hub, .. } => hub.as_mut(),
        _ => None,
    }
}

fn record(timestamp_ms: u64, code: &str) -> totum_contract::surface_a::LogRecord {
    totum_contract::surface_a::LogRecord {
        timestamp_ms,
        level: LogLevel::Warn,
        code: code.to_owned(),
        session: None,
        request: None,
        controller: None,
        adapter: None,
        project: None,
    }
}
