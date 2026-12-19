//! Harness comune alle prove di processo del workspace: avvio dei figli e
//! lock della radice nello stesso processo di prova.
//!
//! Il file non è una prova a sé. Vive in questo crate, che tutte le prove di
//! processo hanno sotto mano: i binari del daemon lo includono con
//! `#[path = "support/harness.rs"] mod harness;`, quelli della CLI e
//! dell'adapter di riferimento attraverso il rinvio omonimo della loro
//! cartella `tests/support`.
//!
//! Le prove di un binario girano in thread paralleli e ciascuna prende il
//! lock della propria radice — per inizializzarla, per leggere il journal, per
//! trattenerlo apposta, o per tutto il tempo in cui l'hub lo tiene con il
//! journal che possiede — e poi lo riprende dopo averlo rilasciato: `totum` e
//! il daemon che devono riprenderlo, l'hub che si riapre sullo stesso journal.
//! Un figlio forchettato da un'altra prova in quel frattempo eredita i
//! descrittori aperti del padre finché non esegue, e `flock` è legato alla
//! open file description: un riferimento ereditato tiene il lock anche dopo
//! che il padre ha chiuso il proprio descrittore, finché il figlio non lo
//! chiude a `exec`. `O_CLOEXEC` c'è già — `std` e `platform` lo impongono a
//! ogni apertura — e chiude il descrittore soltanto all'`exec`: la finestra è
//! quella fra `fork` ed `exec`, che sotto carico dura quanto basta perché
//! chi riprende il lock lo veda ancora trattenuto da un figlio estraneo.
//!
//! Il figlio può nascere anche dalla libreria, per conto della prova: l'host
//! degli adapter avvia il processo dell'adapter dentro `Hub::start_adapter` e
//! dentro il giro del supervisore, e dalla D15 (AD-051) con una chiusura
//! `pre_exec` — l'azzeramento della maschera dei segnali — che fa passare
//! `Command` da `posix_spawn` a `fork`+`exec`. Chi prende un lock e chi avvia
//! un figlio passano quindi dallo stesso mutex: i figli con [`spawn`],
//! [`output`] e [`status`], o con la chiamata alla libreria chiusa in
//! [`spawning`]; i lock con [`lock`], [`initialize`], [`read_journal`] e
//! [`open_journal`]. La guardia di [`fork_window`] copre in genere il solo
//! avvio — `spawn` ritorna quando il figlio ha eseguito — e la sola
//! acquisizione del lock: chi la detiene sa che nessun figlio del processo è
//! fra `fork` ed `exec`, quindi il lock che prende non può essergli negato da
//! un descrittore ereditato. Fanno eccezione [`spawning`], che copre l'intera
//! chiamata alla libreria, e le prove del lock trattenuto, che la tengono per
//! tutta la prova. L'attesa dell'uscita e la vita del lock restano fuori, così
//! le prove girano ancora in parallelo.

#![allow(dead_code)]

use std::cell::Cell;
#[cfg(unix)]
use std::fs;
use std::io;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

#[cfg(unix)]
use totum_daemon::identity;
use totum_daemon::journal::Journal;
use totum_daemon::platform::{self, LockedRoot, PlatformError, VerifiedRoot};

static FORKS: Mutex<()> = Mutex::new(());

thread_local! {
    /// Quante guardie detiene il thread: il mutex è preso dalla prima e
    /// rilasciato dall'ultima.
    static HELD: Cell<usize> = const { Cell::new(0) };
}

