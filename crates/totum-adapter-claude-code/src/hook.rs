//! `totum-claude-hook`: la logica dell'eseguibile invocato dagli hook del
//! plugin. L'involucro è in `src/bin/totum-claude-hook.rs`.
//!
//! Regole, tutte verificate dalle prove di accettazione:
//!
//! 1. **un guasto di Totum non decide mai.** L'hook esce sempre con codice 0
//!    e, in ogni caso diverso da una decisione ricevuta e valida, non scrive
//!    nulla su stdout né su stderr: variabile del socket assente, socket
//!    assente, rifiutato o lento, payload non valido, adapter che chiude la
//!    connessione, cornice di risposta non valida. Claude Code mostra allora
//!    la richiesta nel terminale;
//! 2. **tempo limitato**, per tutto ciò che precede l'attesa di una
//!    decisione: stdin fino a 1 MiB (oltre: scarta e termina), connessione e
//!    scrittura con scadenze di 200 ms ciascuna. Un evento asincrono, che non
//!    attende nulla, termina in ogni caso entro 1 s;
//! 3. **minimizzazione (TB-15).** Inoltra soltanto i campi della cornice.
//!    Non copia mai `prompt`, `tool_input`, `tool_response`,
//!    `last_assistant_message`, `transcript_path` né alcun altro campo del
//!    payload; di una richiesta di approvazione inoltra una descrizione e
//!    un'impronta dell'azione, ricavate dentro questo processo;
//! 4. **attribuzione.** `pid` è il PID del processo padre dell'hook, cioè il
//!    processo `claude` della sessione;
//! 5. **socket.** Il percorso viene dal file [`SOCKET_FILE`] accanto alla
//!    radice del plugin, scritto a ogni avvio della sessione da
//!    `totum-claude`, oppure — se il file manca — dalla variabile d'ambiente
//!    `TOTUM_CLAUDE_HOOK_SOCKET` ereditata dal processo `claude`. Il file
//!    prevale: `claude --bg` consegna la sessione a un processo di sfondo con
//!    l'ambiente congelato al proprio avvio, quindi la variabile può portare
//!    il percorso di un adapter precedente. File assente o non valido e
//!    variabile assente: esce subito senza connettersi;
//! 6. un payload senza `hook_event_name`, `session_id` o `cwd` di tipo stringa
//!    non produce alcuna cornice;
//! 7. **`PermissionRequest` (M5).** È l'unico evento sincrono. L'hook
//!    inoltra la richiesta e attende la decisione dell'adapter **senza
//!    scadenza propria**: la scadenza è dell'adapter, che chiude la
//!    connessione, e Claude Code può comunque terminare l'hook. La cornice
//!    di decisione si legge entro il limite della cornice stessa, con la
//!    lunghezza dichiarata verificata prima di allocare il corpo. Ricevuta
//!    una decisione valida, scrive su stdout una riga con il solo oggetto
//!    della decisione, la svuota, invia all'adapter la conferma ed esce con
//!    0. Se la scrittura su stdout fallisce, la conferma non parte. Un
//!    `tool_name` assente o non stringa non produce alcuna cornice.

use std::env;
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use totum_contract::frame::write_frame;

use crate::action;
use crate::decision;
use crate::frames;
use crate::native;
use crate::signal::{self, RequestFrame, SignalFrame};

/// Variabile d'ambiente con il percorso del socket, ereditata dal processo
/// `claude` che ha avviato la sessione.
pub const SOCKET_ENV: &str = "TOTUM_CLAUDE_HOOK_SOCKET";

/// Nome del file, accanto alla radice del plugin, che indica il socket. Lo
/// scrive `totum-claude` a ogni avvio della sessione, dal socket dell'adapter
/// che la avvia: `claude --bg` affida la sessione a un processo di sfondo con
/// l'ambiente del proprio avvio, non quello dell'avvio della sessione, quindi
/// `TOTUM_CLAUDE_HOOK_SOCKET` può portare un percorso vecchio (M6.2, prove
/// dal vivo dell'8 dicembre 2026). Prevale sulla variabile.
pub const SOCKET_FILE: &str = "totum-hook.socket";

/// Massima dimensione del payload su stdin.
const STDIN_LIMIT: usize = 1024 * 1024;

