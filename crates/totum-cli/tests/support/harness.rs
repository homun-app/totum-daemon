//! Harness comune alle prove di processo della CLI: avvio dei figli e lock
//! della radice nello stesso processo di prova.
//!
//! Il file non è una prova a sé: le prove lo includono con
//! `#[path = "support/harness.rs"] mod harness;`.
//!
//! Le prove di un binario girano in thread paralleli e ciascuna prepara la
//! propria radice tenendone il lock — `initialize`, la lettura del journal, la
//! prova del lock trattenuto — e poi avvia `totum`, che deve riprenderlo. Un
//! figlio forchettato da un'altra prova in quel frattempo eredita i descrittori
//! aperti del padre finché non esegue, e `flock` è legato alla open file
//! description: un riferimento ereditato tiene il lock anche dopo che il padre
//! ha chiuso il proprio descrittore, finché il figlio non lo chiude a `exec`.
//! `O_CLOEXEC` c'è già — `std` e `platform` lo impongono a ogni apertura — e
//! chiude il descrittore soltanto all'`exec`: la finestra è quella fra `fork`
//! ed `exec`, che sotto carico dura quanto basta perché `totum` veda il lock
//! della propria radice ancora trattenuto da un figlio estraneo. Nessun figlio
//! deve quindi nascere mentre un thread detiene un lock. Chi prende un lock e
//! chi avvia un figlio passano da qui, con lo stesso mutex: la guardia copre
//! il solo avvio — `spawn` ritorna quando il figlio ha eseguito — e l'attesa
//! dell'uscita resta fuori, così le prove girano ancora in parallelo.

#![allow(dead_code)]

use std::cell::Cell;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

use totum_daemon::journal::Journal;
use totum_daemon::{identity, platform};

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

/// Radice inizializzata come al primo avvio del daemon: archivio, identità e
/// registro, scritti sotto il lock e la guardia. La directory viene creata con
/// modo 0700 se manca.
pub fn initialize(state: &Path) -> PathBuf {
    fs::create_dir_all(state).expect("radice di prova creabile");
    fs::set_permissions(state, fs::Permissions::from_mode(0o700))
        .expect("permessi della radice di prova");
    let _forks = fork_window();
    let verified = platform::prepare_root(state).expect("radice verificata");
    let mut locked = platform::lock(verified).expect("lock della radice");
    identity::initialize(&mut locked).expect("identità inizializzata");
    state.to_path_buf()
}

/// Apre il journal della radice sotto il lock e la guardia e lo consegna a
/// `read`: il journal esce, con il lock, prima della guardia.
pub fn read_journal<T>(state: &Path, read: impl FnOnce(&Journal) -> T) -> T {
    let _forks = fork_window();
    let verified = platform::prepare_root(state).expect("radice verificata");
    let locked = platform::lock(verified).expect("lock della radice");
    let (journal, _) = Journal::open(locked.share()).expect("journal");
    read(&journal)
}