/// Finestra in cui nessun figlio può essere forchettato da un altro thread
/// del processo di prova.
///
/// È rientrante per lo stesso thread: una prova che tiene il lock oltre la
/// preparazione — quella del lock trattenuto — la prende prima del lock e la
/// conserva fino in fondo, continuando ad avviare `totum` con [`spawn`] e
/// [`output`]. Chi detiene un lock dichiari la guardia per primo, così il lock
/// esce prima della guardia.
#[must_use = "la guardia protegge finché vive: va tenuta in una variabile"]
pub fn fork_window() -> ForkWindow {
    // Il mutex viene preso quando il thread non detiene ancora la guardia e
    // resta chiuso fino all'ultima guardia: le guardie annidate dello stesso
    // thread non lo richiedono e non possono bloccarlo.
    let outer = if HELD.with(Cell::get) == 0 {
        Some(FORKS.lock().unwrap_or_else(PoisonError::into_inner))
    } else {
        None
    };
    HELD.with(|held| held.set(held.get() + 1));
    ForkWindow { outer }
}

/// Guardia di [`fork_window`], da tenere in una variabile.
pub struct ForkWindow {
    outer: Option<MutexGuard<'static, ()>>,
}

impl Drop for ForkWindow {
    fn drop(&mut self) {
        HELD.with(|held| {
            let depth = held.get();
            held.set(depth.saturating_sub(1));
            debug_assert!(depth > 0, "guardia rilasciata senza essere detenuta");
        });
    }
}

/// [`platform::lock`] sotto la guardia.
pub fn lock(root: VerifiedRoot) -> Result<LockedRoot, PlatformError> {
    let _forks = fork_window();
    platform::lock(root)
}

/// [`Command::spawn`] sotto la guardia.
pub fn spawn(command: &mut Command) -> io::Result<Child> {
    let _forks = fork_window();
    command.spawn()
}

/// Come [`Command::output`], con la guardia sul solo avvio: standard input
/// nullo, uscita ed errore raccolti, attesa dell'uscita fuori dalla guardia.
pub fn output(command: &mut Command) -> io::Result<Output> {
    let child = spawn(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )?;
    child.wait_with_output()
}

/// Come [`Command::status`], con la guardia sul solo avvio: l'attesa
/// dell'uscita resta fuori dalla guardia.
pub fn status(command: &mut Command) -> io::Result<ExitStatus> {
    let mut child = spawn(command)?;
    child.wait()
}

/// Una chiamata che avvia un figlio per conto della prova, sotto la guardia:
/// la `spawn` sta dentro la libreria — `Hub::start_adapter`,
/// `AdapterHost::start` e `AdapterHost::restart`, il giro di `Supervisor` — e
/// da fuori si può coprire soltanto con l'intera chiamata. Fino al ritorno
/// nessun altro thread avvia figli né prende un lock.
pub fn spawning<T>(start: impl FnOnce() -> T) -> T {
    let _forks = fork_window();
    start()
}

/// Radice inizializzata come al primo avvio del daemon: archivio, identità e
/// registro, scritti sotto il lock e la guardia. La directory viene creata con
/// modo 0700 se manca.
#[cfg(unix)]
pub fn initialize(state: &Path) -> PathBuf {
    fs::create_dir_all(state).expect("radice di prova creabile");
    fs::set_permissions(state, fs::Permissions::from_mode(0o700))
        .expect("permessi della radice di prova");
    let _forks = fork_window();
    let verified = platform::prepare_root(state).expect("radice verificata");
    let mut locked = lock(verified).expect("lock della radice");
    identity::initialize(&mut locked).expect("identità inizializzata");
    state.to_path_buf()
}

/// Apre il journal della radice sotto il lock e la guardia: il lock vive
/// quanto il journal restituito, come l'hub che lo possiede, fuori dalla
/// guardia; chi lo riprende dopo averlo rilasciato passa di nuovo di qui.
pub fn open_journal(state: &Path) -> Journal {
    let _forks = fork_window();
    let verified = platform::prepare_root(state).expect("radice verificata");
    let locked = lock(verified).expect("lock della radice");
    Journal::open(locked.share())
        .expect("apertura del journal")
        .0
}

/// Apre il journal della radice sotto il lock e la guardia e lo consegna a
/// `read`: il journal esce, con il lock, prima della guardia.
pub fn read_journal<T>(state: &Path, read: impl FnOnce(&Journal) -> T) -> T {
    let _forks = fork_window();
    read(&open_journal(state))
}
