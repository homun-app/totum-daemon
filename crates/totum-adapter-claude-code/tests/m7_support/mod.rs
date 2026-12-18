//! Banco del collaudo M7 (T01–T16): daemon residente, CLI `totum`,
//! adapter Claude Code e Claude Code reale, dentro una radice temporanea.
//!
//! Regole comuni alle prove dal vivo: `HOME` temporaneo, radice di stato
//! sotto di esso, progetto e plugin in `/tmp`, pulizia soltanto per
//! `session_id` e per la radice della prova. Le prove restano `#[ignore]`
//! e si attivano con `TOTUM_M7_LIVE=1`; i percorsi dei binari pubblici
//! arrivano da `TOTUM_M7_DAEMON`, `TOTUM_M7_CLI` e, se serve,
//! `TOTUM_M7_CLAUDE`.

#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::support::TempDir;

pub const ADAPTER: &str = env!("CARGO_BIN_EXE_totum-adapter-claude-code");
pub const HOOK: &str = env!("CARGO_BIN_EXE_totum-claude-hook");
pub const LAUNCHER: &str = env!("CARGO_BIN_EXE_totum-claude");
pub const HOOK_SOCKET_ENV: &str = "TOTUM_CLAUDE_HOOK_SOCKET";

pub const READY_WAIT: Duration = Duration::from_secs(30);
pub const RUN_LIMIT: Duration = Duration::from_secs(200);
pub const SESSION_WAIT: Duration = Duration::from_secs(90);

/// La matrice gira soltanto su macOS, con Claude Code reale e i binari
/// pubblici indicati dall'ambiente.
pub fn enabled() -> bool {
    cfg!(target_os = "macos") && std::env::var("TOTUM_M7_LIVE").as_deref() == Ok("1")
}

/// Messaggio unico per le prove saltate, così il collaudo dichiara il motivo.
pub fn skip() {
    eprintln!(
        "saltata: servono macOS e TOTUM_M7_LIVE=1, con TOTUM_M7_DAEMON e TOTUM_M7_CLI che \
         indicano i binari del repository pubblico e TOTUM_M7_CLAUDE facoltativo"
    );
}

pub fn real_home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").expect("HOME"))
}

fn user() -> String {
    std::env::var("USER").unwrap_or_else(|_| "tester".to_owned())
}

pub fn claude_exe() -> PathBuf {
    if let Some(path) = std::env::var_os("TOTUM_M7_CLAUDE") {
        return PathBuf::from(path);
    }
    let path = std::env::var_os("PATH").expect("PATH");
    std::env::split_paths(&path)
        .map(|dir| dir.join("claude"))
        .find(|candidate| candidate.is_file())
        .expect("claude nel PATH (oppure TOTUM_M7_CLAUDE)")
}

fn daemon_exe() -> PathBuf {
    let path = std::env::var_os("TOTUM_M7_DAEMON")
        .expect("TOTUM_M7_DAEMON deve indicare il binario totum-daemon");
    let path = PathBuf::from(path);
    assert!(
        path.is_file(),
        "TOTUM_M7_DAEMON non è un file: {}",
        path.display()
    );
    path
}

pub fn cli_exe() -> PathBuf {
    let path =
        std::env::var_os("TOTUM_M7_CLI").expect("TOTUM_M7_CLI deve indicare il binario totum");
    let path = PathBuf::from(path);
    assert!(
        path.is_file(),
        "TOTUM_M7_CLI non è un file: {}",
        path.display()
    );
    path
}

fn run_version(binary: &Path) -> String {
    Command::new(binary)
        .arg("--version")
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .unwrap_or_else(|_| "sconosciuta".to_owned())
}

/// Ambiente essenziale per i processi che non devono ereditare il profilo
/// dell'utente: `HOME` reale per l'autenticazione di Claude Code, `PATH`
/// ereditato, nessuna variabile Totum. Lo socket del gancio si aggiunge
/// dopo, perché `env_clear` azzera anche i valori già impostati.
fn clean_env(command: &mut Command, home: &Path) {
    command
        .env_clear()
        .env("HOME", home)
        .env(
            "PATH",
            std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
        )
        .env("USER", user())
        .env("LANG", "en_US.UTF-8")
        .env("TERM", "xterm-256color")
        .env("TERM_PROGRAM", "iTerm.app");
}

fn new_session_id() -> String {
    let out = Command::new("/usr/bin/uuidgen").output().expect("uuidgen");
    String::from_utf8(out.stdout)
        .expect("uuidgen UTF-8")
        .trim()
        .to_lowercase()
}

pub fn kill_term(pid: u32) {
    let _ = Command::new("/bin/kill")
        .arg("-TERM")
        .arg(pid.to_string())
        .status();
}

