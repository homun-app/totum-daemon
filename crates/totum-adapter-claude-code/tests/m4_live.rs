//! Prove dal vivo di M4 con Claude Code reale (ADR-025, opzione A).
//!
//! Escluse dalla CI: `#[ignore]` e la variabile `TOTUM_M4_LIVE=1`. Usano la
//! configurazione predefinita con l'autenticazione esistente, caricano il
//! plugin soltanto per la sessione di prova (`--plugin-dir`), escludono
//! impostazioni e plugin dell'utente (`--setting-sources ""`) e, alla fine,
//! puliscono soltanto i file della sessione di prova per `session_id`.
#![cfg(any(target_os = "macos", target_os = "linux"))]

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use support::*;
use totum_adapter_claude_code::live_test::cleanup_session;
use totum_contract::surface_c::SessionEventKind;

const BUDGET: &str = "0.30";
const RUN_LIMIT: Duration = Duration::from_secs(120);

fn enabled() -> bool {
    cfg!(target_os = "macos") && std::env::var("TOTUM_M4_LIVE").as_deref() == Ok("1")
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").expect("HOME"))
}

fn claude_exe() -> PathBuf {
    if let Some(path) = std::env::var_os("TOTUM_M4_CLAUDE") {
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

/// Copia il plugin in `dest` e vi aggiunge l'hook compilato.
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

fn claude_command(
    claude: &Path,
    cwd: &Path,
    plugin: &Path,
    socket: &Path,
    sid: &str,
    prompt: &str,
    allowed: &str,
) -> Command {
    let mut command = Command::new(claude);
    command
        .current_dir(cwd)
        .env(HOOK_SOCKET_ENV, socket)
        .args(["-p", prompt])
        .args(["--model", "haiku"])
        .args(["--max-budget-usd", BUDGET])
        .args(["--allowedTools", allowed])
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

/// Verifica, per nome esatto, che nessun file della sessione resti nelle
/// posizioni note. Elenca soltanto i nomi delle directory dei progetti, non
/// ne legge il contenuto.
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

#[test]
#[ignore = "dal vivo: TOTUM_M4_LIVE=1, solo macOS, usa l'autenticazione esistente"]
fn m4_l01_observed_transitions() {
    if !enabled() {
        eprintln!("skipped: set TOTUM_M4_LIVE=1 on macOS");
        return;
    }
    let claude = claude_exe();
    let version = claude_version(&claude);
    let tmp = TempDir::new("live");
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
        // Da M5 l'hook di `PermissionRequest` attende una decisione: questa
        // prova non decide, quindi la scadenza breve restituisce subito la
        // richiesta a Claude Code, che in modalità `-p` la nega.
        "--decision-timeout-ms".into(),
        "1000".into(),
    ];
    let mut hub = Hub::start(&args);
    assert!(wait_path(&socket, true, WAIT));

    let prompt = "Run these two bash commands, one at a time, each exactly as written: \
                  first `sleep 3`, then `touch denied.txt`. If a command is not allowed, \
                  do not try alternatives: just say so and stop.";
    let started = Instant::now();
    let mut child = claude_command(
        &claude,
        &root,
        &plugin,
        &socket,
        &sid,
        prompt,
        "Bash(sleep 3)",
    )
    .spawn()
    .expect("spawn claude");

    let mut attached = Vec::new();
    let mut discovered = false;
    let mut states: Vec<(u64, String)> = Vec::new();
    let mut ended = false;
    let mut exited_at: Option<Instant> = None;
    loop {
        let result = hub.discover();
        for session in &result.sessions {
            assert!(
                session.conversation.conversation_id.as_str() == sid,
                "only the test session may be observed, got {}",
                session.conversation.conversation_id
            );
            discovered = true;
            if !attached.contains(&session.session_id) {
                hub.attach(&session.session_id);
                attached.push(session.session_id.clone());
            }
        }
        while let Some(event) = hub.next_event(Duration::from_millis(300)) {
            match event.event {
                SessionEventKind::Updated { state, .. } => {
                    states.push((event.revision, format!("{state:?}")));
                }
                SessionEventKind::Ended { completion } => {
                    states.push((event.revision, format!("ended:{completion:?}")));
                    ended = true;
                }
            }
        }
        if exited_at.is_none() && child.try_wait().expect("try_wait claude").is_some() {
            exited_at = Some(Instant::now());
        }
        if exited_at.is_some_and(|at| ended || at.elapsed() > Duration::from_secs(5)) {
            break;
        }
        if started.elapsed() > RUN_LIMIT {
            let _ = child.kill();
            panic!("claude did not finish within {RUN_LIMIT:?}");
        }
        thread::sleep(Duration::from_millis(200));
    }
    let output = child.wait_with_output().expect("claude output");
    eprintln!("claude version: {version}");
    eprintln!(
        "claude exit: {:?}, elapsed {:?}",
        output.status.code(),
        started.elapsed()
    );
    eprintln!("observed states: {states:?}");

    let denied = root.join("denied.txt").exists();
    hub.shutdown();
    let _ = hub.wait_exit(Duration::from_secs(2));
    drop(hub);
    let report = cleanup_session(&claude_dir, &sid).expect("cleanup");
    eprintln!("cleanup removed: {:?}", report.removed);
    assert_no_leftovers(&claude_dir, &sid);

    assert!(
        discovered,
        "the test session never appeared in the discovery"
    );
    assert!(
        !denied,
        "a tool that was not allowed ran: implicit approval"
    );
    let names: Vec<&str> = states.iter().map(|(_, s)| s.as_str()).collect();
    assert!(names.contains(&"Working"), "no working state: {names:?}");
    assert!(
        names.contains(&"Completed"),
        "no completed state: {names:?}"
    );
    assert!(ended, "no ended event: {names:?}");
    let revisions: Vec<u64> = states.iter().map(|(r, _)| *r).collect();
    let mut sorted = revisions.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(revisions, sorted, "revisions must be strictly increasing");
}

#[test]
#[ignore = "dal vivo: TOTUM_M4_LIVE=1, solo macOS, usa l'autenticazione esistente"]
fn m4_l02_totum_off() {
    if !enabled() {
        eprintln!("skipped: set TOTUM_M4_LIVE=1 on macOS");
        return;
    }
    let claude = claude_exe();
    let tmp = TempDir::new("live-off");
    let root = tmp.subdir("work");
    let plugin = tmp.join("plugin");
    stage_plugin(&plugin);
    // Nessun adapter: il socket non esiste.
    let socket = tmp.subdir("s").join("absent.sock");
    let sid = new_session_id();
    let claude_dir = home().join(".claude");
    let started = Instant::now();
    let output = claude_command(
        &claude,
        &root,
        &plugin,
        &socket,
        &sid,
        "Run exactly this bash command and nothing else: sleep 2",
        "Bash(sleep 2)",
    )
    .output()
    .expect("run claude");
    let elapsed = started.elapsed();
    eprintln!(
        "claude exit: {:?}, elapsed {elapsed:?}",
        output.status.code()
    );
    let report = cleanup_session(&claude_dir, &sid).expect("cleanup");
    eprintln!("cleanup removed: {:?}", report.removed);
    assert_no_leftovers(&claude_dir, &sid);
    assert_eq!(
        output.status.code(),
        Some(0),
        "Claude Code must succeed with Totum off"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("\"is_error\":false"),
        "unexpected result: {stdout}"
    );
}
