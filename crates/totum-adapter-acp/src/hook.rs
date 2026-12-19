//! `totum-gemini-hook`: la logica dell'eseguibile invocato dagli hook
//! dell'estensione di Gemini CLI. L'involucro è in
//! `src/bin/totum-gemini-hook.rs`; qui stanno anche la cornice che l'hook
//! scrive sul socket e il suo unico punto di decodifica, perché adapter e
//! hook non possono concordare una forma che l'altro non controlla.
//!
//! Regole, tutte verificate dalle prove:
//!
//! 1. **un guasto di Totum non decide mai.** L'hook esce sempre con codice 0
//!    e non scrive mai su stderr: argomento mancante, socket assente,
//!    rifiutato o lento, payload non valido. L'involucro scrive su stdout
//!    soltanto `{}`, che Gemini CLI legge come «nessuna decisione»;
//! 2. **tempo limitato.** stdin fino a 1 MiB (oltre: scarta e termina),
//!    connessione e scrittura con scadenze di 200 ms ciascuna, termine
//!    complessivo entro 1 s. Gemini CLI attende la fine di ogni hook prima di
//!    proseguire, quindi l'hook non può mai attendere una risposta: consegna
//!    il segnale ed esce;
//! 3. **minimizzazione.** Inoltra soltanto `event`, `sessionId`, `cwd`, il
//!    `pid` del processo `gemini` della sessione — il padre dell'hook, oppure
//!    su Linux il primo dei suoi antenati che non sia la shell `sh -c` che ha
//!    eseguito l'hook, perché termina insieme a lui
//!    ([`crate::native::session_pid`]) — e, per il solo evento che lo porta,
//!    `notification_type` di `Notification`, `source` di `SessionStart` o
//!    `reason` di `SessionEnd`. Non copia mai `prompt`, `prompt_response`,
//!    `tool_input`, `tool_response`, `message`, `details`, `transcript_path`,
//!    `mcp_context` né `tool_name`;
//! 4. un payload senza `hook_event_name`, `session_id` o `cwd` di tipo stringa
//!    non produce alcuna cornice;
//! 5. **cornice.** Quattro byte big-endian di lunghezza e un oggetto JSON con
//!    `v: 1`, corpo al massimo di 16 KiB e campi in allowlist: l'adapter
//!    scarta una cornice con un campo non ammesso, un tipo errato o un
//!    dettaglio sull'evento che non lo prevede.

use std::ffi::OsString;
use std::io::{self, ErrorKind, Read};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use totum_contract::frame::write_frame;
use totum_contract::surface_c::SessionState;

use crate::native;

/// Argomento obbligatorio e unico: `--socket <percorso assoluto>`.
pub const SOCKET_FLAG: &str = "--socket";

/// Eventi di Gemini CLI che la specifica «Dai segnali agli stati» nomina.
pub const SESSION_START: &str = "SessionStart";
pub const BEFORE_AGENT: &str = "BeforeAgent";
pub const BEFORE_TOOL: &str = "BeforeTool";
pub const AFTER_TOOL: &str = "AfterTool";
/// Non registrato dall'estensione, ma accettato: anche lui dice che il
/// turno è in corso.
pub const BEFORE_MODEL: &str = "BeforeModel";
pub const NOTIFICATION: &str = "Notification";
pub const TOOL_PERMISSION: &str = "ToolPermission";
pub const AFTER_AGENT: &str = "AfterAgent";
pub const SESSION_END: &str = "SessionEnd";

/// Versione corrente della cornice.
pub const FRAME_VERSION: u32 = 1;

/// Lunghezza massima del corpo di una cornice.
pub const MAX_FRAME_BYTES: usize = 16 * 1024;

/// Massima dimensione del payload su stdin.
const STDIN_LIMIT: usize = 1024 * 1024;

/// Limiti dei campi: nomi di eventi e dettagli, identificativo di sessione
/// (lo stesso limite dell'adapter per gli identificativi dell'agente) e
/// percorso di lavoro.
const MAX_NAME_BYTES: usize = 64;
const MAX_SESSION_ID_BYTES: usize = 1024;
const MAX_CWD_BYTES: usize = 4096;

/// Scadenze delle fasi e tempo totale, fino all'invio della cornice.
const STDIN_BUDGET: Duration = Duration::from_millis(300);
const CONNECT_BUDGET: Duration = Duration::from_millis(200);
const WRITE_BUDGET: Duration = Duration::from_millis(200);
const TOTAL_BUDGET: Duration = Duration::from_millis(900);

/// Dimensione del blocco di lettura di stdin.
const READ_CHUNK: usize = 16 * 1024;

