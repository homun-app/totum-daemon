//! Comandi del controller di prova (M3.2, AD-032): `watch`, `decide` e `reply`.
//!
//! I tre comandi sono il primo client della superficie B e usano il client
//! della libreria del daemon ([`totum_daemon::controller`]): qui ci sono
//! soltanto gli argomenti, la presentazione e i codici di uscita. Gli usi
//! errati escono con 2 prima di toccare lo stato o la rete.
//!
//! - **Codici di uscita.** 0 riuscito; 1 rifiutato, fallito o negato; 2 uso
//!   errato; 3 daemon non raggiungibile, endpoint assente o `local-test` non
//!   abilitato; 4 esito sconosciuto.
//! - **`watch`.** Apre uno stream, stampa lo snapshot proiettato e poi segue
//!   le consegne; senza `--once` riconnette con l'ultimo cursore se la
//!   connessione cade o tace per tre battiti, per al più trenta secondi.
//! - **`decide` e `reply`.** Cercano la richiesta nello snapshot, decidono
//!   prima della rete se il comando è ammissibile — formato degli
//!   identificatori di sessione e di richiesta compreso — lo inviano e
//!   attendono l'esito con la ricevuta e, se non è definitiva, con le
//!   consultazioni.
//!
//! Su Windows l'endpoint del controller arriva con M3.3: i tre comandi escono
//! con 3 e lo dicono.

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
use std::process::ExitCode;

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn unavailable(command: &str) -> ExitCode {
    eprintln!("totum: {command} non ancora disponibile su Windows");
    ExitCode::from(3)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod local {
    use std::ffi::OsString;
    use std::io::Write;
    use std::path::Path;
    use std::process::ExitCode;
    use std::thread;
    use std::time::Instant;

    use totum_daemon::administration::request_kind_name;
    use totum_daemon::controller::{
        self, Body, Client, CommandLookupOutcome, ControllerError, ControllerMessage, Decision,
        Exit, Projection, RequestKind, RequestState, RiskClass,
    };
    use totum_daemon::controller_registry::LOCAL_TEST_ID;

    use super::super::{strings, usage_error};

    /// Una riga sullo standard output, svuotata a ogni fine riga. Falso se lo
    /// standard output è chiuso: non c'è più nessuno che legge.
    fn emit(line: &str) -> bool {
        let mut out = std::io::stdout().lock();
        out.write_all(line.as_bytes())
            .and_then(|()| out.write_all(b"\n"))
            .is_ok()
    }

    /// Diagnosi di un errore del client con il codice di uscita della
    /// specifica. Quando il daemon non è raggiungibile la diagnosi nomina
    /// `local-test` e i due comandi che servono.
    fn failed(error: ControllerError) -> ExitCode {
        let hint = match error.exit() {
            Exit::Unreachable => format!(
                "; per abilitare il controller di prova: `totum controllers {LOCAL_TEST_ID} enable --confirm`, poi riavvia il daemon"
            ),
            _ => String::new(),
        };
        eprintln!("totum: {error}{hint}");
        ExitCode::from(error.exit().code())
    }

    /// Esito sconosciuto di un comando già inviato: il daemon non ne ha
    /// confermato l'esito e il comando non si ripete.
    fn unknown(command: &str, why: &str) -> ExitCode {
        eprintln!("totum: esito del comando {command} sconosciuto: {why}");
        ExitCode::from(4)
    }

    /// Si collega all'endpoint e apre lo stream. Quando il daemon non è
    /// raggiungibile riprova a intervalli fino a `until` — `totum watch`
    /// concede trenta secondi a ogni riconnessione, `decide` e `reply` un solo
    /// tentativo. Un rifiuto dell'account del server non si riprova.
    fn connect(
        endpoint: &Path,
        cursor: Option<&str>,
        until: Instant,
    ) -> Result<Client, ControllerError> {
        let mut reported = false;
        loop {
            let opened = Client::connect(endpoint).and_then(|mut client| {
                client.open(cursor)?;
                Ok(client)
            });
            match opened {
                Ok(client) => return Ok(client),
                Err(
                    error @ (ControllerError::EndpointAbsent { .. }
                    | ControllerError::Connect { .. }),
                ) if Instant::now() < until => {
                    if !reported {
                        eprintln!(
                            "totum: daemon non raggiungibile: {error}; nuovi tentativi per {:?}",
                            controller::RECONNECT_LIMIT
                        );
                        reported = true;
                    }
                    thread::sleep(controller::RECONNECT_INTERVAL);
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn endpoint() -> Result<std::path::PathBuf, ExitCode> {
        controller::controller_endpoint().map_err(failed)
    }

    pub(crate) fn watch(rest: &[OsString]) -> ExitCode {
        let mut json = false;
        let mut once = false;
        for word in strings(rest) {
            match word.as_str() {
                "--json" if !json => json = true,
                "--once" if !once => once = true,
                "--json" | "--once" => {
                    return usage_error(format!("opzione ripetuta per watch: {word}"));
                }
                other => {
                    return usage_error(format!("argomento non supportato per watch: {other}"));
                }
            }
        }
        let endpoint = match endpoint() {
            Ok(endpoint) => endpoint,
            Err(code) => return code,
        };

        let mut cursor: Option<String> = None;
        // La prima connessione è un tentativo solo: senza daemon l'uscita è
        // immediata. Alle riconnessioni successive `watch` concede trenta
        // secondi, un tentativo al secondo.
        let mut retry_until = Instant::now();
        'connection: loop {
            let mut client = match connect(&endpoint, cursor.as_deref(), retry_until) {
                Ok(client) => client,
                Err(error) => return failed(error),
            };
            let mut projection = Projection::new();
            // Vero finché lo stream non è aperto: manca lo snapshot.
            let mut awaiting = true;
            loop {
                let patience = if awaiting {
                    controller::REPLY_PATIENCE
                } else {
                    controller::SILENCE_LIMIT
                };
                let message = match client.receive(Some(patience)) {
                    Ok(message) => message,
                    Err(ControllerError::Silent) if awaiting => {
                        return failed(ControllerError::Unexpected {
                            detail: "lo stream non si è aperto entro il tempo di attesa".to_owned(),
                        });
                    }
                    Err(error) if once => return failed(error),
                    Err(ControllerError::Silent) => {
                        // Tre battiti mancati: la connessione si considera
                        // caduta e si riprende con l'ultimo cursore.
                        eprintln!(
                            "totum: nessun messaggio dal daemon per {:?}; riconnessione con l'ultimo cursore",
                            controller::SILENCE_LIMIT
                        );
                        retry_until = Instant::now() + controller::RECONNECT_LIMIT;
                        continue 'connection;
                    }
                    Err(error) => {
                        eprintln!(
                            "totum: connessione con il daemon caduta ({error}); riconnessione con l'ultimo cursore"
                        );
                        retry_until = Instant::now() + controller::RECONNECT_LIMIT;
                        continue 'connection;
                    }
                };
                if json {
                    match controller::encode_line(&message) {
                        Ok(line) => {
                            if !emit(&line) {
                                return ExitCode::SUCCESS;
                            }
                        }
                        Err(error) => return failed(error),
                    }
                }
                match &message.body {
                    Body::Controller(ControllerMessage::StreamSnapshot(part)) => {
                        for document in &part.events {
                            projection.apply(document);
                        }
                        if let Some(part_cursor) = &part.cursor {
                            cursor = Some(part_cursor.as_str().to_owned());
                            awaiting = false;
                            if !json {
                                for line in controller::snapshot_lines(&projection) {
                                    if !emit(&line) {
                                        return ExitCode::SUCCESS;
                                    }
                                }
                            }
                            if once {
                                return ExitCode::SUCCESS;
                            }
                        }
                    }
                    Body::Controller(ControllerMessage::StreamResumed(resumed)) => {
                        cursor = Some(resumed.cursor.as_str().to_owned());
                        awaiting = false;
                    }
                    Body::Controller(ControllerMessage::ResyncRequired(resync)) => {
                        // Il cursore non vale più: sulla stessa connessione si
                        // chiede uno snapshot nuovo.
                        if !json && !emit(&controller::resync_line(resync.reason)) {
                            return ExitCode::SUCCESS;
                        }
                        cursor = None;
                        awaiting = true;
                        if let Err(error) = client.open(None) {
                            if once {
                                return failed(error);
                            }
                            continue 'connection;
                        }
                    }
                    Body::Controller(ControllerMessage::StreamDelivery(delivery)) => {
                        cursor = Some(delivery.cursor.as_str().to_owned());
                        if !json
                            && let Some(line) = controller::document_line(&delivery.message)
                            && !emit(&line)
                        {
                            return ExitCode::SUCCESS;
                        }
                    }
                    Body::Controller(ControllerMessage::Heartbeat(beat)) => {
                        if let Some(beat_cursor) = &beat.cursor {
                            cursor = Some(beat_cursor.as_str().to_owned());
                        }
                    }
                    _ => {
                        // Un messaggio che lo stream non produce: la
                        // connessione non è affidabile.
                        if once {
                            return failed(ControllerError::Unexpected {
                                detail: message.message_type().wire_name().to_owned(),
                            });
                        }
                        continue 'connection;
                    }
                }
            }
        }
    }

    /// Argomenti di `decide` e `reply`: le parole posizionali, la conferma e
    /// il motivo facoltativo di `reject`.
    struct Arguments {
        positional: Vec<String>,
        confirm: bool,
        reason: Option<String>,
    }

    fn arguments(
        command: &str,
        rest: &[OsString],
        allows_reason: bool,
    ) -> Result<Arguments, ExitCode> {
        let words = strings(rest);
        let mut parsed = Arguments {
            positional: Vec::new(),
            confirm: false,
            reason: None,
        };
        let mut index = 0;
        while let Some(word) = words.get(index) {
            if word == "--confirm" {
                if parsed.confirm {
                    return Err(usage_error(format!(
                        "opzione ripetuta per {command}: --confirm"
                    )));
                }
                parsed.confirm = true;
            } else if word == "--reason" || word.starts_with("--reason=") {
                if !allows_reason {
                    return Err(usage_error(format!(
                        "--reason non è un'opzione di {command}"
                    )));
                }
                if parsed.reason.is_some() {
                    return Err(usage_error(format!(
                        "opzione ripetuta per {command}: --reason"
                    )));
                }
                let value = match word.strip_prefix("--reason=") {
                    Some(value) => value.to_owned(),
                    None => match words.get(index + 1) {
                        Some(value) => {
                            index += 1;
                            value.clone()
                        }
                        None => return Err(usage_error("manca il valore di --reason")),
                    },
                };
                parsed.reason = Some(value);
            } else if word.starts_with("--") {
                return Err(usage_error(format!(
                    "opzione non riconosciuta per {command}: {word}"
                )));
            } else {
                parsed.positional.push(word.clone());
            }
            index += 1;
        }
        Ok(parsed)
    }

    pub(crate) fn decide(rest: &[OsString]) -> ExitCode {
        let parsed = match arguments("decide", rest, true) {
            Ok(parsed) => parsed,
            Err(code) => return code,
        };
        let [session, request, action] = parsed.positional.as_slice() else {
            return usage_error(
                "uso: totum decide <sessione> <richiesta> approve|reject [--reason <testo>] [--confirm]",
            );
        };
        let decision = match (action.as_str(), parsed.reason.as_deref()) {
            ("approve", None) => Decision::Approve,
            ("approve", Some(_)) => {
                return usage_error("--reason vale soltanto con l'azione reject");
            }
            ("reject", reason) => Decision::Reject { reason },
            (other, _) => {
                return usage_error(format!(
                    "azione sconosciuta per decide: {other} (approve oppure reject)"
                ));
            }
        };
        // Il formato del motivo si decide qui, prima dello stato e della rete.
        if let Err(error) = controller::check_decision(decision) {
            return usage_error(error);
        }
        command(session, request, decision, parsed.confirm)
    }

    pub(crate) fn reply(rest: &[OsString]) -> ExitCode {
        let parsed = match arguments("reply", rest, false) {
            Ok(parsed) => parsed,
            Err(code) => return code,
        };
        let [session, request, text] = parsed.positional.as_slice() else {
            return usage_error("uso: totum reply <sessione> <richiesta> <testo> [--confirm]");
        };
        let decision = Decision::Reply { text };
        // Il formato del testo si decide qui, prima dello stato e della rete.
        if let Err(error) = controller::check_decision(decision) {
            return usage_error(error);
        }
        command(session, request, decision, parsed.confirm)
    }

    /// `totum decide` e `totum reply`: cercano la richiesta nello snapshot,
    /// inviano il comando e attendono l'esito.
    fn command(session: &str, request: &str, decision: Decision<'_>, confirm: bool) -> ExitCode {
        // Gli identificatori devono avere il formato del contratto. Fuori
        // formato è un uso errato, deciso prima dello stato e della rete: non
        // una richiesta sconosciuta, che si cerca nello snapshot.
        let (session_id, request_id) = match controller::check_identifiers(session, request) {
            Ok(identifiers) => identifiers,
            Err(error) => return usage_error(error),
        };
        let endpoint = match endpoint() {
            Ok(endpoint) => endpoint,
            Err(code) => return code,
        };
        let mut client = match connect(&endpoint, None, Instant::now()) {
            Ok(client) => client,
            Err(error) => return failed(error),
        };

        // 1. Lo snapshot e l'ultimo `requestUpdate` della coppia.
        let mut projection = Projection::new();
        let update = loop {
            let message = match client.receive(Some(controller::REPLY_PATIENCE)) {
                Ok(message) => message,
                Err(error) => return failed(error),
            };
            if let Body::Controller(ControllerMessage::StreamSnapshot(part)) = &message.body {
                for document in &part.events {
                    projection.apply(document);
                }
                if part.is_final {
                    break projection.request(&session_id, &request_id).cloned();
                }
            }
        };
        let Some(update) = update else {
            eprintln!("totum: richiesta sconosciuta: {request} della sessione {session}");
            return ExitCode::from(1);
        };
        if update.state != RequestState::Pending {
            eprintln!(
                "totum: la richiesta {request} della sessione {session} non è più decidibile: stato {}",
                update.state.wire_name()
            );
            return ExitCode::from(1);
        }
        let (mine, other, expected) = match decision {
            Decision::Reply { .. } => ("reply", "decide", RequestKind::Input),
            _ => ("decide", "reply", RequestKind::Approval),
        };
        if update.request.kind != expected {
            eprintln!(
                "totum: tipo di richiesta {request}: {} non si gestisce con `{mine}`; usa `totum {other}`",
                request_kind_name(update.request.kind)
            );
            return ExitCode::from(1);
        }

        // 2. Una classe `high` richiede la conferma esplicita: senza, nulla
        //    parte.
        if update.request.risk == RiskClass::High && !confirm {
            eprintln!(
                "totum: conferma esplicita richiesta: la richiesta {request} della sessione {session} è di classe high; ripeti con --confirm"
            );
            return ExitCode::from(1);
        }

        // 3. Il comando, con la revisione e l'impronta dello snapshot.
        let command_id = match controller::new_command_id() {
            Ok(command_id) => command_id,
            Err(error) => return failed(error),
        };
        let sent =
            controller::decision(&command_id, session_id.as_str(), &update, decision, confirm)
                .and_then(controller::submit_message)
                .and_then(|message| client.send(&message));
        if let Err(error) = sent {
            return failed(error);
        }

        // 4. L'esito: la ricevuta, poi le consultazioni ogni 200 ms fino a
        //       dieci secondi se non è definitiva.
        let deadline = Instant::now() + controller::OUTCOME_LIMIT;
        let mut next_lookup = Instant::now() + controller::LOOKUP_INTERVAL;
        loop {
            if Instant::now() >= deadline {
                return unknown(command_id.as_str(), "nessun esito entro i 10 secondi");
            }
            let patience = deadline
                .saturating_duration_since(Instant::now())
                .min(controller::LOOKUP_INTERVAL);
            match client.receive(Some(patience)) {
                Ok(message) => {
                    let receipt = match &message.body {
                        Body::Controller(ControllerMessage::CommandReceipt(receipt))
                            if receipt.command_id == command_id =>
                        {
                            Some(receipt)
                        }
                        Body::Controller(ControllerMessage::CommandLookupResult(result))
                            if result.command_id == command_id =>
                        {
                            match &result.result {
                                CommandLookupOutcome::Found { receipt } => Some(receipt),
                                CommandLookupOutcome::NotFound => None,
                            }
                        }
                        // Consegne e battiti si ignorano.
                        _ => None,
                    };
                    if let Some(receipt) = receipt
                        && let Some(exit) = controller::command_exit(receipt.state)
                    {
                        println!("{}", controller::receipt_line(receipt));
                        return ExitCode::from(exit.code());
                    }
                }
                Err(ControllerError::Silent) => {}
                Err(error) => return unknown(command_id.as_str(), &error.to_string()),
            }
            if Instant::now() >= next_lookup {
                let sent = controller::lookup_message(&command_id)
                    .and_then(|message| client.send(&message));
                if let Err(error) = sent {
                    return unknown(command_id.as_str(), &error.to_string());
                }
                next_lookup = Instant::now() + controller::LOOKUP_INTERVAL;
            }
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use local::{decide, reply, watch};
