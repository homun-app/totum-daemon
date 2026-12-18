//! Attrezzatura condivisa delle prove di M4: directory temporanee brevi, un
//! `claude` finto, un hub simulato della superficie C e l'invocazione
//! dell'hook reale. Non tocca mai `~/.claude`.

#![allow(dead_code)]

use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use totum_contract::envelope::{ApiSurface, Envelope};
use totum_contract::frame::{read_frame, write_frame};
use totum_contract::ids::{DiscoveryId, MessageId, SessionId};
use totum_contract::message::{AdapterMessage, Body, Message};
use totum_contract::surface_c::{
    AdapterHello, Attach, Detach, Discover, DiscoveryResult, Ping, SessionEvent, Shutdown,
    ShutdownReason, negotiate_adapter_handshake,
};
use totum_contract::version::{ADAPTER_SUPPORTED_RANGE, ADAPTER_SURFACE_VERSION};

pub const ADAPTER: &str = env!("CARGO_BIN_EXE_totum-adapter-claude-code");
pub const HOOK: &str = env!("CARGO_BIN_EXE_totum-claude-hook");
pub const HOOK_SOCKET_ENV: &str = "TOTUM_CLAUDE_HOOK_SOCKET";

/// Attesa massima di un messaggio atteso: generosa per i runner della CI.
pub const WAIT: Duration = Duration::from_secs(5);
/// Finestra in cui un messaggio **non** deve arrivare.
pub const QUIET: Duration = Duration::from_millis(700);

static COUNTER: AtomicU64 = AtomicU64::new(0);
/// Nonce delle barriere `ping`/`pong`, lontani da quelli usati dalle prove.
static NEXT_NONCE: AtomicU64 = AtomicU64::new(1 << 40);

/// Directory temporanea con percorso breve (il percorso di un socket Unix ha
/// un limite di circa 104 byte su macOS), permessi 0700, canonicalizzata.
/// Creata e rimossa soltanto dalla prova.
pub struct TempDir {
    pub path: PathBuf,
}

impl TempDir {
    pub fn new(tag: &str) -> Self {
        Self::new_in(&std::env::temp_dir(), tag)
    }

