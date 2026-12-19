//! `update-pending.json` (DA7d): il segnaposto di un aggiornamento in corso,
//! nella cartella di configurazione dell'applicazione.
//!
//! «Restart to update» lo scrive prima di chiamare `install` del plugin, perché
//! su Windows l'installazione termina il processo senza che alcun evento di
//! uscita passi: il riavvio successivo trova il segnaposto e sa che cosa
//! fare — riportare acceso il daemon, se era acceso, e riconoscere
//! l'aggiornamento riuscito dalla versione in esecuzione. Il documento è
//! `{ "schemaVersion": 1, "version": …, "restartDaemon": … }`, scritto in modo
//! atomico come `settings.json`: chi lo legge trova sempre un documento intero.
//!
//! Si scrive e si toglie con le funzioni di qui; [`take`] è ciò che fa
//! l'avvio — leggere e togliere — e [`consume`] decide che cosa il segnaposto
//! significa per la versione in esecuzione. Un documento che non si comprende
//! vale come assente e viene tolto lo stesso: non deve fermare l'avvio.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use serde::{Deserialize, Serialize};

/// Nome del documento nella cartella di configurazione dell'applicazione.
pub const FILE: &str = "update-pending.json";

/// Versione dello schema scritta e compresa.
pub const SCHEMA_VERSION: u32 = 1;

/// Quanti nomi temporanei provare prima di rinunciare.
const MAX_TEMPORARY_ATTEMPTS: u32 = 16;

static NEXT_TEMPORARY: AtomicU32 = AtomicU32::new(0);

/// Il segnaposto di un aggiornamento che si sta installando.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Pending {
    pub schema_version: u32,
    /// La versione che si va a installare.
    pub version: String,
    /// Il daemon era in esecuzione prima dell'installazione e va riportato
    /// acceso.
    pub restart_daemon: bool,
}

/// Il percorso del segnaposto nella cartella di configurazione.
pub fn path(config: &Path) -> PathBuf {
    config.join(FILE)
}

