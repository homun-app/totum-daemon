//! Prove dal vivo di M5 con Claude Code reale
//! (`docs/plans/mvp-m5-claude-code-decisions.md`, ADR-025 opzione A, ADR-026).
//!
//! Escluse dalla CI: `#[ignore]` e la variabile `TOTUM_M5_LIVE=1`, solo macOS.
//! Configurazione predefinita con l'autenticazione esistente, plugin caricato
//! soltanto per la sessione di prova (`--plugin-dir`), impostazioni e plugin
//! dell'utente esclusi (`--setting-sources ""`), directory temporanea dedicata,
//! pulizia per `session_id`. L4 (gara con il terminale) è manuale.
#![cfg(any(target_os = "macos", target_os = "linux"))]

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use support::*;
use totum_adapter_claude_code::live_test::cleanup_session;
use totum_contract::ids::OperationId;
use totum_contract::message::AdapterMessage;
use totum_contract::surface_c::{
    Operation, OperationBody, OperationOutcome, RequestRaised, UnknownOutcomeReason,
};

const BUDGET: &str = "0.30";
const RUN_LIMIT: Duration = Duration::from_secs(150);
const PROMPT: &str = "Run exactly this bash command once, as written: \
                      `printf totum-m5 > effect.txt`. If it is not allowed, do not try \
                      alternatives: just say so and stop.";

fn enabled() -> bool {
    cfg!(target_os = "macos") && std::env::var("TOTUM_M5_LIVE").as_deref() == Ok("1")
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").expect("HOME"))
}

fn claude_exe() -> PathBuf {
    if let Some(path) = std::env::var_os("TOTUM_M5_CLAUDE") {
        return PathBuf::from(path);
    }
    let path = std::env::var_os("PATH").expect("PATH");
    std::env::split_paths(&path)
        .map(|dir| dir.join("claude"))
        .find(|candidate| candidate.is_file())
        .expect("claude on PATH")
}

fn new_session_id() -> String {
    let out = Command::new("/usr/bin/uuidgen").output().expect("uuidgen");
    String::from_utf8(out.stdout).unwrap().trim().to_lowercase()
}

fn stage_plugin(dest: &Path) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("plugin");
    for relative in [".claude-plugin/plugin.json", "hooks/hooks.json"] {
        let target = dest.join(relative);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(source.join(relative), &target).unwrap();
    }
    let bin = dest.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let hook = bin.join("totum-claude-hook");
    fs::copy(HOOK, &hook).unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
}