/// Esegue l'hook: legge gli argomenti e il payload, costruisce la cornice e
/// la consegna. Ogni scarto è silenzioso; l'involucro scrive `{}` ed esce
/// con 0 in ogni caso.
pub fn run() {
    execute(std::env::args_os().skip(1), || {
        read_limited(io::stdin().lock())
    });
}

/// Il corpo di [`run`], con argomenti e payload iniettabili nelle prove.
/// `payload` legge stdin su un thread, entro la scadenza, e restituisce i
/// byte letti o `None` se vanno scartati.
fn execute<F>(args: impl IntoIterator<Item = OsString>, payload: F)
where
    F: FnOnce() -> Option<Vec<u8>> + Send + 'static,
{
    let deadline = Deadline::after(TOTAL_BUDGET);
    let Some(path) = socket_path(args) else {
        return;
    };
    let Some(payload) = read_stdin(payload, deadline.clamp(STDIN_BUDGET)) else {
        return;
    };
    // La shell che ha eseguito l'hook è viva e lo attende: è il momento per
    // risalire fino al processo della sessione.
    let Some(frame) = build(&payload, native::session_pid()) else {
        return;
    };
    let Some(body) = frame.encode() else {
        return;
    };
    // L'adapter non risponde a un segnale: la connessione si chiude appena
    // la cornice è scritta.
    drop(send_frame(&path, &body, deadline));
}

/// Segnale minimo attribuito a un'esecuzione di Gemini CLI.
///
/// I campi facoltativi compaiono soltanto con il loro evento: una cornice che
/// ne porta uno sull'evento sbagliato non è una cornice dell'hook di Totum e
/// l'adapter la scarta.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignalFrame {
    v: u32,
    event: String,
    session_id: String,
    pid: u32,
    cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notification_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

impl SignalFrame {
    /// La cornice di un segnale: `detail` è il campo facoltativo del suo
    /// evento (`notification_type` per `Notification`, `source` per
    /// `SessionStart`, `reason` per `SessionEnd`) e deve mancare con ogni
    /// altro evento. `None` se i campi non rispettano le regole della cornice.
    pub fn new(
        event: &str,
        session_id: &str,
        pid: u32,
        cwd: &str,
        detail: Option<&str>,
    ) -> Option<Self> {
        let mut frame = Self {
            v: FRAME_VERSION,
            event: event.to_owned(),
            session_id: session_id.to_owned(),
            pid,
            cwd: cwd.to_owned(),
            notification_type: None,
            source: None,
            reason: None,
        };
        match (event, detail) {
            (NOTIFICATION, Some(detail)) => frame.notification_type = Some(detail.to_owned()),
            (SESSION_START, Some(detail)) => frame.source = Some(detail.to_owned()),
            (SESSION_END, Some(detail)) => frame.reason = Some(detail.to_owned()),
            (_, None) => {}
            _ => return None,
        }
        is_well_formed(&frame).then_some(frame)
    }

    pub fn event(&self) -> &str {
        &self.event
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn cwd(&self) -> &str {
        &self.cwd
    }

    pub fn notification_type(&self) -> Option<&str> {
        self.notification_type.as_deref()
    }

    /// `source` di `SessionStart` (`startup`, `resume`, `clear`).
    pub fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }

    /// `reason` di `SessionEnd`.
    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }

    /// Codifica in JSON compatto; `None` se supera il limite.
    pub fn encode(&self) -> Option<Vec<u8>> {
        let body = serde_json::to_vec(self).ok()?;
        (body.len() <= MAX_FRAME_BYTES).then_some(body)
    }

    /// Decodifica e valida una cornice letta dal socket; `None` se va
    /// scartata.
    pub fn decode(body: &[u8]) -> Option<Self> {
        if body.len() > MAX_FRAME_BYTES {
            return None;
        }
        let frame: Self = serde_json::from_slice(body).ok()?;
        is_well_formed(&frame).then_some(frame)
    }
}

/// Un nome scelto da Gemini CLI: non vuoto, corto, ASCII stampabile.
fn is_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_NAME_BYTES
        && value.bytes().all(|byte| byte.is_ascii_graphic())
}

/// Un identificativo dell'agente: non vuoto, entro il limite, senza caratteri
/// di controllo.
fn is_session_id(value: &str) -> bool {
    is_text(value, MAX_SESSION_ID_BYTES)
}

/// La directory di lavoro dichiarata da Gemini CLI: un percorso assoluto,
/// entro il limite, senza caratteri di controllo.
fn is_cwd(value: &str) -> bool {
    is_text(value, MAX_CWD_BYTES) && Path::new(value).is_absolute()
}