/// Scadenze delle fasi e tempo totale, fino all'invio della cornice.
const STDIN_BUDGET: Duration = Duration::from_millis(300);
const CONNECT_BUDGET: Duration = Duration::from_millis(200);
const WRITE_BUDGET: Duration = Duration::from_millis(200);
const TOTAL_BUDGET: Duration = Duration::from_millis(900);

/// Dimensione del blocco di lettura di stdin.
const READ_CHUNK: usize = 16 * 1024;

/// Esegue l'hook: legge il payload, costruisce la cornice e la consegna.
///
/// Ogni scarto è silenzioso e l'esito è sempre lo stesso (codice 0, nessuna
/// uscita): lo garantisce l'involucro. L'unica eccezione è una decisione
/// ricevuta e valida per un `PermissionRequest`, che viene scritta su stdout.
pub fn run() {
    let deadline = Deadline::after(TOTAL_BUDGET);
    let Some(path) = socket_path() else {
        return;
    };
    let Some(payload) = read_stdin(deadline.clamp(STDIN_BUDGET)) else {
        return;
    };
    let Some(outbound) = build(&payload) else {
        return;
    };
    let Some(body) = outbound.encode() else {
        return;
    };
    match outbound {
        // Un evento asincrono: consegnato il segnale, l'hook ha finito.
        Outbound::Signal(_) => deliver(&path, &body, deadline),
        // `PermissionRequest`: la decisione arriva sulla stessa connessione.
        Outbound::Request(_) => await_decision(&path, &body, deadline),
    }
}

/// Ciò che l'hook può inoltrare all'adapter.
#[derive(Debug, PartialEq, Eq)]
enum Outbound {
    Signal(SignalFrame),
    Request(RequestFrame),
}

impl Outbound {
    fn encode(&self) -> Option<Vec<u8>> {
        match self {
            Self::Signal(frame) => frame.encode(),
            Self::Request(frame) => frame.encode(),
        }
    }
}

