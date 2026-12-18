//! Agente ACP finto, **soltanto di prova**: è il figlio dell'adapter nelle
//! prove di integrazione (`tests/acp_flow.rs`). Non è un prodotto, non fa nulla
//! di reale, non apre rete e non viene mai avviato dal daemon.
//!
//! Parla lo stesso JSON-RPC ACP dell'adapter e recita una scena fissa, con
//! pochi argomenti che ne cambiano il comportamento:
//!
//! - `--root <percorso>` (obbligatorio): radice osservata, con cui nascono le
//!   directory delle sessioni elencate;
//! - `--log <percorso>` (obbligatorio): registro di righe ricevute (`IN`),
//!   inviate (`OUT`) ed eventi interni (`EVT`);
//! - `--protocol-version <n>`: versione dichiarata in risposta a
//!   `initialize` (predefinita 1);
//! - `--no-list`, `--no-resume`, `--no-load`: capacità non annunciate;
//! - `--slow-init-ms <n>`: attesa prima di rispondere a `initialize`;
//! - `--auth-required`: `session/list` risponde con `-32000`;
//! - `--garbage`: prima di rispondere a `initialize` scrive una riga che non
//!   è JSON e una oltre il limite di lettura; subito dopo richiede
//!   `fs/read_text_file`, manda una notifica sconosciuta e un aggiornamento
//!   per una sessione ignota;
//! - `--exit-at-start`: termina appena avviato, prima di leggere o rispondere
//!   a `initialize` (l'handshake non si completa);
//! - `--exit-on-prompt`: termina appena riceve `session/prompt`;
//! - `--refuse <sessione>`: `session/resume` e `session/load` rispondono con
//!   un errore per quella sessione.
//!
//! Le sessioni hanno identificativi fissi (`s-alpha`, `s-beta`, …) e il
//! comportamento di un turno dipende dal nome: `s-plain` risponde subito
//! `end_turn`, `s-error` fallisce, le altre chiedono un permesso con opzioni
//! diverse, `s-stop` risponde `cancelled` soltanto dopo `session/cancel` e
//! `s-hang` non risponde mai al prompt. Anche il `title` della chiamata di
//! strumento cambia con la sessione (`tool_title`): è l'unico testo
//! dell'agente che arriva a Totum, neutralizzato, nella descrizione del
//! permesso. I titoli delle sessioni, i testi, i comandi, il contenuto e le
//! posizioni delle chiamate contengono la parola `SECRET`: le prove verificano
//! che non arrivino mai all'hub.

#![deny(unsafe_code)]

use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use serde_json::{Value, json};
use totum_adapter_acp::acp;

/// Una riga oltre il limite di lettura dell'adapter (8 MiB).
const OVERSIZED_LINE_BYTES: usize = 8 * 1024 * 1024 + 64;

/// Il `title` della chiamata di strumento di un turno, secondo la sessione:
/// normale, assente (`null`), ingannevole o lungo. È l'unico testo
/// dell'agente che arriva a Totum, neutralizzato, nella descrizione del
/// permesso.
fn tool_title(session_id: &str) -> Value {
    match session_id {
        "s-beta" => Value::Null,
        "s-gamma" => {
            json!("Run\u{202E} shell\u{200B} command\t\nrm\u{061C}-rf /tmp/build\u{2066}  \u{2069}")
        }
        "s-expire" => json!(format!("Run shell command: {}", "x".repeat(600))),
        _ => json!("shell: rm -rf /tmp/build"),
    }
}

struct Options {
    root: PathBuf,
    log: PathBuf,
    protocol_version: u64,
    no_list: bool,
    no_resume: bool,
    no_load: bool,
    slow_init_ms: u64,
    auth_required: bool,
    garbage: bool,
    exit_at_start: bool,
    exit_on_prompt: bool,
    refuse: Option<String>,
}

