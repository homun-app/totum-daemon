use std::ffi::{OsStr, OsString};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use totum_daemon::config::{BackupState, Commit as ConfigCommit, GenerationFailure, StartupKind};
use totum_daemon::diagnostics::events::Event;
use totum_daemon::identity::Commit as IdentityCommit;
use totum_daemon::journal::{self, Publication};
use totum_daemon::platform;
use totum_daemon::shutdown::Shutdown;
use totum_daemon::startup::{self, Startup};

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use totum_daemon::controller_registry;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use totum_daemon::resident::{self, ResidentError};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use totum_daemon::shutdown::signals;

const USAGE: &str = "Uso: totum-daemon [--version]";

/// Quanto la prontezza attende che il log abbia scritto `daemon.started`
/// (D16): il tempo che serve a un file locale, con ampio margine.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
const LOG_FLUSH: Duration = Duration::from_secs(5);

/// Quanto un'uscita per errore attende che il log abbia scritto il suo ultimo
/// record (D16), prima che il processo termini.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
const LOG_CLOSE: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    // D15 (AD-051): su macOS e Linux SIGTERM, SIGINT e SIGHUP sono bloccati
    // all'inizio, prima di creare qualunque thread, così ogni thread li
    // eredita bloccati e nessuna operazione viene interrotta. Li legge il
    // thread di `sigwait`, che parte soltanto per il processo residente.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let signals_blocked = block_shutdown_signals();

    let shutdown = Shutdown::new();
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();

    if args.is_empty() {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            return run_daemon(shutdown, signals_blocked);
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            return run_daemon(shutdown);
        }
    }

    if args.len() == 1 && args[0].as_os_str() == OsStr::new("--version") {
        println!("totum-daemon {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    reject_args(&args)
}

/// Blocca i segnali di arresto nel thread principale.
///
/// Vero se la maschera è impostata. Se non lo è, i segnali restano affidati
/// alla terminazione predefinita del sistema — come prima del D15 — e nessun
/// thread li legge: l'arresto ordinato resta disponibile dal canale
/// amministrativo.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn block_shutdown_signals() -> bool {
    match signals::block() {
        Ok(()) => true,
        Err(error) => {
            eprintln!(
                "totum-daemon: blocco di SIGTERM, SIGINT e SIGHUP fallito: {error}; restano affidati alla terminazione predefinita del sistema e l'arresto ordinato resta disponibile dal canale amministrativo"
            );
            false
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn run_daemon(shutdown: Shutdown, signals_blocked: bool) -> ExitCode {
    // D15: il thread che legge i segnali è attivo da subito, anche prima della
    // prontezza: un segnale ricevuto durante l'avvio porta a un'uscita ordinata
    // con codice 0 senza dichiarare la prontezza.
    if signals_blocked && let Err(error) = signals::watch(shutdown.clone()) {
        eprintln!(
            "totum-daemon: thread dei segnali di arresto non creato: {error}; l'arresto ordinato resta disponibile dal canale amministrativo"
        );
    }
    start_and_serve(shutdown)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn run_daemon(shutdown: Shutdown) -> ExitCode {
    start_and_serve(shutdown)
}

/// Avvio del processo residente e servizio, con l'arresto ordinato del D15.
///
/// Un segnale già consegnato prima che esista stato da chiudere porta
/// direttamente all'uscita. Durante l'avvio i segnali restano bloccati e letti:
/// se l'arresto è richiesto prima della prontezza, la prontezza non è
/// dichiarata e la sequenza chiude lo stato che l'avvio ha creato; un avvio
/// che fallisce per un suo motivo resta un avvio non riuscito, qualunque
/// richiesta sia arrivata nel frattempo.
///
/// Dal D16 (AD-058) il log del processo — aperto da [`start`] dopo il lock,
/// salvo un'apertura fallita — accompagna il resto: la prima richiesta di
/// arresto vi scrive `daemon.stop_requested`, `daemon.started` è il primo
/// record dell'esecuzione ed è scritto prima della riga di prontezza — poi il
/// thread dell'hub è rilasciato e i suoi eventi lo seguono —, un listener del
/// canale che non si apre vi scrive `channel.bind_failed` prima dell'uscita, e
/// l'ultima cosa che il processo fa prima di rilasciare lo stato è scrivere
/// il suo ultimo record.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn start_and_serve(shutdown: Shutdown) -> ExitCode {
    if shutdown.is_requested() {
        return finished(&shutdown);
    }
    let mut startup = match start() {
        Ok(startup) => startup,
        Err(message) => {
            eprintln!("totum-daemon: avvio non riuscito: {message}");
            return ExitCode::from(1);
        }
    };
    let log = startup.log();
    if let Some(log) = &log {
        observe_shutdown(&shutdown, log);
    }

    // L'hub residente riceve il journal dello Startup e supervisiona gli
    // adapter elencati in adapters.json sul proprio thread (M2.3). La prontezza
    // non attende gli adapter: dipende soltanto dal fatto che l'hub si sia
    // aperto.
    let resident = match resident::start(&mut startup, &shutdown) {
        Ok(resident) => resident,
        Err(error) => {
            eprintln!("totum-daemon: avvio non riuscito: {error}");
            // D16: il listener del canale che non si apre è nel log prima
            // dell'uscita, perché oggi impedisce l'avvio e di lui non resta
            // altra traccia.
            if matches!(error, ResidentError::Channel(_)) {
                startup.finish_log(Event::ChannelBindFailed, Instant::now() + LOG_CLOSE);
            }
            return ExitCode::from(1);
        }
    };
    report(&startup);
    // D15: con una richiesta di arresto già arrivata la prontezza non è
    // dichiarata; ciò che l'avvio ha persistito è comunque riportato.
    if !shutdown.is_requested() {
        announce_controller(&resident);
        // D16: `daemon.started` è il primo record dell'esecuzione e precede
        // la riga di prontezza; lo seguono il listener del canale, se è
        // aperto, e poi gli eventi del thread dell'hub, che attende il
        // cancello. Chi legge il log dopo aver visto la prontezza li trova
        // già scritti.
        if let Some(log) = &log {
            log.record(Event::Started);
            if resident.channel_port().is_some() {
                log.record(Event::ChannelListening);
            }
            log.flush(LOG_FLUSH);
        }
        announce(&startup, &resident);
    }
    resident.started();
    serve(startup, resident, shutdown)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn start_and_serve(shutdown: Shutdown) -> ExitCode {
    let _ = shutdown;
    let startup = match start() {
        Ok(startup) => startup,
        Err(message) => {
            eprintln!("totum-daemon: avvio non riuscito: {message}");
            return ExitCode::from(1);
        }
    };
    report(&startup);
    announce(&startup);
    serve(startup)
}

/// Collega il log alla richiesta di arresto (D16): da qui la prima richiesta
/// scrive `daemon.stop_requested`. Una richiesta arrivata prima che il log
/// esistesse è scritta subito, con lo stesso record.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn observe_shutdown(shutdown: &Shutdown, log: &totum_daemon::diagnostics::events::EventLog) {
    let requested = log.clone();
    if let Some(_source) = shutdown.observe(move |_| requested.record(Event::StopRequested)) {
        log.record(Event::StopRequested);
    }
}

/// Dichiara la prontezza soltanto dopo che configurazione, journal, hub
/// residente e, su macOS, endpoint amministrativo sono aperti. Non attende gli
/// adapter. La riga contiene `" pronto:"`, marker usato dalle prove e
/// dall'harness del ciclo di vita. Dal D13 P5 la coda nomina l'ascolto TLS
/// soltanto se `channel.json` lo accende: senza documenti il processo resta
/// senza listener di rete.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn announce(startup: &Startup, resident: &resident::Resident) {
    let admin = startup.admin();
    let channel = match resident.channel_port() {
        Some(port) => format!("canale del controller in ascolto sulla porta {port}"),
        None => "nessun listener di rete".to_owned(),
    };
    eprintln!(
        "totum-daemon {} pronto: radice di stato {}; endpoint amministrativo {} (al massimo {} connessioni contemporanee); {channel}",
        env!("CARGO_PKG_VERSION"),
        startup.root().display(),
        admin.endpoint_path().display(),
        admin.max_connections()
    );
}

/// Dichiara l'endpoint del controller (M3.2, M3.3), prima della prontezza:
/// esiste soltanto se `local-test` era attivo con i grant fissi all'avvio, e
/// in quel caso è già in ascolto — `controller.sock` su macOS e Linux, la
/// named pipe `\\.\pipe\totum-controller-<SID>` su Windows.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn announce_controller(resident: &resident::Resident) {
    if let Some(endpoint) = resident.controller_endpoint() {
        eprintln!(
            "totum-daemon: endpoint del controller {} (al massimo {} connessioni contemporanee); controller {} attivo",
            endpoint.display(),
            totum_daemon::controller::MAX_CONTROLLER_CONNECTIONS,
            controller_registry::LOCAL_TEST_ID
        );
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn announce(startup: &Startup) {
    eprintln!(
        "totum-daemon {} pronto: radice di stato {}; nessun listener di rete",
        env!("CARGO_PKG_VERSION"),
        startup.root().display()
    );
}

/// Servizio del canale amministrativo e, alla richiesta di arresto, la
/// sequenza ordinata.
///
/// Lo [`Startup`] trattiene store, radice, lock ed endpoint, e l'hub residente
/// i suoi thread, fino alla fine del servizio. Il ciclo di accettazione esce
/// soltanto sulla richiesta di arresto; un suo errore resta un'interruzione
/// con uscita 1, senza prontezza più valida. Dal D16 (AD-058) è anche l'errore
/// che termina il residente dopo la prontezza: `daemon.fatal` è l'ultimo
/// record del processo, e l'avvio seguente legge l'arresto come inatteso.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn serve(startup: Startup, resident: resident::Resident, shutdown: Shutdown) -> ExitCode {
    match startup.admin().serve(&shutdown) {
        Ok(()) => shutdown_sequence(startup, resident, &shutdown),
        Err(error) => {
            eprintln!("totum-daemon: servizio amministrativo interrotto: {error}");
            fatal(startup);
            ExitCode::from(1)
        }
    }
}

/// Uscita per un errore dopo la prontezza (D16): `daemon.fatal` è scritto
/// come ultimo record, poi lo stato — e con lui il lock — è rilasciato. Il
/// processo non si è arrestato in ordine e il record lo dice.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn fatal(mut startup: Startup) {
    startup.finish_log(Event::Fatal, Instant::now() + LOG_CLOSE);
    drop(startup);
}

/// Arresto ordinato del D15 (AD-051), nell'ordine della specifica.
///
/// 2. il canale amministrativo non accetta più: il suo ciclo è uscito;
/// 3. il thread dell'hub esce dalla supervisione, ferma gli adapter e chiude
///    il journal sul proprio thread (AD-029);
/// 4. i listener dell'endpoint del controller e del canale TLS si chiudono e
///    con loro le connessioni attive;
/// 5. `admin.sock` e la sua evidenza sono rimossi con il ricontrollo
///    dell'identità, dopo che le connessioni amministrative in corso hanno
///    concluso entro il limite dello scambio;
/// 6. `daemon.stopped` è scritto come ultimo record del log (D16), prima che
///    lo stato sia rilasciato: nessun record segue l'arresto e nessuna
///    scrittura avviene senza il lock. Un log che non risponde entro la
///    scadenza non trattiene l'uscita e non è un errore del passo;
/// 7. lo stato è distrutto in modo esplicito;
/// 8. riga finale e uscita con 0.
///
/// Un errore in un passo non salta i seguenti: è riportato e l'uscita diventa
/// pari a 1. La scadenza complessiva è garantita dalla guardia avviata alla
/// richiesta, che fa uscire il processo con 1 anche se un passo resta
/// bloccato; qui, fra un passo e l'altro, la stessa azione è applicata
/// appena un passo ritorna oltre la scadenza, ed è l'unica se il thread di
/// guardia non è partito. L'uscita per scadenza non completa la sequenza: il
/// sistema rilascia il lock e l'esecuzione successiva recupera il residuo come
/// dopo un arresto non ordinato — e, dal D16, trova l'ultimo record del log
/// diverso da `daemon.stopped`.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn shutdown_sequence(
    mut startup: Startup,
    resident: resident::Resident,
    shutdown: &Shutdown,
) -> ExitCode {
    let deadline = shutdown
        .deadline()
        .expect("la sequenza segue una richiesta");
    shutdown.enforce_deadline();
    if let Err(detail) = resident.stop(deadline) {
        shutdown.fail("thread dell'hub e listener", detail);
    }
    shutdown.enforce_deadline();
    match startup.close_admin(deadline) {
        Ok(0) => {}
        Ok(left) => eprintln!(
            "totum-daemon: arresto ordinato: {left} connessioni amministrative ancora in corso oltre il limite dello scambio"
        ),
        // Una voce che non è più quella creata da questo processo non è un
        // errore del processo: resta al suo posto ed è una diagnosi.
        Err(error) if totum_daemon::admin::is_foreign_entry(&error) => {
            eprintln!("totum-daemon: arresto ordinato: {error}");
        }
        Err(error) => shutdown.fail("endpoint amministrativo", error),
    }
    shutdown.enforce_deadline();
    // D16: l'ultimo record del processo precede il rilascio del lock.
    startup.finish_log(Event::Stopped, deadline);
    // Lo stato — store, radice, lock ed endpoint — è rilasciato qui in modo
    // esplicito; l'hub residente è già stato consumato dall'attesa dei thread.
    drop(startup);
    finished(shutdown)
}

