//! Prova d'integrazione della pagina Agents (DA4b) con il vero `totum-daemon`
//! del workspace e un `claude` finto che registra gli argomenti.
//!
//! Collegare Claude Code compone il marketplace, esegue `claude plugin
//! marketplace add` e `claude plugin install`, poi scrive la voce in
//! `adapters.json` con lo schema di DA4 — il daemon è fermato, la modifica è
//! scritta sotto lock e il daemon è riavviato —; collegare ZCode scrive la sua
//! voce con `--node-is-electron`. Scollegare fa l'inverso. Un passo che non
//! riesce lascia gli altri come sono e l'errore dice quale è stato.
//!
//! La radice di stato nasce da `HOME`, letta a ogni chiamata: la prova si
//! esegue di nuovo come figlio con una `HOME` temporanea — sotto `/tmp`,
//! perché i socket devono stare entro `sun_path` — e legge il risultato dal
//! suo standard output. Nella `HOME` di prova ci sono anche il `claude` finto,
//! in `~/.local/bin` — la prima cartella in cui si cerca, così nessun `claude`
//! vero può essere trovato prima —, un pacchetto di ZCode finto in
//! `~/Applications` e i binari finti degli adapter: nessuna prova tocca il
//! profilo reale, `~/.claude`, `/Applications` né un `claude` vero. Il daemon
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

use serde_json::Value;
use totum_daemon::platform;
use totum_desktop::VERSION;
use totum_desktop::agents::{self, Agent, Hook, Places};
use totum_desktop::daemon::{self, CommandError, DaemonView, ErrorKind, Monitor, Step, phase};

const CHILD: &str = "TOTUM_DA4B_AGENTS_CHILD";
const REQUIRED: &str = "TOTUM_REQUIRE_DAEMON_FLOW";

/// Il `claude` finto: registra gli argomenti e risponde come Claude Code
/// 2.1.332 con `--json`, secondo il modo scritto in `<cartella>/mode` — `ok`,
/// se manca.
const FAKE_CLAUDE: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> '@LOG@'
mode=$(cat '@MODE@' 2>/dev/null)
case " $* " in
  *" plugin marketplace add "*) what=marketplace-add ;;
  *" plugin install "*) what=install ;;
  *" plugin uninstall "*) what=uninstall ;;
  *" plugin marketplace remove "*) what=marketplace-remove ;;
  *) what=other ;;
esac
case "$mode/$what" in
  fail/install)
    echo '{"command":"install","outcome":"failed","plugin":"totum@totum-local","scope":"user","message":"Plugin \"totum\" not found in marketplace \"totum-local\".","failureCode":"not_found"}'
    exit 1 ;;
  already/uninstall)
    echo '{"command":"uninstall","outcome":"failed","plugin":"totum@totum-local","scope":"user","message":"Plugin \"totum@totum-local\" not found in installed plugins","failureCode":"not_installed"}'
    exit 1 ;;
  already/marketplace-remove)
    echo '{"command":"marketplace-remove","outcome":"failed","message":"Marketplace totum-local not found","failureCode":"not_configured"}'
    exit 1 ;;
  */other) echo 'not a plugin command' >&2; exit 2 ;;
  *) echo "{\"outcome\":\"ok\",\"command\":\"$what\"}" ;;
esac
"#;

#[test]
fn agents_connect_and_disconnect_with_the_daemon_restarted_and_a_fake_claude() {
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
            "agents_connect_and_disconnect_with_the_daemon_restarted_and_a_fake_claude",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .env("HOME", &home)
        .env_remove("XDG_STATE_HOME")
        // Né il `PATH` né la cartella delle applicazioni contano: gli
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
        "scan without a root: claude-code found, 8 changes; zcode found, 1 change",
        "connect without a root: StateAbsent, step None; claude commands 0",
        "start: running",
        "connect claude-code: running",
        "claude commands 2",
        "socket file: ",
        "entry claude-code: --claude ",
        "scan: claude-code configured, 3 changes to disconnect",
        "hook refreshed; claude commands 2",
        "connect zcode: running",
        "entry zcode: --node ",
        "running: adapters [",
        "stop: stopped",
        "disconnect claude-code: stopped",
        "claude commands 4",
        "hook refresh without claude-code: false",
        "disconnect zcode: stopped",
        "adapters: []",
        "failed step: Plugin / PluginCommand / Plugin \"totum\" not found",
        "claude commands 6; adapters: []",
        "retry connect: stopped",
        "disconnect with already: stopped",
        "claude commands 10; adapters: []",
        "connect locked: Adapter / StateLocked",
        "claude commands 12; adapters: []",
        "connect for the locked disconnect: stopped",
        "claude commands 14; adapters: [",
        "disconnect locked: Adapter / StateLocked",
        "claude commands 16; adapters: [",
        "disconnect after the lock: stopped",
        "claude commands 18; adapters: []",
        "connect before losing claude: stopped",
        "disconnect without claude: Plugin / AgentNotFound",
        "claude commands 20; adapters: [",
        "disconnect with claude back: stopped",
        "claude commands 22; adapters: []",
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
    // Il daemon è stato fermato e riavviato dai collegamenti e dagli
    // scollegamenti a daemon acceso.
    for pair in ["(\"running\", \"stopping\")", "(\"stopped\", \"starting\")"] {
        assert!(
            stdout.contains(pair),
            "manca {pair} in:\n{stdout}\nstderr:\n{stderr}"
        );
    }
    // Con `--nocapture` il trascritto del figlio è leggibile.
    eprint!("{stdout}");
}

