//! La forma da riga di comando della disinstallazione (DA7f) con il binario
//! vero dell'applicazione, `totum-desktop`: `--uninstall` si legge in `main`
//! prima di avviare Tauri, quindi il binario esce senza finestre, senza icona
//! nella barra e senza istanza singola, e trova da sé le cartelle
//! dell'applicazione con le regole con cui le trova Tauri.
//!
//! Senza daemon — la prova gira anche dove il workspace del daemon non è
//! compilato — un account con le preferenze e il marketplace locale al loro
//! posto viene disinstallato: le righe sono una per passo e l'uscita è 0;
//! `--uninstall` con qualcosa accanto è uso scorretto, uscita 2 e l'uso
//! dell'eseguibile sullo standard error, e non tocca nulla.
//!
//! Col vero `totum-daemon` del workspace — la prova si esegue di nuovo come
//! figlio con una `HOME` temporanea, perché lo stato del daemon nasce da
//! `HOME` — un account con il daemon in esecuzione, Claude Code collegato,
//! l'avvio al login registrato e le preferenze scritte viene disinstallato
//! dal binario: con un `claude` il cui comando di scollegamento non riesce si
//! ferma al passo degli hook con uscita 1 e una riga che dice perché, senza
//! toccare ciò che viene dopo; con `claude` che risponde un secondo
//! `--uninstall` — che riparte dal primo passo, perché ogni passo è
//! ripetibile — conclude tutto con uscita 0.
//!
//! Il `claude` finto sta in `~/.local/bin` della `HOME` di prova, che è la
//! prima cartella in cui l'applicazione lo cerca: nessuna prova tocca il
//! profilo reale, `~/.claude` né un `claude` vero, nemmeno quello che sul
//! computer che esegue le prove sta in una cartella di sistema.
//!
//! Il binario del daemon è `TOTUM_DAEMON_BIN`, se impostata, altrimenti quello
//! accanto alla directory delle prove (`target/debug/totum-daemon`). Se manca
//! la seconda prova è saltata, a meno che `TOTUM_REQUIRE_DAEMON_FLOW=1` non la
//! renda obbligatoria.

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;
use std::time::Duration;

use totum_daemon::administration;
use totum_daemon::identity as library_identity;
use totum_daemon::platform;
use totum_desktop::agents::{self, Agent, Places, Support};
use totum_desktop::autostart;
use totum_desktop::daemon::{self, DaemonError, DaemonView, Monitor, Presence, phase};
use totum_desktop::uninstall::UNINSTALL_FLAG;

const CHILD: &str = "TOTUM_DA7F_CHILD";
const REQUIRED: &str = "TOTUM_REQUIRE_DAEMON_FLOW";
const APP: &str = env!("CARGO_BIN_EXE_totum-desktop");

/// Una riga per passo, conclusi tutti.
const DONE: [&str; 6] = [
    "uninstall: phones: done",
    "uninstall: stop: done",
    "uninstall: hooks: done",
    "uninstall: login: done",
    "uninstall: identity: done",
    "uninstall: settings: done",
];

/// Il `claude` finto: registra gli argomenti e risponde come Claude Code, con
/// i due esiti che per Totum valgono «già tolto». Con il file del modo che
/// dice `fail`, il comando di scollegamento non riesce.
const FAKE_CLAUDE: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> '@LOG@'
mode=''
if [ -f '@MODE@' ]; then read mode < '@MODE@'; fi
case " $* " in
  *" plugin uninstall "*)
    if [ "$mode" = fail ]; then
      echo '{"command":"uninstall","outcome":"failed","message":"Plugin \"totum@totum-local\" could not be removed","failureCode":"error"}'
      exit 1
    fi
    echo '{"command":"uninstall","outcome":"failed","message":"Plugin \"totum@totum-local\" not found in installed plugins","failureCode":"not_installed"}'; exit 1 ;;
  *" plugin marketplace remove "*) echo '{"command":"marketplace-remove","outcome":"failed","message":"Marketplace totum-local not found","failureCode":"not_configured"}'; exit 1 ;;
  *) echo '{"outcome":"ok"}' ;;
