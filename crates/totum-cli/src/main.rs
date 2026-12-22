//! CLI locale di Totum (D1, D5.1, D10, M3.1, M3.2, M3.3, D15).
//!
//! `status` interroga il canale amministrativo di macOS, Linux e Windows e,
//! quando il rapporto lo porta, stampa il riepilogo dell'hub residente (M2.3).
//! `controllers`, `policy`, `agents`, `autostart` e `doctor` usano la libreria
//! del daemon:
//! le letture non acquisiscono il lock e funzionano anche mentre il daemon è
//! in esecuzione; le modifiche richiedono la radice libera e falliscono con
//! una diagnosi esplicita se il lock è già detenuto. Da D14 `controllers
//! [list]` e `controllers revoke` passano dal daemon quando è in esecuzione,
//! sul canale amministrativo, e dal registro su disco quando è fermo. Le operazioni che
//! ampliano capacità richiedono `--confirm`. `controllers local-test enable`
//! e `disable` attivano e disattivano il controller di prova locale, con nome
//! e grant fissi (M3.1). `watch`, `decide` e `reply` parlano con l'endpoint
//! del controller di prova attraverso il client della libreria del daemon
//! (M3.2; su Windows con la named pipe di M3.3): la CLI non acquisisce una
//! dipendenza dai documenti JSON. Da D15 `daemon start` avvia `totum-daemon`
//! staccato dal terminale e ne attende la prontezza, `daemon stop` ne chiede
//! l'arresto ordinato sul canale amministrativo, e `autostart install`
//! registra `totum-daemon` — accanto a questo eseguibile — e non più la CLI.
//! Da D16 (AD-058) `log` legge il log del daemon — dal canale amministrativo
//! con il daemon acceso, sotto lock quando è fermo — e ogni modifica applicata
//! a daemon fermo è scritta in quel log come `admin.changed`. Da N2 (AD-059)
//! `controllers grants` concede le azioni con `--actions` — è un ampliamento e
//! richiede `--confirm` —, l'elenco dei controller le mostra, e `projects`
//! governa l'elenco locale delle cartelle in cui un telefono può avviare un
//! agente: `list` non acquisisce il lock, `add` richiede `--confirm`, `remove`
//! no. Da N7 (AD-059) i tre comandi passano dal daemon quando risponde —
//! `listLocalProjects`, `addProject` e `removeProject` sul canale
//! amministrativo, serviti dal thread dell'hub con effetto subito — e dal
//! file su disco quando è fermo, dove la modifica vale dal prossimo avvio.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use std::process::ExitStatus;

use totum_daemon::administration::{
    self, Administration, Confirmation, ControllerGrants, POLICY_FILE, agents,
    controller_action_names, is_project_id, parse_controller_action, parse_request_kind,
    parse_risk_class, request_kind_name, risk_class_name,
};
use totum_daemon::autostart::Autostart;
use totum_daemon::channel;
use totum_daemon::controller_registry::{self, Registry};
use totum_daemon::diagnostics::events::{self, Event, LogMinLevel, LogRecords};
use totum_daemon::doctor;
use totum_daemon::identity;
use totum_daemon::journal::Journal;
use totum_daemon::pairing::{self, commit as pairing_commit, flow as pairing_flow};
use totum_daemon::platform;

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use totum_daemon::admin::{AdapterSummaryState, HubSummary, HubSummaryState, IdentityState};
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use totum_daemon::admin::{AdminError, launch};

mod surface;

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use surface::{decide, reply, watch};

const USAGE: &str = "Uso: totum <comando> [opzioni]

Comandi:
  status                        stato del daemon in esecuzione (macOS, Linux, Windows)
  daemon start                  avvia totum-daemon staccato dal terminale e ne attende la prontezza
  daemon stop                   arresto ordinato del daemon in esecuzione
  controllers [list]            elenca i controller registrati
  controllers rename <id> <nome>
  controllers grants <id> --max-class <low|medium|high> [--destinations <lista>] [--kinds <lista>] [--actions <lista>] [--confirm]
  controllers revoke <id>       revoca; con il daemon in esecuzione ha effetto subito
  controllers local-test enable [--confirm]
  controllers local-test disable
  projects [list]               elenca le cartelle in cui un telefono può avviare un agente
  projects add <percorso> [--label <testo>] [--confirm]
                                con il daemon in esecuzione ha effetto subito
  projects remove <projectId>   toglie una cartella; non richiede conferma
  watch [--json] [--once]       sessioni e richieste del controller di prova, dal vivo (macOS, Linux, Windows)
  decide <sessione> <richiesta> approve|reject [--reason <testo>] [--confirm]
  reply <sessione> <richiesta> <testo> [--confirm]
  policy                        mostra la policy
  policy --action <impronta> --class <low|medium|high> [--confirm]
  policy --minimum <approval|input> --class <low|medium|high> [--confirm]
  agents                        elenca gli adapter configurati
  agents --enable-adapter <percorso> [--confirm]
  agents enable <nome> --program <percorso> [--product <id>] [--surface <id>] [--arg <valore>]... [--confirm]
  agents disable <nome>         toglie un adapter da adapters.json; non richiede conferma
  autostart [status|install|remove]
                                avvio automatico al login: registra totum-daemon, accanto a questa CLI
  identity [status]             identità dell'hub: impronta e archivio (sola lettura)
  identity reset --confirm      revoca le associazioni e sostituisce la chiave dell'hub
  channel [status]              canale del controller: ascolto configurato (sola lettura)
  channel enable --confirm [--port <n>]
                                configura l'ascolto TLS del canale (dal prossimo avvio)
  channel disable               spegne l'ascolto del canale del controller
  pair                          associa un controller: console del daemon residente,
                                oppure canale di prova a stdio con il daemon fermo
  pair recover --pairing-id <hex> --nonce <hex>
                                esito di un pairing confermato (sola lettura)
  pair cancel                   annulla una finestra di pairing ancora aperta
  log [--limit <n>] [--level info|warn|error] [--json]
                                log del daemon: dal canale amministrativo con il daemon acceso, dalla radice quando è fermo
  doctor                        controlli locali in sola lettura
  --version

Le modifiche richiedono che il daemon non sia in esecuzione; fanno eccezione
controllers list, controllers revoke e projects, serviti dal daemon quando è attivo.
Le modifiche applicate a daemon fermo sono scritte nel log del daemon.
daemon start avvia soltanto totum-daemon accanto a questo eseguibile, senza PATH
né variabili d'ambiente; autostart install registra lo stesso binario.
identity reset richiede --confirm: revoca ogni associazione dei controller.
channel enable richiede --confirm: configura l'ascolto del canale sulla rete locale.
--actions concede a un controller azioni che non sono decisioni su una richiesta
(oggi il solo startSession): è un ampliamento e richiede --confirm.
projects add richiede --confirm: da quella cartella un telefono con l'azione
startSession può avviare un agente. A daemon fermo l'elenco vale dal prossimo
avvio del daemon.
watch, decide e reply richiedono `totum controllers local-test enable --confirm`
e un daemon in esecuzione. pair parla il canale di prova su stdin/stdout e
chiede la conferma locale sul terminale: senza terminale l'associazione è
rifiutata.";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();

    if args.is_empty() {
        eprintln!("totum: comando mancante");
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }

    let command = args[0].as_os_str();
    let rest = &args[1..];
    if command == OsStr::new("--version") {
        return if rest.is_empty() {
            println!("totum {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        } else {
            usage(&args)
        };
    }
    if command == OsStr::new("status") {
        return if rest.is_empty() {
            report_status()
        } else {
            usage(&args)
        };
    }
    if command == OsStr::new("controllers") {
        return controllers(rest);
    }
    if command == OsStr::new("daemon") {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        return daemon(rest);
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        return unsupported("daemon");
    }
    if command == OsStr::new("watch") {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        return watch(rest);
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        return unsupported("watch");
    }
    if command == OsStr::new("decide") {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        return decide(rest);
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        return unsupported("decide");
    }
    if command == OsStr::new("reply") {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        return reply(rest);
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        return unsupported("reply");
    }
    if command == OsStr::new("policy") {
        return policy(rest);
    }
    if command == OsStr::new("agents") {
        return agents_command(rest);
    }
    if command == OsStr::new("projects") {
        return projects(rest);
    }
    if command == OsStr::new("autostart") {
        return autostart(rest);
    }
    if command == OsStr::new("identity") {
        return identity_command(rest);
    }
    if command == OsStr::new("channel") {
        return channel_command(rest);
    }
    if command == OsStr::new("pair") {
        return pair(rest);
    }
    if command == OsStr::new("log") {
        return log_command(rest);
    }
    if command == OsStr::new("doctor") {
        return if rest.is_empty() {
            doctor_command()
        } else {
            usage(&args)
        };
    }

    usage(&args)
}