/// Scrive il segnaposto in modo atomico: un temporaneo nella stessa cartella,
/// sincronizzato e poi rinominato sopra il file.
pub fn write(config: &Path, pending: &Pending) -> io::Result<()> {
    fs::create_dir_all(config)?;
    let document = format!(
        "{{\n  \"schemaVersion\": {},\n  \"version\": \"{}\",\n  \"restartDaemon\": {}\n}}\n",
        pending.schema_version,
        escape(&pending.version),
        pending.restart_daemon
    );
    let path = path(config);
    let mut opened = None;
    for _ in 0..MAX_TEMPORARY_ATTEMPTS {
        let temporary = config.join(format!(
            ".{FILE}.{}.{}.tmp",
            std::process::id(),
            NEXT_TEMPORARY.fetch_add(1, Ordering::Relaxed)
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(file) => {
                opened = Some((file, temporary));
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    let (mut file, temporary) = opened.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "i nomi temporanei di update-pending.json sono esauriti",
        )
    })?;
    let mut outcome = file
        .write_all(document.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    if outcome.is_ok() {
        outcome = fs::rename(&temporary, &path);
    }
    if let Err(error) = outcome {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    #[cfg(unix)]
    if let Ok(handle) = fs::File::open(config) {
        let _ = handle.sync_all();
    }
    Ok(())
}

/// Toglie il segnaposto, se c'è; falso se non c'era o non si è potuto.
pub fn remove(config: &Path) -> bool {
    fs::remove_file(path(config)).is_ok()
}

/// Ciò che l'avvio trova nel segnaposto.
#[derive(Debug, PartialEq, Eq)]
pub enum Taken {
    /// Non c'era.
    None,
    /// C'era, ed è stato tolto.
    Found(Pending),
    /// C'era e non si è potuto leggere né comprendere — ed è stato tolto, se
    /// si è potuto: il dettaglio dice perché.
    Invalid(String),
}

/// Legge il segnaposto e lo toglie: l'avvio lo consuma una volta sola.
pub fn take(config: &Path) -> Taken {
    let path = path(config);
    let read = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Taken::None,
        Err(error) => return Taken::Invalid(crate::io_detail(&error)),
    };
    let removed = fs::remove_file(&path);
    match serde_json::from_slice::<Pending>(&read) {
        Ok(pending) if pending.valid() => Taken::Found(pending),
        Ok(pending) => Taken::Invalid(format!(
            "schemaVersion {}, version {:?}{}",
            pending.schema_version,
            pending.version,
            kept(&removed)
        )),
        Err(error) => Taken::Invalid(format!("{error}{}", kept(&removed))),
    }
}

/// Ciò che il dettaglio dice di un segnaposto che non si è potuto togliere.
fn kept(removed: &io::Result<()>) -> String {
    match removed {
        Ok(()) => String::new(),
        Err(error) => format!("; non tolto: {}", crate::io_detail(error)),
    }
}

impl Pending {
    /// Il documento è quello che l'applicazione scrive: lo schema compreso e
    /// una versione che c'è.
    fn valid(&self) -> bool {
        self.schema_version == SCHEMA_VERSION && !self.version.trim().is_empty()
    }
}

/// Che cosa l'avvio fa del segnaposto che ha trovato.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Consumed {
    /// Non c'era: un avvio qualunque.
    None,
    /// La versione del segnaposto è quella in esecuzione: l'aggiornamento è
    /// riuscito e questo è il primo avvio della versione nuova.
    Updated { restart_daemon: bool },
    /// Di un'altra versione — su Windows l'installer non ha concluso, oppure il
    /// pacchetto non si è installato —: soltanto cancellato.
    Stale { restart_daemon: bool },
}

impl Consumed {
    /// Il daemon va riportato acceso.
    pub fn restart_daemon(self) -> bool {
        match self {
            Self::None => false,
            Self::Updated { restart_daemon } | Self::Stale { restart_daemon } => restart_daemon,
        }
    }

    /// L'aggiornamento è riuscito.
    pub fn updated(self) -> bool {
        matches!(self, Self::Updated { .. })
    }

    /// C'era un segnaposto: il pacchetto doveva cambiare o è cambiato, e da
    /// DA7e un agente di avvio registrato prima si registra di nuovo.
    pub fn after_update(self) -> bool {
        matches!(self, Self::Updated { .. } | Self::Stale { .. })
    }
}

/// La decisione dell'avvio dal segnaposto trovato e dalla versione in
/// esecuzione. Un segnaposto che non si comprende non fa ripartire nulla: non
/// sapeva se il daemon era acceso.
pub fn consume(taken: &Taken, running: &str) -> Consumed {
    match taken {
        Taken::None => Consumed::None,
        Taken::Invalid(_) => Consumed::Stale {
            restart_daemon: false,
        },
        Taken::Found(pending) if pending.version == running => Consumed::Updated {
            restart_daemon: pending.restart_daemon,
        },
        Taken::Found(pending) => Consumed::Stale {
            restart_daemon: pending.restart_daemon,
        },
    }
}

/// La versione nel documento: il testo JSON, senza sorprese.
fn escape(version: &str) -> String {
    serde_json::to_string(version)
        .unwrap_or_else(|_| "\"\"".to_owned())
        .trim_matches('"')
        .to_owned()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::{
        Consumed, FILE, Pending, SCHEMA_VERSION, Taken, consume, path, remove, take, write,
    };

    static NEXT: AtomicU32 = AtomicU32::new(0);

    /// Una cartella di prova univoca, mai la configurazione reale.
    fn scratch() -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "totum-desktop-pending-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("cartella di prova");
        directory
    }

    fn pending(version: &str, restart_daemon: bool) -> Pending {
        Pending {
            schema_version: SCHEMA_VERSION,
            version: version.to_owned(),
            restart_daemon,
        }
    }

    #[test]
    fn the_document_is_written_atomically_and_read_back() {
        let config = scratch().join("config");
        // Senza la cartella, la scrittura la crea.
        write(&config, &pending("1.2.0", true)).expect("scrittura");
        assert_eq!(
            std::fs::read_to_string(path(&config)).expect("documento"),
            "{\n  \"schemaVersion\": 1,\n  \"version\": \"1.2.0\",\n  \"restartDaemon\": true\n}\n"
        );
        // Nient'altro nella cartella: nessun temporaneo.
        let names: Vec<String> = std::fs::read_dir(&config)
            .expect("cartella")
            .map(|entry| {
                entry
                    .expect("voce")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, [FILE]);
        // Riscritto, sostituisce il precedente.
        write(&config, &pending("1.3.0", false)).expect("seconda scrittura");
        assert_eq!(names_in(&config), [FILE]);
        assert_eq!(
            std::fs::read_to_string(path(&config)).expect("documento"),
            "{\n  \"schemaVersion\": 1,\n  \"version\": \"1.3.0\",\n  \"restartDaemon\": false\n}\n"
        );
        // Toglierlo è idempotente e dice se c'era.
        assert!(remove(&config));
        assert!(!remove(&config));
        assert!(!path(&config).exists());
        std::fs::remove_dir_all(config.parent().expect("cartella di prova")).ok();
    }

    fn names_in(config: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(config)
            .expect("cartella")
            .map(|entry| {
                entry
                    .expect("voce")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_version_with_quotes_stays_one_json_string() {
        let config = scratch();
        write(&config, &pending("1.2.0\"rc\n", true)).expect("scrittura");
        let read: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path(&config)).expect("documento"))
                .expect("JSON valido");
        assert_eq!(read["version"], "1.2.0\"rc\n");
        assert_eq!(Taken::Found(pending("1.2.0\"rc\n", true)), take(&config));
        std::fs::remove_dir_all(&config).ok();
    }

    #[test]
    fn taking_reads_and_removes_in_one_step() {
        let config = scratch();
        assert_eq!(take(&config), Taken::None);
        write(&config, &pending("2.0.0", true)).expect("scrittura");
        assert_eq!(take(&config), Taken::Found(pending("2.0.0", true)));
        // Consumato: non c'è più, e la seconda lettura non trova nulla.
        assert!(!path(&config).exists());
        assert_eq!(take(&config), Taken::None);
        std::fs::remove_dir_all(&config).ok();
    }

    #[test]
    fn a_document_that_cannot_be_understood_is_taken_and_named() {
        let config = scratch();
        for document in [
            "non json",
            "{",
            "[]",
            // Un altro schema.
            r#"{"schemaVersion":2,"version":"1.0.0","restartDaemon":true}"#,
            // Campi che non si conoscono, o che mancano.
            r#"{"schemaVersion":1,"version":"1.0.0","restartDaemon":true,"extra":1}"#,
            r#"{"schemaVersion":1,"version":"1.0.0"}"#,
            // Una versione vuota.
            r#"{"schemaVersion":1,"version":"  ","restartDaemon":true}"#,
        ] {
            std::fs::write(path(&config), document).expect("documento");
            let Taken::Invalid(detail) = take(&config) else {
                panic!("{document}: atteso un segnaposto non compreso")
            };
            assert!(!detail.trim().is_empty(), "{document}: {detail:?}");
            assert!(!path(&config).exists(), "{document}: il segnaposto resta");
        }
        std::fs::remove_dir_all(&config).ok();
    }

    #[test]
    fn the_running_version_decides_whether_the_update_succeeded() {
        let found = |version: &str, restart: bool| Taken::Found(pending(version, restart));
        // Stessa versione: l'aggiornamento è riuscito, e il daemon torna acceso
        // se lo era.
        assert_eq!(
            consume(&found("1.2.0", true), "1.2.0"),
            Consumed::Updated {
                restart_daemon: true
            }
        );
        assert_eq!(
            consume(&found("1.2.0", false), "1.2.0"),
            Consumed::Updated {
                restart_daemon: false
            }
        );
        // Un'altra versione: soltanto cancellato, col daemon riportato acceso
        // se lo era.
        assert_eq!(
            consume(&found("1.2.0", true), "1.1.0"),
            Consumed::Stale {
                restart_daemon: true
            }
        );
        assert_eq!(
            consume(&found("1.2.0", false), "1.1.0"),
            Consumed::Stale {
                restart_daemon: false
            }
        );
        // Riportata indietro a una versione precedente al segnaposto: non è
        // riuscita nemmeno questa.
        assert_eq!(
            consume(&found("1.2.0", true), "1.3.0"),
            Consumed::Stale {
                restart_daemon: true
            }
        );
        // Senza segnaposto, o con uno non compreso, non si riporta acceso
        // nulla: non si sapeva se lo era.
        assert_eq!(consume(&Taken::None, "1.2.0"), Consumed::None);
        assert_eq!(
            consume(&Taken::Invalid("rovinato".to_owned()), "1.2.0"),
            Consumed::Stale {
                restart_daemon: false
            }
        );
        for (consumed, updated, after_update, restart) in [
            (Consumed::None, false, false, false),
            (
                Consumed::Updated {
                    restart_daemon: true,
                },
                true,
                true,
                true,
            ),
            (
                Consumed::Stale {
                    restart_daemon: true,
                },
                false,
                true,
                true,
            ),
            (
                Consumed::Stale {
                    restart_daemon: false,
                },
                false,
                true,
                false,
            ),
        ] {
            assert_eq!(consumed.updated(), updated);
            assert_eq!(consumed.after_update(), after_update);
            assert_eq!(consumed.restart_daemon(), restart);
        }
    }
}