/// Fine dell'arresto ordinato: riga finale e codice d'uscita.
///
/// Oltre la scadenza è la guardia a far uscire il processo con 1, oppure — se
/// il thread non è partito — la stessa azione applicata qui, e la sequenza non
/// risulta conclusa. Entro la scadenza l'arresto è concluso e la guardia si
/// disarma: l'uscita dipende dagli errori dei passi.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn finished(shutdown: &Shutdown) -> ExitCode {
    shutdown.enforce_deadline();
    if !shutdown.complete() {
        // La guardia ha dichiarato la scadenza e sta facendo uscire con 1.
        return ExitCode::from(1);
    }
    if shutdown.failed() {
        eprintln!("totum-daemon: arresto ordinato concluso con errori; uscita con codice 1");
        return ExitCode::from(1);
    }
    eprintln!("totum-daemon: arresto ordinato completato");
    ExitCode::SUCCESS
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn serve(startup: Startup) -> ExitCode {
    // Lo Startup trattiene store, journal, radice e lock per tutta la vita del
    // processo.
    let _startup = startup;
    wait_resident()
}

fn start() -> Result<Startup, String> {
    let nominal = platform::state_root()
        .map_err(|error| format!("risoluzione della radice di stato fallita: {error}"))?;
    let root = platform::prepare_root(&nominal).map_err(|error| {
        format!(
            "preparazione della radice {} fallita: {error}",
            nominal.display()
        )
    })?;
    let locked = platform::lock(root)
        .map_err(|error| format!("acquisizione del lock di istanza fallita: {error}"))?;
    startup::open(locked).map_err(|error| error.to_string())
}

