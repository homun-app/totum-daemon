//! Diagnostica locale in sola lettura (D10).
//!
//! `totum doctor` riporta lo stato dei file di stato, delle protezioni, dei log
//! e dell'avvio automatico senza acquisire il lock, senza creare file, senza
//! applicare retention e senza cancellare nulla. Può quindi essere eseguito
//! anche mentre il daemon residente è in esecuzione.
//!
//! I controlli POSIX (modo della radice a 0700 e dei file di stato a 0600) sono
//! eseguiti su Unix; su Windows le ACL effettive restano verificate dalle
//! primitive di `platform` e il controllo qui riporta esplicitamente che la
//! lettura dei permessi POSIX non è applicabile. L'archivio delle chiavi non
//! esiste in D10: la sua verifica appartiene a D11.
//!
//! Dal M3.3 il referto mostra anche l'endpoint del controller di prova, accanto
//! a quello amministrativo: su macOS e Linux la voce `controller.sock` della
//! radice, con tipo e modo; su Windows il nome della named pipe derivata dal
//! SID. Anche questo senza aprirlo.

use std::ffi::OsStr;

use crate::autostart::{Autostart, Status};
use crate::config::{self, Decision};
use crate::diagnostics::{self, MAX_FILES, MAX_TOTAL_BYTES};
use crate::identity::{self, Observation};
use crate::journal::JOURNAL_FILE;
use crate::platform::VerifiedRoot;

/// Modo atteso della radice di stato.
#[cfg(unix)]
const ROOT_MODE: u32 = 0o700;
/// Modo atteso dei file di stato.
#[cfg(unix)]
const FILE_MODE: u32 = 0o600;

/// Esito di un singolo controllo.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Level {
    /// Controllo superato.
    Ok,
    /// Stato osservabile ma non ancora pronto, o verifica non applicabile.
    Note,
    /// Stato non conforme che non impedisce la lettura.
    Warning,
    /// Stato rifiutato dalle regole di sicurezza.
    Failure,
}

impl Level {
    /// Etichetta stabile per l'output.
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Note => "nota",
            Level::Warning => "attenzione",
            Level::Failure => "errore",
        }
    }
}

/// Singolo controllo del referto.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Check {
    /// Nome del controllo.
    pub name: String,
    /// Esito.
    pub level: Level,
    /// Dettaglio leggibile.
    pub detail: String,
}

/// Referto completo, nell'ordine dei controlli.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Report {
    checks: Vec<Check>,
}

impl Report {
    /// Controlli eseguiti.
    pub fn checks(&self) -> &[Check] {
        &self.checks
    }

    /// Livello complessivo: il più grave osservato.
    pub fn level(&self) -> Level {
        let mut level = Level::Ok;
        for check in &self.checks {
            level = level.max(check.level);
        }
        level
    }

    fn push(&mut self, name: &str, level: Level, detail: impl Into<String>) {
        self.checks.push(Check {
            name: name.to_owned(),
            level,
            detail: detail.into(),
        });
    }
}

impl Level {
    fn max(self, other: Level) -> Level {
        let rank = |level: Level| match level {
            Level::Ok => 0,
            Level::Note => 1,
            Level::Warning => 2,
            Level::Failure => 3,
        };
        if rank(other) > rank(self) {
            other
        } else {
            self
        }
    }
}

/// Esegue tutti i controlli sulla radice verificata.
///
/// La radice è già stata verificata e ancorata: il referto non la modifica.
/// Un errore di una singola verifica diventa il dettaglio del controllo
/// corrispondente, non un'interruzione.
pub fn diagnose(root: &VerifiedRoot) -> Report {
    let mut report = Report { checks: Vec::new() };
    report.push("radice", Level::Ok, root.path().display().to_string());
    check_protections(root, &mut report);
    check_identity_and_config(root, &mut report);
    check_logs(root, &mut report);
    check_journal(root, &mut report);
    check_local_endpoints(root, &mut report);
    check_autostart(&mut report);
    report.push(
        "archivio",
        Level::Note,
        "nessun archivio delle chiavi in D10: la verifica appartiene a D11",
    );
    report
}

#[cfg(unix)]
fn check_protections(root: &VerifiedRoot, report: &mut Report) {
    use std::os::unix::fs::PermissionsExt;

    match std::fs::symlink_metadata(root.path()) {
        Ok(metadata) => {
            let mode = metadata.permissions().mode() & 0o777;
            if mode == ROOT_MODE {
                report.push("radice: modo", Level::Ok, format!("{mode:o}"));
            } else {
                report.push(
                    "radice: modo",
                    Level::Failure,
                    format!("{mode:o}, atteso {ROOT_MODE:o}"),
                );
            }
        }
        Err(error) => report.push("radice: modo", Level::Failure, error.to_string()),
    }
    for name in state_file_names() {
        check_file_mode(root, name, report);
    }
}