/// Percorso del socket: il file accanto al plugin, scritto a ogni avvio della
/// sessione, prevale; la variabile d'ambiente vale quando il file non c'è.
/// La variabile non è affidabile per le sessioni background: `claude --bg`
/// le consegna a un processo di sfondo con l'ambiente congelato al proprio
/// avvio (prove dell'8 dicembre 2026).
fn socket_path() -> Option<PathBuf> {
    if let Ok(exe) = env::current_exe()
        && let Some(path) = socket_file_path(&exe)
    {
        return Some(path);
    }
    env::var_os(SOCKET_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Il percorso del socket dal file accanto alla radice del plugin:
/// l'eseguibile è `<plugin>/bin/totum-claude-hook`.
fn socket_file_path(exe: &Path) -> Option<PathBuf> {
    let plugin = exe.parent()?.parent()?;
    let text = std::fs::read_to_string(plugin.join(SOCKET_FILE)).ok()?;
    let path = PathBuf::from(text.trim());
    (path.is_absolute() && path.as_os_str() != "/").then_some(path)
}

/// Legge stdin fino a 1 MiB su un thread, attendendo al massimo `budget`.
///
/// Oltre il limite, con un errore di lettura, oltre la scadenza o se il
/// thread non parte: `None`.
fn read_stdin(budget: Option<Duration>) -> Option<Vec<u8>> {
    let budget = budget?;
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("totum-claude-hook-stdin".to_owned())
        .spawn(move || {
            let _ = sender.send(read_limited());
        })
        .ok()?;
    receiver.recv_timeout(budget).ok().flatten()
}

/// Legge stdin fino alla fine, ma non oltre 1 MiB + 1 byte.
fn read_limited() -> Option<Vec<u8>> {
    let mut stdin = io::stdin().lock();
    let mut payload = Vec::new();
    let mut buffer = [0u8; READ_CHUNK];
    loop {
        let room = STDIN_LIMIT + 1 - payload.len();
        let chunk = buffer.len().min(room);
        match stdin.read(&mut buffer[..chunk]) {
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

/// Dal payload alla cornice: soltanto i campi ammessi.
fn build(payload: &[u8]) -> Option<Outbound> {
    let Value::Object(fields) = serde_json::from_slice::<Value>(payload).ok()? else {
        return None;
    };
    let text = |key: &str| fields.get(key).and_then(Value::as_str);
    if text("hook_event_name") == Some(signal::PERMISSION_REQUEST) {
        // `tool_input` non lascia il processo: ne escono soltanto una
        // descrizione e un'impronta.
        let tool_name = text("tool_name")?;
        let tool_input = fields.get("tool_input");
        return Some(Outbound::Request(RequestFrame {
            v: signal::FRAME_VERSION,
            event: signal::PERMISSION_REQUEST.to_owned(),
            session_id: text("session_id")?.to_owned(),
            pid: native::parent_pid(),
            cwd: text("cwd")?.to_owned(),
            action: signal::RequestAction {
                description: action::describe(tool_name, tool_input),
                digest: action::digest(tool_name, tool_input).parse().ok()?,
            },
        }));
    }
    build_signal(&fields).map(Outbound::Signal)
}

/// La cornice del segnale di un evento asincrono.
fn build_signal(fields: &serde_json::Map<String, Value>) -> Option<SignalFrame> {
    let text = |key: &str| fields.get(key).and_then(Value::as_str);
    let event = text("hook_event_name")?;
    // Soltanto gli eventi post-strumento portano l'impronta dell'azione che
    // l'adapter confronta con quella approvata (C2); `tool_input` continua a
    // non lasciare il processo, ne esce solo l'impronta.
    let digest = if crate::state::proves_execution(event) {
        text("tool_name")
            .map(|tool_name| action::digest(tool_name, fields.get("tool_input")))
            .and_then(|hex| hex.parse().ok())
    } else {
        None
    };
    Some(SignalFrame {
        v: signal::FRAME_VERSION,
        event: event.to_owned(),
        session_id: text("session_id")?.to_owned(),
        pid: native::parent_pid(),
        cwd: text("cwd")?.to_owned(),
        notification_type: text("notification_type").map(str::to_owned),
        reason: text("reason").map(str::to_owned),
        digest,
    })
}

/// `PermissionRequest`: inoltra la richiesta, attende la decisione e la
/// scrive su stdout.
///
/// Ogni caso diverso da una decisione ricevuta e valida termina senza output:
/// connessione non riuscita, adapter che chiude, cornice non valida.
fn await_decision(path: &Path, body: &[u8], deadline: Deadline) {
    let Some(mut stream) = send_frame(path, body, deadline) else {
        return;
    };
    // Senza scadenza propria: la decisione arriva, oppure l'adapter chiude
    // la connessione alla scadenza della richiesta, oppure Claude Code
    // termina l'hook. La cornice si legge entro il limite della cornice di
    // decisione, verificando la lunghezza dichiarata prima di allocare il
    // corpo: senza scadenza, un corpo che non si deve leggere non si attende.
    let Some(document) = frames::read_bounded_frame(&mut stream, decision::MAX_FRAME_BYTES) else {
        return;
    };
    let Some(decision) = decision::decode_decision(&document) else {
        return;
    };
    let Some(line) = decision.output_line() else {
        return;
    };
    let mut stdout = io::stdout().lock();
    if stdout
        .write_all(line.as_bytes())
        .and_then(|()| stdout.flush())
        .is_err()
    {
        // Senza la decisione scritta non c'è consegna da confermare.
        return;
    }
    // La conferma segue la scrittura; un adapter già chiuso non la riceve e
    // non è un errore.
    let _ = write_frame(&mut stream, decision::encode_confirmation());
}

/// Connette e scrive la cornice, ciascuno entro la propria scadenza e mai
/// oltre quella totale; la connessione è aperta se entrambe riescono.
fn send_frame(path: &Path, body: &[u8], deadline: Deadline) -> Option<UnixStream> {
    let budget = deadline.clamp(CONNECT_BUDGET)?;
    let (sender, receiver) = mpsc::channel();
    let target = path.to_path_buf();
    // La connessione a un listener bloccato può non tornare: la si attende
    // da un thread e alla scadenza si rinuncia.
    let connecting = thread::Builder::new()
        .name("totum-claude-hook-connect".to_owned())
        .spawn(move || {
            let _ = sender.send(UnixStream::connect(target));
        });
    connecting.ok()?;
    let mut stream = receiver.recv_timeout(budget).ok()?.ok()?;
    let budget = deadline.clamp(WRITE_BUDGET)?;
    stream.set_write_timeout(Some(budget)).ok()?;
    write_frame(&mut stream, body).ok()?;
    Some(stream)
}

/// Connette e scrive la cornice di un evento asincrono, poi chiude.
fn deliver(path: &Path, body: &[u8], deadline: Deadline) {
    // L'adapter non risponde a un evento asincrono: la connessione si chiude
    // appena la cornice è scritta.
    drop(send_frame(path, body, deadline));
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
    use std::os::unix::net::UnixListener;
    use totum_contract::limits::MAX_SHORT_TEXT_CHARS;
    use totum_contract::surface_b::ActionDigest;

    const S1: &str = "0b7c6a52-6f0e-4c1e-9d2a-1f3e5a7b9c01";
    /// Impronta di riferimento della specifica, sezione «Impronta».
    const DIGEST: &str = "fef624c22d0aff5a51a7d5e4fa2771016cc2149e8ab40c452409d9ad45f3c1b5";

    #[test]
    fn the_socket_file_beside_the_plugin_holds_the_path() {
        let dir = std::env::temp_dir().join(format!(
            "tm62-socket-file-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        let plugin = dir.join("plugin");
        std::fs::create_dir_all(plugin.join("bin")).expect("directory di prova");
        let exe = plugin.join("bin").join("totum-claude-hook");
        // Nessun file: nessun percorso.
        assert_eq!(socket_file_path(&exe), None);
        std::fs::write(plugin.join(SOCKET_FILE), "/t/s/h.sock\n").expect("file");
        assert_eq!(socket_file_path(&exe), Some(PathBuf::from("/t/s/h.sock")));
        // Un percorso relativo o la radice non sono ammessi.
        for invalid in ["s/h.sock\n", "/\n", "\n"] {
            std::fs::write(plugin.join(SOCKET_FILE), invalid).expect("file");
            assert_eq!(socket_file_path(&exe), None, "{invalid:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_socket() -> (PathBuf, UnixListener) {
        let dir = std::env::temp_dir().join(format!(
            "tm5-unit-hook-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).expect("directory di prova");
        let path = dir.join("h.sock");
        let listener = UnixListener::bind(&path).expect("socket");
        (dir, listener)
    }

    fn payload(event: &str) -> Value {
        serde_json::json!({
            "hook_event_name": event,
            "session_id": S1,
            "cwd": "/t/root",
            "transcript_path": "/nonexistent/transcript.jsonl",
        })
    }

    fn permission_payload() -> Value {
        let mut value = payload("PermissionRequest");
        value["permission_mode"] = serde_json::json!("default");
        value["tool_name"] = serde_json::json!("Bash");
        value["tool_input"] = serde_json::json!({
            "command": "printf totum-m5 > effect.txt",
            "description": "Write effect"
        });
        value
    }

    fn built(value: &Value) -> Option<Outbound> {
        build(value.to_string().as_bytes())
    }

    fn signal_of(outbound: Option<Outbound>) -> SignalFrame {
        match outbound {
            Some(Outbound::Signal(frame)) => frame,
            other => panic!("atteso un segnale, trovato {other:?}"),
        }
    }

    fn request_of(outbound: Option<Outbound>) -> RequestFrame {
        match outbound {
            Some(Outbound::Request(frame)) => frame,
            other => panic!("attesa una richiesta, trovato {other:?}"),
        }
    }

    /// Un adapter finto su `listener`: legge la cornice, risponde con `reply`
    /// (se `Some`) e riferisce ciò che riceve dopo, fino alla chiusura.
    fn fake_adapter(
        listener: UnixListener,
        reply: Option<Vec<u8>>,
    ) -> mpsc::Receiver<(Vec<u8>, Vec<u8>)> {
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("connessione");
            let request = frames::read_hook_frame(
                &mut stream,
                Instant::now() + Duration::from_secs(2),
                signal::MAX_FRAME_BYTES,
            )
            .expect("cornice dall'hook");
            if let Some(reply) = reply {
                write_frame(&mut stream, &reply).expect("risposta");
            }
            // Ciò che l'hook scrive dopo la decisione: la conferma, oppure nulla.
            let rest = frames::read_hook_frame(
                &mut stream,
                Instant::now() + Duration::from_secs(2),
                signal::MAX_FRAME_BYTES,
            );
            let _ = sender.send((request, rest.unwrap_or_default()));
        });
        receiver
    }

    #[test]
    fn the_signal_frame_carries_only_the_signal_fields() {
        let mut value = payload("Notification");
        value["notification_type"] = serde_json::json!("permission_prompt");
        value["reason"] = serde_json::json!("other");
        value["prompt"] = serde_json::json!("SECRET");
        value["tool_input"] = serde_json::json!({ "command": "echo SECRET" });
        let frame = signal_of(built(&value));
        assert_eq!(frame.pid, native::parent_pid());
        assert_eq!(frame.event, "Notification");
        assert_eq!(frame.session_id, S1);
        assert_eq!(frame.cwd, "/t/root");
        assert_eq!(
            frame.notification_type.as_deref(),
            Some("permission_prompt")
        );
        assert_eq!(frame.reason.as_deref(), Some("other"));
        let text = String::from_utf8(frame.encode().expect("cornice")).expect("utf-8");
        assert!(!text.contains("SECRET"));
        assert!(!text.contains("transcript"));
    }

    #[test]
    fn optional_fields_are_forwarded_only_as_strings() {
        let mut value = payload("Stop");
        value["notification_type"] = serde_json::json!(7);
        value["reason"] = serde_json::Value::Null;
        let frame = signal_of(built(&value));
        assert_eq!(frame.notification_type, None);
        assert_eq!(frame.reason, None);
        let plain = signal_of(built(&payload("Stop")));
        assert_eq!((plain.notification_type, plain.reason), (None, None));
    }

    #[test]
    fn payloads_without_the_required_strings_produce_no_frame() {
        let cwd = "/t/root";
        let cases = [
            "not json".to_owned(),
            String::new(),
            "[1,2]".to_owned(),
            serde_json::json!({ "session_id": S1, "cwd": cwd }).to_string(),
            serde_json::json!({ "hook_event_name": "Stop", "cwd": cwd }).to_string(),
            serde_json::json!({ "hook_event_name": "Stop", "session_id": S1 }).to_string(),
            serde_json::json!({ "hook_event_name": 7, "session_id": S1, "cwd": cwd }).to_string(),
            serde_json::json!({ "hook_event_name": "Stop", "session_id": 7, "cwd": cwd })
                .to_string(),
            serde_json::json!({ "hook_event_name": "Stop", "session_id": S1, "cwd": cwd })
                .to_string(),
        ];
        // L'ultimo caso è valido: gli altri no.
        for case in &cases[..cases.len() - 1] {
            assert!(build(case.as_bytes()).is_none(), "{case}");
        }
        assert!(build(cases[cases.len() - 1].as_bytes()).is_some());
    }

    #[test]
    fn the_post_tool_signals_carry_the_action_digest_and_nothing_else() {
        let mut value = payload("PostToolUse");
        value["tool_name"] = serde_json::json!("Bash");
        value["tool_input"] = serde_json::json!({
            "command": "printf totum-m5 > effect.txt",
            "description": "Write effect"
        });
        let frame = signal_of(built(&value));
        assert_eq!(frame.digest.as_ref().map(|d| d.as_str()), Some(DIGEST));
        // Dell'input esce soltanto l'impronta.
        let text = String::from_utf8(frame.encode().expect("cornice")).expect("utf-8");
        assert!(text.contains(&format!("\"digest\":\"{DIGEST}\"")), "{text}");
        assert!(!text.contains("printf"), "{text}");
        // L'impronta è la stessa della richiesta per la stessa azione.
        assert_eq!(
            request_of(built(&permission_payload())).action.digest,
            ActionDigest::new(DIGEST).expect("impronta")
        );
        // `PreToolUse` non porta l'impronta: non prova l'esecuzione.
        let mut value = value.clone();
        value["hook_event_name"] = serde_json::json!("PreToolUse");
        assert_eq!(signal_of(built(&value)).digest, None);
        // Senza `tool_name`, o con un `tool_name` non stringa, non c'è
        // impronta; il segnale resta valido.
        for tool_name in [serde_json::Value::Null, serde_json::json!(7)] {
            let mut value = payload("PostToolUseFailure");
            value["tool_name"] = tool_name;
            let frame = signal_of(built(&value));
            assert_eq!(frame.event, "PostToolUseFailure");
            assert_eq!(frame.digest, None);
        }
        // `tool_input` assente vale come `null`, come per la richiesta.
        let mut value = payload("PostToolUse");
        value["tool_name"] = serde_json::json!("Bash");
        assert_eq!(
            signal_of(built(&value)).digest,
            Some(ActionDigest::new(action::digest("Bash", None)).expect("impronta"))
        );
    }

    #[test]
    fn a_permission_request_leaves_the_tool_input_in_the_hook() {
        let frame = request_of(built(&permission_payload()));
        assert_eq!(frame.v, signal::FRAME_VERSION);
        assert_eq!(frame.event, "PermissionRequest");
        assert_eq!(frame.session_id, S1);
        assert_eq!(frame.pid, native::parent_pid());
        assert_eq!(frame.cwd, "/t/root");
        assert_eq!(
            frame.action.description,
            "Bash: printf totum-m5 > effect.txt"
        );
        assert_eq!(frame.action.digest.as_str(), DIGEST);
        let text = String::from_utf8(frame.encode().expect("cornice")).expect("utf-8");
        assert_eq!(
            text,
            format!(
                "{{\"v\":1,\"event\":\"PermissionRequest\",\"sessionId\":\"{S1}\",\"pid\":{},\"cwd\":\"/t/root\",\"action\":{{\"description\":\"Bash: printf totum-m5 > effect.txt\",\"digest\":\"{DIGEST}\"}}}}",
                native::parent_pid()
            )
        );
        // Ciò che non è il riassunto non attraversa il socket: gli altri campi
        // dell'input, i suggerimenti, il transcript.
        let mut value = permission_payload();
        value["tool_input"] = serde_json::json!({
            "command": "printf totum-m5 > effect.txt",
            "description": "SECRET-MARKER-5c1d".repeat(10_000)
        });
        value["permission_suggestions"] = serde_json::json!([{
            "type": "addRules",
            "rules": [{ "toolName": "Bash", "ruleContent": "SECRET-MARKER-5c1d" }]
        }]);
        value["transcript_path"] = serde_json::json!("/x/SECRET-MARKER-5c1d.jsonl");
        let frame = request_of(built(&value));
        let text = String::from_utf8(frame.encode().expect("cornice")).expect("utf-8");
        assert!(!text.contains("SECRET"), "{text}");
        assert_eq!(
            frame.action.description,
            "Bash: printf totum-m5 > effect.txt"
        );
        // Un comando lungo mostra l'inizio e la fine: la coda resta visibile,
        // la parte di mezzo no.
        let mut value = permission_payload();
        let long = format!("echo {} TAIL-MARKER", "x".repeat(10_000));
        value["tool_input"] = serde_json::json!({ "command": long });
        let frame = request_of(built(&value));
        let description = &frame.action.description;
        assert_eq!(description.chars().count(), 256);
        assert!(description.starts_with("Bash: echo xxx"), "{description}");
        assert!(description.ends_with("TAIL-MARKER"), "{description}");
        assert_eq!(description.matches('…').count(), 1, "{description}");
        let text = String::from_utf8(frame.encode().expect("cornice")).expect("utf-8");
        assert!(text.len() < 1_024, "{text}");
    }

    #[test]
    fn a_permission_request_without_a_tool_name_produces_no_frame() {
        for tool_name in [
            serde_json::Value::Null,
            serde_json::json!(7),
            serde_json::json!(["Bash"]),
        ] {
            let mut value = permission_payload();
            value["tool_name"] = tool_name.clone();
            assert!(built(&value).is_none(), "{tool_name}");
        }
        let mut value = permission_payload();
        value.as_object_mut().expect("oggetto").remove("tool_name");
        assert!(built(&value).is_none());
        // Senza `tool_input` la cornice c'è lo stesso: vale `null`.
        let mut value = permission_payload();
        value.as_object_mut().expect("oggetto").remove("tool_input");
        let frame = request_of(built(&value));
        assert_eq!(frame.action.description, "Bash: null");
        assert_eq!(frame.action.digest.as_str(), action::digest("Bash", None));
    }

    #[test]
    fn delivery_reaches_the_listener_and_survives_a_missing_socket() {
        let (dir, listener) = temp_socket();
        let path = dir.join("h.sock");
        let frame = signal_of(built(&payload("Stop")));
        deliver(
            &path,
            &frame.encode().expect("cornice"),
            Deadline::after(TOTAL_BUDGET),
        );
        let (mut stream, _) = listener.accept().expect("connessione");
        // Si legge con il lettore dell'adapter: l'altro estremo ha già chiuso.
        let body = frames::read_hook_frame(
            &mut stream,
            Instant::now() + Duration::from_secs(2),
            signal::MAX_FRAME_BYTES,
        )
        .expect("cornice consegnata");
        assert_eq!(decoded_signal(&body), frame);
        // Socket assente e scadenza già trascorsa: niente panico né attesa.
        let started = Instant::now();
        deliver(&dir.join("none.sock"), b"x", Deadline::after(TOTAL_BUDGET));
        deliver(&path, b"x", Deadline::after(Duration::ZERO));
        assert!(started.elapsed() < Duration::from_secs(1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_deadline_clamps_each_phase_to_the_remaining_time() {
        let deadline = Deadline::after(Duration::from_millis(200));
        // Una fase lunga si limita al tempo che resta, meno qualche microsecondo.
        let clamped = deadline
            .clamp(Duration::from_secs(1))
            .expect("tempo rimasto");
        assert!(clamped <= Duration::from_millis(200) && clamped > Duration::from_millis(150));
        // Una fase corta resta entro il proprio budget.
        let short = deadline
            .clamp(Duration::from_millis(5))
            .expect("tempo rimasto");
        assert!(short <= Duration::from_millis(5));
        thread::sleep(Duration::from_millis(250));
        assert_eq!(deadline.clamp(Duration::from_secs(1)), None);
    }

    #[test]
    fn a_listener_that_never_accepts_does_not_block_the_hook() {
        let (dir, _stalled) = temp_socket();
        let started = Instant::now();
        let frame = signal_of(built(&payload("Stop")));
        for _ in 0..3 {
            deliver(
                &dir.join("h.sock"),
                &frame.encode().expect("cornice"),
                Deadline::after(TOTAL_BUDGET),
            );
        }
        assert!(started.elapsed() < Duration::from_millis(900));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Legge la cornice come fa l'adapter e ne estrae il segnale.
    fn decoded_signal(body: &[u8]) -> SignalFrame {
        let (stream, _peer) = UnixStream::pair().expect("pair");
        match signal::HookFrame::decode(body, stream) {
            Some(signal::HookFrame::Signal(frame)) => frame,
            other => panic!("atteso un segnale, trovato {other:?}"),
        }
    }

    #[test]
    fn a_valid_decision_is_confirmed_to_the_adapter() {
        // Le due forme ammesse, e quella senza motivo.
        for reply in [
            &br#"{"v":1,"decision":"allow"}"#[..],
            &br#"{"v":1,"decision":"deny","message":"Not now"}"#[..],
            &br#"{"v":1,"decision":"deny"}"#[..],
        ] {
            let (dir, listener) = temp_socket();
            let received = fake_adapter(listener, Some(reply.to_vec()));
            let frame = request_of(built(&permission_payload()));
            let body = frame.encode().expect("cornice");
            let started = Instant::now();
            await_decision(&dir.join("h.sock"), &body, Deadline::after(TOTAL_BUDGET));
            // L'attesa finisce appena arriva la decisione.
            assert!(started.elapsed() < Duration::from_secs(2));
            let (request, confirmation) = received
                .recv_timeout(Duration::from_secs(2))
                .expect("adapter");
            assert_eq!(request, body);
            assert_eq!(confirmation, decision::encode_confirmation());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn anything_that_is_not_a_valid_decision_leaves_no_confirmation() {
        let replies: Vec<Option<Vec<u8>>> = vec![
            None,
            Some(b"not json".to_vec()),
            Some(br#"{"v":1,"decision":"maybe"}"#.to_vec()),
            Some(br#"{"v":2,"decision":"allow"}"#.to_vec()),
            Some(br#"{"v":1,"decision":"allow","extra":true}"#.to_vec()),
            Some(br#"{"v":1}"#.to_vec()),
            // Una cornice troncata.
            Some(vec![0, 0, 0, 40, b'{']),
        ];
        for (index, reply) in replies.into_iter().enumerate() {
            let (dir, listener) = temp_socket();
            let received = fake_adapter(listener, reply);
            let frame = request_of(built(&permission_payload()));
            await_decision(
                &dir.join("h.sock"),
                &frame.encode().expect("cornice"),
                Deadline::after(TOTAL_BUDGET),
            );
            let (_, rest) = received
                .recv_timeout(Duration::from_secs(2))
                .expect("adapter");
            assert!(rest.is_empty(), "caso {index}: conferma inattesa {rest:?}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_decision_frame_beyond_its_limit_is_refused_by_its_declared_length() {
        // L'attesa della decisione non ha una scadenza propria: se il corpo si
        // allocasse prima di verificarne la lunghezza, una cornice che dichiara
        // oltre il limite terrebbe l'hook ad attendere un corpo che non
        // arriva. La lunghezza dichiarata basta a rifiutarla, subito.
        for declared in [
            (decision::MAX_FRAME_BYTES + 1) as u32,
            64 * 1024,
            u32::MAX,
            0,
        ] {
            let (dir, listener) = temp_socket();
            let (release, released) = mpsc::channel::<()>();
            let adapter = thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("connessione");
                frames::read_hook_frame(
                    &mut stream,
                    Instant::now() + Duration::from_secs(2),
                    signal::MAX_FRAME_BYTES,
                )
                .expect("cornice dall'hook");
                // Solo il prefisso: il corpo non arriva mai e la connessione
                // resta aperta finché la prova non rilascia l'adapter finto.
                stream.write_all(&declared.to_be_bytes()).expect("prefisso");
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut confirmation = None;
                while released.try_recv().is_err() {
                    if let Some(frame) = frames::read_hook_frame(
                        &mut stream,
                        Instant::now() + Duration::from_millis(20),
                        signal::MAX_FRAME_BYTES,
                    ) {
                        confirmation = Some(frame);
                        break;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "l'hook attende ancora il corpo: lunghezza {declared}"
                    );
                }
                confirmation
            });
            let frame = request_of(built(&permission_payload()));
            let started = Instant::now();
            await_decision(
                &dir.join("h.sock"),
                &frame.encode().expect("cornice"),
                Deadline::after(TOTAL_BUDGET),
            );
            let elapsed = started.elapsed();
            release.send(()).expect("rilascio");
            assert!(
                adapter.join().expect("adapter").is_none(),
                "nessuna conferma per la lunghezza {declared}"
            );
            assert!(
                elapsed < Duration::from_secs(1),
                "lunghezza {declared}: l'hook ha atteso {:?}",
                elapsed
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_reason_of_256_four_byte_characters_reaches_the_hook() {
        // Un motivo valido può avere 256 caratteri da 4 byte: 1024 byte, che
        // con l'involucro superano il vecchio limite della cornice e stanno
        // in quello attuale.
        let reason = "\u{1D11E}".repeat(MAX_SHORT_TEXT_CHARS);
        let reply =
            format!("{{\"v\":1,\"decision\":\"deny\",\"message\":\"{reason}\"}}").into_bytes();
        assert!(reply.len() > 1024 && reply.len() <= decision::MAX_FRAME_BYTES);
        let (dir, listener) = temp_socket();
        let received = fake_adapter(listener, Some(reply));
        let frame = request_of(built(&permission_payload()));
        let body = frame.encode().expect("cornice");
        await_decision(&dir.join("h.sock"), &body, Deadline::after(TOTAL_BUDGET));
        let (request, confirmation) = received
            .recv_timeout(Duration::from_secs(2))
            .expect("adapter");
        assert_eq!(request, body);
        assert_eq!(confirmation, decision::encode_confirmation());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_adapter_ends_the_wait_without_a_decision() {
        // Socket assente: niente panico né attesa. (Un adapter che accetta e
        // non risponde mai è un altro caso: l'hook attende senza scadenza
        // propria, come dice la specifica, e lo ferma il `timeout` del plugin.)
        let tmp = std::env::temp_dir().join(format!(
            "tm5-unit-hook-none-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&tmp).expect("directory di prova");
        let frame = request_of(built(&permission_payload()));
        let body = frame.encode().expect("cornice");
        let started = Instant::now();
        await_decision(&tmp.join("none.sock"), &body, Deadline::after(TOTAL_BUDGET));
        await_decision(
            &tmp.join("none.sock"),
            &body,
            Deadline::after(Duration::ZERO),
        );
        assert!(started.elapsed() < Duration::from_secs(1));
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