pub fn child_pids(pid: u32) -> Vec<u32> {
    Command::new("/usr/bin/pgrep")
        .arg("-P")
        .arg(pid.to_string())
        .output()
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|line| line.trim().parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

/// Il processo dell'adapter avviato dal daemon residente, riconosciuto dal
/// nome del comando e non dal solo ordine dei figli.
pub fn adapter_pid_of(daemon_pid: u32) -> Option<u32> {
    for pid in child_pids(daemon_pid) {
        let out = Command::new("/bin/ps")
            .args(["-o", "comm=", "-p", &pid.to_string()])
            .output()
            .ok()?;
        let comm = String::from_utf8_lossy(&out.stdout);
        if comm.contains("totum-adapter-claude-code") {
            return Some(pid);
        }
    }
    None
}

pub fn wait_until<F: FnMut() -> bool>(mut check: F, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if check() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(200));
    }
}

pub fn entries(dir: &Path) -> BTreeSet<String> {
    fs::read_dir(dir)
        .map(|read| {
            read.filter_map(|entry| entry.ok())
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

pub fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

/// Nessun residuo della sessione della prova nel profilo reale: transcript,
/// `session-env`, `todos`, `shell-snapshots` e `file-history` intestati
/// all'identificativo della conversazione, anche nelle sottodirectory che
/// `cleanup_session` non tocca.
fn assert_no_leftovers(claude_dir: &Path, conversation: &str) {
    let mut leftovers = Vec::new();
    if let Ok(entries) = fs::read_dir(claude_dir.join("projects")) {
        for entry in entries.flatten() {
            let candidate = entry.path().join(format!("{conversation}.jsonl"));
            if fs::symlink_metadata(&candidate).is_ok() {
                leftovers.push(candidate);
            }
        }
    }
    for dir in ["session-env", "todos", "shell-snapshots", "file-history"] {
        let candidate = claude_dir.join(dir).join(conversation);
        if fs::symlink_metadata(&candidate).is_ok() {
            leftovers.push(candidate);
        }
    }
    assert!(
        leftovers.is_empty(),
        "residui della sessione {conversation}: {leftovers:?}"
    );
}

// ---------------------------------------------------------------------------
// Plugin e fiducia del progetto
// ---------------------------------------------------------------------------

/// Copia il plugin della sessione come fanno le prove live di M4–M6: il
/// gancio è il binario compilato, lo socket arriva dal launcher.
fn stage_plugin(dest: &Path) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("plugin");
    for relative in [".claude-plugin/plugin.json", "hooks/hooks.json"] {
        let target = dest.join(relative);
        fs::create_dir_all(target.parent().expect("cartella del plugin")).unwrap();
        fs::copy(source.join(relative), &target)
            .unwrap_or_else(|error| panic!("copia di {relative}: {error}"));
    }
    let bin = dest.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let hook = bin.join("totum-claude-hook");
    fs::copy(HOOK, &hook).unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
}

const TRUST_SCRIPT: &str = r#"
set timeout 1
set dir [lindex $argv 0]
set exe [lindex $argv 1]
set work [lindex $argv 2]
set sid [lindex $argv 3]
log_user 0

cd $work
spawn -noecho $exe --session-id $sid --model haiku --permission-mode default --setting-sources "" --strict-mcp-config --mcp-config {{"mcpServers":{}}}

set deadline 0
while {1} {
    expect {
        -re {trust\?} { set deadline [expr {[clock milliseconds] + 25000}] }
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
    if {[clock milliseconds] < $deadline} {
        sleep 1
        send "\033\[B"
        sleep 0.5
        send "\r"
    }
}
"#;

/// Rende fidato il progetto della prova come farebbe l'utente al primo
/// avvio, poi elimina la sola sessione usata per la finestra di fiducia.
pub fn trust_the_folder(claude: &Path, work: &Path, control: &Path) {
    let script = control.join("trust.exp");
    fs::write(&script, TRUST_SCRIPT).unwrap();
    let sid = new_session_id();
    let mut command = Command::new("/usr/bin/expect");
    command
        .arg(&script)
        .arg(control)
        .arg(claude)
        .arg(work)
        .arg(&sid)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    clean_env(&mut command, &real_home());
    let status = command.status().expect("avvio expect per la fiducia");
    assert!(
        status.success(),
        "la sessione di fiducia è fallita: {status:?}"
    );
    let _ =
        totum_adapter_claude_code::live_test::cleanup_session(&real_home().join(".claude"), &sid);
}

// ---------------------------------------------------------------------------
// Daemon residente
// ---------------------------------------------------------------------------

struct Daemon {
    child: Child,
    lines: Arc<Mutex<Vec<String>>>,
    reader: Option<thread::JoinHandle<()>>,
}

impl Daemon {
    fn start(home: &Path) -> Daemon {
        let mut child = Command::new(daemon_exe())
            .env_clear()
            .env("HOME", home)
            .current_dir(home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("avvio di totum-daemon");
        let stderr = child.stderr.take().expect("stderr del daemon");
        let lines = Arc::new(Mutex::new(Vec::new()));
        let shared = Arc::clone(&lines);
        let (tx, rx) = mpsc::channel::<String>();
        let reader = thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                let Ok(text) = line else { break };
                shared.lock().unwrap().push(text.clone());
                let _ = tx.send(text);
            }
        });
        let deadline = Instant::now() + READY_WAIT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!(
                    "il daemon non è diventato pronto; stderr:\n{}",
                    lines.lock().unwrap().join("\n")
                );
            }
            match rx.recv_timeout(remaining) {
                Ok(line) if line.contains(" pronto:") => break,
                Ok(_) => {}
                Err(_) => panic!(
                    "il daemon è terminato prima della prontezza; stderr:\n{}",
                    lines.lock().unwrap().join("\n")
                ),
            }
        }
        Daemon {
            child,
            lines,
            reader: Some(reader),
        }
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }

    fn stop(mut self) {
        kill_term(self.child.id());
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() >= deadline => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break;
                }
                Ok(None) => thread::sleep(Duration::from_millis(50)),
                Err(_) => break,
            }
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

