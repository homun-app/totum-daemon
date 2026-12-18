//! Server MCP di canale per Claude Code (M6.1).
//!
//! Claude Code lo avvia come server MCP stdio; il server apre una connessione
//! lunga verso il socket dell'adapter, invia la cornice `hello` e inoltra le
//! consegne ricevute come notifiche `notifications/claude/channel` su stdout.
//!
//! Regole (specifica `docs/plans/mvp-m6-1-claude-code-channel.md`):
//!
//! - argomenti: `--socket` e `--session-id` obbligatori, nessun altro,
//!   errori su stderr ed uscita 2;
//! - se la connessione fallisce il server resta inerte: una sola riga su
//!   stderr e MCP continua a servire, senza nuovi tentativi;
//! - stdout parla soltanto il protocollo: risposte JSON-RPC e notifiche, una
//!   riga per messaggio; ogni diagnostica va su stderr;
//! - `initialize` non negozia mai la revisione `2026-07-28`, che Claude Code
//!   non registra;
//! - per ogni `deliver` esattamente una notifica e poi un `outcome`
//!   `written`/`refused`; una cornice malformata o oltre il tetto chiude
//!   soltanto la connessione, mai il processo.

#![deny(unsafe_code)]

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod imp {
    use std::ffi::OsString;
    use std::io::{self, BufRead, BufReader, Read, Write};
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::process;
    use std::sync::{Arc, Mutex};
    use std::thread;

    use serde_json::{Value, json};

    /// Tetto della cornice, come nel socket dell'adapter.
    const MAX_FRAME_BYTES: usize = 24 * 1024;

    /// Revisioni MCP che il server conosce; `2026-07-28` è esclusa di proposito.
    const KNOWN_REVISIONS: [&str; 3] = ["2024-11-05", "2025-03-26", "2025-06-18"];

    /// Revisione offerta quando il client ne chiede una sconosciuta.
    const FALLBACK_REVISION: &str = "2025-06-18";

    const USAGE: &str =
        "uso: totum-claude-channel --socket <percorso assoluto> --session-id <uuid>";

    struct Config {
        socket: PathBuf,
        session_id: String,
    }

    pub(crate) fn main() {
        process::exit(run());
    }

    fn run() -> i32 {
        let Some(config) = parse(std::env::args_os().skip(1)) else {
            eprintln!("{USAGE}");
            return 2;
        };
        let stdout = Arc::new(Mutex::new(io::stdout()));
        match UnixStream::connect(&config.socket) {
            Ok(stream) => {
                let session_id = config.session_id;
                let out = Arc::clone(&stdout);
                thread::spawn(move || read_adapter(stream, session_id, out));
            }
            Err(_) => {
                // Canale assente: MCP deve continuare a servire la sessione.
                eprintln!("totum-claude-channel: canale non disponibile");
            }
        }
        serve_mcp(stdout)
    }

    fn parse(mut args: impl Iterator<Item = OsString>) -> Option<Config> {
        let mut socket: Option<PathBuf> = None;
        let mut session_id: Option<String> = None;
        while let Some(flag) = args.next() {
            let value = args.next()?;
            match flag.to_str()? {
                "--socket" => {
                    if socket.is_some() {
                        return None;
                    }
                    let path = PathBuf::from(value);
                    if !path.is_absolute() {
                        return None;
                    }
                    socket = Some(path);
                }
                "--session-id" => {
                    if session_id.is_some() {
                        return None;
                    }
                    let text = value.to_str()?;
                    if !is_canonical_uuid(text) {
                        return None;
                    }
                    session_id = Some(text.to_owned());
                }
                _ => return None,
            }
        }
        Some(Config {
            socket: socket?,
            session_id: session_id?,
        })
    }

    fn is_canonical_uuid(value: &str) -> bool {
        value.len() == 36
            && value.bytes().enumerate().all(|(index, byte)| match index {
                8 | 13 | 18 | 23 => byte == b'-',
                _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
            })
    }

    /// Ciclo JSON-RPC su stdin/stdout, una riga per messaggio.
    fn serve_mcp(stdout: Arc<Mutex<io::Stdout>>) -> i32 {
        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else {
                return 0;
            };
            if line.trim().is_empty() {
                continue;
            }
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let Some(method) = message["method"].as_str() else {
                continue;
            };
            let Some(id) = message.get("id").cloned() else {
                // Notifica: nessuna risposta né effetto.
                continue;
            };
            let response = match method {
                "initialize" => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": negotiate(&message["params"]["protocolVersion"]),
                        "capabilities": { "experimental": { "claude/channel": {} } },
                        "serverInfo": { "name": "totum-claude-channel", "version": "0" }
                    }
                }),
                "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                _ => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": "metodo sconosciuto" }
                }),
            };
            if write_line(&stdout, &response).is_err() {
                return 0;
            }
        }
        0
    }

    fn negotiate(requested: &Value) -> &'static str {
        let known = requested
            .as_str()
            .and_then(|revision| KNOWN_REVISIONS.iter().copied().find(|k| *k == revision));
        known.unwrap_or(FALLBACK_REVISION)
    }

    fn write_line(stdout: &Arc<Mutex<io::Stdout>>, value: &Value) -> io::Result<()> {
        let Ok(mut out) = stdout.lock() else {
            return Err(io::Error::other("stdout"));
        };
        serde_json::to_writer(&mut *out, value)?;
        out.write_all(b"\n")?;
        out.flush()
    }

    /// Lato adapter: `hello`, poi le cornici `deliver` in arrivo.
    fn read_adapter(stream: UnixStream, session_id: String, stdout: Arc<Mutex<io::Stdout>>) {
        let Ok(mut writer) = stream.try_clone() else {
            return;
        };
        let hello = json!({
            "v": 1,
            "frame": "hello",
            "sessionId": session_id,
            "pid": std::os::unix::process::parent_id(),
        });
        if write_frame(&mut writer, &hello).is_err() {
            return;
        }
        let mut reader = BufReader::new(stream);
        loop {
            let Some(body) = read_frame(&mut reader) else {
                return;
            };
            let Ok(document) = serde_json::from_slice::<Value>(&body) else {
                return;
            };
            if document["v"] != json!(1) || document["frame"] != json!("deliver") {
                return;
            }
            let (Some(request_id), Some(text)) =
                (document["requestId"].as_str(), document["text"].as_str())
            else {
                return;
            };
            let notification = json!({
                "jsonrpc": "2.0",
                "method": "notifications/claude/channel",
                "params": {
                    "content": text,
                    "meta": {
                        "totum_request": request_id,
                        "totum_session": session_id,
                    }
                }
            });
            let status = match write_line(&stdout, &notification) {
                Ok(()) => "written",
                Err(_) => "refused",
            };
            let outcome = json!({
                "v": 1,
                "frame": "outcome",
                "requestId": request_id,
                "status": status,
            });
            if write_frame(&mut writer, &outcome).is_err() {
                return;
            }
        }
    }

    /// Legge una cornice; `None` su EOF, cornice oltre il tetto o errore.
    fn read_frame(reader: &mut impl Read) -> Option<Vec<u8>> {
        let mut prefix = [0u8; 4];
        reader.read_exact(&mut prefix).ok()?;
        let length = u32::from_be_bytes(prefix) as usize;
        if length > MAX_FRAME_BYTES {
            return None;
        }
        let mut body = vec![0u8; length];
        reader.read_exact(&mut body).ok()?;
        Some(body)
    }

    fn write_frame(writer: &mut impl Write, value: &Value) -> io::Result<()> {
        let body = serde_json::to_vec(value)?;
        if body.len() > MAX_FRAME_BYTES {
            return Err(io::Error::other("cornice oltre il tetto"));
        }
        writer.write_all(&(body.len() as u32).to_be_bytes())?;
        writer.write_all(&body)?;
        writer.flush()
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn main() {
    imp::main();
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn main() {
    eprintln!("Claude Code adapter: macOS and Linux only");
    std::process::exit(2);
}
