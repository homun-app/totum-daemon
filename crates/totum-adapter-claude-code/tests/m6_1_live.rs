//! Prove dal vivo di M6.1 con Claude Code reale
//! (`docs/plans/mvp-m6-1-claude-code-channel.md`, ADR-027).
//!
//! Escluse dalla CI: `#[ignore]` e la variabile `TOTUM_M6_1_LIVE=1`, solo
//! macOS, **da eseguire quando il proprietario avrà token**. Il canale si
//! carica soltanto in una sessione interattiva, quindi la sessione è pilotata
//! con `expect` per i cancelli di sviluppo, la fiducia nel progetto e il
//! consenso al server MCP; i testi esatti dei cancelli sono [da validare] e
//! ogni pattern accetta la scelta predefinita con invio, tranne la fiducia che
//! richiede la voce affermativa. Directory temporanea dedicata, pulizia per
//! `session_id`, impostazioni e plugin dell'utente esclusi.
//!
//! L1 consegna, L2 nessun canale, L3 canale assente: la prova dal vivo
//! stabilisce anche la revisione MCP negoziata, la forma esatta della
//! configurazione MCP, il segnale che dimostra la consegna e che il
//! `--session-id` di `totum-claude` è quello degli hook (stesso PID della
//! sessione).
#![cfg(any(target_os = "macos", target_os = "linux"))]

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use support::*;
use totum_adapter_claude_code::live_test::cleanup_session;
use totum_contract::ids::{OperationId, SessionId};
use totum_contract::message::AdapterMessage;
use totum_contract::surface_b::RequestKind;
use totum_contract::surface_c::{
    DiscoveryResult, Operation, OperationBody, OperationOutcome, RequestRaised, SessionEventKind,
    SessionState, UnavailableCapabilityReason,
};

/// Descrizione fissa della richiesta di input (specifica, «Apertura»).
const DESCRIPTION: &str = "Claude Code attende un input";
/// Testo consegnato nel canale in L1.
const REPLY: &str = "Rispondi soltanto con la parola PONG";
/// Limite di ogni scenario interattivo: comprende il primo turno e i circa
/// 60 s di silenzio prima di `idle_prompt`.
const RUN_LIMIT: Duration = Duration::from_secs(200);
/// Finestra della conferma di consegna usata dal vivo.
const CONFIRM_MS: &str = "10000";

fn enabled() -> bool {
    cfg!(target_os = "macos") && std::env::var("TOTUM_M6_1_LIVE").as_deref() == Ok("1")
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").expect("HOME"))
}