#[cfg(unix)]
fn check_file_mode(root: &VerifiedRoot, name: &str, report: &mut Report) {
    use std::os::unix::fs::PermissionsExt;

    // `open_lock_file` crea il file quando manca: doctor deve restare in sola
    // lettura e usare l'apertura ordinaria anche per `state.lock`.
    let opened = root.open_file(OsStr::new(name));
    match opened {
        Ok(file) => match file.metadata() {
            Ok(metadata) => {
                let mode = metadata.permissions().mode() & 0o777;
                if mode == FILE_MODE {
                    report.push(&format!("{name}: modo"), Level::Ok, format!("{mode:o}"));
                } else {
                    report.push(
                        &format!("{name}: modo"),
                        Level::Failure,
                        format!("{mode:o}, atteso {FILE_MODE:o}"),
                    );
                }
            }
            Err(error) => report.push(&format!("{name}: modo"), Level::Failure, error.to_string()),
        },
        Err(crate::platform::PlatformError::FileAbsent { .. }) => {
            report.push(&format!("{name}: modo"), Level::Note, "assente");
        }
        Err(error) => report.push(&format!("{name}: modo"), Level::Failure, error.to_string()),
    }
}

#[cfg(windows)]
fn check_protections(_root: &VerifiedRoot, report: &mut Report) {
    report.push(
        "protezioni",
        Level::Note,
        "su Windows le ACL effettive sono verificate dalle primitive di platform; la lettura dei permessi POSIX non è applicabile",
    );
}

fn check_identity_and_config(root: &VerifiedRoot, report: &mut Report) {
    let classification = match identity::classify(root) {
        Ok(classification) => classification,
        Err(error) => {
            report.push("identità", Level::Failure, error.to_string());
            return;
        }
    };
    for (name, observation) in [
        (identity::IDENTITY_FILE, &classification.identity),
        (identity::CONTROLLERS_FILE, &classification.controllers),
    ] {
        let (level, detail) = match observation {
            Observation::Absent => (Level::Note, "assente: prima esecuzione".to_owned()),
            Observation::Initial => (Level::Ok, "iniziale".to_owned()),
            Observation::Registered => (Level::Ok, "registro schema 2 presentato".to_owned()),
            Observation::NonInitial { detail } => {
                (Level::Failure, format!("non iniziale: {detail}"))
            }
            Observation::Unusable(error) => (Level::Failure, error.to_string()),
        };
        report.push(name, level, detail);
    }
    match config::classify(root, classification.coherence()) {
        Decision::Normal { config, .. } => report.push(
            config::CONFIG_FILE,
            Level::Ok,
            format!(
                "schema {} revisione {}",
                config.schema_version(),
                config.revision()
            ),
        ),
        Decision::FirstRun { .. } => report.push(
            config::CONFIG_FILE,
            Level::Note,
            "assente: prima esecuzione",
        ),
        Decision::RecoveryRequired { .. } => report.push(
            config::CONFIG_FILE,
            Level::Warning,
            "recupero necessario: il daemon lo applica al riavvio",
        ),
        Decision::MigrationRequired {
            from_schema_version,
            ..
        } => report.push(
            config::CONFIG_FILE,
            Level::Warning,
            format!("migrazione necessaria dallo schema {from_schema_version}"),
        ),
        Decision::Refused(error) => {
            report.push(config::CONFIG_FILE, Level::Failure, error.to_string())
        }
    }
}

fn check_logs(root: &VerifiedRoot, report: &mut Report) {
    match diagnostics::inspect(root) {
        Ok(stats) => {
            let over_limit = stats.files > MAX_FILES || stats.total_bytes > MAX_TOTAL_BYTES;
            let level = if over_limit {
                Level::Warning
            } else {
                Level::Ok
            };
            report.push(
                "log",
                level,
                format!("{} file, {} byte", stats.files, stats.total_bytes),
            );
        }
        Err(error) => report.push("log", Level::Failure, error.to_string()),
    }
}