/// Riporta gli esiti della prima esecuzione, del recupero, della migrazione e
/// della durabilità non confermata. Un commit avvenuto senza durabilità resta
/// un'operazione riuscita e non viene ritentato. Dal D16 (AD-058) riporta
/// anche un log che non si è aperto: il daemon gira lo stesso, senza log.
fn report(startup: &Startup) {
    // M3.2: una voce `local-test` attiva ma alterata conta come non abilitata.
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    if startup.local_test() == controller_registry::LocalTest::Altered {
        eprintln!(
            "totum-daemon: controller {}: grant diversi da quelli fissi nel registro; l'endpoint del controller non è creato; ripristina la voce con `totum controllers {} enable --confirm` e riavvia il daemon",
            controller_registry::LOCAL_TEST_ID,
            controller_registry::LOCAL_TEST_ID
        );
    }

    for created in &startup.identity().created {
        eprintln!(
            "totum-daemon: prima esecuzione: creato {}",
            created.file_name()
        );
        if let IdentityCommit::CommittedNotDurable { detail } = created.commit() {
            eprintln!(
                "totum-daemon: {} pubblicato con commit effettuato ma durabilità non confermata: {detail}; non è un errore e non viene ritentato",
                created.file_name()
            );
        }
    }

    if let Some(fingerprint) = startup.identity().identity.fingerprint() {
        eprintln!(
            "totum-daemon: identità presente, impronta {}; archivio delle chiavi con protezione ridotta: file 0600 dell'account, nessun keystore o TPM ({})",
            totum_daemon::identity::fingerprint_hex(&fingerprint),
            totum_daemon::identity::KEY_ARCHIVE_FILE
        );
    }

    if let Some(from) = startup.journal_startup().migrated_from {
        eprintln!(
            "totum-daemon: migrazione del journal: schema {from} trasformato in {}; eventi conservati con la stessa sequenza",
            journal::SCHEMA_VERSION
        );
    }

    match &startup.journal_startup().kind {
        journal::StartupKind::FirstRun { publication } => {
            eprintln!(
                "totum-daemon: prima esecuzione: {} creato",
                journal::JOURNAL_FILE
            );
            report_publication(publication);
        }
        journal::StartupKind::InterruptedBootstrap { publication } => {
            eprintln!(
                "totum-daemon: bootstrap del journal interrotto: {} temporanei scartati, {} creato",
                startup.journal_startup().discarded_temporaries.len(),
                journal::JOURNAL_FILE
            );
            report_publication(publication);
        }
        journal::StartupKind::Existing { repaired } => {
            if *repaired {
                eprintln!(
                    "totum-daemon: journal riaperto dopo un ripristino del motore: stato interno redb ricostruito, dati Totum non reinterpretati"
                );
            }
            if !startup.journal_startup().discarded_temporaries.is_empty() {
                eprintln!(
                    "totum-daemon: {} temporanei residui del journal scartati",
                    startup.journal_startup().discarded_temporaries.len()
                );
            }
        }
    }

    match &startup.config().kind {
        StartupKind::FirstRun { commit } => {
            eprintln!(
                "totum-daemon: prima esecuzione: config.json creato alla revisione {}",
                commit.revision()
            );
            report_config_commit(commit);
        }
        StartupKind::Normal { backup } => {
            if let BackupState::Corrupt { detail } = backup {
                eprintln!(
                    "totum-daemon: config.json.prev inutilizzabile: principale valido e backup non interpretabile ({detail}); il backup non viene riparato"
                );
            }
        }
        StartupKind::Recovered {
            backup,
            main_failure,
            preserved,
            commit,
        } => {
            eprintln!(
                "totum-daemon: recupero: config.json ripristinato dal backup alla revisione {} (principale {})",
                backup.revision(),
                failure_label(main_failure)
            );
            report_preserved(preserved.as_ref());
            report_config_commit(commit);
        }
        StartupKind::Migrated {
            source,
            from_schema_version,
            previous_revision,
            preserved,
            commit,
        } => {
            eprintln!(
                "totum-daemon: migrazione: {} trasformato dallo schema {from_schema_version} alla revisione {} (revisione precedente {previous_revision})",
                source.file_name(),
                commit.revision()
            );
            report_preserved(preserved.as_ref());
            report_config_commit(commit);
        }
    }

    if let Some(detail) = startup.log_failure() {
        eprintln!(
            "totum-daemon: log non disponibile: {detail}; il daemon continua senza log, `totum status` lo dichiara e `totum log` lo rifiuta"
        );
    }
}

