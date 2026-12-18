//! Avvio staccato del daemon (D15), condiviso da `totum daemon start` e
//! dall'applicazione desktop (DA2).
//!
//! La logica vive nella libreria perché i due client — la CLI e l'applicazione
//! Tauri, che è un processo separato — devono avviare il daemon allo stesso
//! modo: [`start_detached`] avvia il binario senza argomenti e con i tre flussi
//! su null, staccato dal terminale, e ne attende la prontezza interrogando
//! `getStatus` ogni [`POLL`] fino alla scadenza. Il chiamante decide quale
//! binario avviare — la CLI lo cerca accanto a sé, l'applicazione usa
//! `TOTUM_DAEMON_BIN` in sviluppo e altrimenti la cartella del proprio
//! eseguibile — e come riportare gli esiti di [`LaunchError`]: i messaggi della
//! CLI restano suoi.
//!
//! Le regole sono quelle di D15:
//!
//! - se un daemon risponde già a `getStatus` nulla viene avviato;
//! - un endpoint che c'è ma non dà una risposta valida non è uno stato chiaro
//!   e non avvia nulla: in quel caso il daemon stesso rifiuterebbe l'avvio —
//!   per il lock o per l'endpoint — e la diagnosi della domanda è riportata al
//!   posto della sua, che qui andrebbe su null;
//! - un figlio che esce prima della prontezza è riportato con il suo stato
//!   d'uscita, subito e senza attendere la scadenza;
//! - oltre la scadenza il processo avviato non viene ucciso e non viene
//!   atteso: su Unix l'orfano è adottato dal sistema.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use super::{AdminError, query_status, status_endpoint};

/// Quanto attendere la prontezza del processo avviato: la scadenza di
/// `totum daemon start` (D15).
pub const TIMEOUT: Duration = Duration::from_secs(15);

/// Intervallo fra due interrogazioni `getStatus` durante l'attesa.
pub const POLL: Duration = Duration::from_millis(100);

/// Cosa dice il canale amministrativo a una domanda `getStatus`.
#[derive(Debug)]
pub enum Presence {
    /// Il daemon ha risposto; porta il percorso dell'endpoint che ha risposto.
    Running(PathBuf),
    /// Radice di stato o endpoint assenti: nessun daemon in ascolto, la stessa
    /// lettura di `totum status`.
    Absent,
    /// L'endpoint c'è ma la risposta non è valida: lo stato non è chiaro.
    Failed(AdminError),
}

/// Chiede al canale amministrativo se un daemon risponde.
///
/// La scoperta è in sola lettura: una radice assente resta assente e significa
/// soltanto che nessun daemon è in esecuzione.
pub fn presence() -> Presence {
    let endpoint = match status_endpoint() {
        Ok(endpoint) => endpoint,
        Err(AdminError::StateAbsent { .. }) => return Presence::Absent,
        Err(error) => return Presence::Failed(error),
    };
    match query_status(&endpoint) {
        Ok(_) => Presence::Running(endpoint),
        Err(AdminError::EndpointAbsent { .. }) => Presence::Absent,
        Err(error) => Presence::Failed(error),
    }
}

/// Esito dell'avvio.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Started {
    /// Un daemon rispondeva già a `getStatus`: nulla è stato avviato.
    AlreadyRunning,
    /// Il processo avviato ha risposto a `getStatus` entro la scadenza e
    /// resta in esecuzione, non più figlio del chiamante.
    Launched { pid: u32 },
}

