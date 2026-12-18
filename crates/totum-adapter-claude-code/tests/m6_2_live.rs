//! Prove dal vivo di M6.2 con Claude Code reale
//! (`docs/plans/mvp-m6-2-claude-code-background-pty.md`, ADR-028).
//!
//! Escluse dalla CI: `#[ignore]` e la variabile `TOTUM_M6_2_LIVE=1`, solo
//! macOS. Configurazione di ADR-025 (opzione A): la configurazione predefinita
//! con l'autenticazione esistente, il plugin di Totum soltanto per la sessione
//! con `--plugin-dir`, una directory temporanea dedicata e pulizia per
//! `session_id`. `claude --bg` richiede la fiducia nella cartella e non ha un
//! terminale per chiederla: la prova la accorda con `expect` in una sessione
//! preventiva, come per L4 di M5, e la voce resta inerte dopo la cancellazione.
//!
//! BG-L1 consegna, BG-L2 prima decisione, BG-L3 sessione ferma. La prova
//! stabilisce anche che `--bg` usa il nome `totum-` e non `--session-id`, che
//! `Stop` è il segnale di attesa, che il sender terminato non uccide la
//! sessione e che il PID resta invariato.
#![cfg(any(target_os = "macos", target_os = "linux"))]

mod support;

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
    DiscoveryResult, Operation, OperationBody, OperationOutcome, RequestRaised, RequestResolution,
};

/// Descrizione fissa della richiesta di input.
const DESCRIPTION: &str = "Claude Code attende un input";
/// Testo del primo turno, concluso prima che `Stop` apra la richiesta.
const FIRST_PROMPT: &str = "Reply with the single word READY, then stop. Do not run tools.";
/// Testo della `reply` e del prompt locale di BG-L2.
const REPLY: &str = "Rispondi soltanto con la parola PONG";
/// Limite di ogni scenario: comprende la fiducia, il primo turno e la consegna.
const RUN_LIMIT: Duration = Duration::from_secs(300);
/// Finestra della conferma di consegna usata dal vivo.
const CONFIRM_MS: &str = "10000";

fn enabled() -> bool {
    cfg!(target_os = "macos") && std::env::var("TOTUM_M6_2_LIVE").as_deref() == Ok("1")
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").expect("HOME"))
}