fn report_publication(publication: &Publication) {
    if let Publication::NotDurable { detail } = publication {
        eprintln!(
            "totum-daemon: {} pubblicato con commit effettuato ma durabilità della voce di directory non confermata: {detail}; non è un errore e non viene ritentato",
            journal::JOURNAL_FILE
        );
    }
}

fn report_config_commit(commit: &ConfigCommit) {
    if let ConfigCommit::CommittedNotDurable { revision, detail } = commit {
        eprintln!(
            "totum-daemon: config.json pubblicato alla revisione {revision} con commit effettuato ma durabilità non confermata: {detail}; non è un errore e non viene ritentato"
        );
    }
}

fn report_preserved(preserved: Option<&std::ffi::OsString>) {
    if let Some(name) = preserved {
        eprintln!(
            "totum-daemon: copia del principale precedente conservata come {}",
            name.to_string_lossy()
        );
    }
}

fn failure_label(failure: &GenerationFailure) -> &'static str {
    match failure {
        GenerationFailure::Absent => "assente",
        GenerationFailure::Corrupt { .. } => "corrotto",
    }
}

/// Blocca il thread principale senza polling e senza standard input.
///
/// Non esistono gestori di segnale: la terminazione è quella predefinita del
/// sistema (segnale su Unix, chiusura della console o del processo su Windows)
/// e il sistema operativo rilascia il lock alla morte del processo. Un risveglio
/// non richiesto riprende l'attesa. È il comportamento dei sistemi senza
/// endpoint amministrativo, dove l'arresto ordinato del D15 non è raggiungibile.
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn wait_resident() -> ExitCode {
    loop {
        std::thread::park();
    }
}

fn reject_args(args: &[OsString]) -> ExitCode {
    let rendered: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let label = if args.len() == 1 {
        "argomento non supportato"
    } else {
        "argomenti non supportati"
    };
    eprintln!("totum-daemon: {label}: {}", rendered.join(" "));
    eprintln!("{USAGE}");
    ExitCode::from(2)
}