fn usage(args: &[OsString]) -> ExitCode {
    let command = args[0].to_string_lossy();
    eprintln!("totum: comando o argomenti non supportati: {command}");
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

/// I comandi del controller di prova su un sistema senza endpoint locale.
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn unsupported(command: &str) -> ExitCode {
    eprintln!("totum: {command} non disponibile su questa piattaforma");
    ExitCode::from(3)
}

/// Argomenti come testo, nella forma in cui l'utente li ha scritti.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn strings(args: &[OsString]) -> Vec<String> {
    args.iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

/// `totum log [--limit <n>] [--level info|warn|error] [--json]` (D16).
///
/// Gli argomenti sono decisi prima di qualunque accesso allo stato. Con il
/// daemon in esecuzione il log si legge dal canale amministrativo, con
/// `readLog`; quando non risponde — radice o endpoint assenti — si legge sotto
/// il lock esclusivo della radice, come una modifica. L'uscita è 0, 1 se il log
/// non è disponibile o leggibile, 2 per un uso non valido.
fn log_command(rest: &[OsString]) -> ExitCode {
    let options = match Options::parse(&strings(rest)) {
        Ok(options) => options,
        Err(message) => return usage_error(message),
    };
    if !options.allows_only(&["limit", "level", "json"]) {
        return usage_error("opzioni non riconosciute per log");
    }
    if options.values.contains_key("json") {
        return usage_error("--json è un'opzione senza valore");
    }
    let limit = match options.value("limit") {
        None => events::DEFAULT_LIMIT,
        Some(text) => match text.parse::<u32>() {
            Ok(value) if (1..=events::MAX_LIMIT).contains(&value) => value,
            _ => {
                return usage_error(format!(
                    "--limit non valido: {text} (da 1 a {})",
                    events::MAX_LIMIT
                ));
            }
        },
    };
    let min_level = match options.value("level").map(String::as_str) {
        None => LogMinLevel::Info,
        Some("info") => LogMinLevel::Info,
        Some("warn") => LogMinLevel::Warn,
        Some("error") => LogMinLevel::Error,
        Some(text) => {
            return usage_error(format!(
                "--level non valido: {text} (info, warn oppure error)"
            ));
        }
    };
    let json = options.flag("json");
    let records = match daemon_log(limit, min_level) {
        Some(outcome) => match outcome {
            Ok(records) => records,
            Err(code) => return code,
        },
        None => match events::read_stopped(limit, min_level) {
            Ok(records) => records,
            Err(error) => return fail(format!("log non leggibile: {error}")),
        },
    };
    print_log(&records, json)
}

/// `totum log` servito dal daemon in esecuzione; `None` quando il daemon non
/// è in esecuzione e la lettura passa alla radice su disco.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn daemon_log(limit: u32, min_level: LogMinLevel) -> Option<Result<LogRecords, ExitCode>> {
    use totum_daemon::admin::{self, AdminError, AdminMessage, ReadLog};

    let request = AdminMessage::ReadLog(ReadLog {
        limit: Some(limit),
        min_level: Some(min_level),
    });
    match admin::log_exchange(request) {
        Ok(AdminMessage::LogRecords(records)) => Some(Ok(records)),
        Ok(AdminMessage::LogError(error)) => Some(Err(fail(format!(
            "log non disponibile ({}): {}",
            error.code.wire_name(),
            error.detail
        )))),
        Ok(_) => Some(Err(fail("risposta inattesa per readLog"))),
        Err(AdminError::StateAbsent { .. } | AdminError::EndpointAbsent { .. }) => None,
        Err(error) => Some(Err(fail(format!(
            "canale amministrativo non disponibile: {error}"
        )))),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn daemon_log(_limit: u32, _min_level: LogMinLevel) -> Option<Result<LogRecords, ExitCode>> {
    None
}

/// Stampa i record letti: in testo, una riga per record — ora in UTC, livello,
/// codice e identificativi `nome=valore` —; con `--json` il corpo `logRecords`
/// com'è sul filo, così il tempo resta esatto.
fn print_log(records: &LogRecords, json: bool) -> ExitCode {
    if json {
        return match events::document(records) {
            Ok(document) => {
                println!("{document}");
                ExitCode::SUCCESS
            }
            Err(error) => fail(format!("log non codificabile: {error}")),
        };
    }
    if records.records.is_empty() {
        println!("Nessun record.");
    }
    for record in &records.records {
        let second = (record.timestamp_ms / 1_000) % 86_400;
        let (hour, minute, sec) = (second / 3_600, second / 60 % 60, second % 60);
        let identifiers: Vec<String> = [
            ("session", &record.session),
            ("request", &record.request),
            ("controller", &record.controller),
            ("adapter", &record.adapter),
            ("project", &record.project),
        ]
        .into_iter()
        .filter_map(|(name, value)| value.as_ref().map(|value| format!("{name}={value}")))
        .collect();
        // `HH:MM:SS  livello  codice  identificativi`: l'ora è in UTC, perché
        // il fuso locale richiederebbe una libreria o primitive di sistema
        // che la CLI non ha; `--json` porta il tempo esatto.
        if identifiers.is_empty() {
            println!(
                "{hour:02}:{minute:02}:{sec:02} UTC  {}  {}",
                record.level.wire_name(),
                record.code
            );
        } else {
            println!(
                "{hour:02}:{minute:02}:{sec:02} UTC  {}  {}  {}",
                record.level.wire_name(),
                record.code,
                identifiers.join(" ")
            );
        }
    }
    if records.truncated {
        println!("Elenco accorciato: il log conserva altri record.");
    }
    ExitCode::SUCCESS
}

/// Scrive nel log della radice l'evento di una modifica appena applicata
/// (D16), sotto il lock che `mutate` detiene ancora. Un log che non si scrive
/// non cambia l'esito del comando: la modifica è applicata.
fn note(shared: &totum_daemon::platform::SharedRoot, event: &Event) {
    let written = events::record_here(shared, std::time::SystemTime::now(), event);
    if let Err(error) = written {
        eprintln!(
            "totum: il log del daemon non è scrivibile: {error}; la modifica è applicata lo stesso"
        );
    }
}

fn fail(message: impl std::fmt::Display) -> ExitCode {
    eprintln!("totum: {message}");
    ExitCode::from(1)
}

/// Errore d'uso: nessun accesso allo stato è avvenuto.
fn usage_error(message: impl std::fmt::Display) -> ExitCode {
    eprintln!("totum: {message}");
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

/// Chiede lo stato al daemon in esecuzione.
///
/// L'uscita è `0` soltanto dopo una risposta valida; la radice di stato viene
/// solo verificata, mai creata, e il daemon non viene avviato né svegliato. La
/// versione riportata è quella del daemon.
///
/// Se il rapporto porta il riepilogo dell'hub (M2.3), dopo le righe di sempre
/// seguono lo stato dell'hub, una riga per adapter e il conteggio delle
/// sessioni; un rapporto senza riepilogo non stampa nulla di nuovo. Da D14
/// l'ultima riga è lo stato del canale TLS del controller, quando il rapporto
/// lo porta.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn report_status() -> ExitCode {
    use totum_daemon::admin::{ChannelSummary, query_status, status_endpoint};

    let endpoint = match status_endpoint() {
        Ok(endpoint) => endpoint,
        Err(error) => return fail(format!("stato non disponibile: {error}")),
    };
    match query_status(&endpoint) {
        Ok(report) => {
            println!("Daemon: raggiungibile");
            println!("Versione del daemon: {}", report.hub_version);
            match &report.identity {
                IdentityState::NotInitialized => println!("Identità: non inizializzata"),
                IdentityState::Present { fingerprint } => {
                    println!("Identità: presente, impronta {fingerprint}");
                }
            }
            if let Some(hub) = &report.hub {
                print_hub_summary(hub);
            }
            match report.channel {
                Some(ChannelSummary::Listening { port }) => {
                    println!("Canale del controller: in ascolto sulla porta {port}");
                }
                Some(ChannelSummary::Off) => println!("Canale del controller: spento"),
                None => {}
            }
            ExitCode::SUCCESS
        }
        Err(error) => fail(format!("stato non disponibile: {error}")),
    }
}

/// Righe del riepilogo dell'hub: lo stato dell'hub, una riga per adapter e
/// il conteggio delle sessioni, con una riga per ogni stato rappresentato,
/// nell'ordine del rapporto.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn print_hub_summary(hub: &HubSummary) {
    let state = match hub.state {
        HubSummaryState::Running => "attivo",
        HubSummaryState::Faulted => "bloccato",
    };
    println!("Hub: {state}");
    for adapter in &hub.adapters {
        let state = match adapter.state {
            AdapterSummaryState::Starting => "in avvio",
            AdapterSummaryState::Ready => "pronto",
            AdapterSummaryState::Backoff => "in attesa di riavvio",
        };
        println!(
            "Adapter {}: {}, generazione {}, fallimenti consecutivi {}",
            adapter.name, state, adapter.generation, adapter.consecutive_failures
        );
    }
    println!(
        "Sessioni: {}, concluse {}",
        hub.sessions.total, hub.sessions.ended
    );
    for entry in &hub.sessions.by_state {
        println!("Sessioni {}: {}", entry.state.wire_name(), entry.count);
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn report_status() -> ExitCode {
    println!("totum {}", env!("CARGO_PKG_VERSION"));
    println!("Collegamento al daemon: non implementato.");
    println!("Nessun controllo di raggiungibilità è eseguito in questo scaffold.");
    ExitCode::SUCCESS
}

fn controllers(rest: &[OsString]) -> ExitCode {
    let words: Vec<String> = rest
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    match words.as_slice() {
        [] => list_controllers(),
        [word] if word == "list" => list_controllers(),
        [word, id] if word == "revoke" => revoke_controller(id),
        _ => controllers_offline(&words),
    }
}

/// Elenca i controller: dal daemon in esecuzione quando risponde (D14),
/// altrimenti dal registro su disco.
fn list_controllers() -> ExitCode {
    match daemon_controllers() {
        Some(code) => code,
        None => list_controllers_offline(),
    }
}

/// `controllers list` servito dal daemon; `None` quando il daemon non è in
/// esecuzione e la lettura passa al registro su disco.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn daemon_controllers() -> Option<ExitCode> {
    use totum_daemon::admin::{
        self, AdminError, AdminMessage, ControllerViewState, ListControllers,
    };

    match admin::admin_exchange(AdminMessage::ListControllers(ListControllers {})) {
        Ok(AdminMessage::ControllerList(list)) => {
            if list.controllers.is_empty() {
                println!("Nessun controller registrato.");
            }
            for controller in &list.controllers {
                let kinds: Vec<&str> = controller
                    .kinds
                    .iter()
                    .map(|kind| request_kind_name(*kind))
                    .collect();
                let mut destinations = if controller.destinations.is_empty() {
                    "-".to_owned()
                } else {
                    controller.destinations.join(",")
                };
                let listed = u64::try_from(controller.destinations.len()).unwrap_or(u64::MAX);
                if controller.destination_count > listed {
                    destinations.push_str(&format!(
                        " (+{} non elencate)",
                        controller.destination_count - listed
                    ));
                }
                let state = match controller.state {
                    ControllerViewState::Active => "active",
                    // AD-070: associato, in attesa del primo contatto.
                    ControllerViewState::Pending => "pending",
                    ControllerViewState::Revoked => "revoked",
                };
                // Da N2 le azioni concesse seguono i tipi, soltanto quando ci
                // sono: la riga di una voce senza azioni resta quella di D14.
                let names: Vec<&str> = controller
                    .actions
                    .iter()
                    .copied()
                    .map(administration::controller_action_name)
                    .collect();
                let actions = actions_field(&names);
                let fingerprint = controller
                    .fingerprint
                    .as_deref()
                    .map(|value| format!(" fingerprint={value}"))
                    .unwrap_or_default();
                // Come nella lettura su disco (M3.2): una voce `local-test`
                // attiva con grant diversi da quelli fissi non abilita
                // l'endpoint finché `enable --confirm` non la ripristina.
                let suffix = if controller_registry::is_local_test(&controller.controller_id)
                    && controller.state == ControllerViewState::Active
                    && !has_fixed_local_test_grants(controller)
                {
                    " (grant diversi da quelli fissi: riabilita con --confirm)"
                } else {
                    ""
                };
                println!(
                    "{} {:?} {state} rev={} maxClass={} kinds={}{actions} destinations={destinations}{fingerprint}{suffix}",
                    controller.controller_id,
                    controller.name,
                    controller.revision,
                    risk_class_name(controller.max_class),
                    if kinds.is_empty() {
                        "-".to_owned()
                    } else {
                        kinds.join(",")
                    },
                );
            }
            if list.truncated {
                println!("Elenco accorciato: il registro contiene altre voci.");
            }
            Some(ExitCode::SUCCESS)
        }
        Ok(AdminMessage::ControllerError(error)) => Some(fail(format!(
            "elenco rifiutato dal daemon ({:?}): {}",
            error.code, error.detail
        ))),
        Ok(_) => Some(fail("risposta inattesa per listControllers")),
        Err(AdminError::StateAbsent { .. } | AdminError::EndpointAbsent { .. }) => None,
        Err(error) => Some(fail(format!(
            "canale amministrativo non disponibile: {error}"
        ))),
    }
}

/// Vero se la voce elencata dal daemon ha i grant fissi del controller di
/// prova locale.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn has_fixed_local_test_grants(controller: &totum_daemon::admin::ControllerView) -> bool {
    let fixed = ControllerGrants::local_test();
    let destinations: Vec<String> = fixed
        .destinations
        .iter()
        .map(controller_registry::destination_to_str)
        .collect();
    let kinds: Vec<_> = fixed.kinds.iter().copied().collect();
    controller.max_class == fixed.max_class
        && controller.destinations == destinations
        && controller.destination_count == u64::try_from(destinations.len()).unwrap_or(u64::MAX)
        && controller.kinds == kinds
        && controller.actions.is_empty()
}

/// La parte ` actions=<lista>` della riga di un controller: vuota quando non
/// ha azioni, così la riga di una voce senza azioni resta quella di D14.
fn actions_field(names: &[&str]) -> String {
    if names.is_empty() {
        String::new()
    } else {
        format!(" actions={}", names.join(","))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn daemon_controllers() -> Option<ExitCode> {
    None
}

/// Revoca un controller: dal daemon in esecuzione quando risponde (D14), con
/// effetto immediato sulle connessioni del canale; altrimenti sul registro su
/// disco, con la radice libera.
fn revoke_controller(id: &str) -> ExitCode {
    match daemon_revoke(id) {
        Some(code) => code,
        None => mutate(|shared| {
            let (mut journal, _) =
                Journal::open(shared.clone()).map_err(|error| error.to_string())?;
            let admin = Administration::open(&shared).map_err(|error| error.to_string())?;
            let applied = admin
                .revoke(id, &mut journal)
                .map_err(|error| error.to_string())?;
            report_registry_applied("revoca", &applied);
            // D16: la revoca a daemon fermo è scritta nel log come la revoca
            // che il residente applica dal canale.
            Ok(applied
                .change
                .changed
                .then(|| Event::ControllerRevoked(id.to_owned())))
        }),
    }
}

/// `controllers revoke` servito dal daemon; `None` quando il daemon non è in
/// esecuzione.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn daemon_revoke(id: &str) -> Option<ExitCode> {
    use totum_daemon::admin::{self, AdminError, AdminMessage, RevokeController};

    let request = AdminMessage::RevokeController(RevokeController {
        controller_id: id.to_owned(),
    });
    match admin::admin_exchange(request) {
        Ok(AdminMessage::ControllerRevoked(revoked)) => {
            if revoked.changed {
                println!(
                    "revoca: controller {} con revisione {}.",
                    revoked.controller_id, revoked.grant_revision
                );
            } else {
                println!("revoca: nessuna modifica per {}.", revoked.controller_id);
            }
            Some(ExitCode::SUCCESS)
        }
        Ok(AdminMessage::ControllerError(error)) => Some(fail(format!(
            "revoca rifiutata dal daemon ({:?}): {}",
            error.code, error.detail
        ))),
        Ok(_) => Some(fail("risposta inattesa per revokeController")),
        Err(AdminError::StateAbsent { .. } | AdminError::EndpointAbsent { .. }) => None,
        Err(error) => Some(fail(format!(
            "canale amministrativo non disponibile: {error}"
        ))),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn daemon_revoke(_id: &str) -> Option<ExitCode> {
    None
}

/// Le modifiche ai controller che restano sul registro su disco, con la radice
/// libera: rinomina, grant e controller di prova locale.
fn controllers_offline(words: &[String]) -> ExitCode {
    match words {
        [word, id, name] if word == "rename" => mutate(|shared| {
            let (mut journal, _) =
                Journal::open(shared.clone()).map_err(|error| error.to_string())?;
            let admin = Administration::open(&shared).map_err(|error| error.to_string())?;
            let applied = admin
                .rename(id, name, &mut journal)
                .map_err(|error| error.to_string())?;
            report_registry_applied("rinomina", &applied);
            // D16: il log della modifica lo scrive l'amministrazione.
            Ok(None)
        }),
        [word, id, rest @ ..] if word == "grants" => {
            let options = match Options::parse(rest) {
                Ok(options) => options,
                Err(message) => return usage_error(message),
            };
            if !options.allows_only(&["max-class", "destinations", "kinds", "actions", "confirm"]) {
                return usage_error("opzioni non riconosciute per grants");
            }
            let confirmation = Confirmation::from_flag(options.flag("confirm"));
            let max_class = match options
                .value("max-class")
                .map(String::as_str)
                .and_then(parse_risk_class)
            {
                Some(class) => class,
                None => {
                    return usage_error("serve --max-class low|medium|high");
                }
            };
            let mut destinations = BTreeSet::new();
            for item in options.list("destinations") {
                match controller_registry::destination_from_str(&item) {
                    Ok(destination) => {
                        destinations.insert(destination);
                    }
                    Err(error) => return usage_error(error),
                }
            }
            let mut kinds = BTreeSet::new();
            for item in options.list("kinds") {
                match parse_request_kind(&item) {
                    Some(kind) => {
                        kinds.insert(kind);
                    }
                    None => return usage_error(format!("tipo di richiesta sconosciuto: {item}")),
                }
            }
            // N2: le azioni concesse, lette col nome del filo. Come gli altri
            // insiemi, `--actions` sostituisce quello corrente: ometterlo toglie
            // ogni azione, che è una riduzione e non chiede conferma.
            let mut actions = BTreeSet::new();
            for item in options.list("actions") {
                match parse_controller_action(&item) {
                    Some(action) => {
                        actions.insert(action);
                    }
                    None => {
                        return usage_error(format!(
                            "azione sconosciuta: {item} (azioni ammesse: {})",
                            controller_action_names().join(", ")
                        ));
                    }
                }
            }
            let grants = ControllerGrants {
                max_class,
                destinations,
                kinds,
                actions,
            };
            let id = id.clone();
            mutate(move |shared| {
                let (mut journal, _) =
                    Journal::open(shared.clone()).map_err(|error| error.to_string())?;
                let admin = Administration::open(&shared).map_err(|error| error.to_string())?;
                let applied = admin
                    .set_grants(&id, grants, confirmation, &mut journal)
                    .map_err(|error| error.to_string())?;
                report_registry_applied("grant", &applied);
                Ok(None)
            })
        }
        [word, action, rest @ ..] if word == controller_registry::LOCAL_TEST_ID => {
            local_test(action, rest)
        }
        _ => {
            eprintln!("totum: argomenti non supportati per controllers");
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// `controllers local-test enable|disable` (M3.1): attiva e disattiva il
/// controller di prova locale, che ha nome e grant fissi. Le opzioni sono
/// decise prima di qualunque accesso allo stato; la modifica segue la regola
/// di D10, con la radice libera dal daemon.
fn local_test(action: &str, rest: &[String]) -> ExitCode {
    let options = match Options::parse(rest) {
        Ok(options) => options,
        Err(message) => return usage_error(message),
    };
    match action {
        "enable" => {
            if !options.allows_only(&["confirm"]) {
                return usage_error("opzioni non riconosciute per local-test enable");
            }
            let confirmation = Confirmation::from_flag(options.flag("confirm"));
            mutate(|shared| {
                let (mut journal, _) =
                    Journal::open(shared.clone()).map_err(|error| error.to_string())?;
                let admin = Administration::open(&shared).map_err(|error| error.to_string())?;
                let applied = admin
                    .enable_local_test(confirmation, &mut journal)
                    .map_err(|error| error.to_string())?;
                report_registry_applied("abilitazione", &applied);
                Ok(None)
            })
        }
        "disable" => {
            if !options.is_empty() {
                return usage_error(
                    "local-test disable non prende opzioni: la disabilitazione non richiede conferma",
                );
            }
            mutate(|shared| {
                let (mut journal, _) =
                    Journal::open(shared.clone()).map_err(|error| error.to_string())?;
                let admin = Administration::open(&shared).map_err(|error| error.to_string())?;
                let applied = admin
                    .disable_local_test(&mut journal)
                    .map_err(|error| error.to_string())?;
                report_registry_applied("disabilitazione", &applied);
                Ok(None)
            })
        }
        other => usage_error(format!("azione non supportata per local-test: {other}")),
    }
}

fn list_controllers_offline() -> ExitCode {
    match read_registry() {
        Ok(Some(registry)) => {
            if registry.controllers().is_empty() {
                println!("Nessun controller registrato.");
            } else {
                for controller in registry.controllers() {
                    let destinations: Vec<String> = controller
                        .grants
                        .destinations
                        .iter()
                        .map(controller_registry::destination_to_str)
                        .collect();
                    let kinds: Vec<&str> = controller
                        .grants
                        .kinds
                        .iter()
                        .map(|kind| request_kind_name(*kind))
                        .collect();
                    // M3.2: una voce `local-test` attiva ma con nome o grant
                    // diversi da quelli fissi — si ottiene soltanto scrivendo
                    // il file a mano — non abilita l'endpoint del controller
                    // finché `enable --confirm` non la ripristina.
                    let altered = controller_registry::is_local_test(&controller.id)
                        && controller.state == controller_registry::ControllerState::Active
                        && !controller.has_fixed_local_test_grants();
                    let suffix = if altered {
                        " (grant diversi da quelli fissi: riabilita con --confirm)"
                    } else {
                        ""
                    };
                    let names: Vec<&str> = controller
                        .grants
                        .actions
                        .iter()
                        .copied()
                        .map(administration::controller_action_name)
                        .collect();
                    let actions = actions_field(&names);
                    println!(
                        "{} {:?} {} rev={} maxClass={} kinds={}{actions} destinations={}{suffix}",
                        controller.id,
                        controller.name,
                        controller.state.as_str(),
                        controller.revision,
                        risk_class_name(controller.grants.max_class),
                        if kinds.is_empty() {
                            "-".to_owned()
                        } else {
                            kinds.join(",")
                        },
                        if destinations.is_empty() {
                            "-".to_owned()
                        } else {
                            destinations.join(",")
                        },
                    );
                }
            }
            ExitCode::SUCCESS
        }
        Ok(None) => {
            println!("Nessuno stato: prima esecuzione.");
            ExitCode::SUCCESS
        }
        Err(error) => fail(error),
    }
}

fn read_registry() -> Result<Option<Registry>, String> {
    let nominal = platform::state_root().map_err(|error| error.to_string())?;
    let root = match platform::open_root_readonly(&nominal) {
        Ok(Some(root)) => root,
        Ok(None) => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    administration::load_registry(&root)
        .map(Some)
        .map_err(|error| error.to_string())
}

fn policy(rest: &[OsString]) -> ExitCode {
    let words: Vec<String> = rest
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let options = match Options::parse(&words) {
        Ok(options) => options,
        Err(message) => return usage_error(message),
    };
    if !options.allows_only(&["action", "class", "minimum", "confirm"]) {
        return usage_error("opzioni non riconosciute per policy");
    }
    let action = options.value("action").cloned();
    let minimum = options.value("minimum").cloned();
    let confirmation = Confirmation::from_flag(options.flag("confirm"));
    if action.is_none() && minimum.is_none() {
        if confirmation.is_missing() {
            return show_policy();
        }
        return usage_error("--confirm non ha senso senza una modifica");
    }
    if action.is_some() && minimum.is_some() {
        return usage_error("indicare --action oppure --minimum, non entrambi");
    }
    let Some(class) = options
        .value("class")
        .map(String::as_str)
        .and_then(parse_risk_class)
    else {
        return usage_error("serve --class low|medium|high");
    };
    let kind = match &minimum {
        Some(kind) => match parse_request_kind(kind) {
            Some(kind) => Some(kind),
            None => return usage_error(format!("tipo di richiesta sconosciuto: {kind}")),
        },
        None => None,
    };
    mutate(move |shared| {
        let (mut journal, _) = Journal::open(shared.clone()).map_err(|error| error.to_string())?;
        let admin = Administration::open(&shared).map_err(|error| error.to_string())?;
        let current = admin.policy().map_err(|error| error.to_string())?;
        let next = match (&action, kind) {
            (Some(digest), None) => current
                .with_action_digest(digest, class)
                .map_err(|error| error.to_string())?,
            (None, Some(kind)) => current.with_minimum(kind, class),
            _ => unreachable!("azione e minimo sono mutuamente esclusivi"),
        };
        let applied = admin
            .set_policy(next, confirmation, &mut journal)
            .map_err(|error| error.to_string())?;
        if applied.changed {
            println!("Policy aggiornata.");
        } else {
            println!("Policy invariata.");
        }
        Ok(None)
    })
}

fn show_policy() -> ExitCode {
    let nominal = match platform::state_root() {
        Ok(path) => path,
        Err(error) => return fail(error),
    };
    let root = match platform::open_root_readonly(&nominal) {
        Ok(Some(root)) => root,
        Ok(None) => {
            println!("Nessuno stato: prima esecuzione.");
            return ExitCode::SUCCESS;
        }
        Err(error) => return fail(error),
    };
    match administration::load_policy(&root) {
        Ok(policy) => {
            println!("{POLICY_FILE}:");
            println!("{}", policy.describe());
            ExitCode::SUCCESS
        }
        Err(error) => fail(error),
    }
}

fn agents_command(rest: &[OsString]) -> ExitCode {
    let words: Vec<String> = rest
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    if words.first().is_some_and(|word| word == "enable") {
        return agents_enable(&words);
    }
    if words.first().is_some_and(|word| word == "disable") {
        return agents_disable(&words);
    }
    let options = match Options::parse(&words) {
        Ok(options) => options,
        Err(message) => return usage_error(message),
    };
    if !options.allows_only(&["enable-adapter", "confirm"]) {
        return usage_error("opzioni non riconosciute per agents");
    }
    if let Some(program) = options.value("enable-adapter").cloned() {
        let confirmation = Confirmation::from_flag(options.flag("confirm"));
        return mutate(move |shared| {
            let (mut journal, _) =
                Journal::open(shared.clone()).map_err(|error| error.to_string())?;
            let admin = Administration::open(&shared).map_err(|error| error.to_string())?;
            let applied = admin
                .enable_adapter(
                    administration::REFERENCE_ADAPTER,
                    &program,
                    &[],
                    confirmation,
                    &mut journal,
                )
                .map_err(|error| error.to_string())?;
            report_adapter(&applied.change);
            Ok(None)
        });
    }
    if options.flag("confirm") {
        return usage_error("--confirm non ha senso senza una modifica");
    }
    let nominal = match platform::state_root() {
        Ok(path) => path,
        Err(error) => return fail(error),
    };
    let root = match platform::open_root_readonly(&nominal) {
        Ok(Some(root)) => root,
        Ok(None) => {
            println!("Nessuno stato: prima esecuzione.");
            return ExitCode::SUCCESS;
        }
        Err(error) => return fail(error),
    };
    match administration::load_adapters(&root) {
        Ok(adapters) => {
            let statuses = agents(&adapters);
            if statuses.is_empty() {
                println!("Nessun adapter configurato.");
            } else {
                for status in statuses {
                    println!(
                        "{} {} program={} product={} surface={} arguments={}",
                        status.name,
                        status.states(),
                        status.program.as_deref().unwrap_or("-"),
                        status.product,
                        status.surface,
                        status.argument_count
                    );
                }
            }
            println!("linked e controllable non sono disponibili in D10.");
            ExitCode::SUCCESS
        }
        Err(error) => fail(error),
    }
}

/// `totum agents enable <nome> --program <percorso> [--product <id>]
/// [--surface <id>] [--arg <valore>]... [--confirm]` (M7.1).
///
/// Prodotto e superficie sono impliciti nel nome e, se indicati, devono
/// coincidere con quelli della tabella: la voce scritta porta sempre la coppia
/// dichiarata, che l'adapter deve confermare nell'hello.
fn agents_enable(words: &[String]) -> ExitCode {
    let Some(name) = words.get(1).cloned() else {
        return usage_error(
            "serve il nome dell'adapter: agents enable <nome> --program <percorso>",
        );
    };
    let options = match Options::parse(&words[2..]) {
        Ok(options) => options,
        Err(message) => return usage_error(message),
    };
    if !options.allows_only(&["program", "product", "surface", "arg", "confirm"]) {
        return usage_error("opzioni non riconosciute per agents enable");
    }
    let Some((product, surface)) = administration::declared_identity(&name) else {
        return usage_error(format!(
            "adapter {name} non ammesso: esistono soltanto {}",
            administration::admitted_names()
        ));
    };
    if let Some(given) = options.value("product")
        && given != product
    {
        return usage_error(format!(
            "adapter {name} dichiara il prodotto {product}, non {given}"
        ));
    }
    if let Some(given) = options.value("surface")
        && given != surface
    {
        return usage_error(format!(
            "adapter {name} dichiara la superficie {surface}, non {given}"
        ));
    }
    let Some(program) = options.value("program").cloned() else {
        return usage_error("manca --program");
    };
    let arguments = options.values("arg").to_vec();
    let confirmation = Confirmation::from_flag(options.flag("confirm"));
    mutate(move |shared| {
        let (mut journal, _) = Journal::open(shared.clone()).map_err(|error| error.to_string())?;
        let admin = Administration::open(&shared).map_err(|error| error.to_string())?;
        let applied = admin
            .enable_adapter(&name, &program, &arguments, confirmation, &mut journal)
            .map_err(|error| error.to_string())?;
        report_adapter(&applied.change);
        Ok(None)
    })
}

fn report_adapter(change: &administration::AdapterChange) {
    if change.changed {
        println!(
            "Adapter {} abilitato, revisione {}.",
            change.name, change.revision
        );
    } else {
        println!("Adapter {} già configurato.", change.name);
    }
}

/// `totum agents disable <nome>` (AD-054): toglie la voce dell'adapter da
/// `adapters.json`, con la radice libera come ogni modifica. Non richiede
/// conferma perché toglie capacità; un adapter che non era configurato non è
/// un errore.
fn agents_disable(words: &[String]) -> ExitCode {
    let Some(name) = words.get(1).cloned() else {
        return usage_error("serve il nome dell'adapter: agents disable <nome>");
    };
    if !words[2..].is_empty() {
        return usage_error(
            "agents disable non prende opzioni: la disabilitazione non richiede conferma",
        );
    }
    if administration::declared_identity(&name).is_none() {
        return usage_error(format!(
            "adapter {name} non ammesso: esistono soltanto {}",
            administration::admitted_names()
        ));
    }
    mutate(move |shared| {
        let (mut journal, _) = Journal::open(shared.clone()).map_err(|error| error.to_string())?;
        let admin = Administration::open(&shared).map_err(|error| error.to_string())?;
        let applied = admin
            .disable_adapter(&name, &mut journal)
            .map_err(|error| error.to_string())?;
        if applied.change.changed {
            println!(
                "Adapter {} disabilitato, revisione {}.",
                applied.change.name, applied.change.revision
            );
        } else {
            println!("Adapter {} non era configurato.", applied.change.name);
        }
        if applied.durability == Some(administration::Durability::Unknown) {
            println!("Durabilità della voce di directory non confermata.");
        }
        Ok(None)
    })
}

/// `totum projects [list|add|remove]` (N2, AD-059): l'elenco locale delle
/// cartelle in cui un telefono con l'azione `startSession` può avviare un
/// agente.
///
/// Da N7 (AD-059) i tre comandi passano dal daemon quando risponde — sul
/// canale amministrativo, serviti dal thread dell'hub con effetto subito — e
/// dal file su disco quando è fermo, come `totum controllers` (D14).
///
/// Gli argomenti sono decisi prima di qualunque accesso allo stato; la
/// cartella — assoluta ed esistente — è verificata dall'amministrazione prima
/// di scrivere, come il programma di un adapter. `list` è una lettura: non
/// acquisisce il lock, non crea nulla e funziona anche con il daemon in
/// esecuzione. `add` e `remove` a daemon fermo seguono la regola di D10, con
/// la radice libera dal daemon, e valgono dal prossimo avvio. Aggiungere è un
/// ampliamento — da quella cartella un telefono può avviare un agente — e
/// richiede `--confirm`: senza, l'uscita è 1 e nulla è scritto. La cartella è
/// salvata col percorso canonico. Togliere non richiede conferma e un
/// identificativo assente non è un errore; uno fuori formato è un uso non
/// valido.
fn projects(rest: &[OsString]) -> ExitCode {
    let words: Vec<String> = rest
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    match words.as_slice() {
        [] => list_projects(),
        [word] if word == "list" => list_projects(),
        [word, path, flags @ ..] if word == "add" => {
            let options = match Options::parse(flags) {
                Ok(options) => options,
                Err(message) => return usage_error(message),
            };
            if !options.allows_only(&["label", "confirm"]) {
                return usage_error("opzioni non riconosciute per projects add");
            }
            let label = options.value("label").map(String::as_str);
            let confirmation = Confirmation::from_flag(options.flag("confirm"));
            let path = path.clone();
            // Con il daemon in esecuzione l'aggiunta ha effetto subito.
            if let Some(code) = daemon_add_project(&path, label, confirmation) {
                return code;
            }
            mutate(move |shared| {
                let (mut journal, _) =
                    Journal::open(shared.clone()).map_err(|error| error.to_string())?;
                let admin = Administration::open(&shared).map_err(|error| error.to_string())?;
                let applied = admin
                    .add_project(&path, label, confirmation, &mut journal)
                    .map_err(|error| error.to_string())?;
                report_project(&applied);
                Ok(None)
            })
        }
        [word, id] if word == "remove" => {
            if !is_project_id(id) {
                return usage_error(format!(
                    "identificativo di progetto fuori formato: {id:?} (atteso prj. più 16 esadecimali minuscoli)"
                ));
            }
            let id = id.clone();
            // Con il daemon in esecuzione la rimozione ha effetto subito.
            if let Some(code) = daemon_remove_project(&id) {
                return code;
            }
            mutate(move |shared| {
                let (mut journal, _) =
                    Journal::open(shared.clone()).map_err(|error| error.to_string())?;
                let admin = Administration::open(&shared).map_err(|error| error.to_string())?;
                let applied = admin
                    .remove_project(&id, &mut journal)
                    .map_err(|error| error.to_string())?;
                report_project(&applied);
                Ok(None)
            })
        }
        [word, ..] if word == "remove" => {
            usage_error("projects remove non prende opzioni: la rimozione non richiede conferma")
        }
        [word, ..] if word == "add" => {
            usage_error("serve la cartella: projects add <percorso> [--label <testo>] [--confirm]")
        }
        _ => usage_error("azione sconosciuta: usare list, add oppure remove"),
    }
}

/// L'elenco dei progetti: dal daemon in esecuzione quando risponde (N7),
/// altrimenti dal file su disco, senza lock e senza creare nulla.
fn list_projects() -> ExitCode {
    match daemon_projects() {
        Some(code) => code,
        None => list_projects_offline(),
    }
}

/// `projects list` servito dal daemon; `None` quando il daemon non è in
/// esecuzione e la lettura passa al file su disco.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn daemon_projects() -> Option<ExitCode> {
    use totum_daemon::admin::{self, AdminError, AdminMessage, ListLocalProjects};

    match admin::admin_exchange(AdminMessage::ListLocalProjects(ListLocalProjects {})) {
        Ok(AdminMessage::LocalProjectList(list)) => {
            if list.projects.is_empty() {
                println!("Nessun progetto configurato.");
            }
            for project in &list.projects {
                println!(
                    "{} label={} path={}",
                    project.project_id, project.label, project.path
                );
            }
            if list.truncated {
                println!("Elenco accorciato: l'elenco contiene altre voci.");
            }
            Some(ExitCode::SUCCESS)
        }
        Ok(AdminMessage::ProjectError(error)) => Some(fail(format!(
            "elenco rifiutato dal daemon ({:?}): {}",
            error.code, error.detail
        ))),
        Ok(_) => Some(fail("risposta inattesa per listLocalProjects")),
        Err(AdminError::StateAbsent { .. } | AdminError::EndpointAbsent { .. }) => None,
        Err(error) => Some(fail(format!(
            "canale amministrativo non disponibile: {error}"
        ))),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn daemon_projects() -> Option<ExitCode> {
    None
}

/// `projects add` servito dal daemon, con effetto subito (N7); `None` quando
/// il daemon non è in esecuzione e la modifica passa al file su disco.
///
/// La cartella è verificata dalla libreria prima di chiedere al daemon, con
/// lo stesso rifiuto di `totum projects add` a daemon fermo: il contratto non
/// porta un percorso che non sia assoluto, e il daemon riceve la cartella già
/// canonica e la controlla di nuovo.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn daemon_add_project(
    path: &str,
    label: Option<&str>,
    confirmation: Confirmation,
) -> Option<ExitCode> {
    use administration::ProjectChangeKind;
    use totum_daemon::admin::{self, AddProject, AdminError, AdminMessage};

    let project = match administration::resolve_directory(path, label) {
        Ok(project) => project,
        Err(error) => return Some(fail(error.to_string())),
    };
    let request = AdminMessage::AddProject(AddProject {
        path: project.path,
        label: project.label,
        confirmed: !confirmation.is_missing(),
    });
    match admin::admin_exchange(request) {
        Ok(AdminMessage::ProjectAdded(added)) => {
            report_change(
                ProjectChangeKind::Added,
                added.changed,
                &added.project_id,
                added.revision,
                true,
            );
            Some(ExitCode::SUCCESS)
        }
        Ok(AdminMessage::ProjectError(error)) => Some(fail(format!(
            "aggiunta rifiutata dal daemon ({:?}): {}",
            error.code, error.detail
        ))),
        Ok(_) => Some(fail("risposta inattesa per addProject")),
        Err(AdminError::StateAbsent { .. } | AdminError::EndpointAbsent { .. }) => None,
        Err(error) => Some(fail(format!(
            "canale amministrativo non disponibile: {error}"
        ))),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn daemon_add_project(
    _path: &str,
    _label: Option<&str>,
    _confirmation: Confirmation,
) -> Option<ExitCode> {
    None
}

/// `projects remove` servito dal daemon, con effetto subito (N7); `None`
/// quando il daemon non è in esecuzione.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn daemon_remove_project(project_id: &str) -> Option<ExitCode> {
    use administration::ProjectChangeKind;
    use totum_daemon::admin::{self, AdminError, AdminMessage, RemoveProject};

    let request = AdminMessage::RemoveProject(RemoveProject {
        project_id: project_id.to_owned(),
    });
    match admin::admin_exchange(request) {
        Ok(AdminMessage::ProjectRemoved(removed)) => {
            report_change(
                ProjectChangeKind::Removed,
                removed.changed,
                &removed.project_id,
                removed.revision,
                true,
            );
            Some(ExitCode::SUCCESS)
        }
        Ok(AdminMessage::ProjectError(error)) => Some(fail(format!(
            "rimozione rifiutata dal daemon ({:?}): {}",
            error.code, error.detail
        ))),
        Ok(_) => Some(fail("risposta inattesa per removeProject")),
        Err(AdminError::StateAbsent { .. } | AdminError::EndpointAbsent { .. }) => None,
        Err(error) => Some(fail(format!(
            "canale amministrativo non disponibile: {error}"
        ))),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn daemon_remove_project(_project_id: &str) -> Option<ExitCode> {
    None
}

/// L'elenco dei progetti dal file su disco, in sola lettura e senza creare la
/// radice.
fn list_projects_offline() -> ExitCode {
    let nominal = match platform::state_root() {
        Ok(path) => path,
        Err(error) => return fail(error),
    };
    let root = match platform::open_root_readonly(&nominal) {
        Ok(Some(root)) => root,
        Ok(None) => {
            println!("Nessuno stato: prima esecuzione.");
            return ExitCode::SUCCESS;
        }
        Err(error) => return fail(error),
    };
    match administration::load_projects(&root) {
        Ok(projects) => {
            if projects.entries().is_empty() {
                println!("Nessun progetto configurato.");
            } else {
                for project in projects.entries() {
                    println!(
                        "{} label={} path={}",
                        project.project_id,
                        project.label(),
                        project.path
                    );
                }
            }
            ExitCode::SUCCESS
        }
        Err(error) => fail(error),
    }
}

fn report_project(applied: &administration::ProjectApplied) {
    report_change(
        applied.change.kind,
        applied.change.changed,
        &applied.change.project_id,
        applied.change.revision,
        false,
    );
    if applied.durability == Some(administration::Durability::Unknown) {
        println!("Durabilità della voce di directory non confermata.");
    }
}

/// L'esito di una modifica all'elenco: `live` dice se ha effetto subito —
/// l'ha applicata il daemon in esecuzione — o vale dal prossimo avvio.
fn report_change(
    kind: administration::ProjectChangeKind,
    changed: bool,
    id: &str,
    revision: u64,
    live: bool,
) {
    use administration::ProjectChangeKind;

    let effect = if live {
        "ha effetto subito"
    } else {
        "vale dal prossimo avvio del daemon"
    };
    match (kind, changed) {
        (ProjectChangeKind::Added, true) => {
            println!("Progetto {id} aggiunto, revisione {revision}; {effect}.")
        }
        (ProjectChangeKind::Added, false) => println!("Progetto {id} già presente."),
        (ProjectChangeKind::Removed, true) => {
            println!("Progetto {id} rimosso, revisione {revision}; {effect}.")
        }
        (ProjectChangeKind::Removed, false) => {
            println!("Progetto {id} non era configurato.")
        }
    }
}

/// Nome del binario del daemon accanto a questo eseguibile.
#[cfg(windows)]
const DAEMON_FILE_NAME: &str = "totum-daemon.exe";
#[cfg(not(windows))]
const DAEMON_FILE_NAME: &str = "totum-daemon";

/// Quanto `totum daemon start` attende la prontezza del processo avviato e
/// quanto `totum daemon stop` attende che l'endpoint smetta di rispondere: la
/// scadenza di D15, quella della libreria.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
const DAEMON_TIMEOUT: std::time::Duration = launch::TIMEOUT;

/// `totum daemon start|stop` (D15): avvio staccato del daemon e arresto
/// ordinato.
///
/// Gli argomenti sono decisi prima di qualunque accesso allo stato. I due
/// comandi sono gli stessi sui tre sistemi: cambia soltanto come il processo
/// viene staccato dal terminale e, come per `totum status`, il trasporto del
/// canale amministrativo.
///
/// Da DA2 la lettura della presenza e l'avvio staccato con l'attesa della
/// prontezza sono nella libreria del daemon (`admin::launch`), condivisi con
/// l'applicazione desktop; la CLI aggiunge la ricerca del binario accanto a
/// sé e i propri messaggi.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn daemon(rest: &[OsString]) -> ExitCode {
    match strings(rest).as_slice() {
        [word] if word == "start" => daemon_start(),
        [word] if word == "stop" => daemon_stop(),
        [] => usage_error("serve un'azione: start oppure stop"),
        _ => usage_error("azione sconosciuta: usare start oppure stop"),
    }
}

/// Percorso di `totum-daemon` nella stessa directory di questo eseguibile.
///
/// È la stessa regola con cui, su Windows, il client del canale amministrativo
/// riconosce il processo server. Il percorso nasce da `current_exe()`, che il
/// sistema fornisce assoluto: nessuna variabile d'ambiente, nessun `PATH` e
/// nessuna directory di lavoro entra nella ricerca.
fn daemon_binary() -> Result<PathBuf, ExitCode> {
    let current = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            return Err(fail(format!(
                "percorso dell'eseguibile corrente non leggibile: {error}"
            )));
        }
    };
    let Some(directory) = current.parent() else {
        return Err(fail(format!(
            "l'eseguibile corrente non ha una directory: {}",
            current.display()
        )));
    };
    let daemon = directory.join(DAEMON_FILE_NAME);
    if !daemon.is_file() {
        return Err(fail(format!(
            "totum-daemon non trovato accanto a questo eseguibile: cercato {} (nessun PATH né variabile d'ambiente è consultato)",
            daemon.display()
        )));
    }
    Ok(daemon)
}

/// `totum daemon start` (D15).
///
/// Se un daemon risponde a `getStatus` è già in esecuzione e nulla viene
/// avviato. Con radice di stato o endpoint assenti, il daemon accanto alla CLI
/// è avviato staccato dal terminale, senza argomenti, e la prontezza è attesa
/// interrogando `getStatus` fino a 15 secondi, con la logica della libreria
/// (`admin::launch`) condivisa con l'applicazione desktop. Un figlio che esce
/// prima è riportato con il suo codice d'uscita; oltre la scadenza il processo
/// avviato non viene ucciso.
///
/// Un endpoint che c'è ma non dà una risposta valida non è uno stato chiaro e
/// non viene avviato nulla: in quel caso il daemon stesso rifiuterebbe l'avvio
/// — per il lock o per l'endpoint — con la diagnosi sul suo standard error, che
/// qui è su null. La diagnosi della domanda è riportata al suo posto.
///
/// La presenza è letta prima di cercare il binario: con il daemon già in
/// esecuzione, o con un endpoint dallo stato poco chiaro, l'esito non dipende
/// dal `totum-daemon` accanto alla CLI.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn daemon_start() -> ExitCode {
    use totum_daemon::admin::launch::{LaunchError, Presence, Started};

    match launch::presence() {
        Presence::Running(_) => {
            println!("Il daemon è già in esecuzione.");
            return ExitCode::SUCCESS;
        }
        Presence::Absent => {}
        Presence::Failed(error) => return unavailable(error),
    }
    let daemon = match daemon_binary() {
        Ok(path) => path,
        Err(code) => return code,
    };
    match launch::start_detached(&daemon, DAEMON_TIMEOUT) {
        // Il daemon ha cominciato a rispondere fra la lettura qui sopra e
        // quella della libreria: è l'esito richiesto.
        Ok(Started::AlreadyRunning) => {
            println!("Il daemon è già in esecuzione.");
            ExitCode::SUCCESS
        }
        Ok(Started::Launched { pid }) => {
            println!("Daemon avviato (pid {pid}).");
            ExitCode::SUCCESS
        }
        Err(LaunchError::Unavailable(error)) => unavailable(error),
        Err(LaunchError::Spawn { detail }) => {
            fail(format!("avvio di {} fallito: {detail}", daemon.display()))
        }
        Err(LaunchError::ExitedBeforeReady { status }) => fail(format!(
            "{} è terminato prima di diventare pronto ({}); per la diagnosi esegui `{}` in primo piano oppure `totum doctor`",
            daemon.display(),
            exit_label(status),
            daemon.display()
        )),
        Err(LaunchError::ChildUnreadable { pid, detail }) => fail(format!(
            "stato del processo avviato (pid {pid}) non leggibile: {detail}"
        )),
        Err(LaunchError::NotReady { pid, last }) => {
            let detail = match last {
                Some(error) => format!("; ultima diagnosi: {error}"),
                None => String::new(),
            };
            fail(format!(
                "totum-daemon (pid {pid}) non risponde a `getStatus` entro {} secondi ed è lasciato in esecuzione; controlla con `totum status` oppure `totum doctor`{detail}",
                DAEMON_TIMEOUT.as_secs()
            ))
        }
    }
}

/// `totum daemon stop` (D15).
///
/// Con radice di stato o endpoint assenti nessun daemon è in esecuzione.
/// Altrimenti `shutdown` è inviato e `shutdownAccepted` attesa, poi
/// l'endpoint è interrogato ogni 100 millisecondi finché smette di rispondere,
/// fino a 15 secondi.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn daemon_stop() -> ExitCode {
    use std::time::Instant;
    use totum_daemon::admin::{
        self,
        launch::{POLL, Presence},
    };

    let endpoint = match launch::presence() {
        Presence::Running(endpoint) => endpoint,
        Presence::Absent => return not_running(),
        Presence::Failed(error) => return unavailable(error),
    };
    match admin::request_shutdown(&endpoint) {
        Ok(()) => {}
        // Scomparso fra la domanda e la richiesta di arresto: l'esito è
        // quello richiesto e l'attesa che segue lo verifica.
        Err(AdminError::EndpointAbsent { .. }) => {}
        Err(error) => return fail(format!("arresto del daemon non accettato: {error}")),
    }
    let deadline = Instant::now() + DAEMON_TIMEOUT;
    loop {
        // Non rispondere è non rispondere con un `statusReport` valido: anche
        // un endpoint che accetta la connessione e tace ha smesso di servire.
        if admin::query_status(&endpoint).is_err() {
            println!("Daemon fermato.");
            return ExitCode::SUCCESS;
        }
        if Instant::now() >= deadline {
            return fail(format!(
                "il daemon risponde ancora a `getStatus` {} secondi dopo `shutdownAccepted`",
                DAEMON_TIMEOUT.as_secs()
            ));
        }
        std::thread::sleep(POLL);
    }
}

/// Uscita di un processo come testo: il codice, oppure il segnale che lo ha
/// terminato (solo su Unix).
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn exit_label(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("codice {code}"),
        None => {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;

                match status.signal() {
                    Some(signal) => format!("segnale {signal}"),
                    None => status.to_string(),
                }
            }
            #[cfg(not(unix))]
            {
                status.to_string()
            }
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn not_running() -> ExitCode {
    println!("Il daemon non è in esecuzione.");
    ExitCode::SUCCESS
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn unavailable(error: AdminError) -> ExitCode {
    fail(format!("canale amministrativo non disponibile: {error}"))
}

fn autostart(rest: &[OsString]) -> ExitCode {
    if rest.len() != 1 {
        return usage_error("serve un'azione: status, install oppure remove");
    }
    let action = rest[0].to_string_lossy();
    let autostart = match Autostart::current() {
        Ok(autostart) => autostart,
        Err(error) => return fail(error),
    };
    match action.as_ref() {
        "status" => match autostart.status() {
            Ok(status) => {
                println!("{status:?}");
                ExitCode::SUCCESS
            }
            Err(error) => fail(error),
        },
        "install" => {
            if let Err(code) = reject_elevation() {
                return code;
            }
            // D15: al login deve partire `totum-daemon`, cercato accanto a
            // questo eseguibile come per `daemon start`. Fino al D14 la CLI
            // registrava se stessa. Se il daemon manca, l'errore precede
            // qualunque scrittura.
            let daemon = match daemon_binary() {
                Ok(path) => path,
                Err(code) => return code,
            };
            match autostart.install(&daemon) {
                Ok(report) => {
                    println!("Avvio automatico registrato verso {}.", daemon.display());
                    println!("Durabilità: {:?}", report.durability);
                    ExitCode::SUCCESS
                }
                Err(error) => fail(error),
            }
        }
        "remove" => {
            if let Err(code) = reject_elevation() {
                return code;
            }
            match autostart.remove() {
                Ok(report) => {
                    println!("Avvio automatico rimosso.");
                    println!("Durabilità: {:?}", report.durability);
                    ExitCode::SUCCESS
                }
                Err(error) => fail(error),
            }
        }
        _ => usage_error("azione sconosciuta: usare status, install oppure remove"),
    }
}

/// `totum identity [status]` e `totum identity reset --confirm` (D11).
///
/// Lo stato è in sola lettura e non crea la radice; il reset richiede il lock
/// esclusivo e quindi un daemon fermo, e revoca ogni associazione.
fn identity_command(rest: &[OsString]) -> ExitCode {
    let words: Vec<String> = rest
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    match words.as_slice() {
        [] => identity_status(),
        [word] if word == "status" => identity_status(),
        [word, flags @ ..] if word == "reset" => {
            let options = match Options::parse(flags) {
                Ok(options) => options,
                Err(message) => return usage_error(message),
            };
            if !options.allows_only(&["confirm"]) {
                return usage_error("opzioni non riconosciute per identity reset");
            }
            identity_reset(options.flag("confirm"))
        }
        _ => usage_error("azione sconosciuta: usare status oppure reset --confirm"),
    }
}

/// Stato dell'identità senza creare né modificare nulla.
fn identity_status() -> ExitCode {
    let nominal = match platform::state_root() {
        Ok(path) => path,
        Err(error) => return fail(error),
    };
    let root = match platform::open_root_readonly(&nominal) {
        Ok(Some(root)) => root,
        Ok(None) => {
            println!("Identità: non inizializzata (radice di stato assente)");
            return ExitCode::SUCCESS;
        }
        Err(error) => return fail(error),
    };
    let classification = match identity::classify(&root) {
        Ok(classification) => classification,
        Err(error) => return fail(error),
    };
    let mut exit = ExitCode::SUCCESS;
    match &classification.identity {
        identity::Observation::Absent => {
            println!(
                "Identità: non inizializzata ({} assente)",
                identity::IDENTITY_FILE
            )
        }
        identity::Observation::Initial => {
            println!("Identità: non inizializzata (schema 1)")
        }
        identity::Observation::Initialized => println!("Identità: inizializzata"),
        identity::Observation::NonInitial { detail } => {
            println!("Identità: non iniziale ({detail})")
        }
        identity::Observation::Unusable(error) => {
            eprintln!("totum: identità inutilizzabile: {error}");
            exit = ExitCode::from(1);
        }
        // `identity.json` non produce lo stato del registro: nessun'altra
        // variante è possibile e lo stato letto resta quello iniziale.
        identity::Observation::Registered => println!("Identità: inizializzata"),
    }
    match &classification.archive {
        identity::ArchiveObservation::Absent => {
            println!(
                "Archivio delle chiavi: assente ({})",
                identity::KEY_ARCHIVE_FILE
            )
        }
        identity::ArchiveObservation::Valid { fingerprint } => {
            println!(
                "Archivio delle chiavi: presente, impronta {}",
                identity::fingerprint_hex(fingerprint)
            );
            println!("Protezione: ridotta (file 0600 dell'account, nessun keystore o TPM)");
        }
        identity::ArchiveObservation::Unusable(error) => {
            eprintln!("totum: archivio delle chiavi inutilizzabile: {error}");
            exit = ExitCode::from(1);
        }
    }
    exit
}

/// Azzera l'identità sotto il lock esclusivo, senza creare la radice.
fn identity_reset(confirmed: bool) -> ExitCode {
    if let Err(code) = reject_elevation() {
        return code;
    }
    let nominal = match platform::state_root() {
        Ok(path) => path,
        Err(error) => return fail(error),
    };
    let verified = match platform::open_root_readonly(&nominal) {
        Ok(Some(root)) => root,
        Ok(None) => return fail("radice di stato assente: prima esecuzione"),
        Err(error) => return fail(error),
    };
    let locked = match platform::lock(verified) {
        Ok(locked) => locked,
        Err(error) => {
            return fail(format!(
                "radice non disponibile: {error} (il daemon è in esecuzione?)"
            ));
        }
    };
    let shared = locked.share();
    match identity::reset_identity(&shared, confirmed) {
        Ok(reset) => {
            match reset.previous_fingerprint {
                Some(previous) => println!(
                    "Identità precedente: impronta {}",
                    identity::fingerprint_hex(&previous)
                ),
                None => println!("Identità precedente: archivio assente"),
            }
            println!(
                "Identità nuova: impronta {}",
                identity::fingerprint_hex(&reset.fingerprint)
            );
            println!("Journal: epoca {}", reset.epoch);
            println!("Log cancellati: {}", reset.erased_logs.len());
            if reset.identity_migrated {
                println!("identity.json migrato a schema 2.");
            }
            println!("Ogni associazione precedente dei controller è revocata.");
            ExitCode::SUCCESS
        }
        Err(error) => fail(error),
    }
}

/// `totum channel [status]`, `channel enable --confirm [--port N]` e
/// `channel disable` (D13 P1).
///
/// Lo stato è in sola lettura e non crea la radice; l'accensione e lo
/// spegnimento richiedono il lock esclusivo e quindi un daemon fermo.
/// L'accensione richiede `--confirm` perché espone l'ascolto sulla rete
/// locale; la configurazione vale dal prossimo avvio del daemon.
fn channel_command(rest: &[OsString]) -> ExitCode {
    let words: Vec<String> = rest
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    match words.as_slice() {
        [] => channel_status(),
        [word] if word == "status" => channel_status(),
        [word, flags @ ..] if word == "enable" => {
            let options = match Options::parse(flags) {
                Ok(options) => options,
                Err(message) => return usage_error(message),
            };
            if !options.allows_only(&["confirm", "port"]) {
                return usage_error("opzioni non riconosciute per channel enable");
            }
            if !options.flag("confirm") {
                return usage_error(
                    "channel enable configura l'ascolto sulla rete locale: serve --confirm",
                );
            }
            let port = match options.value("port") {
                None => None,
                Some(text) => match text.parse::<u16>() {
                    Ok(port) => Some(port),
                    Err(_) => return usage_error(format!("porta non valida: {text}")),
                },
            };
            channel_change(port, true)
        }
        [word, flags @ ..] if word == "disable" => {
            let options = match Options::parse(flags) {
                Ok(options) => options,
                Err(message) => return usage_error(message),
            };
            if !options.is_empty() {
                return usage_error("opzioni non riconosciute per channel disable");
            }
            channel_change(None, false)
        }
        _ => usage_error("azione sconosciuta: usare status, enable --confirm oppure disable"),
    }
}

/// Stato dell'ascolto senza creare né modificare nulla.
fn channel_status() -> ExitCode {
    let nominal = match platform::state_root() {
        Ok(path) => path,
        Err(error) => return fail(error),
    };
    let root = match platform::open_root_readonly(&nominal) {
        Ok(Some(root)) => root,
        Ok(None) => {
            println!("Canale del controller: non configurato (radice di stato assente)");
            return ExitCode::SUCCESS;
        }
        Err(error) => return fail(error),
    };
    match channel::load(&root) {
        Ok(None) => println!(
            "Canale del controller: spento ({} assente)",
            channel::CHANNEL_FILE
        ),
        Ok(Some(settings)) if settings.enabled() => {
            println!("Canale del controller: acceso, porta {}", settings.port());
        }
        Ok(Some(settings)) => {
            println!("Canale del controller: spento, porta {}", settings.port());
        }
        Err(error) => return fail(error),
    }
    ExitCode::SUCCESS
}

/// Scrive la configurazione dell'ascolto sotto il lock esclusivo.
fn channel_change(port: Option<u16>, enabled: bool) -> ExitCode {
    mutate(|shared| {
        let existing = channel::load_shared(&shared).map_err(|error| error.to_string())?;
        let port = port
            .or_else(|| existing.map(|settings| settings.port()))
            .unwrap_or(channel::DEFAULT_PORT);
        let settings = channel::Settings::new(enabled, port).map_err(|error| error.to_string())?;
        let commit = channel::save(&shared, &settings).map_err(|error| error.to_string())?;
        if settings.enabled() {
            println!(
                "Canale del controller: acceso, porta {}; ascolto dal prossimo avvio.",
                settings.port()
            );
        } else {
            println!("Canale del controller: spento dal prossimo avvio.");
        }
        if !commit.durable() {
            println!("Durabilità della voce di directory non confermata.");
        }
        Ok(None)
    })
}

fn doctor_command() -> ExitCode {
    let nominal = match platform::state_root() {
        Ok(path) => path,
        Err(error) => return fail(error),
    };
    let report = match platform::open_root_readonly(&nominal) {
        Ok(Some(root)) => doctor::diagnose(&root),
        // Senza radice di stato il referto non si ferma alla radice assente:
        // nomina anche gli endpoint locali, che su Windows derivano dal SID
        // del token e non dalla radice.
        Ok(None) => doctor::diagnose_absent_root(),
        Err(error) => return fail(error),
    };
    print_report(&report)
}

/// Stampa il referto sullo standard output, un controllo per riga, ed esce
/// con 1 se almeno un controllo è in errore.
fn print_report(report: &doctor::Report) -> ExitCode {
    for check in report.checks() {
        println!(
            "[{}] {}: {}",
            check.level.as_str(),
            check.name,
            check.detail
        );
    }
    if report.level() == doctor::Level::Failure {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// Esegue una modifica sotto il lock esclusivo della radice.
///
/// Rifiuta l'esecuzione elevata, richiede che identità e registro siano già
/// inizializzati e apre journal e amministrazione sulla radice bloccata. Se un
/// altro processo detiene `state.lock` — tipicamente il daemon residente — la
/// modifica è rifiutata senza attendere. Dal D16 (AD-058) la modifica
/// applicata, quando l'operazione restituisce il suo evento, è scritta nel log
/// del daemon sotto lo stesso lock: un log che non si scrive non cambia
/// l'esito.
fn mutate<F>(operation: F) -> ExitCode
where
    F: FnOnce(totum_daemon::platform::SharedRoot) -> Result<Option<Event>, String>,
{
    if let Err(code) = reject_elevation() {
        return code;
    }
    let nominal = match platform::state_root() {
        Ok(path) => path,
        Err(error) => return fail(error),
    };
    let verified = match platform::prepare_root(&nominal) {
        Ok(root) => root,
        Err(error) => return fail(error),
    };
    match identity::classify(&verified) {
        Ok(classification) => {
            if let Err(error) = classification.require_initial() {
                return fail(format!(
                    "stato non inizializzato ({error}): avvia il daemon una volta"
                ));
            }
        }
        Err(error) => return fail(error),
    }
    let locked = match platform::lock(verified) {
        Ok(locked) => locked,
        Err(error) => {
            return fail(format!(
                "radice non disponibile: {error} (il daemon è in esecuzione?)"
            ));
        }
    };
    let shared = locked.share();
    match operation(shared.clone()) {
        Ok(event) => {
            if let Some(event) = event {
                note(&shared, &event);
            }
            ExitCode::SUCCESS
        }
        Err(message) => fail(message),
    }
}

fn reject_elevation() -> Result<(), ExitCode> {
    match platform::is_elevated() {
        Ok(false) => Ok(()),
        Ok(true) => Err(fail(
            "esecuzione elevata rifiutata: usare l'account dell'utente",
        )),
        Err(error) => Err(fail(error)),
    }
}

fn report_registry_applied(time: &str, applied: &administration::RegistryApplied) {
    if applied.change.changed {
        println!(
            "{}: controller {} con revisione {}.",
            time, applied.change.controller, applied.change.grant_revision
        );
    } else {
        println!(
            "{}: nessuna modifica per {}.",
            time, applied.change.controller
        );
    }
    if applied.durability == Some(administration::Durability::Unknown) {
        println!("Durabilità della voce di directory non confermata.");
    }
}

/// Opzioni `--nome valore`, `--nome=valore`, `--flag` e i flag senza valore
/// `--confirm` e `--json`.
struct Options {
    values: BTreeMap<String, Vec<String>>,
    flags: BTreeSet<String>,
}

/// `totum pair`: cerimonia sul canale di prova, recupero e annullamento.
///
/// Il pairing parla JSON a una riga per messaggio su stdin/stdout; la conferma
/// locale arriva dal terminale e non dal canale, perché un controller non deve
/// poter confermare al posto dell'utente. Il recupero è in sola lettura e non
/// acquisisce il lock.
fn pair(rest: &[OsString]) -> ExitCode {
    let words: Vec<String> = rest
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    match words.as_slice() {
        [] => pair_window(),
        [word] if word == "cancel" => mutate(cancel_pairing),
        [word, rest @ ..] if word == "recover" => recover_pairing(rest),
        _ => usage_error("argomenti non riconosciuti per pair"),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

/// `totum pair` senza argomenti: con il daemon residente apre la finestra sul
/// canale amministrativo e la serve come console (D12 P6); con il daemon fermo
/// resta la cerimonia a stdio di D12.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn pair_window() -> ExitCode {
    use totum_daemon::admin::{self, AdminError, AdminMessage, OpenPairing};

    match admin::pairing_exchange(AdminMessage::OpenPairing(OpenPairing {})) {
        Ok(AdminMessage::PairingOpened(opened)) => pairing_console(opened),
        Ok(AdminMessage::PairingError(error)) => fail(format!(
            "finestra di pairing rifiutata ({:?}): {}",
            error.code, error.detail
        )),
        Ok(_) => fail("risposta inattesa per openPairing"),
        Err(AdminError::StateAbsent { .. } | AdminError::EndpointAbsent { .. }) => {
            mutate(run_pairing)
        }
        Err(error) => fail(format!("canale amministrativo non disponibile: {error}")),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn pair_window() -> ExitCode {
    mutate(run_pairing)
}

/// Porta del canale TLS dichiarata dal QR (`tls=<porta>`), quando c'è.
///
/// Il QR è generato dal residente, ma la lettura resta stretta: cifre, nessuno
/// zero iniziale e intervallo del canale.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn channel_port(qr: &str) -> Option<u16> {
    let value = qr.split("&tls=").nth(1)?.split('&').next()?;
    if value.is_empty()
        || (value.len() > 1 && value.starts_with('0'))
        || !value.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    value.parse::<u16>().ok().filter(|port| *port >= 1024)
}

/// Console della finestra: QR, URI, indirizzi e codice breve, poi lo stato
/// ogni mezzo secondo e la conferma locale sul terminale.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn pairing_console(opened: totum_daemon::admin::PairingOpened) -> ExitCode {
    use std::time::Duration;

    use totum_daemon::admin::{self, AdminMessage, PairingConfirm, PairingPhase, PairingStatus};

    println!("Finestra di pairing aperta su questo computer.");
    print_qr(&opened.qr);
    println!("URI: {}", opened.qr);
    println!(
        "Indirizzi per il codice breve: {}",
        opened.manual.join(", ")
    );
    match channel_port(&opened.qr) {
        Some(port) => println!("Canale TLS: porta {port}"),
        None => println!("Canale TLS: non abilitato (totum channel enable)"),
    }
    println!("Codice breve: {}", opened.short_code);
    println!(
        "Scade fra {} secondi.",
        opened.expires_at_ms.saturating_sub(now_ms()) / 1000
    );
    println!("In attesa del controller...");

    let mut asked: Option<String> = None;
    loop {
        let report = match admin::pairing_exchange(AdminMessage::PairingStatus(PairingStatus {})) {
            Ok(AdminMessage::PairingStatusReport(report)) => report,
            Ok(AdminMessage::PairingError(error)) => {
                return fail(format!(
                    "stato della finestra rifiutato ({:?}): {}",
                    error.code, error.detail
                ));
            }
            Ok(_) => return fail("risposta inattesa per pairingStatus"),
            Err(error) => return fail(format!("canale amministrativo non disponibile: {error}")),
        };
        match report.phase {
            PairingPhase::AwaitingConfirmation => {
                let pairing_id = report
                    .pairing_id
                    .clone()
                    .unwrap_or_else(|| opened.pairing_id.clone());
                if let Some(pending) = &report.pending
                    && asked.as_deref() != Some(pairing_id.as_str())
                {
                    asked = Some(pairing_id.clone());
                    println!();
                    println!(
                        "Controller: {} (id {}, impronta {})",
                        pending.name, pending.controller_id, pending.fingerprint
                    );
                    println!("Codice di verifica: {}", pending.code);
                    let accepted = ask_terminal("Confermi l'associazione? [sì/no] ")
                        .unwrap_or_else(|| {
                            eprintln!("totum: conferma locale non disponibile: serve un terminale");
                            false
                        });
                    // AD-071: la console non sceglie permessi — l'associazione
                    // nasce con l'insieme vuoto e `totum controllers grants`
                    // li dà poi — ma una accettazione deve dichiararli.
                    let grants = accepted.then(totum_daemon::admin::GrantSet::none);
                    match admin::pairing_exchange(AdminMessage::PairingConfirm(PairingConfirm {
                        pairing_id: pairing_id.clone(),
                        accepted,
                        grants,
                    })) {
                        Ok(AdminMessage::PairingDecision(decision)) => {
                            println!(
                                "Decisione: {}",
                                if decision.accepted {
                                    "accettata"
                                } else {
                                    "rifiutata"
                                }
                            );
                        }
                        Ok(AdminMessage::PairingError(error)) => eprintln!(
                            "totum: decisione non consegnata ({:?}): {}",
                            error.code, error.detail
                        ),
                        Ok(_) => eprintln!("totum: risposta inattesa per pairingConfirm"),
                        Err(error) => {
                            return fail(format!("canale amministrativo non disponibile: {error}"));
                        }
                    }
                }
            }
            PairingPhase::Confirmed => {
                println!("Pairing confermato.");
                return ExitCode::SUCCESS;
            }
            PairingPhase::Inactive
            | PairingPhase::Cancelled
            | PairingPhase::Failed
            | PairingPhase::Expired => {
                let phase = match report.phase {
                    PairingPhase::Inactive => "nessuna finestra",
                    PairingPhase::Cancelled => "annullata",
                    PairingPhase::Failed => "guasta",
                    PairingPhase::Expired => "scaduta",
                    _ => unreachable!("fase terminale"),
                };
                let reason = report.reason.map(reason_name).unwrap_or("-");
                return fail(format!("finestra di pairing {phase}: {reason}"));
            }
            PairingPhase::Listening | PairingPhase::Committing => {}
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Nome italiano del motivo dichiarato dalla finestra.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn reason_name(reason: totum_daemon::admin::PairingReason) -> &'static str {
    use totum_daemon::admin::PairingReason;
    match reason {
        PairingReason::AlreadyOpen => "una finestra è già viva",
        PairingReason::Unavailable => "servizio non disponibile",
        PairingReason::NoWindow => "nessuna finestra",
        PairingReason::WrongPhase => "fase errata",
        PairingReason::PairingMismatch => "identificativo discordante",
        PairingReason::Expired => "scaduta",
        PairingReason::LocalConfirmation => "rifiuto locale",
        PairingReason::Controller => "annullata dal controller",
        PairingReason::Attempts => "tentativi esauriti",
        PairingReason::LinkLost => "connessione caduta",
        PairingReason::Internal => "guasto interno",
        PairingReason::AlreadyPaired => "chiave già di un telefono attivo: revocalo",
        PairingReason::Cancelled => "annullata da questo computer",
    }
}

/// Matrice QR a blocchi UTF-8, con bordo di due moduli.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn print_qr(text: &str) {
    let code = match qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium) {
        Ok(code) => code,
        Err(_) => {
            eprintln!("totum: il QR non è generabile; usa l'URI o il codice breve");
            return;
        }
    };
    let border = 2;
    let size = code.size();
    let full = size + border * 2;
    let dark = |x: i32, y: i32| {
        let x = x - border;
        let y = y - border;
        x >= 0 && y >= 0 && x < size && y < size && code.get_module(x, y)
    };
    let mut y = 0;
    while y < full {
        let mut line = String::with_capacity(full as usize);
        for x in 0..full {
            let top = dark(x, y);
            let bottom = y + 1 < full && dark(x, y + 1);
            line.push(match (top, bottom) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        println!("{line}");
        y += 2;
    }
}

fn run_pairing(shared: platform::SharedRoot) -> Result<Option<Event>, String> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    let outcome = pairing_flow::run(&shared, &mut reader, &mut writer, now_ms, confirm_locally)
        .map_err(|error| error.to_string())?;
    drop(writer);
    if outcome.committed.durability == pairing::Durability::Unknown
        || outcome.committed.applied.durability == Some(administration::Durability::Unknown)
    {
        eprintln!("totum: durabilità non confermata per una scrittura del pairing");
    }
    // La cerimonia a stdio non è una modifica amministrativa: nel log del
    // daemon la finestra del residente è l'unica che lascia eventi.
    Ok(None)
}

fn cancel_pairing(shared: platform::SharedRoot) -> Result<Option<Event>, String> {
    match pairing_flow::cancel(&shared, now_ms()).map_err(|error| error.to_string())? {
        None => Err("nessun pairing registrato".to_owned()),
        Some(state) => {
            println!("Pairing: {}", state.as_str());
            Ok(None)
        }
    }
}

fn recover_pairing(rest: &[String]) -> ExitCode {
    let options = match Options::parse(rest) {
        Ok(options) => options,
        Err(message) => return usage_error(message),
    };
    if !options.allows_only(&["pairing-id", "nonce"]) {
        return usage_error("opzioni non riconosciute per pair recover");
    }
    let (Some(pairing_id), Some(nonce)) = (options.value("pairing-id"), options.value("nonce"))
    else {
        return usage_error("pair recover richiede --pairing-id e --nonce");
    };
    let nominal = match platform::state_root() {
        Ok(path) => path,
        Err(error) => return fail(error),
    };
    let root = match platform::open_root_readonly(&nominal) {
        Ok(Some(root)) => root,
        Ok(None) => return fail("stato non inizializzato: avvia il daemon una volta"),
        Err(error) => return fail(error),
    };
    let request = pairing_commit::RecoveryRequest { pairing_id, nonce };
    match pairing_commit::recover(&root, request) {
        Ok(recovery) => {
            println!("{}", recovery.document());
            ExitCode::SUCCESS
        }
        Err(error) => fail(error),
    }
}

/// Conferma locale sul terminale, mai sul canale del controller.
fn confirm_locally(pending: &pairing_flow::Pending) -> bool {
    let prompt = format!(
        "Confermi l'associazione del controller \"{}\" (impronta {}, id {}, codice {})? [sì/no] ",
        pending.name(),
        pending.fingerprint(),
        pending.controller_id(),
        pending.code(),
    );
    ask_terminal(&prompt).unwrap_or_else(|| {
        eprintln!("totum: conferma locale non disponibile: serve un terminale");
        false
    })
}

/// Chiede una risposta sì/no sul terminale dell'utente, mai sul canale del
/// controller. `None` se il terminale non è disponibile o la lettura fallisce.
fn ask_terminal(prompt: &str) -> Option<bool> {
    let mut terminal = open_terminal()?;
    terminal.output.write_all(prompt.as_bytes()).ok()?;
    terminal.output.flush().ok()?;
    let mut answer = String::new();
    let mut reader = std::io::BufReader::new(&mut terminal.input);
    std::io::BufRead::read_line(&mut reader, &mut answer).ok()?;
    Some(matches!(
        answer.trim().to_lowercase().as_str(),
        "s" | "si" | "sì" | "y" | "yes"
    ))
}

struct Terminal {
    input: std::fs::File,
    output: std::fs::File,
}

#[cfg(unix)]
fn open_terminal() -> Option<Terminal> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .ok()?;
    let input = file.try_clone().ok()?;
    Some(Terminal {
        input,
        output: file,
    })
}

#[cfg(windows)]
fn open_terminal() -> Option<Terminal> {
    let input = std::fs::OpenOptions::new().read(true).open("CONIN$").ok()?;
    let output = std::fs::OpenOptions::new()
        .write(true)
        .open("CONOUT$")
        .ok()?;
    Some(Terminal { input, output })
}

#[cfg(not(any(unix, windows)))]
fn open_terminal() -> Option<Terminal> {
    None
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut options = Self {
            values: BTreeMap::new(),
            flags: BTreeSet::new(),
        };
        let mut index = 0;
        while index < args.len() {
            let word = args[index].as_str();
            let Some(name) = word.strip_prefix("--") else {
                return Err(format!("argomento inatteso: {word}"));
            };
            if name == "confirm" || name == "json" {
                options.flags.insert(name.to_owned());
                index += 1;
                continue;
            }
            if let Some((name, value)) = name.split_once('=') {
                options
                    .values
                    .entry(name.to_owned())
                    .or_default()
                    .push(value.to_owned());
                index += 1;
                continue;
            }
            let Some(value) = args.get(index + 1) else {
                return Err(format!("manca il valore di --{name}"));
            };
            options
                .values
                .entry(name.to_owned())
                .or_default()
                .push(value.clone());
            index += 2;
        }
        Ok(options)
    }

    fn allows_only(&self, names: &[&str]) -> bool {
        self.values
            .keys()
            .all(|name| names.contains(&name.as_str()))
            && self.flags.iter().all(|flag| names.contains(&flag.as_str()))
    }

    fn is_empty(&self) -> bool {
        self.values.is_empty() && self.flags.is_empty()
    }

    fn value(&self, name: &str) -> Option<&String> {
        self.values.get(name).and_then(|values| values.first())
    }

    /// Valori ripetuti senza divisione: gli argomenti di un adapter sono
    /// verbatim e possono contenere virgole.
    fn values(&self, name: &str) -> &[String] {
        self.values.get(name).map(Vec::as_slice).unwrap_or(&[])
    }

    fn list(&self, name: &str) -> Vec<String> {
        let mut items = Vec::new();
        for value in self.values.get(name).into_iter().flatten() {
            for item in value.split(',') {
                let item = item.trim();
                if !item.is_empty() {
                    items.push(item.to_owned());
                }
            }
        }
        items
    }

    fn flag(&self, name: &str) -> bool {
        self.flags.contains(name)
    }
}