fn claude_exe() -> PathBuf {
    if let Some(path) = std::env::var_os("TOTUM_M6_2_CLAUDE") {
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

fn claude_version(claude: &Path) -> String {
    let out = Command::new(claude)
        .arg("--version")
        .output()
        .expect("claude --version");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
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

/// La directory di prova resa fidata con `expect`, poi la sessione chiusa e
/// ripulita: `claude --bg` non ha un terminale per il cancello di fiducia.
fn trust_the_folder(claude: &Path, work: &Path, control: &Path) {
    let script = control.join("trust.exp");
    fs::write(&script, TRUST_SCRIPT).unwrap();
    let sid = new_session_id();
    let status = Command::new("/usr/bin/expect")
        .arg(&script)
        .arg(control)
        .arg(claude)
        .arg(work)
        .arg(&sid)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .status()
        .expect("spawn expect (trust)");
    assert!(status.success(), "the trust session failed: {status:?}");
    let claude_dir = home().join(".claude");
    if let Ok(report) = cleanup_session(&claude_dir, &sid) {
        eprintln!("trust cleanup removed: {:?}", report.removed);
    }
}

struct Background {
    tmp: TempDir,
    work: PathBuf,
    claude: PathBuf,
    /// L'identificativo corto con cui `claude logs|stop|rm|attach` trova la
    /// sessione.
    short: String,
    hub: Hub,
    attached: Vec<SessionId>,
    conversation: Option<String>,
    pid: Option<u32>,
}

impl Background {
    /// Adapter sugli hook, directory resa fidata e sessione avviata in
    /// background dall'avviatore con un primo turno.
    fn start(tag: &str) -> Self {
        let claude = claude_exe();
        eprintln!("claude version: {}", claude_version(&claude));
        let tmp = TempDir::new(tag);
        let work = tmp.subdir("work");
        let plugin = tmp.join("plugin");
        stage_plugin(&plugin);
        let control = tmp.subdir("ctl");
        trust_the_folder(&claude, &work, &control);
        let hook_socket = tmp.subdir("s").join("h.sock");
        let args: Vec<std::ffi::OsString> = vec![
            "--claude".into(),
            claude.clone().into(),
            "--observe-root".into(),
            work.clone().into(),
            "--hook-socket".into(),
            hook_socket.clone().into(),
            "--home".into(),
            home().into(),
            "--decision-timeout-ms".into(),
            "120000".into(),
            "--input-confirm-ms".into(),
            CONFIRM_MS.into(),
        ];
        let hub = Hub::start(&args);
        assert!(wait_path(&hook_socket, true, WAIT));
        // La variabile arriva soltanto al launcher: `claude --bg` affida la
        // sessione a un processo di sfondo con l'ambiente del proprio avvio,
        // quindi il percorso viaggia con il plugin (`totum-hook.socket`). La
        // directory di lavoro è quella di prova.
        let output = Command::new(env!("CARGO_BIN_EXE_totum-claude"))
            .current_dir(&work)
            .env(HOOK_SOCKET_ENV, &hook_socket)
            .arg("--background")
            .arg("--claude")
            .arg(&claude)
            .arg("--plugin-dir")
            .arg(&plugin)
            .arg("--")
            .args([
                "--model",
                "haiku",
                "--permission-mode",
                "default",
                "--setting-sources",
                "",
                "--strict-mcp-config",
                FIRST_PROMPT,
            ])
            .output()
            .expect("totum-claude --background");
        assert_eq!(
            output.status.code(),
            Some(0),
            "the launcher failed: {output:?}"
        );
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let fields: Vec<&str> = stdout.split('·').map(str::trim).collect();
        // La risposta dell'avviatore nomina la sessione `totum-<uuid>`.
        fields
            .iter()
            .find(|field| field.starts_with("totum-"))
            .unwrap_or_else(|| panic!("no backgrounded name in the launcher output: {stdout:?}"));
        let short = fields
            .iter()
            .find(|field| {
                !field.is_empty()
                    && !field.starts_with("totum-")
                    && field.chars().all(|c| c.is_ascii_hexdigit())
            })
            .unwrap_or_else(|| panic!("no short id in the launcher output: {stdout:?}"))
            .to_string();
        Self {
            tmp,
            work,
            claude,
            short,
            hub,
            attached: Vec::new(),
            conversation: None,
            pid: None,
        }
    }

    /// Discovery con collegamento delle sessioni nuove e aggiornamento del
    /// loro identificativo e PID.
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

    fn raised(&mut self, window: Duration) -> Option<RequestRaised> {
        self.hub.recv_matching(window, |m| match m {
            AdapterMessage::RequestRaised(r) if r.kind == RequestKind::Input => Some(r.clone()),
            _ => None,
        })
    }

    /// La richiesta di input che segue il `Stop` del primo turno.
    fn wait_raised(&mut self) -> RequestRaised {
        let started = Instant::now();
        loop {
            self.poll();
            if let Some(found) = self.raised(Duration::from_millis(300)) {
                assert_eq!(found.action.description, DESCRIPTION);
                return found;
            }
            assert!(
                started.elapsed() < RUN_LIMIT,
                "no input request within {RUN_LIMIT:?}"
            );
        }
    }

    fn reply(&mut self, raised: &RequestRaised, id: &str, text: &str) -> OperationId {
        let operation_id = OperationId::new(id).unwrap();
        self.hub.send(AdapterMessage::Operation(Operation {
            operation_id: operation_id.clone(),
            session_id: raised.session_id.clone(),
            expires_at_unix_ms: None,
            operation: OperationBody::Reply {
                request_id: raised.request_id.clone(),
                text: text.to_owned(),
            },
        }));
        operation_id
    }

    fn outcome(
        &mut self,
        operation_id: &OperationId,
        window: Duration,
    ) -> Result<OperationOutcome, String> {
        self.hub
            .recv_matching(window, |m| match m {
                AdapterMessage::OperationResult(r) if r.operation_id == *operation_id => {
                    Some(Ok(r.outcome.clone()))
                }
                AdapterMessage::OperationRejected(r) if r.operation_id == *operation_id => {
                    Some(Err(format!("{r:?}")))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("no operation outcome for {operation_id} within {window:?}"))
    }

    /// La chiusura locale di una richiesta, se arriva entro `window`.
    fn resolved(&mut self, window: Duration) -> Option<RequestResolution> {
        self.hub.recv_matching(window, |m| match m {
            AdapterMessage::RequestResolved(r) => Some(r.resolution),
            _ => None,
        })
    }

    /// `claude logs <id corto>`: il testo degli ultimi turni della sessione.
    fn logs(&self) -> String {
        let out = Command::new(&self.claude)
            .args(["logs", &self.short])
            .current_dir(&self.work)
            .output()
            .expect("claude logs");
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    }

    /// Quanti messaggi dell'utente nel transcript della sessione portano
    /// `text`: il conteggio esatto di ciò che è stato consegnato, indenne
    /// dalle ridisegnature della TUI che `claude logs` ripete.
    fn user_turns(&self, text: &str) -> usize {
        let Some(sid) = self.conversation.clone() else {
            return 0;
        };
        let projects = home().join(".claude").join("projects");
        let Ok(entries) = fs::read_dir(&projects) else {
            return 0;
        };
        let mut count = 0;
        for entry in entries.flatten() {
            let transcript = entry.path().join(format!("{sid}.jsonl"));
            let Ok(body) = fs::read_to_string(&transcript) else {
                continue;
            };
            count += body
                .lines()
                .filter(|line| line.contains("\"type\":\"user\"") && line.contains(text))
                .count();
        }
        count
    }

    fn cli(&self, args: &[&str]) {
        let status = Command::new(&self.claude)
            .args(args)
            .current_dir(&self.work)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .status()
            .expect("claude cli");
        assert!(status.success(), "claude {args:?} failed: {status:?}");
    }

    /// `claude attach <short id>` in un PTY della prova: invia il prompt
    /// locale appena la vista è pronta. Lo short id è sempre risolto; il nome
    /// può non esserlo nei primi secondi dopo l'avvio (osservato l'8 dicembre
    /// 2026).
    fn attach(&self, control: &Path) -> Child {
        let script = control.join("attach.exp");
        fs::write(&script, ATTACH_SCRIPT).unwrap();
        let log = control.join("attach.log");
        Command::new("/usr/bin/expect")
            .arg(&script)
            .arg(&log)
            .arg(&self.claude)
            .arg(&self.short)
            .arg(REPLY)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn expect (attach)")
    }

    /// Chiude la sessione e cancella soltanto i suoi file, per identificativo.
    fn cleanup(&mut self) {
        self.hub.shutdown();
        let _ = self.hub.wait_exit(Duration::from_secs(2));
        let _ = Command::new(&self.claude)
            .args(["stop", &self.short])
            .current_dir(&self.work)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = Command::new(&self.claude)
            .args(["rm", &self.short])
            .current_dir(&self.work)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let claude_dir = home().join(".claude");
        if let Some(conversation) = self.conversation.clone() {
            if let Ok(report) = cleanup_session(&claude_dir, &conversation) {
                eprintln!("cleanup removed: {:?}", report.removed);
            }
            assert_no_leftovers(&claude_dir, &conversation);
        }
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        // Un panico della prova non deve lasciare l'adapter vivo.
        let _ = self.hub.child.kill();
        let _ = self.hub.child.wait();
        let _ = &self.tmp;
    }
}

/// Script `expect` della fiducia: accetta il cancello per la sola cartella di
/// prova, chiude con `/exit` appena il terminale è pronto e riporta il PID
/// della sessione. Il testo del cancello è [da validare].
const TRUST_SCRIPT: &str = r#"
set timeout 90
set dir [lindex $argv 0]
set exe [lindex $argv 1]
set work [lindex $argv 2]
set sid [lindex $argv 3]
log_user 0
log_file -a "$dir/trust.log"

cd $work
spawn -noecho $exe --session-id $sid --model haiku --permission-mode default --setting-sources "" --strict-mcp-config --mcp-config {{"mcpServers":{}}}

# Le prime sequenze possono andare perse mentre la TUI sonda il terminale:
# la scelta affermativa del cancello di fiducia viene ripetuta per una finestra.
set trust_deadline 0
set timeout 1

while {1} {
    expect {
        -re {trust\?} {
            set trust_deadline [expr {[clock milliseconds] + 25000}]
        }
        -re {shortcuts|manual} {
            # Terminale pronto: il cancello è stato superato o non serve.
            sleep 1
            set timeout 30
            send "/exit\r"
            expect {
                eof { exit 0 }
                timeout { exit 5 }
            }
        }
        eof { exit 0 }
        timeout {}
    }
    if {[clock milliseconds] < $trust_deadline} {
        sleep 1
        send "\033\[B"
        sleep 0.5
        send "\r"
    }
}
"#;

/// Script `expect` della vista collegata di BG-L2: invia il prompt locale non
/// appena il terminale è pronto. Il pattern della schermata è [da validare].
const ATTACH_SCRIPT: &str = r#"
set timeout 90
set log [lindex $argv 0]
set exe [lindex $argv 1]
set target [lindex $argv 2]
set text [lindex $argv 3]
log_user 0
log_file -a $log

spawn -noecho $exe attach $target
set timeout 1
set sent 0

while {1} {
    expect {
        -re {shortcuts|manual|esc to} {
            if {!$sent} {
                set sent 1
                sleep 1
                send "$text\r"
            }
        }
        eof { exit 0 }
        timeout {}
    }
}
"#;

#[test]
#[ignore = "dal vivo: TOTUM_M6_2_LIVE=1, solo macOS, usa l'autenticazione esistente"]
fn m6_2_bg_l1_delivery() {
    if !enabled() {
        eprintln!("skipped: set TOTUM_M6_2_LIVE=1 on macOS");
        return;
    }
    let mut session = Background::start("m62-l1");
    let raised = session.wait_raised();
    eprintln!("requestRaised: {:?}", raised.action.description);
    // Il PID della sessione background prima della consegna.
    session.poll();
    let pid_before = session.pid.expect("session pid");
    let operation_id = session.reply(&raised, "live-m62-l1", REPLY);
    let outcome = session.outcome(&operation_id, Duration::from_secs(60));
    assert!(
        matches!(outcome, Ok(OperationOutcome::Succeeded { .. })),
        "{outcome:?}"
    );
    // Il turno consegnato è nel log della sessione.
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if session.logs().contains("PONG") {
            break;
        }
        thread::sleep(Duration::from_millis(500));
    }
    let logs = session.logs();
    assert!(logs.contains("PONG"), "no PONG in the session log:\n{logs}");
    // Il sender terminato non uccide la sessione: stesso PID.
    session.poll();
    assert_eq!(
        session.pid,
        Some(pid_before),
        "the background session must keep its pid"
    );
    session.cleanup();
}

#[test]
#[ignore = "dal vivo: TOTUM_M6_2_LIVE=1, solo macOS, usa l'autenticazione esistente"]
fn m6_2_bg_l2_first_decision() {
    if !enabled() {
        eprintln!("skipped: set TOTUM_M6_2_LIVE=1 on macOS");
        return;
    }
    let mut session = Background::start("m62-l2");
    let raised = session.wait_raised();
    let control = session.tmp.join("ctl");
    let mut view = session.attach(&control);
    // Il prompt locale arriva prima della `reply`: la richiesta si chiude.
    let resolution = session
        .resolved(Duration::from_secs(120))
        .expect("requestResolved after the local prompt");
    assert_eq!(resolution, RequestResolution::Applied);
    // La vista collegata si chiude; la sessione resta viva.
    let _ = view.kill();
    let _ = view.wait();
    // La `reply` successiva arriva tardi e non consegna nulla.
    let operation_id = session.reply(&raised, "live-m62-l2", REPLY);
    let outcome = session.outcome(&operation_id, Duration::from_secs(20));
    assert!(
        outcome.is_err(),
        "a late reply must be rejected: {outcome:?}"
    );
    // Un solo turno: il testo locale è arrivato una volta sola.
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline && session.user_turns(REPLY) == 0 {
        thread::sleep(Duration::from_millis(500));
    }
    thread::sleep(Duration::from_secs(5));
    let logs = session.logs();
    assert!(logs.contains("PONG"), "no PONG in the session log:\n{logs}");
    assert_eq!(
        session.user_turns(REPLY),
        1,
        "the text arrived twice:\n{logs}"
    );
    session.cleanup();
}

#[test]
#[ignore = "dal vivo: TOTUM_M6_2_LIVE=1, solo macOS, usa l'autenticazione esistente"]
fn m6_2_bg_l3_stopped_session() {
    if !enabled() {
        eprintln!("skipped: set TOTUM_M6_2_LIVE=1 on macOS");
        return;
    }
    let mut session = Background::start("m62-l3");
    let raised = session.wait_raised();
    // La sessione è ferma: il sender del resume non consegna.
    session.cli(&["stop", &session.short]);
    let operation_id = session.reply(&raised, "live-m62-l3", REPLY);
    let outcome = session.outcome(&operation_id, Duration::from_secs(30));
    match outcome {
        Ok(OperationOutcome::Failed { error }) => {
            assert_eq!(
                error.code,
                totum_contract::error::ErrorCode::TargetUnavailable
            );
        }
        // Osservato l'8 dicembre 2026: `claude stop` termina la sessione con
        // `SessionEnd`, che chiude la richiesta di input prima che la `reply`
        // arrivi; il rifiuto è quindi `alreadyResolved`, sempre prima
        // dell'invio e senza effetti.
        Err(rejection) => assert!(rejection.contains("AlreadyResolved"), "{rejection}"),
        other => panic!("atteso un rifiuto, trovato {other:?}"),
    }
    // Nessun effetto inventato: nessun nuovo evento per la sessione ferma.
    session.poll();
    assert!(
        session.raised(Duration::from_secs(2)).is_none(),
        "a stopped session must not raise another request"
    );
    let logs = session.logs();
    assert!(
        !logs.contains("PONG"),
        "a stopped session must not consume the text:\n{logs}"
    );
    assert_eq!(
        session.user_turns(REPLY),
        0,
        "a stopped session must not consume the text"
    );
    session.cleanup();
}
