//! Prova d'integrazione della pagina Diagnostics (DA6) con il vero
//! `totum-daemon` del workspace.
//!
//! I controlli composti dalle letture vere: senza radice di stato, con il
//! daemon in esecuzione, con il daemon fermo, dopo un avvio fallito — che il
//! processo ricorda —, con un adapter che non riparte e dopo un `SIGKILL`
//! seguito da un nuovo avvio, che scrive `daemon.unclean_stop`. La tabella del
//! log si legge dal daemon e poi dalla radice; il report non contiene il
//! percorso della `HOME` di prova.
//!
//! La radice di stato nasce da `HOME`, letta a ogni chiamata: la prova si
//! esegue di nuovo come figlio con una `HOME` temporanea — sotto `/tmp`,
//! perché i socket devono stare entro `sun_path` — e legge il risultato dal
//! suo standard output. Nella `HOME` di prova c'è un `claude` finto in
//! `~/.local/bin` e i binari finti degli adapter, così nessun `claude` vero
//! viene trovato: nessuna prova tocca il profilo reale.
//!
//! Il binario del daemon è `TOTUM_DAEMON_BIN`, se impostata, altrimenti quello
//! accanto alla directory delle prove (`target/debug/totum-daemon`, dove lo
//! mette `cargo build` del workspace). Se manca la prova è saltata, a meno che
//! `TOTUM_REQUIRE_DAEMON_FLOW=1` non la renda obbligatoria.

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use totum_daemon::admin::launch::{Started, start_detached};
use totum_desktop::agents::{self, Agent, Places};
use totum_desktop::daemon::{self, DaemonError, Monitor, Presence};
use totum_desktop::diagnostics::{
    self, AdminChannelDetail, AgentsDetail, Cause, DaemonDetail, Headline, LogFilter,
    StateFolderDetail, Status,
};

const CHILD: &str = "TOTUM_DA6_DIAGNOSTICS_CHILD";
const REQUIRED: &str = "TOTUM_REQUIRE_DAEMON_FLOW";

/// Il `claude` finto: registra gli argomenti e risponde come Claude Code.
const FAKE_CLAUDE: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> '@LOG@'
echo '{"outcome":"ok"}'
"#;