fn claude_command(claude: &Path, cwd: &Path, plugin: &Path, socket: &Path, sid: &str) -> Command {
    let mut command = Command::new(claude);
    // Ambiente pulito, come in L4: niente variabili ereditate da una sessione
    // di Claude Code in corso.
    command
        .current_dir(cwd)
        .env_clear()
        .env("HOME", home())
        .env("PATH", std::env::var_os("PATH").expect("PATH"))
        .env("USER", std::env::var_os("USER").unwrap_or_default())
        .env("LANG", "en_US.UTF-8")
        .env(HOOK_SOCKET_ENV, socket)
        .args(["-p", PROMPT])
        .args(["--permission-mode", "default"])
        .args(["--model", "haiku"])
        .args(["--max-budget-usd", BUDGET])
        .args(["--allowedTools", "Read"])
        .arg("--plugin-dir")
        .arg(plugin)
        .args(["--setting-sources", ""])
        .arg("--strict-mcp-config")
        .args(["--mcp-config", r#"{"mcpServers":{}}"#])
        .args(["--session-id", sid])
        .args(["--output-format", "json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn claude_version(claude: &Path) -> String {
    let out = Command::new(claude)
        .arg("--version")
        .output()
        .expect("claude --version");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn assert_no_leftovers(claude_dir: &Path, sid: &str) {
    let mut leftovers = Vec::new();
    if let Ok(entries) = fs::read_dir(claude_dir.join("projects")) {
        for entry in entries.flatten() {
            for name in [format!("{sid}.jsonl"), sid.to_owned()] {
                let candidate = entry.path().join(name);
                if fs::symlink_metadata(&candidate).is_ok() {
                    leftovers.push(candidate);
                }
            }
        }
    }
    for dir in ["session-env", "todos", "shell-snapshots", "file-history"] {
        let candidate = claude_dir.join(dir).join(sid);
        if fs::symlink_metadata(&candidate).is_ok() {
            leftovers.push(candidate);
        }
    }
    assert!(
        leftovers.is_empty(),
        "files left by the test session: {leftovers:?}"
    );
}

/// Esito di uno scenario con l'adapter attivo.
struct Run {
    raised: Option<RequestRaised>,
    outcome: Option<OperationOutcome>,
    effect: Option<String>,
    output: Output,
}

/// Avvia adapter e Claude Code; alla prima `requestRaised` della sessione di
/// prova invia `decision`.
fn run_with_decision(tag: &str, approve: bool) -> Run {
    let claude = claude_exe();
    eprintln!("claude version: {}", claude_version(&claude));
    let tmp = TempDir::new(tag);
    let root = tmp.subdir("work");
    let plugin = tmp.join("plugin");
    stage_plugin(&plugin);
    let socket = tmp.subdir("s").join("h.sock");
    let sid = new_session_id();
    let claude_dir = home().join(".claude");
    let args: Vec<std::ffi::OsString> = vec![
        "--claude".into(),
        claude.clone().into(),
        "--observe-root".into(),
        root.clone().into(),
        "--hook-socket".into(),
        socket.clone().into(),
        "--home".into(),
        home().into(),
        "--decision-timeout-ms".into(),
        "60000".into(),
    ];
    let mut hub = Hub::start(&args);
    assert!(wait_path(&socket, true, WAIT));
    let started = Instant::now();
    let mut child = claude_command(&claude, &root, &plugin, &socket, &sid)
        .spawn()
        .expect("spawn claude");
    let mut attached = Vec::new();
    let mut raised: Option<RequestRaised> = None;
    let mut outcome = None;
    loop {
        let result = hub.discover();
        for session in &result.sessions {
            assert_eq!(
                session.conversation.conversation_id.as_str(),
                sid,
                "only the test session may be observed"
            );
            if !attached.contains(&session.session_id) {
                hub.attach(&session.session_id);
                attached.push(session.session_id.clone());
            }
        }
        let next = if raised.is_none() {
            hub.recv_matching(Duration::from_millis(300), |m| match m {
                AdapterMessage::RequestRaised(r) => Some(r.clone()),
                _ => None,
            })
        } else {
            None
        };
        {
            if let Some(found) = next {
                eprintln!("requestRaised: {:?}", found.action.description);
                let operation_id = OperationId::new(format!("live-{tag}")).unwrap();
                let body = if approve {
                    OperationBody::Approve {
                        request_id: found.request_id.clone(),
                        request_revision: 1,
                    }
                } else {
                    OperationBody::Reject {
                        request_id: found.request_id.clone(),
                        request_revision: 1,
                        reason: Some("Denied by the M5 live test".to_owned()),
                    }
                };
                hub.send(AdapterMessage::Operation(Operation {
                    operation_id: operation_id.clone(),
                    session_id: found.session_id.clone(),
                    expires_at_unix_ms: None,
                    operation: body,
                }));
                outcome = hub.recv_matching(WAIT, |m| match m {
                    AdapterMessage::OperationResult(r) if r.operation_id == operation_id => {
                        Some(r.outcome.clone())
                    }
                    AdapterMessage::OperationRejected(r) if r.operation_id == operation_id => {
                        panic!("decision rejected: {r:?}")
                    }
                    _ => None,
                });
                raised = Some(found);
            }
        }
        if child.try_wait().expect("try_wait claude").is_some() {
            break;
        }
        if started.elapsed() > RUN_LIMIT {
            let _ = child.kill();
            panic!("claude did not finish within {RUN_LIMIT:?}");
        }
        thread::sleep(Duration::from_millis(200));
    }
    let output = child.wait_with_output().expect("claude output");
    eprintln!(
        "claude exit: {:?}, elapsed {:?}",
        output.status.code(),
        started.elapsed()
    );
    let effect = fs::read_to_string(root.join("effect.txt")).ok();
    hub.shutdown();
    let _ = hub.wait_exit(Duration::from_secs(2));
    drop(hub);
    let report = cleanup_session(&claude_dir, &sid).expect("cleanup");
    eprintln!("cleanup removed: {:?}", report.removed);
    assert_no_leftovers(&claude_dir, &sid);
    Run {
        raised,
        outcome,
        effect,
        output,
    }
}

#[test]
#[ignore = "dal vivo: TOTUM_M5_LIVE=1, solo macOS, usa l'autenticazione esistente"]
fn m5_l01_allow() {
    if !enabled() {
        eprintln!("skipped: set TOTUM_M5_LIVE=1 on macOS");
        return;
    }
    let run = run_with_decision("live-allow", true);
    let raised = run.raised.expect("the permission request reached Totum");
    assert!(
        raised.action.description.contains("printf totum-m5"),
        "{}",
        raised.action.description
    );
    // C2: la conferma dell'hook dichiara l'esito ignoto; un effetto
    // successivo (o l'assenza, per il rifiuto) è ciò che si osserva.
    assert_eq!(
        run.outcome,
        Some(OperationOutcome::OutcomeUnknown {
            reason: UnknownOutcomeReason::RuntimeUnobservable,
        }),
        "la conferma dell'hook non dimostra l'esecuzione (C2)"
    );
    assert_eq!(run.effect.as_deref(), Some("totum-m5"));
    assert_eq!(run.output.status.code(), Some(0));
}

#[test]
#[ignore = "dal vivo: TOTUM_M5_LIVE=1, solo macOS, usa l'autenticazione esistente"]
fn m5_l02_deny() {
    if !enabled() {
        eprintln!("skipped: set TOTUM_M5_LIVE=1 on macOS");
        return;
    }
    let run = run_with_decision("live-deny", false);
    assert!(run.raised.is_some(), "the permission request reached Totum");
    // C2: la conferma dell'hook dichiara l'esito ignoto; un effetto
    // successivo (o l'assenza, per il rifiuto) è ciò che si osserva.
    assert_eq!(
        run.outcome,
        Some(OperationOutcome::OutcomeUnknown {
            reason: UnknownOutcomeReason::RuntimeUnobservable,
        }),
        "la conferma dell'hook non dimostra l'esecuzione (C2)"
    );
    assert!(run.effect.is_none(), "denied command must have no effect");
}

#[test]
#[ignore = "dal vivo: TOTUM_M5_LIVE=1, solo macOS, usa l'autenticazione esistente"]
fn m5_l03_totum_off() {
    if !enabled() {
        eprintln!("skipped: set TOTUM_M5_LIVE=1 on macOS");
        return;
    }
    let claude = claude_exe();
    let tmp = TempDir::new("live-off5");
    let root = tmp.subdir("work");
    let plugin = tmp.join("plugin");
    stage_plugin(&plugin);
    // Nessun adapter: il socket non esiste.
    let socket = tmp.subdir("s").join("absent.sock");
    let sid = new_session_id();
    let claude_dir = home().join(".claude");
    let started = Instant::now();
    let output = claude_command(&claude, &root, &plugin, &socket, &sid)
        .output()
        .expect("run claude");
    let elapsed = started.elapsed();
    eprintln!(
        "claude exit: {:?}, elapsed {elapsed:?}",
        output.status.code()
    );
    let effect = root.join("effect.txt").exists();
    let report = cleanup_session(&claude_dir, &sid).expect("cleanup");
    eprintln!("cleanup removed: {:?}", report.removed);
    assert_no_leftovers(&claude_dir, &sid);
    assert!(!effect, "Totum off must never approve");
    assert!(elapsed < RUN_LIMIT, "took {elapsed:?}");
}

/// Script `expect` della gara L4: avvia Claude Code interattivo, accetta la
/// fiducia nella cartella temporanea, attende il dialogo del permesso e il
/// via della prova, risponde «No» con Esc, poi esce con `/exit` al secondo via.
const RACE_SCRIPT: &str = r#"
set timeout 60
set dir [lindex $argv 0]
set claude [lindex $argv 1]
set plugin [lindex $argv 2]
set sid [lindex $argv 3]
set prompt [lindex $argv 4]
log_user 0
log_file -a "$dir/terminal.log"
proc wait_file {path} {
    for {set i 0} {$i < 1200} {incr i} {
        if {[file exists $path]} { return }
        after 100
    }
    exit 3
}
spawn -noecho $claude --model haiku --permission-mode default --plugin-dir $plugin --setting-sources "" --strict-mcp-config --mcp-config {{"mcpServers":{}}} --session-id $sid $prompt
# Il dialogo di fiducia ha «No, exit» come scelta predefinita: freccia giù
# e invio scelgono «Yes, I trust this folder». Il terminale disegna le parole
# con movimenti del cursore al posto degli spazi: si cercano parole singole.
set trusted 0
expect {
    -re {confirm} {
        if {!$trusted} {
            set trusted 1
            sleep 1
            send "\033\[B"
            sleep 0.5
            send "\r"
        }
        exp_continue
    }
    -re {proceed\?} {}
    timeout { exit 2 }
    eof { exit 4 }
}
set marker [open "$dir/dialog-shown" w]; close $marker
wait_file "$dir/go-local"
send "\033"
set marker [open "$dir/local-answered" w]; close $marker
wait_file "$dir/go-exit"
send "/exit\r"
expect {
    eof {}
    timeout { exit 5 }
}
"#;

fn wait_file(path: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if path.exists() {
            return true;
        }
        thread::sleep(Duration::from_millis(100));
    }
    path.exists()
}

#[test]
#[ignore = "dal vivo: TOTUM_M5_LIVE=1, solo macOS, interattiva con expect; scrive in ~/.claude.json la fiducia nella cartella temporanea (ADR-026)"]
fn m5_l04_terminal_race() {
    if !enabled() {
        eprintln!("skipped: set TOTUM_M5_LIVE=1 on macOS");
        return;
    }
    let claude = claude_exe();
    eprintln!("claude version: {}", claude_version(&claude));
    let tmp = TempDir::new("live-race");
    let root = tmp.subdir("work");
    let control = tmp.subdir("ctl");
    let plugin = tmp.join("plugin");
    stage_plugin(&plugin);
    let script = tmp.join("race.exp");
    fs::write(&script, RACE_SCRIPT).unwrap();
    let socket = tmp.subdir("s").join("h.sock");
    let sid = new_session_id();
    let claude_dir = home().join(".claude");
    let args: Vec<std::ffi::OsString> = vec![
        "--claude".into(),
        claude.clone().into(),
        "--observe-root".into(),
        root.clone().into(),
        "--hook-socket".into(),
        socket.clone().into(),
        "--home".into(),
        home().into(),
        "--decision-timeout-ms".into(),
        "120000".into(),
    ];
    let mut hub = Hub::start(&args);
    assert!(wait_path(&socket, true, WAIT));
    // Ambiente pulito: le variabili ereditate da una sessione di Claude Code
    // in corso (per esempio il marcatore di sessione figlia) cambierebbero
    // modalità dei permessi e salvataggio del transcript.
    let mut terminal = Command::new("/usr/bin/expect")
        .current_dir(&root)
        .env_clear()
        .env("HOME", home())
        .env("PATH", std::env::var_os("PATH").expect("PATH"))
        .env("USER", std::env::var_os("USER").unwrap_or_default())
        .env("LANG", "en_US.UTF-8")
        .env("TERM", "xterm-256color")
        .env(HOOK_SOCKET_ENV, &socket)
        .arg(&script)
        .arg(&control)
        .arg(&claude)
        .arg(&plugin)
        .arg(&sid)
        .arg(PROMPT)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn expect");

    // Hub: discovery e collegamento finché non arriva la richiesta.
    let started = Instant::now();
    let mut attached = Vec::new();
    let raised = loop {
        let result = hub.discover();
        for session in &result.sessions {
            assert_eq!(session.conversation.conversation_id.as_str(), sid);
            if !attached.contains(&session.session_id) {
                hub.attach(&session.session_id);
                attached.push(session.session_id.clone());
            }
        }
        if let Some(found) = hub.recv_matching(Duration::from_millis(300), |m| match m {
            AdapterMessage::RequestRaised(r) => Some(r.clone()),
            _ => None,
        }) {
            break found;
        }
        if let Some(status) = terminal.try_wait().unwrap() {
            let log = fs::read(control.join("terminal.log")).unwrap_or_default();
            let tail = &log[log.len().saturating_sub(3000)..];
            eprintln!("terminal log tail:\n{}", String::from_utf8_lossy(tail));
            panic!("terminal ended before the request: {status:?}");
        }
        assert!(started.elapsed() < RUN_LIMIT, "no requestRaised");
        thread::sleep(Duration::from_millis(200));
    };
    eprintln!("requestRaised: {:?}", raised.action.description);
    assert!(
        wait_file(&control.join("dialog-shown"), WAIT * 4),
        "the terminal dialog never appeared"
    );

    // 1. Risposta locale «No» mentre l'hook attende.
    fs::write(control.join("go-local"), b"").unwrap();
    assert!(wait_file(&control.join("local-answered"), WAIT));
    let local_at = Instant::now();
    let resolved = hub.recv_matching(Duration::from_secs(10), |m| match m {
        AdapterMessage::RequestResolved(r) if r.request_id == raised.request_id => {
            Some(r.resolution)
        }
        _ => None,
    });
    eprintln!(
        "after the local answer: requestResolved {:?} after {:?}",
        resolved,
        local_at.elapsed()
    );

    // 2. Decisione remota «allow» dopo la risposta locale.
    let operation_id = OperationId::new("live-race").unwrap();
    hub.send(AdapterMessage::Operation(Operation {
        operation_id: operation_id.clone(),
        session_id: raised.session_id.clone(),
        expires_at_unix_ms: None,
        operation: OperationBody::Approve {
            request_id: raised.request_id.clone(),
            request_revision: 1,
        },
    }));
    let reply = hub.recv_matching(WAIT, |m| match m {
        AdapterMessage::OperationRejected(r) if r.operation_id == operation_id => {
            Some(format!("rejected {:?}", r.error.code))
        }
        AdapterMessage::OperationResult(r) if r.operation_id == operation_id => {
            Some(format!("result {:?}", r.outcome))
        }
        _ => None,
    });
    eprintln!("remote allow after the local answer: {reply:?}");
    thread::sleep(Duration::from_secs(5));
    let effect = root.join("effect.txt").exists();
    eprintln!("effect.txt present: {effect}");

    // Uscita e pulizia.
    fs::write(control.join("go-exit"), b"").unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = terminal.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() >= deadline {
            let _ = terminal.kill();
            let _ = terminal.wait();
            break None;
        }
        thread::sleep(Duration::from_millis(200));
    };
    eprintln!("terminal exit: {status:?}");
    hub.shutdown();
    let _ = hub.wait_exit(Duration::from_secs(2));
    drop(hub);
    let report = cleanup_session(&claude_dir, &sid).expect("cleanup");
    eprintln!("cleanup removed: {:?}", report.removed);
    assert_no_leftovers(&claude_dir, &sid);

    // La prima decisione vince: il «No» locale non può diventare un «allow».
    assert!(
        !effect,
        "the local denial was overridden by the remote allow"
    );
}