esac
"#;

#[test]
fn the_binary_uninstalls_an_account_and_refuses_any_other_command_line() {
    let home = scratch("account");
    // Le cartelle dell'applicazione, composte qui con la regola scritta
    // nella specifica e non con la funzione del processo: su Linux la
    // configurazione segue `XDG_CONFIG_HOME` e i dati la cartella di tutti.
    let (config, data) = folders(&home);
    let settings = config.join("settings.json");
    write(&settings, b"{\"schemaVersion\":1,\"language\":\"it\"}\n");
    let marketplace = data.join(agents::MARKETPLACE_DIRECTORY);
    for file in [
        ".claude-plugin/marketplace.json",
        "totum/.claude-plugin/plugin.json",
        "totum/hooks/hooks.json",
        "totum/bin/totum-claude-hook",
        "totum/totum-hook.socket",
    ] {
        write(&marketplace.join(file), b"x");
    }
    // Un'esca: la configurazione nella cartella di chi non ha `XDG_CONFIG_HOME`
    // non è quella di questo account e non deve essere toccata.
    let decoy = home.join(".config/com.homun.totum/settings.json");
    write(&decoy, b"{\"schemaVersion\":1}\n");

    // Uso scorretto: lo dice, esce con 2 e non tocca nulla — l'applicazione
    // non parte, quindi il binario esce da solo.
    let output = app(&home)
        .args([UNINSTALL_FLAG, "--keep-settings"])
        .output()
        .expect("binario");
    println!(
        "uso scorretto: uscita {:?}\n{}",
        code(&output),
        stderr(&output)
    );
    assert_eq!(code(&output), 2);
    assert!(
        stderr(&output)
            .contains("totum-desktop: argomenti non supportati: --uninstall --keep-settings")
    );
    assert!(stderr(&output).contains("Uso: totum-desktop [--uninstall]"));
    assert!(output.stdout.is_empty());
    assert!(settings.is_file());
    assert!(marketplace.is_dir());

    // `--uninstall`: una riga per passo, sullo standard error, e via tutto
    // ciò che l'applicazione sa trovare.
    let output = app(&home).arg(UNINSTALL_FLAG).output().expect("binario");
    println!(
        "disinstallazione: uscita {:?}\n{}",
        code(&output),
        stderr(&output)
    );
    assert_eq!(code(&output), 0);
    assert_eq!(lines(&stderr(&output)), DONE);
    assert!(output.stdout.is_empty());
    assert!(!settings.exists(), "le preferenze sono tolte");
    assert!(!marketplace.exists(), "la cartella del marketplace è tolta");
    assert!(decoy.is_file(), "ciò che non è di questo account resta");
    assert!(!state_root(&home).exists(), "nessuna radice di stato nasce");

    // Un secondo giro non ha più nulla da fare e conclude lo stesso.
    let output = app(&home).arg(UNINSTALL_FLAG).output().expect("binario");
    assert_eq!(code(&output), 0);
    assert_eq!(lines(&stderr(&output)), DONE);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn with_the_daemon_the_binary_stops_at_a_failed_step_and_then_uninstalls_everything() {
    if std::env::var_os(CHILD).is_some() {
        child();
        return;
    }
    let Some(daemon) = daemon_binary() else {
        return;
    };
    let home = scratch("daemon");
    let myself = std::env::current_exe().expect("prova corrente");
    let output = environment(Command::new(myself), &home)
        .args([
            "--exact",
            "with_the_daemon_the_binary_stops_at_a_failed_step_and_then_uninstalls_everything",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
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
    let expected = [
        "prepared: daemon running, claude commands 2",
        "usage: exit 2, daemon running",
        "first run: uninstall: phones: done",
        "first run: uninstall: stop: done",
        "first run: uninstall: hooks: failed: pluginCommand (plugin): Plugin \"totum@totum-local\" could not be removed (error)",
        "first run: exit 1",
        "after the failure: entry true, settings true, marketplace true, login item on",
        "second run: exit 0",
        "after: adapters []",
        "after: claude commands 5",
        "after: identity changed true, registry 0 controllers, log false",
        "after: settings false, marketplace false, login item off",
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

/// Ciò che il figlio fa: prepara l'account, poi chiama il binario vero.
fn child() {
    let monitor = Arc::new(Monitor::new(Box::new(|_, _| {})));
    monitor.spawn_observer();
    // Qualunque cosa succeda, il daemon avviato qui non resta acceso.
    let _guard = Cleanup;

    let home = PathBuf::from(std::env::var_os("HOME").expect("HOME del figlio"));
    let binary = daemon::daemon_binary().expect("TOTUM_DAEMON_BIN è un file");
    let binary_of = move || Ok::<PathBuf, DaemonError>(binary.clone());
    let (config, data) = folders(&home);
    let fake = home.join("fake");
    std::fs::create_dir_all(&fake).expect("cartella degli strumenti finti");
    let claude = home.join(".local/bin/claude");
    let claude_log = fake.join("claude.log");
    let claude_mode = fake.join("mode");
    executable(
        &claude,
        &FAKE_CLAUDE
            .replace("@LOG@", &claude_log.display().to_string())
            .replace("@MODE@", &claude_mode.display().to_string()),
    );
    // Il binario cerca `claude` nelle cartelle dell'account e poi in quelle di
    // sistema: con le regole vere trova il finto prima di qualunque `claude`
    // vero del computer che esegue la prova, altrimenti la prova si ferma.
    let searching = Places::environment(home.clone(), Some(data.clone()), state_root(&home));
    let rows = agents::survey(&searching, &administration::Adapters::empty(), None);
    let found = rows.agents[0].found.clone();
    assert_eq!(
        found.as_deref(),
        Some(claude.to_string_lossy().as_ref()),
        "il binario deve trovare il `claude` finto per primo"
    );
    let zcode = home.join("Applications/ZCode.app");
    for file in ["Contents/MacOS/ZCode", "Contents/Resources/glm/zcode.cjs"] {
        executable(&zcode.join(file), "#!/bin/sh\nexit 0\n");
    }
    let adapters = home.join("adapters");
    for binary in [
        "totum-adapter-claude-code",
        "totum-claude-hook",
        "totum-adapter-zcode",
    ] {
        executable(&adapters.join(binary), "#!/bin/sh\nexit 1\n");
    }
    // L'area dati è quella che il binario trova da solo: è dove si compone il
    // marketplace e dove il binario deve andare a toglierlo.
    let places = Places {
        home: home.clone(),
        data: Some(data.clone()),
        state_root: state_root(&home),
        applications: home.join("System Applications"),
        system_directories: Vec::new(),
        path: None,
        adapters_variable: Some(adapters.into_os_string()),
        executable_directory: None,
    };
    let marketplace = data.join(agents::MARKETPLACE_DIRECTORY);
    let settings = config.join("settings.json");

    // 1. La preparazione: il daemon, Claude Code — e ZCode dove ha il suo
    //    adapter —, l'avvio al login, le preferenze.
    create_root(&home);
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
    write(&settings, b"{\"schemaVersion\":1,\"language\":\"it\"}\n");
    println!(
        "prepared: daemon {}, claude commands {}",
        phase(&monitor.current()),
        file_lines(&claude_log).len()
    );
    assert!(matches!(monitor.current(), DaemonView::Running { .. }));
    for agent in &connected {
        assert!(
            has_entry(&home, agent.adapter_name()),
            "la voce di {}",
            agent.tool()
        );
    }
    assert!(marketplace.join("totum/bin/totum-claude-hook").is_file());
    assert!(settings.is_file());
    let previous = fingerprint(&home);

    // 2. Uso scorretto: il binario esce con 2, dice l'uso e non ha toccato
    //    nulla — il daemon è ancora in esecuzione.
    let output = app(&home)
        .args([UNINSTALL_FLAG, "extra"])
        .output()
        .expect("binario");
    println!(
        "usage: exit {}, daemon {}",
        code(&output),
        phase(&monitor.current())
    );
    assert_eq!(code(&output), 2);
    assert!(stderr(&output).contains("Uso: totum-desktop [--uninstall]"));
    assert!(matches!(daemon::presence(), Presence::Running(_)));
    assert!(settings.is_file());
    assert!(has_entry(&home, "claude-code"));

    // 3. Un `claude` il cui comando non riesce: uscita 1 al passo degli hook,
    //    dopo i telefoni e l'arresto, e una riga che dice il perché senza
    //    percorsi; ciò che viene dopo non è stato toccato.
    write(&claude_mode, b"fail\n");
    let output = app(&home).arg(UNINSTALL_FLAG).output().expect("binario");
    let first = lines(&stderr(&output));
    for line in &first {
        println!("first run: {line}");
    }
    println!("first run: exit {}", code(&output));
    assert_eq!(code(&output), 1);
    assert_eq!(
        first,
        [
            "uninstall: phones: done",
            "uninstall: stop: done",
            "uninstall: hooks: failed: pluginCommand (plugin): Plugin \"totum@totum-local\" could not be removed (error)",
        ]
    );
    assert!(output.stdout.is_empty());
    assert!(matches!(daemon::presence(), Presence::Absent));
    let after_failure = format!(
        "after the failure: entry {}, settings {}, marketplace {}, login item {}",
        has_entry(&home, "claude-code"),
        settings.exists(),
        marketplace.exists(),
        on_off(autostart.status().enabled)
    );
    println!("{after_failure}");
    assert_eq!(
        after_failure,
        "after the failure: entry true, settings true, marketplace true, login item on"
    );
    assert_eq!(fingerprint(&home), previous, "l'identità è quella di prima");

    // 4. Con `claude` che risponde: dal primo passo — ogni passo è
    //    ripetibile, e quelli fatti non c'è più nulla da rifare — fino in
    //    fondo, con uscita 0.
    std::fs::remove_file(&claude_mode).expect("claude di nuovo");
    let output = app(&home).arg(UNINSTALL_FLAG).output().expect("binario");
    println!("second run: exit {}", code(&output));
    assert_eq!(code(&output), 0);
    assert_eq!(lines(&stderr(&output)), DONE);
    assert!(output.stdout.is_empty());

    // 5. Che cosa resta: ciò che la libreria non toglie.
    println!("after: adapters {}", adapters_document(&home)["adapters"]);
    assert_eq!(adapters_document(&home)["adapters"], serde_json::json!([]));
    println!("after: claude commands {}", file_lines(&claude_log).len());
    assert_eq!(
        file_lines(&claude_log)[3..],
        [
            "plugin uninstall totum@totum-local --scope user --json",
            "plugin marketplace remove totum-local --json",
        ]
    );
    println!(
        "after: identity changed {}, registry {} controllers, log {}",
        fingerprint(&home) != previous,
        registry(&home).controllers().len(),
        state_root(&home).join("daemon.log").exists()
    );
    assert_ne!(fingerprint(&home), previous);
    assert!(registry(&home).controllers().is_empty());
    assert!(!state_root(&home).join("daemon.log").exists());
    println!(
        "after: settings {}, marketplace {}, login item {}",
        settings.exists(),
        marketplace.exists(),
        on_off(autostart.status().enabled)
    );
    assert!(!settings.exists());
    assert!(!marketplace.exists());
    assert!(!autostart.status().enabled);
    assert!(matches!(daemon::presence(), Presence::Absent));
}

/// Il binario dell'applicazione con l'ambiente di un account di prova.
fn app(home: &Path) -> Command {
    environment(Command::new(APP), home)
}

/// L'ambiente di un account di prova, per un processo qualsiasi: la casa, la
/// configurazione sotto `XDG_CONFIG_HOME` — su Linux —, e né un `PATH` né
/// variabili di sviluppo: i binari sono quelli accanto.
fn environment(mut command: Command, home: &Path) -> Command {
    command
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("xdg-config"))
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_STATE_HOME")
        .env_remove("PATH")
        .env_remove("TOTUM_DAEMON_BIN")
        .env_remove("TOTUM_ADAPTERS_DIR");
    command
}

/// Le cartelle dell'applicazione di una `HOME`, come le trova Tauri: su macOS
/// entrambe in `~/Library/Application Support`, su Linux la configurazione
/// sotto `XDG_CONFIG_HOME` e i dati sotto `~/.local/share`.
fn folders(home: &Path) -> (PathBuf, PathBuf) {
    if cfg!(target_os = "macos") {
        let support = home.join("Library/Application Support/com.homun.totum");
        (support.clone(), support)
    } else {
        (
            home.join("xdg-config/com.homun.totum"),
            home.join(".local/share/com.homun.totum"),
        )
    }
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("uscito con un codice")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_owned).collect()
}

/// Le righe di un file, nessuna se manca.
fn file_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn write(path: &Path, content: &[u8]) {
    std::fs::create_dir_all(path.parent().expect("cartella")).expect("cartella di prova");
    std::fs::write(path, content).expect("file di prova");
}

fn executable(path: &Path, content: &str) {
    write(path, content.as_bytes());
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("eseguibile");
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

/// Vero se `adapters.json` ha la voce dell'adapter.
fn has_entry(home: &Path, name: &str) -> bool {
    adapters_document(home)["adapters"]
        .as_array()
        .is_some_and(|entries| entries.iter().any(|entry| entry["name"] == name))
}

fn adapters_document(home: &Path) -> serde_json::Value {
    serde_json::from_str(
        &std::fs::read_to_string(state_root(home).join("adapters.json")).expect("adapters.json"),
    )
    .expect("adapters.json JSON")
}

/// L'impronta dell'identità di questo computer, dalla radice di prova.
fn fingerprint(home: &Path) -> String {
    let root = open_root(home).expect("radice di prova");
    let classification = library_identity::classify(&root).expect("classificazione");
    match classification.archive {
        library_identity::ArchiveObservation::Valid { fingerprint } => {
            library_identity::fingerprint_hex(&fingerprint)
        }
        other => panic!("archivio dell'identità inatteso: {other:?}"),
    }
}

/// Il registro dei controller, dalla radice di prova.
fn registry(home: &Path) -> totum_daemon::controller_registry::Registry {
    administration::load_registry(&open_root(home).expect("radice di prova")).expect("registro")
}

struct Cleanup;

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = daemon::shutdown(Duration::from_secs(15));
    }
}

fn create_root(home: &Path) {
    let state = state_root(home);
    std::fs::create_dir_all(&state).expect("radice di prova creata");
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700))
        .expect("0700 alla radice di prova");
}

fn open_root(home: &Path) -> Result<platform::VerifiedRoot, platform::PlatformError> {
    platform::open_root_readonly(&state_root(home))?.ok_or(platform::PlatformError::FileAbsent {
        path: state_root(home),
    })
}

/// Radice di stato di una `HOME`, come la risolve il daemon.
fn state_root(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Totum")
    } else {
        home.join(".local/state/totum")
    }
}

/// Una `HOME` temporanea breve, per `sun_path`, una per prova.
fn scratch(proof: &str) -> PathBuf {
    let base = Path::new("/tmp/totum-desktop-da7f");
    std::fs::create_dir_all(base).expect("directory base");
    let home = base.join(format!("{proof}-{}", std::process::id()));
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