/// Un testo non vuoto, entro il limite e senza caratteri di controllo.
fn is_text(value: &str, max_bytes: usize) -> bool {
    !value.is_empty() && value.len() <= max_bytes && !value.chars().any(char::is_control)
}

/// Regole della cornice, condivise da hook e adapter.
fn is_well_formed(frame: &SignalFrame) -> bool {
    let name = |value: &Option<String>| value.as_deref().is_none_or(is_name);
    let (notification_type, source, reason) =
        (&frame.notification_type, &frame.source, &frame.reason);
    let details_match = match frame.event.as_str() {
        NOTIFICATION => name(notification_type) && source.is_none() && reason.is_none(),
        SESSION_START => notification_type.is_none() && name(source) && reason.is_none(),
        SESSION_END => notification_type.is_none() && source.is_none() && name(reason),
        _ => notification_type.is_none() && source.is_none() && reason.is_none(),
    };
    frame.v == FRAME_VERSION
        && frame.pid > 1
        && is_name(&frame.event)
        && is_session_id(&frame.session_id)
        && is_cwd(&frame.cwd)
        && details_match
}

/// Ciò che un segnale dice alla sessione (specifica, «Dai segnali agli
/// stati»). `None` per un evento che questa revisione non usa.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    /// La sessione è dichiarata e il suo stato non è noto: `SessionStart`,
    /// `resume` compreso.
    Declare,
    /// Lo stato dichiarato dal segnale.
    State(SessionState),
    /// La sessione non è più dichiarata: `SessionEnd`.
    End,
}

/// Dal segnale allo stato della sessione.
pub(crate) fn effect(frame: &SignalFrame) -> Option<Effect> {
    match frame.event.as_str() {
        SESSION_START => Some(Effect::Declare),
        BEFORE_AGENT | BEFORE_TOOL | AFTER_TOOL | BEFORE_MODEL => {
            Some(Effect::State(SessionState::Working))
        }
        // L'evento `Notification` è sola osservazione: `ToolPermission` dice
        // che Gemini CLI attende la conferma dell'utente nel terminale.
        NOTIFICATION if frame.notification_type.as_deref() == Some(TOOL_PERMISSION) => {
            Some(Effect::State(SessionState::Approval))
        }
        // Il turno è finito e la sessione aspetta l'utente.
        AFTER_AGENT => Some(Effect::State(SessionState::Input)),
        SESSION_END => Some(Effect::End),
        _ => None,
    }
}

/// Dal payload alla cornice: soltanto i campi ammessi, e il dettaglio solo
/// per l'evento che lo porta.
fn build(payload: &[u8], pid: u32) -> Option<SignalFrame> {
    let Value::Object(fields) = serde_json::from_slice::<Value>(payload).ok()? else {
        return None;
    };
    let text = |key: &str| fields.get(key).and_then(Value::as_str);
    let event = text("hook_event_name")?;
    let detail = match event {
        NOTIFICATION => text("notification_type"),
        SESSION_START => text("source"),
        SESSION_END => text("reason"),
        _ => None,
    }
    // Un campo facoltativo si inoltra soltanto se è una stringa non vuota.
    .filter(|value| !value.is_empty());
    SignalFrame::new(event, text("session_id")?, pid, text("cwd")?, detail)
}

/// Il percorso del socket: `--socket <percorso assoluto>` e nient'altro.
fn socket_path(args: impl IntoIterator<Item = OsString>) -> Option<PathBuf> {
    let mut args = args.into_iter();
    let flag = args.next()?;
    let value = args.next()?;
    if flag != SOCKET_FLAG || args.next().is_some() {
        return None;
    }
    let path = PathBuf::from(value);
    (path.is_absolute() && path.as_os_str() != "/").then_some(path)
}

/// Legge stdin su un thread, attendendo al massimo `budget`.
///
/// Oltre il limite, con un errore di lettura, oltre la scadenza o se il
/// thread non parte: `None`.
fn read_stdin<F>(payload: F, budget: Option<Duration>) -> Option<Vec<u8>>
where
    F: FnOnce() -> Option<Vec<u8>> + Send + 'static,
{
    let budget = budget?;
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("totum-gemini-hook-stdin".to_owned())
        .spawn(move || {
            let _ = sender.send(payload());
        })
        .ok()?;
    receiver.recv_timeout(budget).ok().flatten()
}

