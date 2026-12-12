use std::ffi::{OsStr, OsString};
use std::process::ExitCode;

use totum_daemon::config::{BackupState, Commit as ConfigCommit, GenerationFailure, StartupKind};
use totum_daemon::identity::Commit as IdentityCommit;
use totum_daemon::journal::{self, Publication};
use totum_daemon::platform;
use totum_daemon::startup::{self, Startup};

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use totum_daemon::controller_registry;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use totum_daemon::resident;

const USAGE: &str = "Uso: totum-daemon [--version]";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();

    if args.is_empty() {
        return run_daemon();
    }

    if args.len() == 1 && args[0].as_os_str() == OsStr::new("--version") {
        println!("totum-daemon {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    reject_args(&args)
}

fn run_daemon() -> ExitCode {
    let startup = match start() {
        Ok(startup) => startup,
        Err(message) => {
            eprintln!("totum-daemon: avvio non riuscito: {message}");
            return ExitCode::from(1);
        }
    };

    // L'hub residente riceve il journal dello Startup e supervisiona gli
    // adapter elencati in adapters.json sul proprio thread (M2.3). La prontezza
    // non attende gli adapter: dipende soltanto dal fatto che l'hub si sia
    // aperto.
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    {
        let mut startup = startup;
        let resident = match resident::start(&mut startup) {
            Ok(resident) => resident,
            Err(error) => {
                eprintln!("totum-daemon: avvio non riuscito: {error}");
                return ExitCode::from(1);
            }
        };
        report(&startup);
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        announce_controller(&resident);
        announce(&startup, &resident);
        serve(startup, resident)
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        report(&startup);
        announce(&startup);
        serve(startup)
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

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn serve(startup: Startup, resident: resident::Resident) -> ExitCode {
    // Lo Startup trattiene store, radice, lock ed endpoint per tutta la vita
    // del processo; l'hub residente trattiene il thread che supervisiona
    // l'hub, il journal e la cella del riepilogo. Il ciclo di accettazione non
    // termina con successo.
    let _resident = resident;
    match startup.admin().serve() {
        Ok(never) => match never {},
        Err(error) => {
            eprintln!("totum-daemon: servizio amministrativo interrotto: {error}");
            ExitCode::from(1)
        }
    }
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
/// un'operazione riuscita e non viene ritentato.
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
/// endpoint amministrativo.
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