impl Options {
    fn parse() -> Result<Self, String> {
        let mut options = Self {
            root: PathBuf::new(),
            log: PathBuf::new(),
            protocol_version: acp::PROTOCOL_VERSION,
            no_list: false,
            no_resume: false,
            no_load: false,
            slow_init_ms: 0,
            auth_required: false,
            garbage: false,
            exit_at_start: false,
            exit_on_prompt: false,
            refuse: None,
        };
        let mut args = std::env::args().skip(1);
        while let Some(flag) = args.next() {
            let mut value = || {
                args.next()
                    .ok_or_else(|| format!("missing value for {flag}"))
            };
            match flag.as_str() {
                // L'argomento che il profilo `gemini` aggiunge all'agente.
                "--acp" => {}
                "--root" => options.root = PathBuf::from(value()?),
                "--log" => options.log = PathBuf::from(value()?),
                "--protocol-version" => {
                    options.protocol_version = value()?
                        .parse()
                        .map_err(|_| "invalid --protocol-version".to_string())?
                }
                "--no-list" => options.no_list = true,
                "--no-resume" => options.no_resume = true,
                "--no-load" => options.no_load = true,
                "--slow-init-ms" => {
                    options.slow_init_ms = value()?
                        .parse()
                        .map_err(|_| "invalid --slow-init-ms".to_string())?
                }
                "--auth-required" => options.auth_required = true,
                "--garbage" => options.garbage = true,
                "--exit-at-start" => options.exit_at_start = true,
                "--exit-on-prompt" => options.exit_on_prompt = true,
                "--refuse" => options.refuse = Some(value()?),
                other => return Err(format!("unknown argument: {other}")),
            }
        }
        if options.root.as_os_str().is_empty() || options.log.as_os_str().is_empty() {
            return Err("--root and --log are required".to_string());
        }
        Ok(options)
    }
}

struct FakeAgent {
    options: Options,
    stdout: io::Stdout,
    log: File,
    next_request_id: u64,
}

impl FakeAgent {
    fn record(&mut self, kind: &str, text: &str) {
        let _ = writeln!(self.log, "{kind}\t{text}");
        let _ = self.log.flush();
    }

    fn write_line(&mut self, line: &str) {
        let _ = self.stdout.write_all(line.as_bytes());
        let _ = self.stdout.write_all(b"\n");
        let _ = self.stdout.flush();
    }

    fn send(&mut self, value: &Value) {
        let line = value.to_string();
        self.write_line(&line);
        self.record("OUT", &line);
    }