/// Ciò che il figlio fa: le funzioni sotto i comandi `agents_scan`,
/// `agents_connect` e `agents_disconnect`.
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
    let fake = home.join("fake");
    let log = fake.join("claude.log");
    let mode = fake.join("mode");
    std::fs::create_dir_all(&fake).expect("cartella del finto claude");
    let claude = home.join(".local/bin").join("claude");
    executable(
        &claude,
        &FAKE_CLAUDE
            .replace("@LOG@", &log.display().to_string())
            .replace("@MODE@", &mode.display().to_string()),
    );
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
    let places = Places {
        home: home.clone(),
        data: Some(home.join("data")),
        state_root: state_root(),
        applications: home.join("System Applications"),
        // Nessuna cartella di sistema: un `claude` vero non si trova mai.
        system_directories: Vec::new(),
        path: None,
        adapters_variable: Some(adapters.clone().into_os_string()),
        executable_directory: None,
    };
    let binary = daemon::daemon_binary().expect("TOTUM_DAEMON_BIN è un file");
    let binary_of = || Ok::<PathBuf, daemon::DaemonError>(binary.clone());
    let claude_commands = || lines(&log).len();
    let marketplaces = home.join("data/claude-marketplace");
    let claude_path = claude.display().to_string();
    // `passo / categoria`, come li nomina l'errore verso la webview.
    let show = |error: &CommandError| {
        let step = error
            .step
            .map_or_else(|| "no step".to_owned(), |step| format!("{step:?}"));
        format!("{step} / {:?}", error.kind)
    };

    // 1. Senza radice di stato: gli strumenti ci sono, nessuno è collegato.
    let scan = agents::scan(&places, None).expect("lettura");
    let [claude_code, zcode] = [&scan.agents[0], &scan.agents[1]];
    println!(
        "scan without a root: claude-code found, {} changes; zcode found, {} change",
        claude_code.connect.len(),
        zcode.connect.len()
    );
    assert!(claude_code.available && claude_code.found.is_some());
    assert!(!claude_code.configured && claude_code.disconnect.is_empty());
    assert_eq!(claude_code.connect.len(), 8);
    assert!(zcode.available && zcode.found.is_some() && !zcode.configured);
    assert_eq!(zcode.connect.len(), 1);

    // 2. Senza radice non si collega nulla: nemmeno il plugin, che viene
    //    prima di tutto.
    let refused =
        agents::connect(&monitor, &places, Agent::ClaudeCode, never).expect_err("senza radice");
    let error = CommandError::from(refused);
    println!(
        "connect without a root: {:?}, step {:?}; claude commands {}",
        error.kind,
        error.step,
        claude_commands()
    );
    assert_eq!((error.step, error.kind), (None, ErrorKind::StateAbsent));
    assert!(!marketplaces.exists(), "nessun marketplace composto");
    assert!(!state_root().exists(), "l'applicazione non crea la radice");

    // 3. La radice, come farebbe un installer, e il primo avvio.
    create_root();
    let started = daemon::start(&monitor, &binary).expect("avvio");
    println!("start: {}", phase(&started));

    // 4. Claude Code: il marketplace, i due comandi e la voce; il daemon è
    //    fermato e riparte.
    let view = agents::connect(&monitor, &places, Agent::ClaudeCode, binary_of)
        .expect("collegamento di Claude Code");
    println!("connect claude-code: {}", phase(&view));
    assert!(matches!(view, DaemonView::Running { .. }));
    let commands = lines(&log);
    println!("claude commands {}", commands.len());
    assert_eq!(
        commands,
        [
            format!("plugin marketplace add {} --json", marketplaces.display()),
            "plugin install totum@totum-local --scope user --json".to_owned(),
        ]
    );
    let hook = marketplaces.join("totum/bin/totum-claude-hook");
    assert!(hook.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        assert_ne!(
            std::fs::metadata(&hook).expect("hook").permissions().mode() & 0o111,
            0,
            "l'hook copiato si esegue"
        );
    }
    let socket = std::fs::read_to_string(marketplaces.join("totum/totum-hook.socket"))
        .expect("file del socket");
    println!("socket file: {}", socket.trim());
    assert_eq!(socket, format!("{}\n", hook_socket().display()));
    assert!(hook_socket().as_os_str().len() <= agents::MAX_HOOK_SOCKET_BYTES);

    let document = adapters_document();
    println!(
        "entry claude-code: {}",
        entry_arguments(&document, "claude-code").join(" ")
    );
    assert_eq!(
        entry(&document, "claude-code").expect("voce"),
        &serde_json::json!({
            "name": "claude-code",
            "program": adapters.join("totum-adapter-claude-code").display().to_string(),
            "product": "claude-code",
            "surface": "cli",
            "arguments": [
                "--claude", claude_path,
                "--observe-root", home.display().to_string(),
                "--hook-socket", hook_socket().display().to_string(),
            ],
            "revision": 1,
        })
    );
    assert_eq!(document["schemaVersion"], 2);

    let scan = agents::scan(&places, None).expect("lettura");
    println!(
        "scan: claude-code configured, {} changes to disconnect",
        scan.agents[0].disconnect.len()
    );
    assert!(scan.agents[0].configured);
    assert_eq!(
        scan.agents[0].disconnect.len(),
        3,
        "i due comandi e la voce tolta"
    );
    assert_eq!(
        scan.agents[0].disconnect[0].text,
        format!("{claude_path} plugin uninstall totum@totum-local --scope user --json")
    );

    // 4b. DA7d: la copia dell'hook è di questa versione; cambiata, è vecchia
    //     anche se il documento ricorda questa versione; rinfrescarla ricompone
    //     il marketplace dal pacchetto senza passare da `claude` e senza
    //     toccare la voce. ZCode non ha hook e non ne dice nulla.
    assert_eq!(
        agents::scan(&places, Some(VERSION))
            .expect("lettura")
            .agents[0]
            .hook,
        Some(Hook::Current)
    );
    assert_eq!(
        agents::scan(&places, Some(VERSION))
            .expect("lettura")
            .agents[1]
            .hook,
        None
    );
    std::fs::write(&hook, "#!/bin/sh\necho vecchio\n").expect("una copia vecchia");
    assert_eq!(
        agents::scan(&places, Some(VERSION))
            .expect("lettura")
            .agents[0]
            .hook,
        Some(Hook::Stale {
            version: Some(VERSION.to_owned())
        })
    );
    assert_eq!(
        agents::scan(&places, None).expect("lettura").agents[0].hook,
        Some(Hook::Stale { version: None })
    );
    assert!(agents::refresh_hook(&places).expect("rinfresco"));
    assert_eq!(
        std::fs::read(&hook).expect("hook rinfrescato"),
        std::fs::read(adapters.join("totum-claude-hook")).expect("hook del pacchetto")
    );
    assert_eq!(claude_commands(), 2, "rinfrescare non passa da `claude`");
    assert_eq!(
        entry(&adapters_document(), "claude-code").expect("voce")["revision"],
        1,
        "la voce non si tocca"
    );
    assert_eq!(
        agents::scan(&places, Some(VERSION))
            .expect("lettura")
            .agents[0]
            .hook,
        Some(Hook::Current)
    );
    println!("hook refreshed; claude commands {}", claude_commands());

    // 5. ZCode: soltanto la voce, con l'Elettrone come runtime.
    let view =
        agents::connect(&monitor, &places, Agent::ZCode, binary_of).expect("collegamento di ZCode");
    println!("connect zcode: {}", phase(&view));
    assert!(matches!(view, DaemonView::Running { .. }));
    let document = adapters_document();
    println!(
        "entry zcode: {}",
        entry_arguments(&document, "zcode").join(" ")
    );
    assert_eq!(
        entry_arguments(&document, "zcode"),
        [
            "--node",
            app.join("Contents/MacOS/ZCode")
                .display()
                .to_string()
                .as_str(),
            "--node-is-electron",
            "--zcode",
            app.join("Contents/Resources/glm/zcode.cjs")
                .display()
                .to_string()
                .as_str(),
            "--observe-root",
            home.display().to_string().as_str(),
        ]
    );
    assert_eq!(claude_commands(), 2, "ZCode non passa da `claude`");

    // 6. Il daemon in esecuzione ha ripreso entrambi gli adapter dal documento.
    let DaemonView::Running { hub, .. } = monitor.current() else {
        panic!("il daemon è in esecuzione: {:?}", monitor.current())
    };
    let names: Vec<String> = hub
        .map(|hub| {
            hub.adapters
                .iter()
                .map(|adapter| adapter.name.clone())
                .collect()
        })
        .unwrap_or_default();
    println!("running: adapters {names:?}");
    assert_eq!(names, ["claude-code", "zcode"]);

    // 7. A daemon fermo lo scollegamento lo lascia fermo.
    daemon::stop(&monitor).expect("arresto");
    println!("stop: {}", phase(&monitor.current()));
    let view = agents::disconnect(&monitor, &places, Agent::ClaudeCode, never)
        .expect("scollegamento di Claude Code");
    println!("disconnect claude-code: {}", phase(&view));
    assert_eq!(view, DaemonView::Stopped);
    let commands = lines(&log);
    println!("claude commands {}", commands.len());
    assert_eq!(
        commands[2..],
        [
            "plugin uninstall totum@totum-local --scope user --json",
            "plugin marketplace remove totum-local --json",
        ]
    );
    assert!(entry(&adapters_document(), "claude-code").is_none());
    // DA7d: senza Claude Code collegato non c'è alcuna copia da rinfrescare.
    assert!(!agents::refresh_hook(&places).expect("rinfresco"));
    println!(
        "hook refresh without claude-code: false; claude commands {}",
        claude_commands()
    );
    assert_eq!(claude_commands(), 4);

    let view =
        agents::disconnect(&monitor, &places, Agent::ZCode, never).expect("scollegamento di ZCode");
    println!("disconnect zcode: {}", phase(&view));
    assert_eq!(view, DaemonView::Stopped);
    let document = adapters_document();
    println!("adapters: {}", document["adapters"]);
    assert_eq!(document["adapters"], serde_json::json!([]));
    assert_eq!(document["schemaVersion"], 2, "lo schema non torna indietro");

    // 8. Un passo di `claude` che non riesce — l'installazione, dopo il
    //    marketplace aggiunto: il plugin non c'è e la voce manca; l'errore
    //    dice il passo.
    std::fs::write(&mode, "fail").expect("modo");
    let refused = agents::connect(&monitor, &places, Agent::ClaudeCode, never)
        .expect_err("installazione rifiutata");
    let error = CommandError::from(refused);
    println!("failed step: {} / {}", show(&error), error.message);
    assert_eq!(error.step, Some(Step::Plugin));
    assert_eq!(error.kind, ErrorKind::PluginCommand);
    assert!(error.message.contains("Plugin \"totum\" not found"));
    println!(
        "claude commands {}; adapters: {}",
        claude_commands(),
        adapters_document()["adapters"]
    );
    assert_eq!(claude_commands(), 6);
    assert_eq!(adapters_document()["adapters"], serde_json::json!([]));

    // 9. «Try again»: i comandi rifatti riescono — il marketplace era già
    //    aggiunto — e uno scollegamento che trova già tutto tolto vale.
    std::fs::remove_file(&mode).expect("modo");
    let view =
        agents::connect(&monitor, &places, Agent::ClaudeCode, never).expect("nuovo tentativo");
    println!("retry connect: {}", phase(&view));
    assert_eq!(view, DaemonView::Stopped);
    std::fs::write(&mode, "already").expect("modo");
    let view =
        agents::disconnect(&monitor, &places, Agent::ClaudeCode, never).expect("scollegamento");
    println!("disconnect with already: {}", phase(&view));
    assert_eq!(view, DaemonView::Stopped);
    println!(
        "claude commands {}; adapters: {}",
        claude_commands(),
        adapters_document()["adapters"]
    );
    assert_eq!(claude_commands(), 10);
    assert_eq!(adapters_document()["adapters"], serde_json::json!([]));
    std::fs::remove_file(&mode).expect("modo");

    // 10. Il lock di un altro processo, a daemon fermo: i comandi di `claude`
    //     riescono, la voce no. Il plugin resta installato e la voce manca:
    //     l'errore dice che il passo è la voce.
    let lock = platform::lock(open_root().expect("radice di prova")).expect("lock della prova");
    let refused =
        agents::connect(&monitor, &places, Agent::ClaudeCode, never).expect_err("lock altrui");
    let error = CommandError::from(refused);
    println!("connect locked: {}", show(&error));
    assert_eq!(
        (error.step, error.kind),
        (Some(Step::Adapter), ErrorKind::StateLocked)
    );
    println!(
        "claude commands {}; adapters: {}",
        claude_commands(),
        adapters_document()["adapters"]
    );
    assert_eq!(claude_commands(), 12);
    assert_eq!(adapters_document()["adapters"], serde_json::json!([]));
    drop(lock);

    // 11. Con la voce presente e il lock altrui: i comandi vengono prima — il
    //     plugin è tolto — e la voce resta; senza il lock, «Try again» la
    //     toglie.
    let view = agents::connect(&monitor, &places, Agent::ClaudeCode, never).expect("collegamento");
    println!("connect for the locked disconnect: {}", phase(&view));
    assert_eq!(view, DaemonView::Stopped);
    println!("claude commands {}; adapters: [", claude_commands());
    assert!(entry(&adapters_document(), "claude-code").is_some());
    let lock = platform::lock(open_root().expect("radice di prova")).expect("lock della prova");
    let refused =
        agents::disconnect(&monitor, &places, Agent::ClaudeCode, never).expect_err("lock altrui");
    let error = CommandError::from(refused);
    println!("disconnect locked: {}", show(&error));
    assert_eq!(
        (error.step, error.kind),
        (Some(Step::Adapter), ErrorKind::StateLocked)
    );
    drop(lock);
    println!("claude commands {}; adapters: [", claude_commands());
    assert_eq!(claude_commands(), 16);
    assert!(
        entry(&adapters_document(), "claude-code").is_some(),
        "la voce resta"
    );
    let view = agents::disconnect(&monitor, &places, Agent::ClaudeCode, never)
        .expect("scollegamento dopo il lock");
    println!("disconnect after the lock: {}", phase(&view));
    assert_eq!(view, DaemonView::Stopped);
    println!(
        "claude commands {}; adapters: {}",
        claude_commands(),
        adapters_document()["adapters"]
    );
    assert_eq!(claude_commands(), 18);
    assert_eq!(adapters_document()["adapters"], serde_json::json!([]));

    // 12. Senza `claude` sul computer lo scollegamento si ferma al primo
    //     passo: la voce resta e l'errore dice il passo.
    let view = agents::connect(&monitor, &places, Agent::ClaudeCode, never).expect("collegamento");
    println!("connect before losing claude: {}", phase(&view));
    assert_eq!(view, DaemonView::Stopped);
    std::fs::rename(&claude, fake.join("claude.away")).expect("claude via");
    let refused =
        agents::disconnect(&monitor, &places, Agent::ClaudeCode, never).expect_err("senza claude");
    let error = CommandError::from(refused);
    println!("disconnect without claude: {}", show(&error));
    assert_eq!(
        (error.step, error.kind),
        (Some(Step::Plugin), ErrorKind::AgentNotFound)
    );
    println!("claude commands {}; adapters: [", claude_commands());
    assert_eq!(claude_commands(), 20);
    assert!(
        entry(&adapters_document(), "claude-code").is_some(),
        "la voce resta"
    );
    std::fs::rename(fake.join("claude.away"), &claude).expect("claude di nuovo");
    let view = agents::disconnect(&monitor, &places, Agent::ClaudeCode, never)
        .expect("scollegamento con claude di nuovo");
    println!("disconnect with claude back: {}", phase(&view));
    assert_eq!(view, DaemonView::Stopped);
    println!(
        "claude commands {}; adapters: {}",
        claude_commands(),
        adapters_document()["adapters"]
    );
    assert_eq!(claude_commands(), 22);
    assert_eq!(adapters_document()["adapters"], serde_json::json!([]));

    let stopped = daemon::shutdown(Duration::from_secs(15));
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

fn entry<'a>(document: &'a Value, name: &str) -> Option<&'a Value> {
    document["adapters"]
        .as_array()
        .expect("voci")
        .iter()
        .find(|entry| entry["name"] == name)
}

fn entry_arguments<'a>(document: &'a Value, name: &str) -> Vec<&'a str> {
    entry(document, name).expect("voce")["arguments"]
        .as_array()
        .expect("argomenti")
        .iter()
        .map(|value| value.as_str().expect("testo"))
        .collect()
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

fn hook_socket() -> PathBuf {
    agents::hook_socket(&state_root())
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
    let base = Path::new("/tmp/totum-desktop-da4b");
    std::fs::create_dir_all(base).expect("directory base");
    let home = base.join(format!("agents-{}", std::process::id()));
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