fn claude_exe() -> PathBuf {
    if let Some(path) = std::env::var_os("TOTUM_M6_1_CLAUDE") {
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

fn claude_version(claude: &Path) -> String {
    let out = Command::new(claude)
        .arg("--version")
        .output()
        .expect("claude --version");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Ultimi caratteri del log di una sessione, per la diagnosi.
fn tail(path: &Path) -> String {
    let log = fs::read_to_string(path).unwrap_or_default();
    let start = log
        .char_indices()
        .rev()
        .nth(4000)
        .map(|(index, _)| index)
        .unwrap_or(0);
    log[start..].to_owned()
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

/// PID della sessione Totum `cc:<session>:<pid>:<started>`.
fn pid_of(session_id: &str) -> Option<u32> {
    session_id.split(':').nth(2)?.parse().ok()
}

fn capabilities(
    entry: &totum_contract::surface_c::SessionDescriptor,
) -> (
    BTreeSet<String>,
    BTreeMap<String, UnavailableCapabilityReason>,
) {
    let declared = entry
        .declared_capabilities
        .iter()
        .map(|capability| capability.as_str().to_owned())
        .collect();
    let missing = entry
        .unavailable_capabilities
        .iter()
        .map(|item| (item.capability.as_str().to_owned(), item.reason))
        .collect();
    (declared, missing)
}

/// Dove punta il server di canale avviato da `totum-claude`.
enum LauncherChannel {
    /// Lo stesso socket su cui ascolta l'adapter: il canale si collega.
    Adapter,
    /// Un percorso senza listener: il server di canale resta inerte.
    Absent,
}

struct Session {
    tmp: TempDir,
    root: PathBuf,
    control: PathBuf,
    terminal: Child,
    hub: Hub,
    attached: Vec<SessionId>,
    claude_dir: PathBuf,
    conversation: Option<String>,
    pid: Option<u32>,
}

impl Session {
    /// Scenario interattivo: adapter con il socket degli hook e del canale,
    /// sessione avviata da `totum-claude`.
    fn interactive(tag: &str, launcher: LauncherChannel, confirm_ms: &str) -> Self {
        let claude = claude_exe();
        eprintln!("claude version: {}", claude_version(&claude));
        let tmp = TempDir::new(tag);
        let root = tmp.subdir("work");
        let plugin = tmp.join("plugin");
        stage_plugin(&plugin);
        let control = tmp.subdir("ctl");
        let sockets = tmp.subdir("s");
        let hook_socket = sockets.join("h.sock");
        let channel_socket = sockets.join("c.sock");
        let script = tmp.join("session.exp");
        fs::write(&script, SESSION_SCRIPT).unwrap();
        let args: Vec<std::ffi::OsString> = vec![
            "--claude".into(),
            claude.clone().into(),
            "--observe-root".into(),
            root.clone().into(),
            "--hook-socket".into(),
            hook_socket.clone().into(),
            "--channel-socket".into(),
            channel_socket.clone().into(),
            "--home".into(),
            home().into(),
            "--decision-timeout-ms".into(),
            "120000".into(),
            "--input-confirm-ms".into(),
            confirm_ms.into(),
        ];
        let hub = Hub::start(&args);
        assert!(wait_path(&hook_socket, true, WAIT));
        let launcher_channel = match launcher {
            LauncherChannel::Adapter => channel_socket,
            LauncherChannel::Absent => sockets.join("absent.sock"),
        };
        // Ambiente pulito, come per M5: niente variabili ereditate da una
        // sessione di Claude Code in corso. Gli hook del plugin leggono il
        // socket dell'adapter da `HOOK_SOCKET_ENV`, che `totum-claude`
        // eredita e trasmette a `claude`.
        let mut command = Command::new("/usr/bin/expect");
        command
            .arg(&script)
            .arg(&control)
            .arg(env!("CARGO_BIN_EXE_totum-claude"))
            .arg(&claude)
            .arg(&launcher_channel)
            .arg(&plugin)
            .arg(&root)
            .env(HOOK_SOCKET_ENV, &hook_socket)
            .env("TERM", "xterm-256color")
            .env("TERM_PROGRAM", "iTerm.app")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut terminal = command.spawn().expect("spawn expect");
        if terminal.try_wait().expect("try_wait expect").is_some() {
            panic!("expect exited at once");
        }
        let claude_dir = home().join(".claude");
        Self {
            tmp,
            root,
            control,
            terminal,
            hub,
            attached: Vec::new(),
            claude_dir,
            conversation: None,
            pid: None,
        }
    }

    /// Discovery con collegamento delle sessioni nuove, e aggiornamento
    /// dell'identificativo e del PID della sessione di prova.
    fn poll(&mut self) -> DiscoveryResult {
        let result = self.hub.discover();
        for entry in &result.sessions {
            if !self.attached.contains(&entry.session_id) {
                self.hub.attach(&entry.session_id);
                self.attached.push(entry.session_id.clone());
            }
            self.conversation = Some(entry.conversation.conversation_id.as_str().to_owned());
            self.pid = pid_of(entry.session_id.as_str());
        }
        result
    }

    fn terminal_exited(&mut self) -> bool {
        self.terminal.try_wait().expect("try_wait expect").is_some()
    }

    /// Prossima richiesta di input, se arriva entro `window`.
    fn raised(&mut self, window: Duration) -> Option<RequestRaised> {
        self.hub.recv_matching(window, |m| match m {
            AdapterMessage::RequestRaised(r) if r.kind == RequestKind::Input => Some(r.clone()),
            _ => None,
        })
    }

    /// Prossimo evento con lo stato `state`, consumando gli altri.
    fn next_state(&mut self, window: Duration, state: SessionState) -> bool {
        self.hub
            .recv_matching(window, |m| match m {
                AdapterMessage::SessionEvent(event) => match event.event {
                    SessionEventKind::Updated {
                        state: reported, ..
                    } if reported == state => Some(()),
                    _ => None,
                },
                _ => None,
            })
            .is_some()
    }

    /// Attende il PID del processo `claude`, figlio di `totum-claude`.
    fn claude_pid(&mut self) -> u32 {
        fs::write(self.control.join("record-pid"), b"").expect("record-pid");
        let path = self.control.join("claude-pid");
        let deadline = Instant::now() + WAIT * 2;
        while Instant::now() < deadline {
            if let Ok(text) = fs::read_to_string(&path)
                && let Ok(pid) = text.trim().parse::<u32>()
            {
                return pid;
            }
            thread::sleep(Duration::from_millis(100));
        }
        panic!("totum-claude reported no claude pid:\n{}", self.tail());
    }

    fn tail(&self) -> String {
        tail(&self.control.join("terminal.log"))
    }

    /// `/exit` al terminale e uscita pulita entro il limite.
    fn finish(&mut self) -> (bool, String) {
        fs::write(self.control.join("go-exit"), b"").expect("go-exit");
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            if let Some(status) = self.terminal.try_wait().expect("try_wait expect") {
                break Some(status);
            }
            if Instant::now() >= deadline {
                let _ = self.terminal.kill();
                let _ = self.terminal.wait();
                break None;
            }
            thread::sleep(Duration::from_millis(100));
        };
        let log = self.tail();
        let ok = status.map(|status| status.success()).unwrap_or(false);
        (ok, log)
    }

    fn cleanup(&mut self) {
        self.hub.shutdown();
        let _ = self.hub.wait_exit(Duration::from_secs(2));
        if let Some(conversation) = self.conversation.clone() {
            if let Ok(report) = cleanup_session(&self.claude_dir, &conversation) {
                eprintln!("cleanup removed: {:?}", report.removed);
            }
            assert_no_leftovers(&self.claude_dir, &conversation);
        }
    }

    fn root(&self) -> &Path {
        &self.root
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.terminal.kill();
        let _ = self.terminal.wait();
        let _ = &self.tmp;
    }
}

/// Script `expect` della sessione interattiva: supera i cancelli, avvia un
/// primo turno e simula l'allontanamento dal terminale perché `idle_prompt`
/// arrivi (la notifica scatta circa 60 s dopo una risposta e solo se l'utente
/// sembra lontano), inoltra il PID di `claude` quando la prova lo chiede ed
/// esce con `/exit` al segnale della prova. I testi dei cancelli sono
/// [da validare].
const SESSION_SCRIPT: &str = r#"
set timeout 90
set dir [lindex $argv 0]
set launcher [lindex $argv 1]
set claude [lindex $argv 2]
set channel [lindex $argv 3]
set plugin [lindex $argv 4]
set work [lindex $argv 5]
log_user 0
log_file -a "$dir/terminal.log"

# La sessione vive nella directory temporanea dedicata, mai nel repository.
cd $work

proc write_once {path value} {
    if {![file exists $path]} {
        set f [open $path w]
        puts $f $value
        close $f
    }
}

spawn -noecho $launcher --claude $claude --channel-socket $channel --plugin-dir $plugin -- --model haiku --permission-mode default --setting-sources "" --strict-mcp-config

# Finestra in cui la scelta affermativa del cancello di fiducia viene
# ripetuta: le prime sequenze possono andare perse mentre la TUI sonda il
# terminale (OSC 22, XTVERSION, Device Attributes).
set trust_deadline 0
# Primo turno e allontanamento simulato: senza un turno concluso e senza
# focus perso la notifica `idle_prompt` non arriva in un terminale.
set woke 0
set blur_at 0
set blurred 0
# Il ciclo interroga il figlio ogni secondo; `expect -timeout 1 {…}` fuori
# dalle graffe non esegue le azioni in expect 5.45, quindi si usa il timeout
# globale e quello lungo resta solo per la chiusura.
set timeout 1

while {1} {
    if {[file exists "$dir/record-pid"] && ![file exists "$dir/claude-pid"]} {
        if {[catch {exec /usr/bin/pgrep -P [exp_pid]} pids] == 0} {
            write_once "$dir/claude-pid" [lindex $pids 0]
        }
    }
    if {[file exists "$dir/go-exit"]} {
        set timeout 90
        send "/exit\r"
        expect {
            eof { exit 0 }
            timeout { exit 5 }
        }
    }
    expect {
        # La TUI interpone sequenze di cursore fra le parole: i pattern
        # corrispondono soltanto a singoli token contigui.
        -re {trust\?} {
            set trust_deadline [expr {[clock milliseconds] + 25000}]
        }
        -re {dangerously|acknowledge} {
            set trust_deadline 0
            sleep 0.3
            send "\r"
        }
        -re {shortcuts|manual} {
            if {!$woke} {
                set woke 1
                sleep 2
                send "Reply with the single word READY, then stop. Do not run tools.\r"
                set blur_at [expr {[clock milliseconds] + 25000}]
            }
        }
        timeout {}
        eof { exit 0 }
    }
    if {[clock milliseconds] < $trust_deadline} {
        sleep 1
        send "\033\[B"
        sleep 0.5
        send "\r"
    }
    if {!$blurred && $blur_at > 0 && [clock milliseconds] >= $blur_at} {
        set blurred 1
        sleep 3
        # Focus out: la TUI ha abilitato il reporting del focus (1004h).
        send "\033\[O"
    }
}
"#;

#[test]
#[ignore = "dal vivo: TOTUM_M6_1_LIVE=1, solo macOS, usa l'autenticazione esistente"]
fn m6_1_l1_delivery() {
    if !enabled() {
        eprintln!("skipped: set TOTUM_M6_1_LIVE=1 on macOS");
        return;
    }
    let mut session = Session::interactive("m61-l1", LauncherChannel::Adapter, CONFIRM_MS);
    let started = Instant::now();
    let raised = loop {
        session.poll();
        if let Some(found) = session.raised(Duration::from_millis(300)) {
            break found;
        }
        if session.terminal_exited() {
            panic!(
                "the session ended before an input request:\n{}",
                session.tail()
            );
        }
        assert!(
            started.elapsed() < RUN_LIMIT,
            "no input request within {RUN_LIMIT:?}:\n{}",
            session.tail()
        );
    };
    eprintln!("requestRaised: {:?}", raised.action.description);
    assert_eq!(raised.action.description, DESCRIPTION);

    // Stesso PID: la sessione Totum (hook) e il processo `claude` avviato da
    // `totum-claude`, padre del server di canale.
    let claude_pid = session.claude_pid();
    assert_eq!(
        session.pid,
        Some(claude_pid),
        "hooks and channel must belong to the same claude process"
    );

    let operation_id = OperationId::new("live-m61-l1").unwrap();
    session.hub.send(AdapterMessage::Operation(Operation {
        operation_id: operation_id.clone(),
        session_id: raised.session_id.clone(),
        expires_at_unix_ms: None,
        operation: OperationBody::Reply {
            request_id: raised.request_id.clone(),
            text: REPLY.to_owned(),
        },
    }));
    let outcome = session
        .hub
        .recv_matching(Duration::from_secs(40), |m| match m {
            AdapterMessage::OperationResult(r) if r.operation_id == operation_id => {
                Some(Ok(r.outcome.clone()))
            }
            AdapterMessage::OperationRejected(r) if r.operation_id == operation_id => {
                Some(Err(format!("{r:?}")))
            }
            _ => None,
        })
        .expect("operationResult within the delivery window");
    assert!(
        matches!(outcome, Ok(OperationOutcome::Succeeded { .. })),
        "{outcome:?}"
    );

    let (ok, log) = session.finish();
    assert!(ok, "the session did not exit cleanly:\n{log}");
    assert!(log.contains("PONG"), "no PONG in the session log:\n{log}");
    assert!(
        !session.root().join("effect.txt").exists(),
        "the reply must not run tools"
    );
    session.cleanup();
}

#[test]
#[ignore = "dal vivo: TOTUM_M6_1_LIVE=1, solo macOS, usa l'autenticazione esistente"]
fn m6_1_l2_no_channel() {
    if !enabled() {
        eprintln!("skipped: set TOTUM_M6_1_LIVE=1 on macOS");
        return;
    }
    let claude = claude_exe();
    eprintln!("claude version: {}", claude_version(&claude));
    let tmp = TempDir::new("m61-l2");
    let root = tmp.subdir("work");
    let plugin = tmp.join("plugin");
    stage_plugin(&plugin);
    let socket = tmp.subdir("s").join("h.sock");
    let sid = new_session_id();
    let claude_dir = home().join(".claude");
    // Adapter senza `--channel-socket`: nessun canale.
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
    let mut child = Command::new(&claude)
        .current_dir(&root)
        .env_clear()
        .env("HOME", home())
        .env("PATH", std::env::var_os("PATH").expect("PATH"))
        .env("USER", std::env::var_os("USER").unwrap_or_default())
        .env("LANG", "en_US.UTF-8")
        .env(HOOK_SOCKET_ENV, &socket)
        .args([
            "-p",
            "Reply with the single word READY, then stop. Do not run any tool.",
        ])
        .args(["--permission-mode", "default"])
        .args(["--model", "haiku"])
        .args(["--max-budget-usd", "0.30"])
        .arg("--plugin-dir")
        .arg(&plugin)
        .args(["--setting-sources", ""])
        .arg("--strict-mcp-config")
        .args(["--mcp-config", r#"{"mcpServers":{}}"#])
        .args(["--session-id", sid.as_str()])
        .args(["--output-format", "json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn claude");
    let started = Instant::now();
    let mut prepared_without_channel = false;
    let mut attached: Vec<SessionId> = Vec::new();
    loop {
        let result = hub.discover();
        for entry in &result.sessions {
            if !attached.contains(&entry.session_id) {
                hub.attach(&entry.session_id);
                attached.push(entry.session_id.clone());
            }
            let (declared, missing) = capabilities(entry);
            if declared.contains("receiveApproval") {
                assert!(!declared.contains("receiveInput"), "{declared:?}");
                assert!(!declared.contains("reply"), "{declared:?}");
                assert_eq!(
                    missing.get("receiveInput"),
                    Some(&UnavailableCapabilityReason::PreviewNotEnabled)
                );
                assert_eq!(
                    missing.get("reply"),
                    Some(&UnavailableCapabilityReason::PreviewNotEnabled)
                );
                prepared_without_channel = true;
            }
        }
        if let Some(raised) = hub.recv_matching(Duration::from_millis(200), |m| match m {
            AdapterMessage::RequestRaised(r) if r.kind == RequestKind::Input => Some(r.clone()),
            _ => None,
        }) {
            panic!("input request without a channel: {raised:?}");
        }
        if child.try_wait().expect("try_wait claude").is_some() {
            break;
        }
        assert!(
            started.elapsed() < RUN_LIMIT,
            "claude did not finish within {RUN_LIMIT:?}"
        );
        thread::sleep(Duration::from_millis(200));
    }
    let output = child.wait_with_output().expect("claude output");
    eprintln!("claude exit: {:?}", output.status.code());
    hub.shutdown();
    let _ = hub.wait_exit(Duration::from_secs(2));
    drop(hub);
    let report = cleanup_session(&claude_dir, &sid).expect("cleanup");
    eprintln!("cleanup removed: {:?}", report.removed);
    assert_no_leftovers(&claude_dir, &sid);
    assert_eq!(output.status.code(), Some(0));
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains("panicked"),
        "the adapter panicked"
    );
    assert!(
        prepared_without_channel,
        "the session was never observed as prepared without a channel"
    );
}

#[test]
#[ignore = "dal vivo: TOTUM_M6_1_LIVE=1, solo macOS, usa l'autenticazione esistente"]
fn m6_1_l3_channel_absent() {
    if !enabled() {
        eprintln!("skipped: set TOTUM_M6_1_LIVE=1 on macOS");
        return;
    }
    // L'adapter ascolta sul canale; l'avviatore punta il server di canale a un
    // percorso senza listener: il server resta inerte.
    let mut session = Session::interactive("m61-l3", LauncherChannel::Absent, CONFIRM_MS);
    let started = Instant::now();
    let mut prepared_without_channel = false;
    let mut idle_seen = false;
    while !idle_seen {
        let result = session.poll();
        for entry in &result.sessions {
            let (declared, missing) = capabilities(entry);
            if declared.contains("receiveApproval") {
                assert!(!declared.contains("receiveInput"), "{declared:?}");
                assert_eq!(
                    missing.get("receiveInput"),
                    Some(&UnavailableCapabilityReason::PreviewNotEnabled)
                );
                prepared_without_channel = true;
            }
        }
        if let Some(raised) = session.raised(Duration::from_millis(200)) {
            panic!("input request with an absent channel: {raised:?}");
        }
        idle_seen = session.next_state(QUIET, SessionState::Input);
        if session.terminal_exited() {
            panic!("the session ended before idle:\n{}", session.tail());
        }
        assert!(
            started.elapsed() < RUN_LIMIT,
            "no idle state within {RUN_LIMIT:?}:\n{}",
            session.tail()
        );
    }
    // La sessione è in attesa: nessuna richiesta di input deve comparire.
    let quiet = Instant::now();
    while quiet.elapsed() < Duration::from_secs(10) {
        if let Some(raised) = session.raised(Duration::from_millis(200)) {
            panic!("input request with an absent channel: {raised:?}");
        }
    }
    let (ok, log) = session.finish();
    assert!(ok, "the session did not exit cleanly:\n{log}");
    assert!(
        !log.contains("PONG"),
        "no reply was sent, yet the session answered:\n{log}"
    );
    assert!(
        prepared_without_channel,
        "the session was never observed as prepared without a channel"
    );
    session.cleanup();
}