    fn reply(&mut self, id: &Value, result: Value) {
        self.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    fn reply_error(&mut self, id: &Value, code: i64, message: &str) {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": code, "message": message}
        }));
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// Una richiesta all'adapter: restituisce l'identificatore per riconoscerne
    /// la risposta.
    fn next_request(&mut self, method: &str, params: Value) -> Value {
        self.next_request_id += 1;
        let id = json!(format!("req-{}", self.next_request_id));
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }));
        id
    }

    fn session_update(&mut self, session_id: &str, update: Value) {
        self.notify(
            acp::SESSION_UPDATE,
            json!({"sessionId": session_id, "update": update}),
        );
    }

    fn agent_capabilities(&self) -> Value {
        let mut session_capabilities = json!({});
        if !self.options.no_list {
            session_capabilities["list"] = json!({});
        }
        if !self.options.no_resume {
            session_capabilities["resume"] = json!({"payload": false});
        }
        json!({
            "loadSession": !self.options.no_load,
            "sessionCapabilities": session_capabilities
        })
    }

    /// Le due pagine di `session/list`: dentro e fuori dalla radice.
    fn list_page(&self, cursor: Option<&str>) -> Value {
        let root = self.options.root.to_string_lossy().into_owned();
        let session = |id: &str, cwd: String| {
            json!({
                "sessionId": id,
                "cwd": cwd,
                "title": format!("TITLE-SECRET-{id}"),
                "updatedAt": "2026-12-18T10:00:00Z"
            })
        };
        match cursor {
            None => json!({
                "sessions": [
                    session("s-alpha", format!("{root}/alpha")),
                    // Condivide il prefisso della radice come stringa.
                    session("s-outside", format!("{root}-evil")),
                    session("s-beta", format!("{root}/beta/sub")),
                ],
                "nextCursor": "p2"
            }),
            Some("p2") => json!({
                "sessions": [
                    session("s-gamma", root.clone()),
                    session("s-expire", format!("{root}/expire")),
                    session("s-stop", format!("{root}/stop")),
                    session("s-hang", format!("{root}/hang")),
                    session("s-plain", format!("{root}/plain")),
                    session("s-error", format!("{root}/error")),
                    session("s-auth", format!("{root}/auth")),
                    session("s-refuses", format!("{root}/refuses")),
                    // Non assoluta: fuori dalla radice.
                    session("s-relative", "relative/path".to_string()),
                ]
            }),
            Some(other) => json!({"error": other}),
        }
    }

    /// Attende una riga dell'adapter che soddisfi `done`, servendo nel
    /// frattempo tutto ciò che arriva.
    fn wait_for(
        &mut self,
        reader: &mut BufReader<io::Stdin>,
        done: impl Fn(&Value) -> bool,
    ) -> Option<Value> {
        loop {
            let value = self.read_line(reader)?;
            if done(&value) {
                return Some(value);
            }
            self.serve(reader, value);
        }
    }

    fn read_line(&mut self, reader: &mut BufReader<io::Stdin>) -> Option<Value> {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => return None,
            Ok(_) => {}
            Err(_) => return None,
        }
        if line.trim().is_empty() {
            return self.read_line(reader);
        }
        self.record("IN", line.trim_end());
        serde_json::from_str(&line).ok()
    }

    /// Serve una riga dell'adapter: richiesta, notifica o risposta.
    fn serve(&mut self, reader: &mut BufReader<io::Stdin>, value: Value) {
        if let Some(method) = value.get("method").and_then(Value::as_str) {
            let params = value.get("params").cloned().unwrap_or(Value::Null);
            match value.get("id") {
                Some(id) => self.handle_request(reader, id.clone(), method, params),
                None => self.record("EVT", &format!("notification {method} {params}")),
            }
            return;
        }
        if let Some(id) = value.get("id") {
            let result = value
                .get("result")
                .cloned()
                .unwrap_or_else(|| value["error"].clone());
            self.record("EVT", &format!("response-for {id} {result}"));
        }
    }

    fn handle_request(
        &mut self,
        reader: &mut BufReader<io::Stdin>,
        id: Value,
        method: &str,
        params: Value,
    ) {
        self.record("EVT", &format!("request {method} {params}"));
        let session_id = params
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        match method {
            acp::INITIALIZE => {
                if self.options.garbage {
                    // Le righe spurie precedono la risposta, così chi legge le
                    // ha già tutte quando vede il runtime pronto.
                    self.write_line("this is not json");
                    self.record("EVT", "garbage not-json");
                    let oversized = "x".repeat(OVERSIZED_LINE_BYTES);
                    self.write_line(&oversized);
                    self.record("EVT", "garbage oversized");
                }
                if self.options.slow_init_ms > 0 {
                    std::thread::sleep(Duration::from_millis(self.options.slow_init_ms));
                }
                self.reply(
                    &id,
                    json!({
                        "protocolVersion": self.options.protocol_version,
                        "agentCapabilities": self.agent_capabilities(),
                        "agentInfo": {
                            "name": "totum-acp-fake-agent",
                            "title": "Fake",
                            "version": "0.0.7"
                        }
                    }),
                );
                if self.options.garbage {
                    // Una richiesta che l'adapter non serve, una notifica
                    // sconosciuta e un aggiornamento di una sessione ignota.
                    self.next_request(
                        "fs/read_text_file",
                        json!({"sessionId": "s-alpha", "path": "/etc/hosts"}),
                    );
                    self.notify("foo/bar", json!({}));
                    self.session_update(
                        "s-ghost",
                        json!({
                            "sessionUpdate": "agent_message_chunk",
                            "content": {"type": "text", "text": "CHUNK-SECRET"}
                        }),
                    );
                }
            }
            acp::SESSION_LIST => {
                if self.options.auth_required {
                    self.reply_error(&id, acp::AUTH_REQUIRED, "Authentication required");
                    return;
                }
                let cursor = params
                    .get("cursor")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if self.options.no_list {
                    self.reply_error(&id, acp::METHOD_NOT_FOUND, "Method not found");
                } else {
                    self.reply(&id, self.list_page(cursor.as_deref()));
                }
            }
            acp::SESSION_RESUME | acp::SESSION_LOAD => {
                if self.options.refuse.as_deref() == Some(session_id.as_str()) {
                    self.reply_error(&id, -32602, "Session not found");
                    return;
                }
                if method == acp::SESSION_LOAD {
                    // La replica della storia precede la risposta.
                    for update in [
                        json!({
                            "sessionUpdate": "agent_message_chunk",
                            "content": {"type": "text", "text": "REPLAY-SECRET"}
                        }),
                        json!({
                            "sessionUpdate": "tool_call",
                            "toolCallId": "replay",
                            "title": "REPLAY-SECRET",
                            "kind": "execute",
                            "status": "in_progress"
                        }),
                        json!({
                            "sessionUpdate": "agent_thought_chunk",
                            "content": {"type": "text", "text": "REPLAY-SECRET"}
                        }),
                    ] {
                        self.session_update(&session_id, update);
                    }
                }
                self.reply(&id, json!({"modes": Value::Null}));
            }
            acp::SESSION_PROMPT => self.run_turn(reader, id, session_id, params),
            _ => self.reply_error(&id, acp::METHOD_NOT_FOUND, "Method not found"),
        }
    }

    /// Un turno: un aggiornamento, una chiamata di strumento, una richiesta di
    /// permesso e la risposta al prompt.
    fn run_turn(
        &mut self,
        reader: &mut BufReader<io::Stdin>,
        id: Value,
        session_id: String,
        params: Value,
    ) {
        self.record("EVT", &format!("prompt {session_id} {params}"));
        if self.options.exit_on_prompt {
            let _ = self.log.flush();
            let _ = self.stdout.flush();
            std::process::exit(0);
        }
        let chunk = |text: &str| {
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": text}
            })
        };
        match session_id.as_str() {
            "s-error" => return self.reply_error(&id, -32603, "boom"),
            "s-auth" => {
                return self.reply_error(&id, acp::AUTH_REQUIRED, "Authentication required");
            }
            "s-plain" => {
                self.session_update(&session_id, chunk("CHUNK-SECRET"));
                return self.reply(&id, json!({"stopReason": "end_turn"}));
            }
            _ => {}
        }
        self.session_update(&session_id, chunk("CHUNK-SECRET"));
        let option = |id: &str, kind: &str| json!({"optionId": id, "name": format!("NAME-SECRET-{id}"), "kind": kind});
        let options: Vec<Value> = match session_id.as_str() {
            // Nessuna opzione che concede una volta sola.
            "s-beta" => vec![
                option("always", "allow_always"),
                option("reject", "reject_once"),
            ],
            // Nessuna opzione che rifiuta una volta sola.
            "s-gamma" => vec![
                option("allow", "allow_once"),
                option("never", "reject_always"),
            ],
            _ => vec![
                option("always", "allow_always"),
                option("allow", "allow_once"),
                option("reject", "reject_once"),
            ],
        };
        let mut tool_call = json!({
            "toolCallId": "tc-1",
            "title": tool_title(&session_id),
            "kind": "execute",
            "status": "pending",
            "rawInput": {"command": "rm -rf /SECRET-CMD"},
            "content": [{"type": "content", "content": {"type": "text", "text": "CONTENT-SECRET"}}],
            "locations": [{"path": "/tmp/LOCATION-SECRET"}]
        });
        tool_call["sessionUpdate"] = json!("tool_call");
        self.session_update(&session_id, tool_call.clone());
        tool_call
            .as_object_mut()
            .expect("oggetto")
            .remove("sessionUpdate");
        let permission = self.next_request(
            acp::SESSION_REQUEST_PERMISSION,
            json!({"sessionId": session_id, "toolCall": tool_call, "options": options}),
        );
        // Un aggiornamento arriva mentre il permesso è ancora aperto: non è
        // una decisione e non deve contare come tale.
        self.session_update(&session_id, chunk("CHUNK-SECRET"));
        let Some(answer) = self.wait_for(reader, |value| {
            value.get("id") == Some(&permission)
                && (value.get("result").is_some() || value.get("error").is_some())
        }) else {
            return;
        };
        let outcome = answer["result"]["outcome"].clone();
        self.record("EVT", &format!("permission {session_id} {outcome}"));
        if session_id == "s-hang" {
            // Il prompt resta per sempre senza risposta.
            return;
        }
        if session_id == "s-stop" {
            // Il turno resta in corso finché arriva `session/cancel`.
            let cancelled = self.wait_for(reader, |value| {
                value.get("method").and_then(Value::as_str) == Some(acp::SESSION_CANCEL)
                    && value["params"]["sessionId"] == json!(session_id)
            });
            if cancelled.is_none() {
                return;
            }
            self.record("EVT", &format!("cancel {session_id}"));
            return self.reply(&id, json!({"stopReason": "cancelled"}));
        }
        self.session_update(
            &session_id,
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "tc-1", "status": "in_progress"}),
        );
        self.reply(&id, json!({"stopReason": "end_turn"}));
    }
}

fn main() -> ExitCode {
    let options = match Options::parse() {
        Ok(options) => options,
        Err(message) => {
            let _ = writeln!(io::stderr(), "totum-acp-fake-agent: {message}");
            return ExitCode::from(2);
        }
    };
    let log = match File::create(&options.log) {
        Ok(log) => log,
        Err(error) => {
            let _ = writeln!(io::stderr(), "totum-acp-fake-agent: log: {error}");
            return ExitCode::from(1);
        }
    };
    let mut agent = FakeAgent {
        options,
        stdout: io::stdout(),
        log,
        next_request_id: 0,
    };
    agent.record("EVT", &format!("pid {}", std::process::id()));
    if agent.options.exit_at_start {
        // Sparisce prima di rispondere a `initialize`: per l'adapter è un
        // figlio che parte e termina senza completare l'handshake.
        return ExitCode::SUCCESS;
    }
    let mut reader = BufReader::new(io::stdin());
    // La lettura si chiude da sola: quando l'adapter termina, il suo lato
    // dello standard input dell'agente si chiude e la lettura giunge alla fine.
    while let Some(value) = agent.read_line(&mut reader) {
        agent.serve(&mut reader, value);
    }
    agent.record("EVT", "eof");
    ExitCode::SUCCESS
}