    /// Radice esplicita: il banco M7 la sceglie `/tmp`, perché su macOS
    /// `TMPDIR` vive sotto `/var/folders` e il percorso di `admin.sock`
    /// supererebbe il limite di `sun_path`.
    pub fn new_in(base: &Path, tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let raw = base.join(format!("tm4-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&raw);
        fs::create_dir_all(&raw).expect("create temp dir");
        fs::set_permissions(&raw, fs::Permissions::from_mode(0o700)).expect("chmod temp dir");
        let path = raw.canonicalize().expect("canonicalize temp dir");
        Self { path }
    }

    pub fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    /// Crea una sottodirectory 0700 e la restituisce canonicalizzata.
    pub fn subdir(&self, name: &str) -> PathBuf {
        let dir = self.path.join(name);
        fs::create_dir_all(&dir).expect("create subdir");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("chmod subdir");
        dir.canonicalize().expect("canonicalize subdir")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // `TOTUM_KEEP_TEMP=1` conserva la radice per la diagnosi dal vivo.
        if std::env::var_os("TOTUM_KEEP_TEMP").is_some_and(|value| value == "1") {
            return;
        }
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// `claude` finto: registra i propri argomenti, risponde a `--version`, avvia
/// una sessione background per `--bg` (M6.2), consegna o rifiuta il testo per
/// `--resume` (M6.2) e, per `agents`, stampa il contenuto di `agents.json`
/// oppure fallisce se esiste il file `fail`. Usa solo `/bin/sh`, perché
/// l'adapter passa ai figli un ambiente costruito.
pub struct FakeClaude {
    pub dir: PathBuf,
    pub exe: PathBuf,
}

impl FakeClaude {
    pub fn new(dir: &Path) -> Self {
        let exe = dir.join("claude");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{dir}/argv.log'\n\
             case \"$1\" in\n\
             --version) echo '2.1.332 (Claude Code)'; exit 0 ;;\n\
             --bg)\n\
             \x20 if [ -e '{dir}/bg-fail' ]; then\n\
             \x20   echo 'Workspace not trusted. Run claude in this directory once.' >&2; exit 3\n\
             \x20 fi\n\
             \x20 name=''\n\
             \x20 shift\n\
             \x20 while [ $# -gt 0 ]; do\n\
             \x20   if [ \"$1\" = '--name' ] && [ $# -gt 1 ]; then name=\"$2\"; shift; fi\n\
             \x20   shift\n\
             \x20 done\n\
             \x20 echo \"backgrounded · b0620000 · $name\"\n\
             \x20 ;;\n\
             --resume)\n\
             \x20 {{\n\
             \x20   echo \"cwd=$PWD\"\n\
             \x20   if [ -t 0 ]; then echo 'tty=yes'; else echo 'tty=no'; fi\n\
             \x20   echo \"pid=$$\"\n\
             \x20   for arg in \"$@\"; do echo \"arg=$arg\"; done\n\
             \x20 }} >> '{dir}/resume.log'\n\
             \x20 mode='deliver'\n\
             \x20 if [ -e '{dir}/resume.mode' ]; then mode=$(cat '{dir}/resume.mode'); fi\n\
             \x20 case \"$mode\" in\n\
             \x20 refuse) echo 'Error: the background session is not available' >&2; exit 1 ;;\n\
             \x20 silent) exec sleep 300 ;;\n\
             \x20 *) echo 'Sending your prompt to the background session (b0620000)…'\n\
             \x20    echo 'Sent your prompt to the background session (b0620000); opening it…'\n\
             \x20    exec sleep 300 ;;\n\
             \x20 esac\n\
             \x20 ;;\n\
             esac\n\
             if [ -f '{dir}/fail' ]; then echo 'boom' >&2; exit 1; fi\n\
             cat '{dir}/agents.json'\n",
            dir = dir.display()
        );
        fs::write(&exe, script).expect("write fake claude");
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).expect("chmod fake claude");
        let fake = Self {
            dir: dir.to_path_buf(),
            exe,
        };
        fake.set_agents(&json!([]));
        fake
    }

    pub fn set_agents(&self, agents: &Value) {
        fs::write(self.dir.join("agents.json"), agents.to_string()).expect("write agents.json");
    }

    pub fn set_failing(&self, failing: bool) {
        let marker = self.dir.join("fail");
        if failing {
            fs::write(marker, "").expect("write fail marker");
        } else {
            let _ = fs::remove_file(marker);
        }
    }

    /// L'esito di `--bg` quando la cartella non è fidata: uscita 3.
    pub fn set_bg_failing(&self, failing: bool) {
        let marker = self.dir.join("bg-fail");
        if failing {
            fs::write(marker, "").expect("write bg-fail marker");
        } else {
            let _ = fs::remove_file(marker);
        }
    }

    /// Comportamento di `--resume`: `deliver` (predefinito) stampa le righe di
    /// consegna e resta una vista collegata; `refuse` esce 1 senza consegnare;
    /// `silent` non stampa nulla e resta viva.
    pub fn set_resume_mode(&self, mode: Option<&str>) {
        let marker = self.dir.join("resume.mode");
        match mode {
            Some(mode) => fs::write(marker, mode).expect("write resume.mode"),
            None => {
                let _ = fs::remove_file(marker);
            }
        }
    }

    pub fn argv_log(&self) -> String {
        fs::read_to_string(self.dir.join("argv.log")).unwrap_or_default()
    }

    /// Le invocazioni `--resume`: righe `cwd=`, `tty=`, `pid=` e `arg=`, una
    /// sequenza per sender.
    pub fn resume_log(&self) -> String {
        fs::read_to_string(self.dir.join("resume.log")).unwrap_or_default()
    }
}

/// Voce di `claude agents --json` con `kind` e `name` espliciti (M6.2).
pub fn agent_with(
    session: &str,
    pid: u32,
    started_at: u64,
    cwd: &Path,
    kind: &str,
    name: &str,
    status: Option<&str>,
) -> Value {
    let mut entry = json!({
        "pid": pid,
        "cwd": cwd.display().to_string(),
        "kind": kind,
        "startedAt": started_at,
        "sessionId": session,
        "name": name,
    });
    if let Some(status) = status {
        entry["status"] = json!(status);
    }
    entry
}

/// Voce di `claude agents --json` come osservata su Claude Code 2.1.332.
pub fn agent(session: &str, pid: u32, started_at: u64, cwd: &Path, status: Option<&str>) -> Value {
    agent_with(
        session,
        pid,
        started_at,
        cwd,
        "interactive",
        "probe",
        status,
    )
}

/// Identificatore Totum atteso per un'esecuzione (specifica, «Identità»).
pub fn totum_session(session: &str, pid: u32, started_at: u64) -> SessionId {
    SessionId::new(format!("cc:{session}:{pid}:{started_at}")).expect("valid session id")
}

/// Ambiente di prova completo: radice osservata, socket e `claude` finto.
pub struct Fixture {
    pub tmp: TempDir,
    pub root: PathBuf,
    pub socket: PathBuf,
    pub claude: FakeClaude,
}

impl Fixture {
    pub fn new(tag: &str) -> Self {
        let tmp = TempDir::new(tag);
        let root = tmp.subdir("root");
        let sock_dir = tmp.subdir("s");
        let socket = sock_dir.join("h.sock");
        let bin = tmp.subdir("bin");
        let claude = FakeClaude::new(&bin);
        Self {
            tmp,
            root,
            socket,
            claude,
        }
    }

    pub fn args(&self) -> Vec<OsString> {
        vec![
            "--claude".into(),
            self.claude.exe.clone().into(),
            "--observe-root".into(),
            self.root.clone().into(),
            "--hook-socket".into(),
            self.socket.clone().into(),
        ]
    }

    pub fn start(&self) -> Hub {
        Hub::start(&self.args())
    }
}

/// Hub simulato: avvia l'adapter, completa l'handshake e scambia messaggi
/// della superficie C con la cornice del contratto.
pub struct Hub {
    pub child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Result<AdapterMessage, String>>,
    pending: Vec<AdapterMessage>,
    next_id: u64,
    pub hello: AdapterHello,
}

impl Hub {
    pub fn spawn(args: &[OsString]) -> Child {
        Command::new(ADAPTER)
            .args(args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn adapter")
    }

    pub fn start(args: &[OsString]) -> Self {
        let mut child = Self::spawn(args);
        let stdin = child.stdin.take().expect("adapter stdin");
        let mut stdout = child.stdout.take().expect("adapter stdout");
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            loop {
                let item = match read_frame(&mut stdout) {
                    Ok(bytes) => match totum_contract::decode(&bytes) {
                        Ok(Message {
                            body: Body::Adapter(message),
                            ..
                        }) => Ok(message),
                        Ok(other) => Err(format!("non-adapter message: {other:?}")),
                        Err(error) => Err(format!("decode error: {error:?}")),
                    },
                    Err(error) => Err(format!("frame error: {error:?}")),
                };
                let stop = item.is_err();
                if tx.send(item).is_err() || stop {
                    break;
                }
            }
        });
        let mut hub = Self {
            child,
            stdin: Some(stdin),
            rx,
            pending: Vec::new(),
            next_id: 0,
            hello: placeholder_hello(),
        };
        let hello = match hub.recv_raw(WAIT) {
            Some(AdapterMessage::AdapterHello(hello)) => hello,
            other => panic!("expected adapterHello, got {other:?}"),
        };
        let reply = negotiate_adapter_handshake(&hello, ADAPTER_SUPPORTED_RANGE)
            .expect("hub negotiates the adapter hello");
        hub.hello = hello;
        hub.send(AdapterMessage::HubHello(reply));
        hub
    }

    pub fn send(&mut self, body: AdapterMessage) {
        self.next_id += 1;
        let message = Message {
            envelope: Envelope::new(
                ApiSurface::Adapter,
                ADAPTER_SURFACE_VERSION,
                MessageId::new(format!("hub-{}", self.next_id)).expect("message id"),
                body.message_type(),
            ),
            body: Body::Adapter(body),
        };
        let document = totum_contract::encode(&message).expect("encode hub message");
        let stdin = self.stdin.as_mut().expect("adapter stdin open");
        write_frame(stdin, document.as_bytes()).expect("write frame to adapter");
        stdin.flush().expect("flush adapter stdin");
    }

    fn recv_raw(&mut self, timeout: Duration) -> Option<AdapterMessage> {
        match self.rx.recv_timeout(timeout) {
            Ok(Ok(message)) => Some(message),
            Ok(Err(error)) => panic!("adapter stream failed: {error}"),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => None,
        }
    }

    /// Prossimo messaggio che soddisfa `select`; gli altri restano in coda.
    pub fn recv_matching<T>(
        &mut self,
        timeout: Duration,
        mut select: impl FnMut(&AdapterMessage) -> Option<T>,
    ) -> Option<T> {
        if let Some(index) = self.pending.iter().position(|m| select(m).is_some()) {
            let message = self.pending.remove(index);
            return select(&message);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            let message = self.recv_raw(left)?;
            if let Some(found) = select(&message) {
                return Some(found);
            }
            self.pending.push(message);
        }
    }

    pub fn discover(&mut self) -> DiscoveryResult {
        self.next_id += 1;
        let id = DiscoveryId::new(format!("disc-{}", self.next_id)).expect("discovery id");
        self.send(AdapterMessage::Discover(Discover {
            discovery_id: id.clone(),
        }));
        self.recv_matching(WAIT, |m| match m {
            AdapterMessage::DiscoveryResult(r) if r.discovery_id == id => Some(r.clone()),
            _ => None,
        })
        .expect("discoveryResult within the deadline")
    }

    pub fn attach(&mut self, session: &SessionId) {
        self.send(AdapterMessage::Attach(Attach {
            session_id: session.clone(),
        }));
        self.barrier();
    }

    pub fn detach(&mut self, session: &SessionId) {
        self.send(AdapterMessage::Detach(Detach {
            session_id: session.clone(),
        }));
        self.barrier();
    }

    /// `attach` e `detach` non hanno risposta, mentre i segnali arrivano dal
    /// socket degli hook, un canale indipendente: un `ping` seguito dal suo
    /// `pong` garantisce che l'adapter abbia elaborato i messaggi precedenti
    /// prima che la prova invii un segnale.
    fn barrier(&mut self) {
        let nonce = NEXT_NONCE.fetch_add(1, Ordering::Relaxed);
        self.send(AdapterMessage::Ping(Ping { nonce }));
        let pong = self.recv_matching(WAIT, |m| match m {
            AdapterMessage::Pong(p) if p.nonce == nonce => Some(()),
            _ => None,
        });
        assert!(pong.is_some(), "no pong {nonce} after attach/detach");
    }

    pub fn next_event(&mut self, timeout: Duration) -> Option<SessionEvent> {
        self.recv_matching(timeout, |m| match m {
            AdapterMessage::SessionEvent(event) => Some(event.clone()),
            _ => None,
        })
    }

    pub fn expect_no_event(&mut self, window: Duration) {
        if let Some(event) = self.next_event(window) {
            panic!("unexpected sessionEvent: {event:?}");
        }
    }

    pub fn shutdown(&mut self) {
        self.send(AdapterMessage::Shutdown(Shutdown {
            reason: ShutdownReason::Requested,
        }));
    }

    pub fn close_stdin(&mut self) {
        self.stdin = None;
    }

    pub fn wait_exit(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait adapter") {
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn placeholder_hello() -> AdapterHello {
    use totum_contract::ids::{AdapterInstanceId, ProductId, TechnicalSurfaceId};
    AdapterHello {
        adapter_instance_id: AdapterInstanceId::new("placeholder").expect("id"),
        product_id: ProductId::new("placeholder").expect("id"),
        technical_surface_id: TechnicalSurfaceId::new("placeholder").expect("id"),
        adapter_version: String::new(),
        supported_protocol: ADAPTER_SUPPORTED_RANGE,
        declared_capabilities: Vec::new(),
    }
}

/// Payload di hook come lo scrive Claude Code su stdin.
pub fn hook_payload(event: &str, session: &str, cwd: &Path) -> Value {
    json!({
        "hook_event_name": event,
        "session_id": session,
        "cwd": cwd.display().to_string(),
        "transcript_path": "/nonexistent/transcript.jsonl",
    })
}

/// Esegue l'hook reale con il payload su stdin. `socket` `None` lascia la
/// variabile assente. Il processo padre dell'hook è il processo di prova.
pub fn run_hook(payload: &[u8], socket: Option<&Path>) -> (Output, Duration) {
    let mut command = Command::new(HOOK);
    command
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(socket) = socket {
        command.env(HOOK_SOCKET_ENV, socket);
    }
    let started = Instant::now();
    let mut child = command.spawn().expect("spawn hook");
    let mut stdin = child.stdin.take().expect("hook stdin");
    let payload = payload.to_vec();
    let writer = thread::spawn(move || {
        // L'hook può chiudere stdin prima della fine: l'errore è atteso.
        let _ = stdin.write_all(&payload);
    });
    let output = child.wait_with_output().expect("hook output");
    let elapsed = started.elapsed();
    let _ = writer.join();
    (output, elapsed)
}

/// Esegue l'hook con un payload JSON e verifica le regole che valgono sempre.
pub fn signal(payload: &Value, socket: &Path) {
    let (output, _) = run_hook(payload.to_string().as_bytes(), Some(socket));
    assert_hook_silent(&output);
}

pub fn assert_hook_silent(output: &Output) {
    assert_eq!(output.status.code(), Some(0), "hook must always exit 0");
    assert!(output.stdout.is_empty(), "hook must not write stdout");
    assert!(output.stderr.is_empty(), "hook must not write stderr");
}

/// Invia direttamente una cornice di segnale al socket dell'adapter
/// (specifica, «Cornice del segnale»), per simulare un PID diverso.
pub fn send_raw_signal(socket: &Path, signal: &Value) {
    let mut stream = UnixStream::connect(socket).expect("connect hook socket");
    write_frame(&mut stream, signal.to_string().as_bytes()).expect("write signal frame");
    stream.flush().expect("flush signal");
}

/// Accetta una connessione entro `timeout` e ne legge una cornice.
pub fn accept_one_frame(listener: &UnixListener, timeout: Duration) -> Option<Vec<u8>> {
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let deadline = Instant::now() + timeout;
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                stream.set_nonblocking(false).expect("blocking stream");
                // Su macOS `SO_RCVTIMEO` fallisce con EINVAL se l'altro
                // estremo ha già chiuso: i byte sono comunque nel buffer e la
                // lettura termina con EOF, quindi l'errore si ignora.
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut header = [0u8; 4];
                stream.read_exact(&mut header).ok()?;
                let length = u32::from_be_bytes(header) as usize;
                let mut body = vec![0u8; length];
                stream.read_exact(&mut body).ok()?;
                return Some(body);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return None;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("accept failed: {error}"),
        }
    }
}

/// Attende che il percorso esista (o non esista più).
pub fn wait_path(path: &Path, exists: bool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if path.exists() == exists {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    path.exists() == exists
}