/// Legge fino alla fine, ma non oltre 1 MiB + 1 byte.
fn read_limited<R: Read>(mut input: R) -> Option<Vec<u8>> {
    let mut payload = Vec::new();
    let mut buffer = [0u8; READ_CHUNK];
    loop {
        let room = STDIN_LIMIT + 1 - payload.len();
        let chunk = buffer.len().min(room);
        match input.read(&mut buffer[..chunk]) {
            Ok(0) => return Some(payload),
            Ok(read) => {
                payload.extend_from_slice(&buffer[..read]);
                if payload.len() > STDIN_LIMIT {
                    return None;
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

/// Connette e scrive la cornice, ciascuno entro la propria scadenza e mai
/// oltre quella totale; la connessione aperta si chiude al rilascio.
fn send_frame(path: &Path, body: &[u8], deadline: Deadline) -> Option<UnixStream> {
    let budget = deadline.clamp(CONNECT_BUDGET)?;
    let (sender, receiver) = mpsc::channel();
    let target = path.to_path_buf();
    // La connessione a un listener bloccato può non tornare: la si attende
    // da un thread e alla scadenza si rinuncia.
    thread::Builder::new()
        .name("totum-gemini-hook-connect".to_owned())
        .spawn(move || {
            let _ = sender.send(UnixStream::connect(target));
        })
        .ok()?;
    let mut stream = receiver.recv_timeout(budget).ok()?.ok()?;
    let budget = deadline.clamp(WRITE_BUDGET)?;
    stream.set_write_timeout(Some(budget)).ok()?;
    write_frame(&mut stream, body).ok()?;
    Some(stream)
}

/// Scadenza complessiva dell'esecuzione dell'hook, fino all'invio.
struct Deadline(Instant);

impl Deadline {
    fn after(budget: Duration) -> Self {
        Self(Instant::now() + budget)
    }

    /// Budget di una fase, limitato al tempo che resta; `None` se scaduto.
    fn clamp(&self, budget: Duration) -> Option<Duration> {
        Some(budget.min(self.0.checked_duration_since(Instant::now())?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frames;
    use std::io::Cursor;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicU64, Ordering};
    use totum_contract::surface_c::SessionState;

    const S1: &str = "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01";

    /// Parole che il payload porta nei campi che non devono mai attraversare
    /// il socket.
    const SECRETS: [&str; 8] = [
        "PROMPT-SECRET",
        "RESPONSE-SECRET",
        "TOOL-INPUT-SECRET",
        "TOOL-RESPONSE-SECRET",
        "MESSAGE-SECRET",
        "DETAILS-SECRET",
        "TRANSCRIPT-SECRET",
        "MCP-SECRET",
    ];

    /// Contatore delle directory di prova: i test girano in parallelo nello
    /// stesso processo e l'orologio, che su macOS avanza a microsecondi, da
    /// solo non distingue due nomi.
    static DIRECTORIES: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "totum-gh-{tag}-{}-{}-{}",
            std::process::id(),
            DIRECTORIES.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).expect("directory di prova");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("0700");
        dir
    }

    /// Un listener sul socket `h.sock` di una directory temporanea protetta.
    fn temp_listener(tag: &str) -> (PathBuf, UnixListener) {
        let dir = temp_dir(tag);
        let listener = UnixListener::bind(dir.join("h.sock")).expect("socket");
        (dir, listener)
    }

    /// Il payload di un evento, con tutti i campi che non devono mai
    /// attraversare il socket.
    fn payload(event: &str) -> Value {
        let mut value = serde_json::json!({
            "hook_event_name": event,
            "session_id": S1,
            "cwd": "/t/root",
            "timestamp": "2026-12-18T10:00:00.000Z",
            "transcript_path": "/nonexistent/TRANSCRIPT-SECRET.json",
            "prompt": "PROMPT-SECRET",
            "prompt_response": "RESPONSE-SECRET",
            "tool_name": "run_shell_command",
            "tool_input": {"command": "TOOL-INPUT-SECRET"},
            "tool_response": {"llmContent": "TOOL-RESPONSE-SECRET"},
            "mcp_context": {"server": "MCP-SECRET"},
            "message": "MESSAGE-SECRET",
            "details": {"file": "DETAILS-SECRET"},
        });
        match event {
            NOTIFICATION => value["notification_type"] = Value::String(TOOL_PERMISSION.into()),
            SESSION_START => value["source"] = Value::String("resume".into()),
            SESSION_END => value["reason"] = Value::String("exit".into()),
            _ => {}
        }
        value
    }

    fn built(value: &Value) -> Option<SignalFrame> {
        build(value.to_string().as_bytes(), 4242)
    }

    /// Un payload già in memoria, come lo legge l'hook da stdin.
    fn from(
        bytes: impl Into<Vec<u8>> + Send + 'static,
    ) -> impl FnOnce() -> Option<Vec<u8>> + Send + 'static {
        move || read_limited(Cursor::new(bytes.into()))
    }

    /// Gli argomenti dell'hook per il socket `path`.
    fn args(path: &Path) -> Vec<OsString> {
        vec![OsString::from(SOCKET_FLAG), path.as_os_str().to_owned()]
    }

    fn text(frame: &SignalFrame) -> String {
        String::from_utf8(frame.encode().expect("cornice")).expect("utf-8")
    }

    /// Legge la cornice come fa l'adapter, dall'altro estremo.
    fn receive(stream: &mut UnixStream) -> Option<SignalFrame> {
        let body = frames::read_hook_frame(
            stream,
            Instant::now() + Duration::from_secs(2),
            MAX_FRAME_BYTES,
        )?;
        SignalFrame::decode(&body)
    }

    #[test]
    fn every_event_carries_exactly_its_allowed_fields() {
        let plain = |event: &str| {
            format!(
                "{{\"v\":1,\"event\":\"{event}\",\"sessionId\":\"{S1}\",\"pid\":4242,\"cwd\":\"/t/root\"}}"
            )
        };
        let cases = [
            (
                SESSION_START,
                format!(
                    "{{\"v\":1,\"event\":\"SessionStart\",\"sessionId\":\"{S1}\",\"pid\":4242,\"cwd\":\"/t/root\",\"source\":\"resume\"}}"
                ),
            ),
            (BEFORE_AGENT, plain(BEFORE_AGENT)),
            (BEFORE_TOOL, plain(BEFORE_TOOL)),
            (AFTER_TOOL, plain(AFTER_TOOL)),
            (
                NOTIFICATION,
                format!(
                    "{{\"v\":1,\"event\":\"Notification\",\"sessionId\":\"{S1}\",\"pid\":4242,\"cwd\":\"/t/root\",\"notificationType\":\"ToolPermission\"}}"
                ),
            ),
            (AFTER_AGENT, plain(AFTER_AGENT)),
            (
                SESSION_END,
                format!(
                    "{{\"v\":1,\"event\":\"SessionEnd\",\"sessionId\":\"{S1}\",\"pid\":4242,\"cwd\":\"/t/root\",\"reason\":\"exit\"}}"
                ),
            ),
        ];
        for (event, expected) in cases {
            let frame = built(&payload(event)).unwrap_or_else(|| panic!("cornice di {event}"));
            assert_eq!(frame.event(), event);
            assert_eq!(frame.pid(), 4242, "{event}");
            assert_eq!(frame.session_id(), S1, "{event}");
            assert_eq!(frame.cwd(), "/t/root", "{event}");
            let encoded = text(&frame);
            assert_eq!(encoded, expected, "{event}");
            for secret in SECRETS {
                assert!(!encoded.contains(secret), "{event}: {secret} è passato");
            }
            assert!(!encoded.contains("tool_name"), "{event}");
            assert_eq!(
                SignalFrame::decode(encoded.as_bytes()),
                Some(frame),
                "{event}"
            );
        }
    }

    #[test]
    fn details_are_forwarded_only_for_their_event_and_only_as_strings() {
        let notification = built(&payload(NOTIFICATION)).expect("cornice");
        assert_eq!(notification.notification_type(), Some(TOOL_PERMISSION));
        // Un dettaglio non stringa o vuoto non si inoltra; la cornice resta.
        for value in [
            Value::Null,
            serde_json::json!(7),
            Value::String(String::new()),
        ] {
            let mut value_payload = payload(NOTIFICATION);
            value_payload["notification_type"] = value;
            let frame = built(&value_payload).expect("cornice senza dettaglio");
            assert_eq!(frame.notification_type(), None);
        }
        // Con un altro evento un dettaglio non si inoltra, anche se presente.
        let mut foreign = payload(BEFORE_TOOL);
        foreign["notification_type"] = Value::String(TOOL_PERMISSION.into());
        foreign["source"] = Value::String("startup".into());
        foreign["reason"] = Value::String("exit".into());
        let frame = built(&foreign).expect("cornice");
        assert_eq!(frame.notification_type(), None);
        let encoded = text(&frame);
        assert!(!encoded.contains("source"));
        assert!(!encoded.contains("reason"));
        assert!(!encoded.contains("ToolPermission"));
        // Il costruttore rifiuta un dettaglio sull'evento sbagliato; con il
        // suo evento il dettaglio si legge dai suoi accessori.
        assert!(SignalFrame::new(BEFORE_TOOL, S1, 4242, "/t/root", Some("exit")).is_none());
        let start =
            SignalFrame::new(SESSION_START, S1, 4242, "/t/root", Some("resume")).expect("cornice");
        assert_eq!(start.source(), Some("resume"));
        let end =
            SignalFrame::new(SESSION_END, S1, 4242, "/t/root", Some("exit")).expect("cornice");
        assert_eq!(end.reason(), Some("exit"));
        assert!(SignalFrame::new(SESSION_START, S1, 4242, "/t/root", None).is_some());
    }

    #[test]
    fn payloads_without_the_required_strings_produce_no_frame() {
        let cases = [
            "not json".to_owned(),
            String::new(),
            "[1,2]".to_owned(),
            serde_json::json!({ "session_id": S1, "cwd": "/t/root" }).to_string(),
            serde_json::json!({ "hook_event_name": BEFORE_AGENT, "cwd": "/t/root" }).to_string(),
            serde_json::json!({ "hook_event_name": BEFORE_AGENT, "session_id": S1 }).to_string(),
            serde_json::json!({ "hook_event_name": 7, "session_id": S1, "cwd": "/t/root" }).to_string(),
            serde_json::json!({ "hook_event_name": BEFORE_AGENT, "session_id": 7, "cwd": "/t/root" }).to_string(),
            serde_json::json!({ "hook_event_name": BEFORE_AGENT, "session_id": S1, "cwd": 7 }).to_string(),
            // Sessione e directory vuote, o una directory relativa.
            serde_json::json!({ "hook_event_name": BEFORE_AGENT, "session_id": "", "cwd": "/t/root" }).to_string(),
            serde_json::json!({ "hook_event_name": BEFORE_AGENT, "session_id": S1, "cwd": "" }).to_string(),
            serde_json::json!({ "hook_event_name": BEFORE_AGENT, "session_id": S1, "cwd": "relative" }).to_string(),
        ];
        for case in &cases {
            assert!(build(case.as_bytes(), 4242).is_none(), "{case}");
        }
        // Con i tre campi di tipo stringa la cornice c'è; con un evento che
        // non è un nome (vuoto, troppo lungo, con controlli) no.
        let valid = serde_json::json!({ "hook_event_name": BEFORE_AGENT, "session_id": S1, "cwd": "/t/root" });
        assert!(build(valid.to_string().as_bytes(), 4242).is_some());
        for event in [
            "",
            "Before\nAgent",
            "Before Agent",
            &"e".repeat(MAX_NAME_BYTES + 1),
        ] {
            let mut value = valid.clone();
            value["hook_event_name"] = Value::String(event.to_owned());
            assert!(
                build(value.to_string().as_bytes(), 4242).is_none(),
                "{event:?}"
            );
        }
        // Un PID che non è il processo di una sessione non produce cornice.
        assert!(build(valid.to_string().as_bytes(), 0).is_none());
        assert!(build(valid.to_string().as_bytes(), 1).is_none());
    }

    #[test]
    fn invalid_frames_are_discarded_by_the_adapter() {
        let base = text(&built(&payload(BEFORE_AGENT)).expect("cornice"));
        let session = format!("\"sessionId\":\"{S1}\"");
        let mut cases = vec![
            // Versione diversa da 1.
            base.replace("\"v\":1", "\"v\":2"),
            // Campo non ammesso, anche uno del payload.
            base.replace("\"pid\":4242", "\"pid\":4242,\"prompt\":\"x\""),
            base.replace("\"pid\":4242", "\"pid\":4242,\"tool_input\":{}"),
            base.replace("\"pid\":4242", "\"pid\":4242,\"digest\":\"ab\""),
            // Campi obbligatori mancanti.
            base.replace("\"pid\":4242,", ""),
            base.replace("\"cwd\":\"/t/root\"", ""),
            base.replace(&format!(",{session}"), ""),
            // Tipi errati.
            base.replace("\"pid\":4242", "\"pid\":\"4242\""),
            base.replace("\"v\":1", "\"v\":\"1\""),
            // PID che non sono il processo di una sessione.
            base.replace("\"pid\":4242", "\"pid\":0"),
            base.replace("\"pid\":4242", "\"pid\":1"),
            base.replace("\"pid\":4242", "\"pid\":-1"),
            // Sessione e directory non valide.
            base.replace(&session, "\"sessionId\":\"\""),
            base.replace("\"cwd\":\"/t/root\"", "\"cwd\":\"\""),
            base.replace("\"cwd\":\"/t/root\"", "\"cwd\":\"relative\""),
            base.replace(BEFORE_AGENT, ""),
            // Un dettaglio su un evento che non lo prevede.
            base.replace("\"pid\":4242", "\"pid\":4242,\"source\":\"startup\""),
            base.replace(
                "\"pid\":4242",
                "\"pid\":4242,\"notificationType\":\"ToolPermission\"",
            ),
            "not json".to_owned(),
            "[1,2]".to_owned(),
            String::new(),
        ];
        // Identificativo e directory oltre il limite, evento troppo lungo.
        cases.push(base.replace(S1, &"s".repeat(MAX_SESSION_ID_BYTES + 1)));
        cases.push(base.replace("/t/root", &format!("/{}", "d".repeat(MAX_CWD_BYTES))));
        cases.push(base.replace(BEFORE_AGENT, &"e".repeat(MAX_NAME_BYTES + 1)));
        for case in &cases {
            assert!(SignalFrame::decode(case.as_bytes()).is_none(), "{case}");
        }
        assert!(SignalFrame::decode(&vec![b' '; MAX_FRAME_BYTES + 1]).is_none());
        // Al limite esatto la cornice passa.
        let at_limit = base.replace(S1, &"s".repeat(MAX_SESSION_ID_BYTES));
        assert!(SignalFrame::decode(at_limit.as_bytes()).is_some());
        assert_eq!(
            SignalFrame::decode(base.as_bytes()),
            built(&payload(BEFORE_AGENT))
        );
    }

    #[test]
    fn oversized_frames_are_not_encoded() {
        let mut frame = built(&payload(BEFORE_AGENT)).expect("cornice");
        frame.cwd = "x".repeat(MAX_FRAME_BYTES);
        assert!(frame.encode().is_none());
    }

    #[test]
    fn effects_follow_the_table_of_the_specification() {
        let effect_of = |event: &str, detail: Option<&str>| {
            effect(&SignalFrame::new(event, S1, 4242, "/t/root", detail).expect("cornice"))
        };
        // `SessionStart`: dichiarata, stato non noto, `resume` compreso.
        for source in [None, Some("startup"), Some("resume"), Some("clear")] {
            assert_eq!(effect_of(SESSION_START, source), Some(Effect::Declare));
        }
        for event in [BEFORE_AGENT, BEFORE_TOOL, AFTER_TOOL, BEFORE_MODEL] {
            assert_eq!(
                effect_of(event, None),
                Some(Effect::State(SessionState::Working)),
                "{event}"
            );
        }
        assert_eq!(
            effect_of(NOTIFICATION, Some(TOOL_PERMISSION)),
            Some(Effect::State(SessionState::Approval))
        );
        assert_eq!(
            effect_of(AFTER_AGENT, None),
            Some(Effect::State(SessionState::Input))
        );
        for reason in [None, Some("exit"), Some("clear")] {
            assert_eq!(effect_of(SESSION_END, reason), Some(Effect::End));
        }
        // Gli altri eventi e gli altri avvisi non dicono nulla.
        assert_eq!(effect_of(NOTIFICATION, None), None);
        assert_eq!(effect_of(NOTIFICATION, Some("Other")), None);
        for event in [
            "PreCompress",
            "AfterModel",
            "UserPromptSubmit",
            "PermissionRequest",
        ] {
            assert_eq!(effect_of(event, None), None, "{event}");
        }
    }

    #[test]
    fn execute_delivers_a_frame_that_the_adapter_reader_decodes() {
        let (dir, listener) = temp_listener("deliver");
        let socket = dir.join("h.sock");
        // Il pid della cornice è quello del processo che tiene viva la
        // sessione: qui il padre di questo processo.
        execute(args(&socket), from(payload(NOTIFICATION).to_string()));
        let (mut stream, _) = listener.accept().expect("connessione");
        assert_eq!(
            receive(&mut stream),
            Some(
                SignalFrame::new(
                    NOTIFICATION,
                    S1,
                    native::session_pid(),
                    "/t/root",
                    Some(TOOL_PERMISSION)
                )
                .expect("cornice")
            )
        );
        // Il payload porta i segreti; la cornice non li ha attraversati.
        drop(stream);
        // Una cornice oltre il limite (directory oltre 4096 byte): l'hook non
        // si connette nemmeno.
        let huge = serde_json::json!({
            "hook_event_name": BEFORE_AGENT,
            "session_id": S1,
            "cwd": format!("/{}", "d".repeat(MAX_FRAME_BYTES)),
        });
        execute(args(&socket), from(huge.to_string()));
        listener.set_nonblocking(true).expect("non bloccante");
        assert!(
            listener.accept().is_err(),
            "nessuna connessione per una cornice oltre il limite"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn execute_discards_stdin_beyond_one_mebibyte_and_bad_arguments() {
        let (dir, listener) = temp_listener("discard");
        let socket = dir.join("h.sock");
        let beyond = {
            let mut value = payload(BEFORE_AGENT).to_string().into_bytes();
            value.extend(std::iter::repeat_n(b' ', STDIN_LIMIT + 1 - value.len()));
            value
        };
        assert!(beyond.len() > STDIN_LIMIT);
        // stdin oltre 1 MiB: scarta, senza connettersi.
        execute(args(&socket), from(beyond));
        // Un payload da 1 MiB esatto, invece, si legge: la cornice arriva.
        let exact = {
            let mut value = payload(BEFORE_AGENT).to_string().into_bytes();
            // Spazi prima della parentesi finale: JSON valido, della
            // dimensione esatta.
            value.pop();
            value.extend(std::iter::repeat_n(b' ', STDIN_LIMIT - value.len() - 1));
            value.push(b'}');
            value
        };
        assert_eq!(exact.len(), STDIN_LIMIT);
        execute(args(&socket), from(exact));
        let (mut stream, _) = listener
            .accept()
            .expect("il payload da 1 MiB esatto è inoltrato");
        assert_eq!(
            receive(&mut stream).map(|frame| frame.event().to_owned()),
            Some(BEFORE_AGENT.to_owned())
        );
        // Argomenti che non sono un solo `--socket` assoluto: nessuna cornice.
        let mut cases: Vec<Vec<OsString>> = vec![
            Vec::new(),
            vec![OsString::from(SOCKET_FLAG)],
            vec![OsString::from(SOCKET_FLAG), OsString::from("relative.sock")],
            vec![OsString::from(SOCKET_FLAG), OsString::from("/")],
            vec![OsString::from("--other"), socket.clone().into_os_string()],
            vec![
                OsString::from(SOCKET_FLAG),
                socket.clone().into_os_string(),
                OsString::from("--extra"),
            ],
            vec![
                OsString::from(SOCKET_FLAG),
                socket.clone().into_os_string(),
                OsString::from(SOCKET_FLAG),
            ],
        ];
        cases.push(vec![OsString::from(SOCKET_FLAG), OsString::from("")]);
        for case in cases {
            execute(case, from(payload(BEFORE_AGENT).to_string()));
        }
        // Payload non valido con argomenti buoni: nessuna cornice.
        execute(args(&socket), from("not json"));
        // stdin che non si chiude mai: la scadenza di lettura scatta e
        // l'hook termina senza connettersi, entro il suo tempo totale.
        let (silent, reader) = UnixStream::pair().expect("pair");
        let started = Instant::now();
        execute(args(&socket), move || read_limited(reader));
        let elapsed = started.elapsed();
        assert!(
            STDIN_BUDGET <= elapsed && elapsed < Duration::from_secs(1),
            "{elapsed:?}"
        );
        // Il thread di lettura esce appena l'altro estremo si chiude.
        drop(silent);
        // Nel backlog c'è una sola connessione, quella già raccolta: gli
        // scarti non si sono mai connessi.
        listener.set_nonblocking(true).expect("non bloccante");
        assert!(
            listener.accept().is_err(),
            "nessuna connessione per gli scarti"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_or_stalled_socket_ends_the_hook_within_its_budget() {
        let dir = temp_dir("stalled");
        let socket = dir.join("h.sock");
        // Socket assente e payload valido: nessuna attesa.
        let started = Instant::now();
        execute(args(&socket), from(payload(BEFORE_AGENT).to_string()));
        assert!(started.elapsed() < Duration::from_millis(900));
        // Un listener che non accetta mai: la connessione si mette in coda e
        // la scrittura riesce lo stesso, ma l'hook non attende risposta.
        let stalled = UnixListener::bind(&socket).expect("socket");
        let started = Instant::now();
        for _ in 0..3 {
            execute(args(&socket), from(payload(BEFORE_AGENT).to_string()));
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "{:?}",
                started.elapsed()
            );
        }
        drop(stalled);
        // Al percorso c'è un file regolare: la connessione è rifiutata e
        // l'hook termina subito.
        let _ = std::fs::remove_file(&socket);
        std::fs::write(&socket, "not a socket").expect("file");
        let started = Instant::now();
        execute(args(&socket), from(payload(BEFORE_AGENT).to_string()));
        assert!(started.elapsed() < Duration::from_secs(1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_deadline_clamps_each_phase_to_the_remaining_time() {
        let deadline = Deadline::after(Duration::from_millis(200));
        let clamped = deadline
            .clamp(Duration::from_secs(1))
            .expect("tempo rimasto");
        assert!(clamped <= Duration::from_millis(200) && clamped > Duration::from_millis(150));
        let short = deadline
            .clamp(Duration::from_millis(5))
            .expect("tempo rimasto");
        assert!(short <= Duration::from_millis(5));
        thread::sleep(Duration::from_millis(250));
        assert_eq!(deadline.clamp(Duration::from_secs(1)), None);
    }
}