/// Perché il daemon non è stato avviato o non è diventato pronto.
///
/// Le varianti portano ciò che serve a riportare l'esito — il percorso non è
/// ripetuto perché lo conosce il chiamante — e nessun messaggio: la CLI e
/// l'applicazione scrivono il proprio.
#[derive(Debug)]
pub enum LaunchError {
    /// L'endpoint c'è ma non dà una risposta valida: lo stato non è chiaro e
    /// nulla è stato avviato.
    Unavailable(AdminError),
    /// Il processo non è stato creato.
    Spawn { detail: String },
    /// Il processo è terminato prima di diventare pronto.
    ExitedBeforeReady { status: ExitStatus },
    /// Lo stato del processo avviato non è leggibile.
    ChildUnreadable { pid: u32, detail: String },
    /// La scadenza è passata senza una risposta valida; il processo è lasciato
    /// in esecuzione. `last` è l'ultima diagnosi dell'endpoint, se ha
    /// risposto senza una risposta valida.
    NotReady { pid: u32, last: Option<AdminError> },
}

/// Avvia il daemon staccato dal terminale e ne attende la prontezza.
///
/// Prima verifica se un daemon risponde già e se l'endpoint dà uno stato
/// chiaro ([`presence`]); poi avvia `binary` e attende, interrogando
/// `getStatus` ogni [`POLL`] fino a `timeout`. Un chiamante che abbia già
/// verificato la presenza con [`presence`] può chiamare questa funzione
/// direttamente: la verifica è ripetuta, così un daemon diventato raggiungibile
/// nel frattempo non viene duplicato.
pub fn start_detached(binary: &Path, timeout: Duration) -> Result<Started, LaunchError> {
    match presence() {
        Presence::Running(_) => return Ok(Started::AlreadyRunning),
        Presence::Absent => {}
        Presence::Failed(error) => return Err(LaunchError::Unavailable(error)),
    }
    let mut child = spawn(binary).map_err(|error| LaunchError::Spawn {
        detail: error.to_string(),
    })?;
    let pid = child.id();
    let deadline = Instant::now() + timeout;
    // Ultima diagnosi dell'endpoint, se ha risposto senza una risposta valida.
    let mut last: Option<AdminError>;
    loop {
        // Prima il figlio: il pid riportato come avviato non è mai quello di
        // un processo già terminato.
        match child.try_wait() {
            Ok(Some(status)) => return Err(LaunchError::ExitedBeforeReady { status }),
            Ok(None) => {}
            Err(error) => {
                return Err(LaunchError::ChildUnreadable {
                    pid,
                    detail: error.to_string(),
                });
            }
        }
        match presence() {
            Presence::Running(_) => {
                // Un processo che vive a lungo (l'applicazione desktop) deve
                // raccogliere l'uscita del daemon avviato, altrimenti a ogni
                // arresto resterebbe un processo zombie fino alla sua chiusura.
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                return Ok(Started::Launched { pid });
            }
            Presence::Absent => last = None,
            Presence::Failed(error) => last = Some(error),
        }
        if Instant::now() >= deadline {
            return Err(LaunchError::NotReady { pid, last });
        }
        std::thread::sleep(POLL);
    }
}

/// Avvia il daemon staccato dal terminale, senza argomenti e con i tre flussi
/// su null: il chiamante esce subito dopo la prontezza e il daemon resta vivo
/// senza condividere con lui alcun descrittore.
fn spawn(daemon: &Path) -> io::Result<Child> {
    let mut command = Command::new(daemon);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    detach(&mut command);
    command.spawn()
}

/// Stacca il figlio dal terminale: su Unix in un nuovo gruppo di processi,
/// così Ctrl-C nel chiamante non lo raggiunge.
#[cfg(unix)]
fn detach(command: &mut Command) {
    use std::os::unix::process::CommandExt;

    command.process_group(0);
}

/// Stacca il figlio dal terminale: senza console e in un nuovo gruppo di
/// processi.
///
/// I due valori sono quelli di `WinBase.h` — `DETACHED_PROCESS` 0x00000008 e
/// `CREATE_NEW_PROCESS_GROUP` 0x00000200 —, fissi dall'ABI di Windows NT. In
/// `windows-sys` stanno sotto la feature `Win32_System_Threading`: sono
/// scritti qui, come nella CLI prima dello spostamento nella libreria.
#[cfg(windows)]
fn detach(command: &mut Command) {
    use std::os::windows::process::CommandExt;

    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

    command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}