#[test]
fn the_checks_follow_the_daemon_the_log_and_the_last_unexpected_stop() {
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
            "the_checks_follow_the_daemon_the_log_and_the_last_unexpected_stop",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .env("HOME", &home)
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_CONFIG_HOME")
        // Gli strumenti sono quelli finti della `HOME` di prova: né il `PATH`
        // né le cartelle di sistema contano.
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
        "without a root: NotSetUp / DaemonStopped, 0 codes",
        "after the root: Stopped / DaemonStopped, log from disk: 0 records",
        "wrong protections: WrongProtections / StateProtections",
        "failed start: WontStart { kind: ExitedBeforeReady } / DaemonWontStart { kind: ExitedBeforeReady }",
        "running: Running / None, log from daemon: daemon.started",
        "log filters from the daemon: all 1, warnings 0, errors 0",
        "backoff: Count { ready: 0, total: 1, retrying: 1 } / AgentBackoff { retrying: 1 }, adapter claude-code",
        "log filters from the daemon: warnings 2 (adapter.backoff), errors 0",
        "stopped: Stopped / DaemonStopped, log from disk: daemon.stopped",
        "killed: Stopped / DaemonStopped",
        "after the kill and a new start: UncleanStop",
        "report without the home: true",
        "report without the home: true",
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

/// Ciò che il figlio fa: le funzioni sotto i comandi `diagnostics_view`,
/// `diagnostics_log` ed `export_report`.
fn child() {
    let monitor = Arc::new(Monitor::new(Box::new(|_, _| {})));
    monitor.spawn_observer();
    // Qualunque cosa succeda, il daemon avviato qui non resta acceso.
    let _guard = Cleanup;

    let home = PathBuf::from(std::env::var_os("HOME").expect("HOME del figlio"));
    let binary = daemon::daemon_binary().expect("TOTUM_DAEMON_BIN è un file");
    let binary_of = {
        let binary = binary.clone();
        move || Ok::<PathBuf, DaemonError>(binary.clone())
    };
    let patience = Duration::from_secs(15);
    // Il finto daemon che esce subito, scritto all'inizio: su Linux un
    // eseguibile appena scritto può rispondere `ETXTBSY` al primo `exec`, e
    // qui si avvia molte letture dopo.
    let never = home.join("never");
    executable(&never, "#!/bin/sh\nexit 1\n");

    // 1. Un account mai usato: nessuna radice, e l'applicazione non la crea.
    let found = diagnostics::collect(&monitor);
    println!(
        "without a root: {:?} / {:?}, {} codes",
        found.view.checks.daemon.detail,
        found.view.headline,
        found.codes.len()
    );
    assert_eq!(found.view.checks.daemon.detail, DaemonDetail::NotSetUp);
    assert_eq!(found.view.checks.daemon.status, Status::Warning);
    assert_eq!(
        found.view.checks.admin_channel.detail,
        AdminChannelDetail::NotSetUp
    );
    assert_eq!(
        found.view.checks.state_folder.detail,
        StateFolderDetail::NotSetUp
    );
    assert_eq!(found.view.checks.agents.detail, AgentsDetail::NotRunning);
    assert_eq!(found.view.headline, Headline::DaemonStopped);
    assert!(found.view.log_available);
    assert!(found.codes.is_empty() && found.view.unexpected_stop.is_none());
    assert_eq!(found.phones, Some(0));
    let table = diagnostics::table(LogFilter::All);
    assert!(table.available && table.records.is_empty() && !table.from_daemon);
    assert!(!state_root().exists(), "l'applicazione non crea la radice");

    // 2. La radice, come farebbe un installer: daemon fermo.
    create_root();
    monitor.observe();
    let found = diagnostics::collect(&monitor);
    let table = diagnostics::table(LogFilter::All);
    println!(
        "after the root: {:?} / {:?}, log from disk: {} records",
        found.view.checks.daemon.detail,
        found.view.headline,
        table.records.len()
    );
    assert_eq!(found.view.checks.daemon.detail, DaemonDetail::Stopped);
    assert_eq!(
        found.view.checks.admin_channel.detail,
        AdminChannelDetail::DaemonStopped
    );
    assert_eq!(
        found.view.checks.state_folder.detail,
        StateFolderDetail::OwnerOnly
    );
    assert_eq!(found.view.checks.state_folder.status, Status::Ok);
    assert_eq!(found.view.headline, Headline::DaemonStopped);
    assert!(table.available && !table.from_daemon && table.records.is_empty());

    // 2b. Le protezioni sbagliate della cartella di stato: è la piattaforma
    //     a dirlo, prima di `totum doctor`, e sono il problema in evidenza.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        std::fs::set_permissions(state_root(), std::fs::Permissions::from_mode(0o755))
            .expect("0755 alla radice di prova");
        let found = diagnostics::collect(&monitor);
        println!(
            "wrong protections: {:?} / {:?}",
            found.view.checks.state_folder.detail, found.view.headline
        );
        assert_eq!(
            found.view.checks.state_folder.detail,
            StateFolderDetail::WrongProtections
        );
        assert_eq!(found.view.checks.state_folder.status, Status::Failure);
        assert_eq!(found.view.headline, Headline::StateProtections);
        assert!(
            !found
                .report()
                .to_json()
                .contains(&state_root().display().to_string())
        );
        assert!(!diagnostics::table(LogFilter::All).available);
        std::fs::set_permissions(state_root(), std::fs::Permissions::from_mode(0o700))
            .expect("0700 alla radice di prova");
    }

    // 3. Un avvio che non parte: il processo lo ricorda.
    let refused = daemon::start(&monitor, &never).expect_err("non parte");
    println!(
        "failed start: {:?} / {:?}",
        diagnostics::collect(&monitor).view.checks.daemon.detail,
        diagnostics::collect(&monitor).view.headline
    );
    assert!(refused.to_string().contains("exit code 1"), "{refused}");
    let found = diagnostics::collect(&monitor);
    assert_eq!(
        found.view.checks.daemon.detail,
        DaemonDetail::WontStart {
            kind: daemon::ErrorKind::ExitedBeforeReady
        }
    );
    assert_eq!(
        found.view.headline,
        Headline::DaemonWontStart {
            kind: daemon::ErrorKind::ExitedBeforeReady
        }
    );
    assert_eq!(
        found.report().daemon.state,
        "wontStart",
        "nel report lo stato del daemon"
    );
    assert_eq!(
        monitor.start_failure(),
        Some(daemon::ErrorKind::ExitedBeforeReady)
    );

    // 4. Il daemon in esecuzione: l'avvio fallito è acqua passata.
    let view = daemon::start_with(&monitor, &binary_of).expect("avvio");
    assert!(matches!(view, daemon::DaemonView::Running { .. }));
    assert_eq!(monitor.start_failure(), None);
    let found = diagnostics::collect(&monitor);
    let table = diagnostics::table(LogFilter::All);
    println!(
        "running: {:?} / {:?}, log from daemon: {}",
        found.view.checks.daemon.detail,
        found.view.headline,
        table
            .records
            .last()
            .map(|record| record.code.as_str())
            .unwrap_or("-")
    );
    assert_eq!(found.view.checks.daemon.detail, DaemonDetail::Running);
    assert_eq!(found.view.checks.daemon.status, Status::Ok);
    assert_eq!(
        found.view.checks.admin_channel.detail,
        AdminChannelDetail::Reachable
    );
    assert_eq!(found.view.headline, Headline::None);
    assert_eq!(found.view.daemon_version.as_deref(), Some("0.1.0"));
    assert!(table.available && table.from_daemon);
    assert_eq!(
        table.records.last().map(|record| record.code.as_str()),
        Some("daemon.started")
    );
    assert_eq!(
        found.codes.last().map(String::as_str),
        Some("daemon.started")
    );
    assert!(found.view.unexpected_stop.is_none());

    // 5. I filtri sono il livello minimo chiesto al daemon.
    let all = diagnostics::table(LogFilter::All).records.len();
    let warnings = diagnostics::table(LogFilter::Warnings).records.len();
    let errors = diagnostics::table(LogFilter::Errors).records.len();
    println!("log filters from the daemon: all {all}, warnings {warnings}, errors {errors}");
    assert!(all >= 1 && warnings == 0 && errors == 0);

    // 6. Un agente che non riparte: Claude Code con un `claude` finto e un
    //    adapter che esce subito.
    //    Collegare l'agente a daemon acceso lo ferma e lo riavvia, come dalla
    //    pagina Agents.
    let places = places(&home);
    let claude = home.join(".local/bin").join("claude");
    executable(
        &claude,
        &FAKE_CLAUDE.replace("@LOG@", &home.join("claude.log").display().to_string()),
    );
    agents::connect(&monitor, &places, Agent::ClaudeCode, &binary_of).expect("collegamento");
    let until = Instant::now() + patience;
    loop {
        monitor.observe();
        if adapter_of(&monitor.current()).is_some_and(|adapter| {
            adapter.state == daemon::AdapterState::Backoff && adapter.consecutive_failures > 0
        }) || Instant::now() >= until
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let found = diagnostics::collect(&monitor);
    println!(
        "backoff: {:?} / {:?}, adapter {}",
        found.view.checks.agents.detail,
        found.view.headline,
        found
            .view
            .adapters
            .first()
            .map(|adapter| adapter.name.as_str())
            .unwrap_or("-")
    );
    assert_eq!(
        found.view.checks.agents.detail,
        AgentsDetail::Count {
            ready: 0,
            total: 1,
            retrying: 1
        }
    );
    assert_eq!(found.view.checks.agents.status, Status::Warning);
    assert_eq!(found.view.headline, Headline::AgentBackoff { retrying: 1 });
    assert_eq!(found.view.adapters.len(), 1);
    assert_eq!(found.view.adapters[0].name, "claude-code");
    assert!(found.view.adapters[0].consecutive_failures > 0);
    let warnings = diagnostics::table(LogFilter::Warnings);
    println!(
        "log filters from the daemon: warnings {} ({}), errors {}",
        warnings.records.len(),
        warnings
            .records
            .last()
            .map(|record| record.code.as_str())
            .unwrap_or("-"),
        diagnostics::table(LogFilter::Errors).records.len()
    );
    assert!(warnings.available && warnings.from_daemon);
    assert!(
        warnings
            .records
            .iter()
            .any(|record| record.code == "adapter.backoff"
                && record.adapter.as_deref() == Some("claude-code"))
    );
    assert!(
        warnings
            .records
            .iter()
            .all(|record| record.level == "warn" || record.level == "error")
    );

    // 7. Arresto ordinato: da qui in poi il log si legge dalla radice.
    daemon::stop(&monitor).expect("arresto");
    let found = diagnostics::collect(&monitor);
    let table = diagnostics::table(LogFilter::All);
    println!(
        "stopped: {:?} / {:?}, log from disk: {}",
        found.view.checks.daemon.detail,
        found.view.headline,
        table
            .records
            .last()
            .map(|record| record.code.as_str())
            .unwrap_or("-")
    );
    assert_eq!(found.view.checks.daemon.detail, DaemonDetail::Stopped);
    assert_eq!(found.view.headline, Headline::DaemonStopped);
    assert!(table.available && !table.from_daemon);
    assert_eq!(
        table.records.last().map(|record| record.code.as_str()),
        Some("daemon.stopped")
    );
    assert!(found.codes.contains(&"adapter.exited".to_owned()));

    // 8. `SIGKILL`: il daemon sparisce senza `daemon.stopped`; Diagnostics
    //    dice che è fermo e non sa ancora perché.
    let pid = match start_detached(&binary, daemon::START_TIMEOUT).expect("avvio") {
        Started::Launched { pid } => pid,
        Started::AlreadyRunning => panic!("nessun daemon doveva rispondere"),
    };
    monitor.observe();
    assert!(matches!(
        monitor.current(),
        daemon::DaemonView::Running { .. }
    ));
    // Senza `PATH` il comando è quello assoluto, lo stesso su macOS e Linux.
    let killed = Command::new("/bin/kill")
        .args(["-9", &pid.to_string()])
        .status();
    assert!(killed.is_ok_and(|status| status.success()), "kill -9 {pid}");
    wait_gone(patience);
    monitor.observe();
    let found = diagnostics::collect(&monitor);
    println!(
        "killed: {:?} / {:?}",
        found.view.checks.daemon.detail, found.view.headline
    );
    assert_eq!(found.view.checks.daemon.detail, DaemonDetail::Stopped);
    assert_eq!(found.view.headline, Headline::DaemonStopped);
    assert!(found.view.unexpected_stop.is_none());
    assert_eq!(
        monitor.start_failure(),
        None,
        "un arresto ordinato non è un avvio fallito"
    );

    // 9. Il nuovo avvio scrive `daemon.unclean_stop`: è l'arresto inatteso,
    //    senza un motivo che lo preceda.
    let view = daemon::start_with(&monitor, &binary_of).expect("secondo avvio");
    assert!(matches!(view, daemon::DaemonView::Running { .. }));
    let found = diagnostics::collect(&monitor);
    let stop = found.view.unexpected_stop.expect("l'arresto inatteso");
    println!("after the kill and a new start: {}", cause(stop.cause));
    assert_eq!(stop.cause, None);
    assert!(stop.at_ms > 0);
    let codes = &found.codes;
    let position = codes.iter().position(|code| code == "daemon.unclean_stop");
    println!(
        "codes around the stop: {:?}",
        &codes[position.unwrap_or(0).saturating_sub(2)..]
    );
    assert!(codes.contains(&"daemon.unclean_stop".to_owned()));
    assert_eq!(
        codes.get(position.expect("c'è") + 1).map(String::as_str),
        Some("daemon.started"),
        "l'arresto inatteso precede l'avvio che lo ha scritto"
    );
    assert_eq!(
        serde_json::to_value(stop).expect("serializzabile")["cause"],
        serde_json::Value::Null
    );

    // 10. Il report, a daemon acceso: l'arresto inatteso, gli adapter, i
    //     soli codici del log, e mai il percorso della `HOME` di prova.
    let report = diagnostics::collect(&monitor);
    let document = report.report().to_json();
    let json: serde_json::Value = serde_json::from_str(&document).expect("JSON");
    assert_eq!(json["daemon"]["state"], "running");
    assert_eq!(json["adapters"][0]["name"], "claude-code");
    assert_eq!(json["adapters"][0]["state"], "backoff");
    assert_eq!(json["lastUnexpectedStop"]["cause"], serde_json::Value::Null);
    assert!(
        json["log"]["codes"]
            .as_array()
            .is_some_and(|codes| codes.len() <= 200 && codes.iter().all(|code| code.is_string()))
    );
    assert!(!document.contains(&home.display().to_string()));
    println!(
        "report without the home: {}",
        !document.contains(&home.display().to_string())
    );

    // 11. A daemon fermo lo stesso, coi codici letti dalla radice.
    daemon::stop(&monitor).expect("arresto");
    let document = diagnostics::collect(&monitor).report().to_json();
    let json: serde_json::Value = serde_json::from_str(&document).expect("JSON");
    assert_eq!(json["daemon"]["state"], "stopped");
    assert_eq!(
        json["log"]["codes"]
            .as_array()
            .and_then(|codes| codes.last())
            .and_then(serde_json::Value::as_str),
        Some("daemon.stopped")
    );
    println!(
        "report without the home: {}",
        !document.contains(&home.display().to_string()) && !document.contains("claude.log")
    );
    let stopped = daemon::shutdown(Duration::from_secs(15));
    assert!(stopped.is_ok());
}

/// L'adapter del riepilogo dell'hub, se il daemon lo dichiara.
fn adapter_of(view: &daemon::DaemonView) -> Option<&daemon::AdapterView> {
    match view {
        daemon::DaemonView::Running { hub: Some(hub), .. } => hub.adapters.first(),
        _ => None,
    }
}

/// Attende che l'endpoint smetta di rispondere, o la pazienza.
fn wait_gone(patience: Duration) {
    let until = Instant::now() + patience;
    while Instant::now() < until {
        if matches!(daemon::presence(), Presence::Absent) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("il daemon ucciso risponde ancora");
}

/// Come dice la causa dell'arresto inatteso.
fn cause(cause: Option<Cause>) -> &'static str {
    match cause {
        Some(Cause::Fatal) => "Fatal",
        Some(Cause::Journal) => "Journal",
        Some(Cause::ChannelBind) => "ChannelBind",
        None => "UncleanStop",
    }
}

struct Cleanup;

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = daemon::shutdown(Duration::from_secs(15));
    }
}

fn places(home: &Path) -> Places {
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
    let base = Path::new("/tmp/totum-desktop-da6-diag");
    std::fs::create_dir_all(base).expect("directory base");
    let home = base.join(format!("diag-{}", std::process::id()));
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