// ---------------------------------------------------------------------------
// Banco della prova
// ---------------------------------------------------------------------------

pub struct Harness {
    pub tmp: TempDir,
    pub home: PathBuf,
    pub project: PathBuf,
    pub plugin: PathBuf,
    pub sockets: PathBuf,
    pub ctl: PathBuf,
    pub claude: PathBuf,
    pub real_home: PathBuf,
    pub state_root: PathBuf,
    daemon: Option<Daemon>,
    before_entries: BTreeSet<String>,
    sessions: RefCell<Vec<String>>,
}

impl Harness {
    pub fn new(tag: &str) -> Harness {
        Self::build(tag, false).0
    }

    /// Banco con un `claude` fittizio davanti al vero, per T14: il wrapper
    /// registra gli argomenti e risponde a `--version` da un file.
    pub fn new_wrapped(tag: &str) -> (Harness, PathBuf) {
        let (harness, version_file) = Self::build(tag, true);
        (harness, version_file.expect("versione del wrapper"))
    }

    fn build(tag: &str, wrapped: bool) -> (Harness, Option<PathBuf>) {
        let claude_bin = claude_exe();
        eprintln!("totum-daemon: {}", run_version(&daemon_exe()));
        eprintln!("claude: {}", run_version(&claude_bin));
        let tmp = TempDir::new_in(Path::new("/tmp"), &format!("m7-{tag}"));
        let home = tmp.subdir("home");
        let project = tmp.subdir("project");
        let ctl = tmp.subdir("ctl");
        let sockets = tmp.subdir("s");
        let plugin = tmp.join("plugin");
        let real_home = real_home();
        let mut version_file = None;
        let mut claude = claude_bin.clone();
        if wrapped {
            let file = ctl.join("version.txt");
            fs::write(&file, "2.1.337 (Claude Code)\n").unwrap();
            let wrapper = ctl.join("claude");
            let script = format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$1\" in\n--version) cat '{}' ;;\n*) exec '{}' \"$@\" ;;\nesac\n",
                ctl.join("claude-argv.log").display(),
                file.display(),
                claude_bin.display()
            );
            fs::write(&wrapper, script).unwrap();
            fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
            claude = wrapper;
            version_file = Some(file);
        }
        stage_plugin(&plugin);
        trust_the_folder(&claude, &project, &ctl);
        let before_entries = entries(&real_home.join(".claude"));
        let state_root = home.join("Library/Application Support/Totum");
        let mut harness = Harness {
            tmp,
            home,
            project,
            plugin,
            sockets,
            ctl,
            claude,
            real_home,
            state_root,
            daemon: None,
            before_entries,
            sessions: RefCell::new(Vec::new()),
        };
        harness.bootstrap();
        (harness, version_file)
    }

    /// Prima esecuzione del daemon per creare identità e radice, poi le
    /// modifiche che richiedono il daemon fermo, poi il daemon operativo.
    fn bootstrap(&mut self) {
        self.start_daemon();
        self.stop_daemon();
        self.expect_cli(&strs(&["controllers", "local-test", "enable", "--confirm"]));
        let mut args = strs(&[
            "agents",
            "enable",
            "claude-code",
            "--program",
            ADAPTER,
            "--product",
            "claude-code",
            "--surface",
            "cli",
        ]);
        let adapter_arguments: [(&str, String); 5] = [
            ("--claude", self.claude.display().to_string()),
            ("--observe-root", self.project.display().to_string()),
            ("--hook-socket", self.hook_socket().display().to_string()),
            (
                "--channel-socket",
                self.channel_socket().display().to_string(),
            ),
            ("--home", self.real_home.display().to_string()),
        ];
        for (flag, value) in adapter_arguments {
            args.extend(strs(&["--arg", flag, "--arg", &value]));
        }
        args.extend(strs(&[
            "--arg",
            "--decision-timeout-ms",
            "--arg",
            "120000",
            "--arg",
            "--input-confirm-ms",
            "--arg",
            "10000",
            "--confirm",
        ]));
        self.expect_cli(&args);
        self.start_daemon();
        self.wait_adapter_ready(READY_WAIT);
    }

    pub fn hook_socket(&self) -> PathBuf {
        self.sockets.join("h.sock")
    }

    pub fn channel_socket(&self) -> PathBuf {
        self.sockets.join("c.sock")
    }

    pub fn cli(&self, args: &[String]) -> Output {
        Command::new(cli_exe())
            .env_clear()
            .env("HOME", &self.home)
            .current_dir(&self.home)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .expect("esecuzione di totum")
    }

    pub fn expect_cli(&self, args: &[String]) -> String {
        let out = self.cli(args);
        assert!(
            out.status.success(),
            "totum {} fallito: {:?}\nstdout: {}\nstderr: {}",
            args.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    pub fn start_daemon(&mut self) {
        assert!(self.daemon.is_none(), "il daemon è già in esecuzione");
        self.daemon = Some(Daemon::start(&self.home));
    }

    pub fn stop_daemon(&mut self) {
        if let Some(daemon) = self.daemon.take() {
            daemon.stop();
        }
    }

    pub fn restart_daemon(&mut self) {
        self.stop_daemon();
        self.start_daemon();
    }

    pub fn daemon_pid(&self) -> u32 {
        self.daemon
            .as_ref()
            .expect("il daemon è in esecuzione")
            .pid()
    }

    pub fn daemon_lines(&self) -> Vec<String> {
        self.daemon.as_ref().map(Daemon::lines).unwrap_or_default()
    }

    /// Attende che il daemon abbia avviato l'adapter dichiarato, leggendo
    /// `totum status`: `pronto` significa handshake e discovery riusciti.
    pub fn wait_adapter_ready(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            let out = self.cli(&strs(&["status"]));
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            if text.contains("Adapter claude-code: pronto") {
                return;
            }
            if Instant::now() >= deadline {
                panic!(
                    "l'adapter non è pronto entro {timeout:?}:\n{text}\ndaemon:\n{}",
                    self.daemon_lines().join("\n")
                );
            }
            thread::sleep(Duration::from_millis(300));
        }
    }

    /// La sessione preparata tramite il launcher Totum (plugin caricato).
    pub fn background(&self, prompt: &str) -> Conversation {
        let mut command = Command::new(LAUNCHER);
        command
            .current_dir(&self.project)
            .arg("--background")
            .arg("--claude")
            .arg(&self.claude)
            .arg("--plugin-dir")
            .arg(&self.plugin)
            .arg("--")
            .args([
                "--model",
                "haiku",
                "--permission-mode",
                "default",
                "--setting-sources",
                "",
                "--strict-mcp-config",
                prompt,
            ])
            .stdin(Stdio::null());
        clean_env(&mut command, &self.real_home);
        command.env(HOOK_SOCKET_ENV, self.hook_socket());
        let output = command.output().expect("avvio della sessione preparata");
        assert!(
            output.status.success(),
            "totum-claude --background fallito: {:?}\nstderr: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        parse_backgrounded(&String::from_utf8_lossy(&output.stdout))
    }

    /// La sessione osservata: `claude --bg` diretto, senza plugin.
    pub fn observed(&self, prompt: &str) -> Conversation {
        let name = format!("m7-obs-{}", new_session_id());
        let mut command = Command::new(&self.claude);
        command
            .current_dir(&self.project)
            .args([
                "--bg",
                "--name",
                &name,
                "--model",
                "haiku",
                "--permission-mode",
                "default",
                "--setting-sources",
                "",
                "--strict-mcp-config",
                prompt,
            ])
            .stdin(Stdio::null());
        clean_env(&mut command, &self.real_home);
        let output = command.output().expect("avvio della sessione osservata");
        assert!(
            output.status.success(),
            "claude --bg fallito: {:?}\nstderr: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        Conversation {
            name,
            short: parse_backgrounded(&String::from_utf8_lossy(&output.stdout)).short,
        }
    }

    /// La sessione interattiva con canale (percorso A), nel terminale
    /// fittizio di expect: stessa forma delle prove live di M6.1.
    ///
    /// `prompt` è il primo turno. `followup` è un secondo turno, inviato da
    /// [`Interactive::send_prompt`] quando la prova sa che l'hub ha collegato
    /// la sessione; vuoto quando il primo turno basta. Da M7-C1 una
    /// `PermissionRequest` arrivata prima della discovery che elenca
    /// l'esecuzione non ricade più sul dialogo di Claude Code: l'adapter la
    /// trattiene fino al collegamento, quindi il primo turno può chiedere
    /// subito un'approvazione.
    pub fn interactive(&self, prompt: &str, followup: &str) -> Interactive {
        let script = self.ctl.join("interactive.exp");
        if !script.exists() {
            fs::write(&script, INTERACTIVE_SCRIPT).unwrap();
        }
        let mut command = Command::new("/usr/bin/expect");
        command
            .arg(&script)
            .arg(&self.ctl)
            .arg(LAUNCHER)
            .arg(&self.claude)
            .arg(self.channel_socket())
            .arg(&self.plugin)
            .arg(&self.project)
            .arg(prompt)
            .arg(followup)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        clean_env(&mut command, &self.real_home);
        command.env(HOOK_SOCKET_ENV, self.hook_socket());
        let child = command
            .spawn()
            .expect("avvio expect per la sessione interattiva");
        Interactive {
            child,
            ctl: self.ctl.clone(),
        }
    }

    pub fn stop_conversation(&self, short: &str) {
        for verb in ["stop", "rm"] {
            let mut command = Command::new(&self.claude);
            command
                .args([verb, short])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            clean_env(&mut command, &self.real_home);
            let _ = command.status();
        }
    }

    pub fn cleanup_transcript(&self, conversation_id: &str) {
        let _ = totum_adapter_claude_code::live_test::cleanup_session(
            &self.real_home.join(".claude"),
            conversation_id,
        );
        // `cleanup_session` non tocca le directory per sessione: una sessione
        // forkata può lasciarne una vuota. Si rimuove soltanto se è vuota.
        for dir in ["session-env", "todos", "shell-snapshots", "file-history"] {
            let candidate = self
                .real_home
                .join(".claude")
                .join(dir)
                .join(conversation_id);
            let _ = fs::remove_dir(candidate);
        }
    }

    /// Registra la conversazione della prova perché `finish` ne verifichi
    /// l'assenza di residui nel profilo reale.
    pub fn note_session(&self, session: &str) {
        self.note_conversation(&cc_id(session));
    }

    pub fn note_conversation(&self, conversation: &str) {
        if !conversation.is_empty() {
            self.sessions.borrow_mut().push(conversation.to_owned());
        }
    }

    pub fn user_turns(&self, conversation_id: &str, text: &str) -> usize {
        let projects = self.real_home.join(".claude").join("projects");
        let mut count = 0;
        if let Ok(read) = fs::read_dir(&projects) {
            for entry in read.flatten() {
                let file = entry.path().join(format!("{conversation_id}.jsonl"));
                if let Ok(body) = fs::read_to_string(&file) {
                    count += body
                        .lines()
                        .filter(|line| line.contains("\"type\":\"user\"") && line.contains(text))
                        .count();
                }
            }
        }
        count
    }

    pub fn transcript_contains(&self, conversation_id: &str, needle: &str) -> bool {
        let projects = self.real_home.join(".claude").join("projects");
        fs::read_dir(&projects)
            .map(|read| {
                read.flatten().any(|entry| {
                    fs::read_to_string(entry.path().join(format!("{conversation_id}.jsonl")))
                        .map(|body| body.contains(needle))
                        .unwrap_or(false)
                })
            })
            .unwrap_or(false)
    }

    /// Directory dei transcript del solo progetto della prova nel profilo
    /// reale: Claude Code codifica il percorso sostituendo `/` con `-`.
    pub fn project_transcripts(&self) -> PathBuf {
        let project = fs::canonicalize(&self.project).unwrap_or_else(|_| self.project.clone());
        let dashed = format!(
            "-{}",
            project
                .to_string_lossy()
                .trim_start_matches('/')
                .replace('/', "-")
        );
        self.real_home.join(".claude").join("projects").join(dashed)
    }

    /// Identificativi delle conversazioni Claude del progetto della prova.
    pub fn conversation_ids(&self) -> Vec<String> {
        fs::read_dir(self.project_transcripts())
            .map(|read| {
                read.flatten()
                    .filter_map(|entry| {
                        let path = entry.path();
                        (path.extension().and_then(|ext| ext.to_str()) == Some("jsonl"))
                            .then(|| {
                                path.file_stem()
                                    .map(|stem| stem.to_string_lossy().into_owned())
                            })
                            .flatten()
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn project_transcript_contains(&self, needle: &str) -> bool {
        fs::read_dir(self.project_transcripts())
            .map(|read| {
                read.flatten().any(|entry| {
                    let path = entry.path();
                    path.extension().and_then(|ext| ext.to_str()) == Some("jsonl")
                        && fs::read_to_string(&path)
                            .map(|body| body.contains(needle))
                            .unwrap_or(false)
                })
            })
            .unwrap_or(false)
    }

    pub fn journal(&self) -> Vec<u8> {
        fs::read(self.state_root.join("journal.redb")).expect("journal.redb nella radice")
    }

    pub fn logs(&self) -> Vec<(PathBuf, Vec<u8>)> {
        fs::read_dir(&self.state_root)
            .map(|read| {
                read.flatten()
                    .filter(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .starts_with("daemon.log")
                    })
                    .filter_map(|entry| {
                        fs::read(entry.path())
                            .ok()
                            .map(|bytes| (entry.path(), bytes))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Ferma il daemon e verifica che nella `~/.claude` reale non sia
    /// comparso o sparito nulla: la prova scrive soltanto nella propria
    /// radice e cancella per `session_id`.
    pub fn finish(mut self) {
        self.stop_daemon();
        // Il daemon interno di Claude Code crea e rimuove i propri file di
        // servizio a ogni uso: non sono dati della prova e non entrano nel
        // confronto delle voci.
        let service = ["daemon.lock", "daemon.status.json"];
        let claude_dir = self.real_home.join(".claude");
        let filtered = |set: BTreeSet<String>| {
            set.into_iter()
                .filter(|entry| !service.contains(&entry.as_str()))
                .collect::<BTreeSet<String>>()
        };
        let before = filtered(self.before_entries.clone());
        let after = filtered(entries(&claude_dir));
        assert_eq!(
            before, after,
            "la ~/.claude reale è cambiata: prima {:?}, dopo {:?}",
            self.before_entries, after
        );
        for conversation in self.sessions.borrow().iter() {
            assert_no_leftovers(&claude_dir, conversation);
        }
    }
}

/// Anche una prova che va in panico ferma il daemon e rimuove i transcript
/// del solo progetto della prova: nessun processo orfano e nessun residuo.
impl Drop for Harness {
    fn drop(&mut self) {
        self.stop_daemon();
        for id in self.conversation_ids() {
            self.cleanup_transcript(&id);
        }
        // Rimuove la directory del progetto solo se è rimasta vuota.
        let _ = fs::remove_dir(self.project_transcripts());
    }
}

fn strs(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

// ---------------------------------------------------------------------------
// Conversazioni e terminale interattivo
// ---------------------------------------------------------------------------

pub struct Conversation {
    pub name: String,
    pub short: String,
}

pub fn parse_backgrounded(stdout: &str) -> Conversation {
    let fields: Vec<&str> = stdout.split('·').map(str::trim).collect();
    let name = fields
        .iter()
        .find(|field| field.contains('-') && !field.chars().all(|c| c.is_ascii_hexdigit()))
        .map(|field| (*field).to_owned())
        .unwrap_or_default();
    let short = fields
        .iter()
        .find(|field| !field.is_empty() && field.chars().all(|c| c.is_ascii_hexdigit()))
        .map(|field| (*field).to_owned())
        .unwrap_or_default();
    assert!(
        !short.is_empty(),
        "identificativo breve assente nell'uscita del launcher: {stdout:?}"
    );
    Conversation { name, short }
}

const INTERACTIVE_SCRIPT: &str = r#"
set timeout 90
set dir [lindex $argv 0]
set launcher [lindex $argv 1]
set claude [lindex $argv 2]
set channel [lindex $argv 3]
set plugin [lindex $argv 4]
set work [lindex $argv 5]
set prompt [lindex $argv 6]
set after [lindex $argv 7]
log_user 0
log_file -a "$dir/terminal.log"

proc write_once {path value} {
    if {![file exists $path]} {
        set f [open $path w]
        puts $f $value
        close $f
    }
}

cd $work
spawn -noecho $launcher --claude $claude --channel-socket $channel --plugin-dir $plugin -- --model haiku --permission-mode default --setting-sources "" --strict-mcp-config

# La TUI interpone sequenze di cursore fra le parole: i pattern corrispondono
# soltanto a singoli token contigui.
#
# Fase 1: superare fiducia e cancello dei canali, poi il primo turno. Il testo
# del prompt e l'invio viaggiano in due scritture separate: in un unico blocco
# la TUI con l'incolla fra parentesi li tratta come testo incollato e il
# ritorno a capo finale non sottomette il messaggio.
set trust_deadline 0
set woke 0
set blur_at 0
set blurred 0
set timeout 1

while {!$woke} {
    expect {
        -re {trust\?} {
            set trust_deadline [expr {[clock milliseconds] + 25000}]
        }
        -re {dangerously|acknowledge} {
            set trust_deadline 0
            sleep 0.3
            send "\r"
        }
        -re {shortcuts|manual} {
            sleep 2
            send "$prompt"
            sleep 0.5
            send "\r"
            set woke 1
            set blur_at [expr {[clock milliseconds] + 25000}]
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
}

# Fase 2: il secondo turno a richiesta della prova, il dialogo di
# approvazione, la decisione locale a richiesta della prova, l'uscita e
# l'allontanamento simulato. Il footer non partecipa più ai pattern, così i
# ridisegni non nascondono il dialogo.
while {1} {
    if {[file exists "$dir/go-prompt"] && ![file exists "$dir/prompt-sent"]} {
        write_once "$dir/prompt-sent" "1"
        sleep 1
        send "$after"
        sleep 0.5
        send "\r"
        set blur_at [expr {[clock milliseconds] + 25000}]
    }
    if {[file exists "$dir/go-local"] && [file exists "$dir/dialog-shown"] && ![file exists "$dir/local-answered"]} {
        write_once "$dir/local-answered" "1"
        send "\033"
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
        -re {proceed\?} {
            write_once "$dir/dialog-shown" "1"
        }
        -re {dangerously|acknowledge} {
            sleep 0.3
            send "\r"
        }
        timeout {}
        eof { exit 0 }
    }
    if {!$blurred && $blur_at > 0 && [clock milliseconds] >= $blur_at} {
        set blurred 1
        sleep 3
        send "\033\[O"
    }
}
"#;

pub struct Interactive {
    child: Child,
    ctl: PathBuf,
}

impl Interactive {
    /// Invia il turno che richiede l'approvazione: va chiesto soltanto dopo
    /// che la sessione è comparsa nello stream, cioè dopo il collegamento.
    pub fn send_prompt(&self) {
        fs::write(self.ctl.join("go-prompt"), "1").unwrap();
    }

    pub fn wait_dialog(&self, timeout: Duration) -> bool {
        let marker = self.ctl.join("dialog-shown");
        wait_until(|| marker.exists(), timeout)
    }

    /// Decide nel terminale come farebbe l'utente: Esc sul dialogo.
    pub fn allow_local(&self) {
        fs::write(self.ctl.join("go-local"), "1").unwrap();
    }

    pub fn local_answered(&self) -> bool {
        self.ctl.join("local-answered").exists()
    }

    pub fn tail(&self) -> String {
        let body = fs::read_to_string(self.ctl.join("terminal.log")).unwrap_or_default();
        let tail: String = body.chars().rev().take(4000).collect();
        tail.chars().rev().collect()
    }

    pub fn exit(mut self) {
        let _ = fs::write(self.ctl.join("go-exit"), "1");
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() >= deadline => break,
                Ok(None) => thread::sleep(Duration::from_millis(100)),
                Err(_) => return,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Interactive {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ---------------------------------------------------------------------------
// Stream di `totum watch --json`
// ---------------------------------------------------------------------------

pub struct Watcher {
    child: Child,
    rx: Receiver<Value>,
    seen: Vec<Value>,
}

impl Watcher {
    pub fn start(home: &Path) -> Watcher {
        let mut child = Command::new(cli_exe())
            .env_clear()
            .env("HOME", home)
            .current_dir(home)
            .args(["watch", "--json"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("avvio di totum watch");
        let stdout = child.stdout.take().expect("stdout di totum watch");
        let (tx, rx) = mpsc::channel::<Value>();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(text) = line else { break };
                if text.trim().is_empty() {
                    continue;
                }
                let Ok(value) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if tx.send(value).is_err() {
                    return;
                }
            }
        });
        Watcher {
            child,
            rx,
            seen: Vec::new(),
        }
    }

    /// Il primo documento che soddisfa il predicato, fra quelli già letti e
    /// quelli che arrivano entro il limite.
    pub fn wait_doc<F>(&mut self, predicate: F, timeout: Duration) -> Value
    where
        F: FnMut(&Value) -> bool,
    {
        self.wait_new_doc(predicate, 0, timeout)
    }

    /// Posizione corrente dello stream, dopo aver raccolto i documenti già
    /// arrivati: `wait_new_doc` ignora tutto ciò che la precede.
    pub fn mark(&mut self) -> usize {
        while let Ok(value) = self.rx.try_recv() {
            self.seen.push(value);
        }
        self.seen.len()
    }

    /// Il primo documento arrivato dopo `mark` che soddisfa il predicato:
    /// distingue una vista aggiornata da una ripetizione già letta.
    pub fn wait_new_doc<F>(&mut self, mut predicate: F, mark: usize, timeout: Duration) -> Value
    where
        F: FnMut(&Value) -> bool,
    {
        for value in self.seen.clone().into_iter().skip(mark) {
            for document in documents(&value) {
                if predicate(&document) {
                    return document;
                }
            }
        }
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                panic!(
                    "nessun documento corrispondente entro {timeout:?}; visti:\n{}",
                    self.describe()
                );
            }
            match self.rx.recv_timeout(remaining) {
                Ok(value) => {
                    self.seen.push(value.clone());
                    for document in documents(&value) {
                        if predicate(&document) {
                            return document;
                        }
                    }
                }
                Err(_) => panic!(
                    "nessun documento corrispondente entro {timeout:?}; visti:\n{}",
                    self.describe()
                ),
            }
        }
    }

    pub fn seen_documents(&self) -> Vec<Value> {
        self.seen.iter().flat_map(documents).collect()
    }

    fn describe(&self) -> String {
        self.seen_documents()
            .iter()
            .map(|document| serde_json::to_string(document).unwrap_or_else(|_| "?".to_owned()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Gli eventi di uno scambio: lo snapshot li porta in `events`, la consegna
/// singola in `message`.
pub fn documents(value: &Value) -> Vec<Value> {
    match value["type"].as_str() {
        Some("streamSnapshot") => value["events"].as_array().cloned().unwrap_or_default(),
        Some("streamDelivery") => value["message"]
            .as_object()
            .map(|_| vec![value["message"].clone()])
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

pub fn is_session(document: &Value) -> bool {
    document["type"].as_str() == Some("sessionUpdate")
}

pub fn is_request(document: &Value) -> bool {
    document["type"].as_str() == Some("requestUpdate")
}

pub fn session_id(document: &Value) -> &str {
    document["session"]["sessionId"].as_str().unwrap_or("")
}

pub fn session_state(document: &Value) -> &str {
    document["session"]["state"].as_str().unwrap_or("")
}

pub fn session_mode(document: &Value) -> &str {
    document["session"]["mode"].as_str().unwrap_or("")
}

/// Il riferimento opaco alla conversazione della vista (C3): vuoto quando la
/// vista non lo porta, come per i documenti journalati prima di AD-038.
pub fn session_conversation(document: &Value) -> &str {
    document["session"]["conversation"]["conversationId"]
        .as_str()
        .unwrap_or("")
}

/// Il riferimento opaco all'esecuzione della vista (C3).
pub fn session_execution(document: &Value) -> &str {
    document["session"]["execution"]["executionId"]
        .as_str()
        .unwrap_or("")
}

/// Il PID dentro `executionId` nella forma dell'adapter Claude Code
/// (`<pid>:<avvio>`); il contratto non impone né verifica quella forma.
pub fn execution_pid(execution: &str) -> Option<u32> {
    execution.split(':').next()?.parse().ok()
}

/// Una capability dichiarata dalla vista.
pub fn has_capability(document: &Value, capability: &str) -> bool {
    document["session"]["capabilities"]
        .as_array()
        .map(|list| list.iter().any(|entry| entry.as_str() == Some(capability)))
        .unwrap_or(false)
}

pub fn request_id(document: &Value) -> &str {
    document["request"]["requestId"].as_str().unwrap_or("")
}

/// La sessione di una richiesta vive nel descrittore, non nell'involucro.
pub fn request_session(document: &Value) -> &str {
    document["request"]["sessionId"].as_str().unwrap_or("")
}

pub fn request_kind(document: &Value) -> &str {
    document["request"]["kind"].as_str().unwrap_or("")
}

pub fn request_state(document: &Value) -> &str {
    document["state"].as_str().unwrap_or("")
}

/// La conversazione del runtime dentro l'identificativo di sessione
/// `cc:<conversazione>:<pid>:<avvio>`.
pub fn cc_id(session: &str) -> String {
    session.split(':').nth(1).unwrap_or_default().to_owned()
}

pub fn has_unavailable(document: &Value, capability: &str, reason: &str) -> bool {
    document["session"]["unavailableCapabilities"]
        .as_array()
        .map(|list| {
            list.iter()
                .any(|entry| entry["capability"] == capability && entry["reason"] == reason)
        })
        .unwrap_or(false)
}