fn check_journal(root: &VerifiedRoot, report: &mut Report) {
    match root.open_file(OsStr::new(JOURNAL_FILE)) {
        Ok(file) => match file.metadata() {
            Ok(metadata) => {
                report.push(JOURNAL_FILE, Level::Ok, format!("{} byte", metadata.len()))
            }
            Err(error) => report.push(JOURNAL_FILE, Level::Failure, error.to_string()),
        },
        Err(crate::platform::PlatformError::FileAbsent { .. }) => {
            report.push(JOURNAL_FILE, Level::Note, "assente: prima esecuzione")
        }
        Err(error) => report.push(JOURNAL_FILE, Level::Failure, error.to_string()),
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn check_local_endpoints(root: &VerifiedRoot, report: &mut Report) {
    check_socket(root, report, crate::admin::EndpointKind::Admin);
    // L'endpoint del controller esiste soltanto con `local-test` abilitato e
    // attivo: assente è lo stato ordinario, non un'anomalia.
    check_socket(root, report, crate::admin::EndpointKind::Controller);
}

/// Voce di un endpoint su socket di dominio Unix nella radice: assente è una
/// nota, perché `controller.sock` esiste soltanto con `local-test` attivo e
/// `admin.sock` scompare a ogni arresto del daemon; presente deve essere un
/// socket dell'utente a 0600.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn check_socket(root: &VerifiedRoot, report: &mut Report, kind: crate::admin::EndpointKind) {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};

    let name = kind.socket_file();
    let path = root.path().join(name);
    match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            report.push(name, Level::Note, "assente");
        }
        Err(error) => report.push(name, Level::Warning, error.to_string()),
        Ok(metadata) => {
            if !metadata.file_type().is_socket() {
                report.push(name, Level::Failure, "presente ma non è un socket");
            } else {
                let mode = metadata.permissions().mode() & 0o777;
                if mode == FILE_MODE {
                    report.push(name, Level::Ok, format!("{mode:o}"));
                } else {
                    report.push(
                        name,
                        Level::Failure,
                        format!("modo {mode:o}, atteso {FILE_MODE:o}"),
                    );
                }
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn check_local_endpoints(_root: &VerifiedRoot, report: &mut Report) {
    // La scoperta non apre la pipe e non crea nulla: il nome è una derivazione
    // del SID del token. L'assenza di una pipe con quel nome non è distinguibile
    // qui da un daemon in esecuzione senza una sonda, che `doctor` non esegue —
    // e per il controller da `local-test` non abilitato.
    check_pipe(
        report,
        "canale amministrativo",
        &crate::admin::status_endpoint(),
    );
    check_pipe(
        report,
        "endpoint del controller",
        &crate::controller::controller_endpoint(),
    );
}

/// Riga di un endpoint su named pipe: il nome derivato dal SID, senza sonda.
#[cfg(target_os = "windows")]
fn check_pipe<E: std::fmt::Display>(
    report: &mut Report,
    name: &str,
    endpoint: &Result<std::path::PathBuf, E>,
) {
    match endpoint {
        Ok(endpoint) => report.push(
            name,
            Level::Note,
            format!(
                "named pipe {} derivata dal SID; nessuna sonda e nessuna creazione",
                endpoint.display()
            ),
        ),
        Err(error) => report.push(name, Level::Warning, error.to_string()),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn check_local_endpoints(_root: &VerifiedRoot, report: &mut Report) {
    report.push(
        "canale amministrativo",
        Level::Note,
        "nessun canale amministrativo su questa piattaforma",
    );
    report.push(
        "endpoint del controller",
        Level::Note,
        "nessun endpoint del controller su questa piattaforma",
    );
}

fn check_autostart(report: &mut Report) {
    match Autostart::current() {
        Ok(autostart) => match autostart.status() {
            Ok(Status::Registered { program }) => report.push(
                "avvio automatico",
                Level::Ok,
                format!("registrato verso {}", program.display()),
            ),
            Ok(Status::Absent) => report.push("avvio automatico", Level::Note, "non registrato"),
            Ok(Status::Incompatible { detail }) => {
                report.push("avvio automatico", Level::Warning, detail)
            }
            Ok(Status::Unavailable { detail }) => {
                report.push("avvio automatico", Level::Note, detail)
            }
            Err(error) => report.push("avvio automatico", Level::Warning, error.to_string()),
        },
        Err(error) => report.push("avvio automatico", Level::Warning, error.to_string()),
    }
}

#[cfg(unix)]
fn state_file_names() -> [&'static str; 4] {
    [
        "state.lock",
        identity::IDENTITY_FILE,
        identity::CONTROLLERS_FILE,
        JOURNAL_FILE,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_level_is_the_most_severe_check() {
        let mut report = Report { checks: Vec::new() };
        report.push("a", Level::Ok, "ok");
        report.push("b", Level::Note, "nota");
        assert_eq!(report.level(), Level::Note);
        report.push("c", Level::Warning, "attenzione");
        assert_eq!(report.level(), Level::Warning);
        report.push("d", Level::Failure, "errore");
        assert_eq!(report.level(), Level::Failure);
        assert_eq!(report.checks().len(), 4);
        assert_eq!(Level::Note.as_str(), "nota");
    }
}
